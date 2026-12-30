//! Место программы в Windows: ярлык в меню «Пуск» и строка в «Установленных приложениях». Сам файл остаётся, где лежит.

use crate::{autostart, driver, log, words::tr};
use std::{path::PathBuf, process::Command};
use windows::{
    Win32::{
        Foundation::ERROR_FILE_NOT_FOUND,
        System::{
            Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree, IPersistFile},
            Registry::*,
        },
        UI::Shell::{FOLDERID_Programs, IShellLinkW, KF_FLAG_DEFAULT, SHGetKnownFolderPath, ShellLink},
    },
    core::{HSTRING, Interface, PCWSTR, Result, w},
};

const KEY: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Uninstall\Otkat");
/// С этим словом программу запускает Windows, когда её удаляют в параметрах.
pub const REMOVE: &str = "/remove";

unsafe fn shortcut() -> Result<PathBuf> {
    let path = SHGetKnownFolderPath(&FOLDERID_Programs, KF_FLAG_DEFAULT, None)?;
    let folder = String::from_utf16_lossy(path.as_wide());
    CoTaskMemFree(Some(path.0 as _));
    // Имя одно на всех языках: по нему ярлык потом и находим. «Откат» поиск меню найдёт по описанию.
    Ok(PathBuf::from(folder).join("Otkat.lnk"))
}

pub fn on() -> bool {
    unsafe { RegGetValueW(HKEY_CURRENT_USER, KEY, w!("DisplayName"), RRF_RT_REG_SZ, None, None, None) }.is_ok()
}

pub fn set(on: bool) -> Result<()> {
    unsafe {
        if !on {
            let _ = std::fs::remove_file(shortcut()?);
            return match RegDeleteTreeW(HKEY_CURRENT_USER, KEY) {
                ERROR_FILE_NOT_FOUND => Ok(()),
                result => result.ok(),
            };
        }
        let exe = std::env::current_exe()?;
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        link.SetPath(&HSTRING::from(exe.as_path()))?;
        link.SetWorkingDirectory(&HSTRING::from(exe.parent().unwrap_or(&exe)))?;
        link.SetDescription(&HSTRING::from(format!("{} / Otkat", tr("Мгновенные повторы и запись экрана"))))?;
        link.cast::<IPersistFile>()?.Save(&HSTRING::from(shortcut()?.as_path()), true)?;

        let path = exe.display().to_string();
        let folder = exe.parent().unwrap_or(&exe).display().to_string();
        let text = |name: PCWSTR, value: &str| {
            let value = HSTRING::from(value);
            let size = (value.len() as u32 + 1) * 2;
            RegSetKeyValueW(HKEY_CURRENT_USER, KEY, name, REG_SZ.0, Some(value.as_ptr() as _), size).ok()
        };
        let number = |name: PCWSTR, value: u32| {
            RegSetKeyValueW(HKEY_CURRENT_USER, KEY, name, REG_DWORD.0, Some(&raw const value as _), 4).ok()
        };
        text(w!("DisplayIcon"), &path)?;
        text(w!("DisplayVersion"), env!("CARGO_PKG_VERSION"))?;
        text(w!("Publisher"), "Otkat")?;
        text(w!("InstallLocation"), &folder)?;
        text(w!("UninstallString"), &format!("\"{path}\" {REMOVE}"))?;
        number(w!("EstimatedSize"), (std::fs::metadata(&exe)?.len() / 1024) as u32)?;
        number(w!("NoModify"), 1)?;
        number(w!("NoRepair"), 1)?;
        text(w!("DisplayName"), &tr("Откат")) // последним: по нему видно, что всё записано
    }
}

/// Программу могли перенести или обновить: ярлык и версия должны быть нынешними.
pub fn refresh() {
    if on()
        && let Err(e) = set(true)
    {
        log(format!("Меню «Пуск»: {e}"));
    }
}

/// Убирает программу из Windows. Файл и настройки пользователь удаляет сам: работающую программу Windows стереть
/// не даст, а ролики и настройки могут быть ещё нужны.
pub fn remove() -> Result<()> {
    if driver::on() {
        let _ = driver::elevated_remove(); // спросит подтверждение; откажут — служба останется
    }
    let done = autostart::set(false).and(set(false));
    if let Ok(exe) = std::env::current_exe() {
        let _ = Command::new("explorer").arg("/select,").arg(exe).spawn();
    }
    done
}
