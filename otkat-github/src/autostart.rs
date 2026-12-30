//! Запуск вместе с Windows. Правда об этом хранится в реестре: его меняет и Диспетчер задач.

use windows::{
    Win32::{Foundation::ERROR_FILE_NOT_FOUND, System::Registry::*},
    core::{HSTRING, PCWSTR, Result, w},
};

const RUN: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");
/// Здесь Диспетчер задач помечает то, что в нём отключили.
const APPROVED: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run");
const NAME: PCWSTR = w!("Откат");
/// С этим словом программа запускается молча.
pub const QUIET: &str = "/autostart";

fn command() -> String {
    format!("\"{}\" {QUIET}", std::env::current_exe().unwrap_or_default().display())
}

pub fn on() -> bool {
    let read = |key, kind, to: &mut [u16]| unsafe {
        let mut size = size_of_val(to) as u32;
        RegGetValueW(HKEY_CURRENT_USER, key, NAME, kind, None, Some(to.as_mut_ptr() as _), Some(&mut size)).is_ok()
    };
    let (mut text, mut mark) = ([0; 1024], [0; 16]);
    let here = read(RUN, RRF_RT_REG_SZ, &mut text)
        && String::from_utf16_lossy(&text).trim_end_matches('\0').eq_ignore_ascii_case(&command());
    here && !(read(APPROVED, RRF_RT_REG_BINARY, &mut mark) && mark[0] & 1 != 0) // нечётное — отключено
}

pub fn set(on: bool) -> Result<()> {
    unsafe {
        let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, APPROVED, NAME); // решение отсюда важнее прежней пометки
        if on {
            let text = HSTRING::from(command());
            let size = (text.len() as u32 + 1) * 2;
            return RegSetKeyValueW(HKEY_CURRENT_USER, RUN, NAME, REG_SZ.0, Some(text.as_ptr() as _), size).ok();
        }
        match RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN, NAME) {
            ERROR_FILE_NOT_FOUND => Ok(()),
            result => result.ok(),
        }
    }
}
