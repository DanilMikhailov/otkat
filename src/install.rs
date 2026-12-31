//! Место программы в Windows: ярлык в меню «Пуск» и строка в «Установленных приложениях». А ещё установка в свою папку
//! и удаление из неё.

use crate::{autostart, driver, fail, frames, log, note, user, words::tr};
use std::{
    fs,
    os::windows::process::CommandExt,
    path::PathBuf,
    process::Command,
    sync::atomic::{AtomicU32, Ordering::Relaxed},
    thread,
    time::Duration,
};
use windows::{
    Win32::{
        Foundation::*,
        System::{
            Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree, IPersistFile},
            Registry::*,
            Threading::{CREATE_NO_WINDOW, CreateMutexW, WaitForSingleObject},
        },
        UI::{
            Shell::{
                FOLDERID_Programs, FOLDERID_UserProgramFiles, IShellLinkW, KF_FLAG_CREATE, KF_FLAG_DEFAULT,
                SHGetKnownFolderPath, ShellLink,
            },
            WindowsAndMessaging::{FindWindowW, PostMessageW, WM_CLOSE},
        },
    },
    core::{Error, HSTRING, Interface, PCWSTR, Result, w},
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

// --- установка ---------------------------------------------------------------------------------

/// С этим словом установленная копия запускается в первый раз: дальше выбор и файл, из которого её ставили.
pub const SETUP: &str = "/setup";
/// С этим словом копия с правами администратора выдаёт разрешения: дальше выбор и номер пользователя.
pub const RIGHTS: &str = "/rights";

/// Что выбрано на странице установки.
pub static CHOICE: AtomicU32 = AtomicU32::new(FPS | AUTO);
pub const FPS: u32 = 1;
pub const AUTO: u32 = 2;
pub const SENSOR: u32 = 4;
/// Настройки перенесены, и прежние можно стереть.
const MOVED: u32 = 8;

/// Своя папка программы. Она внутри профиля, поэтому обновления и настройки пишутся без прав администратора.
fn home() -> Result<PathBuf> {
    unsafe {
        let path = SHGetKnownFolderPath(&FOLDERID_UserProgramFiles, KF_FLAG_CREATE, None)?;
        let folder = String::from_utf16_lossy(path.as_wide());
        CoTaskMemFree(Some(path.0 as _));
        Ok(PathBuf::from(folder).join("Otkat"))
    }
}

/// Работает ли установленная копия.
pub fn at_home() -> bool {
    let here = std::env::current_exe().ok().and_then(|exe| fs::canonicalize(exe.parent()?).ok());
    here.is_some() && here == home().ok().and_then(|home| fs::canonicalize(home).ok())
}

/// Кладёт программу и настройки в её папку и возвращает, чем продолжить: остальное сделает новая копия.
/// Запустить её надо, когда эта закончит работу.
pub fn begin() -> Result<Command> {
    let (exe, home) = (std::env::current_exe()?, home()?);
    let target = home.join("otkat.exe");
    let mut choice = CHOICE.load(Relaxed);
    fs::create_dir_all(&home)?;
    fs::write(&target, fs::read(&exe)?)?; // не copy: та перенесла бы и пометку «из интернета»
    // Уже была установлена — её настройки важнее тех, что появились рядом со скачанным файлом.
    if !target.with_extension("ini").exists() {
        fs::copy(exe.with_extension("ini"), target.with_extension("ini"))?;
        choice |= MOVED;
    }
    let mut next = Command::new(target);
    next.arg(SETUP).arg(choice.to_string()).arg(exe);
    Ok(next)
}

/// Продолжает установку уже из своей папки: меню «Пуск», автозапуск, уборка за собой и разрешения.
pub fn finish(choice: u32, from: PathBuf) {
    if let Err(e) = set(true).and(autostart::set(choice & AUTO != 0)) {
        fail("Установка прошла не полностью", e.to_string());
    }
    thread::spawn(move || {
        if std::env::current_exe().is_ok_and(|exe| exe != from) {
            // Прежняя могла ещё не совсем закрыться.
            for _ in 0..50 {
                if fs::remove_file(&from).is_ok() || !from.exists() {
                    break;
                }
                thread::sleep(Duration::from_millis(100));
            }
            let _ = fs::remove_file(from.with_extension("log"));
            if choice & MOVED != 0 {
                let _ = fs::remove_file(from.with_extension("ini"));
            }
        }
        let mut need = choice & (FPS | SENSOR);
        if frames::allowed() {
            need &= !FPS;
        }
        if driver::on() {
            need &= !SENSOR;
        }
        let ready = "«Откат» установлен";
        if need == 0 {
            return note(ready, "Он есть в меню «Пуск» и в «Установленных приложениях».".into());
        }
        match unsafe { user::sid().and_then(|user| driver::elevate(&format!("{RIGHTS} {need} {user}"))) } {
            Ok(()) => {
                if need & SENSOR != 0 {
                    driver::show();
                }
                let text = match need & FPS {
                    0 => "Температура процессора появится через пару секунд.",
                    _ => "Чтобы FPS стал точным, выйдите из Windows и войдите снова.",
                };
                note(ready, text.into());
            }
            Err(e) if e.code() == ERROR_CANCELLED.to_hresult() => {
                note(ready, "Без разрешения FPS приблизительный. Дать его можно в разделе «Мониторинг».".into())
            }
            Err(e) => fail("Разрешение не выдано", e.to_string()),
        }
    });
}

/// Выполняется с правами администратора: одно подтверждение на всё, что выбрано.
pub unsafe fn rights(choice: u32, user: &str) -> Result<()> {
    let frames = if choice & FPS != 0 { frames::allow(user).ok() } else { Ok(()) };
    let sensor = if choice & SENSOR != 0 { driver::install() } else { Ok(()) };
    frames.and(sensor)
}

// --- удаление ----------------------------------------------------------------------------------

/// Убирает программу из Windows. Установленную стирает целиком, а у той, что лежит в чужой папке, файл не трогает:
/// его удаляет сам пользователь. Ролики и таблицы замеров остаются всегда. Возвращает, что сказать.
pub fn remove() -> Result<&'static str> {
    if driver::on() {
        let _ = driver::elevated_remove(); // спросит подтверждение; откажут — служба останется
    }
    autostart::set(false).and(set(false))?;
    let exe = std::env::current_exe()?;
    if !at_home() {
        let _ = Command::new("explorer").arg("/select,").arg(exe).spawn();
        return Ok(
            "«Откат» убран из меню «Пуск», автозапуска и списка программ. Чтобы удалить его совсем, выйдите из программы и сотрите её файл: папка с ним сейчас откроется.",
        );
    }
    // Работающую программу просим выйти: она успеет сохранить начатую запись.
    unsafe {
        if let Ok(window) = FindWindowW(w!("STATIC"), w!("Откат")) {
            let _ = PostMessageW(Some(window), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
        let single = CreateMutexW(None, false, w!("otkat"))?;
        if WaitForSingleObject(single, 20_000) == WAIT_TIMEOUT {
            return Err(Error::new(E_FAIL, "Программа ещё работает. Выйдите из неё и удалите снова."));
        }
    }
    for old in ["ini", "log", "old"] {
        let _ = fs::remove_file(exe.with_extension(old));
    }
    Ok("«Откат» удалён. Ролики остались на месте.")
}

/// Стирает сам файл программы и пустую папку. Зовётся последним: пока программа работает, Windows этого не даст,
/// поэтому команда ждёт пару секунд.
pub fn erase() {
    let Ok(exe) = std::env::current_exe() else { return };
    if let Some(home) = exe.parent().filter(|_| at_home() && !on()) {
        let line =
            format!("/d /c \"ping -n 3 127.0.0.1 >nul & del /q \"{}\" & rd \"{}\"\"", exe.display(), home.display());
        let mut cmd = Command::new("cmd");
        let _ = cmd.raw_arg(line).current_dir(std::env::temp_dir()).creation_flags(CREATE_NO_WINDOW.0).spawn();
    }
}
