//! Обновление из одного места на все компьютеры: из общей папки или по ссылке https. Там лежит свежий otkat.exe.
// ponytail: подписи у программы нет. Верим тому, кто может писать в папку, а для ссылки — сертификату сайта.
// Если раздавать станут посторонним — подписывать файл своим ключом и проверять подпись здесь.

use crate::{CONFIG, fail, log, note, ring::SEC, video::now};
use std::{
    ffi::c_void,
    fs,
    hint::black_box,
    path::{Path, PathBuf},
    ptr::null_mut,
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicI64, Ordering::Relaxed},
    },
    thread,
    time::Duration,
};
use windows::{
    Win32::{
        Foundation::E_FAIL,
        Networking::WinHttp::*,
        System::SystemInformation::GetTickCount,
        UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO},
    },
    core::{Error, HSTRING, PCWSTR, Result, w},
};

/// По этой метке внутри файла видно, что это «Откат» и какой он версии.
static MARK: &str = concat!("otkat-version:", env!("CARGO_PKG_VERSION"), ";");
/// Хранилище, где собрана эта программа: GitHub сам называет его при сборке. В собранной у себя его нет.
pub const HOME: Option<&str> = option_env!("GITHUB_REPOSITORY");
const LARGEST: usize = 64 << 20;
/// Сколько миллисекунд никто не трогает мышь и клавиатуру, прежде чем перезапуститься.
const AWAY: u32 = 5 * 60 * 1000;
const EVERY: i64 = 6 * 60 * 60 * SEC;

static BUSY: AtomicBool = AtomicBool::new(false);
static NEXT: AtomicI64 = AtomicI64::new(0);
/// Чем кончилась последняя проверка.
static STATE: Mutex<String> = Mutex::new(String::new());
/// Версия, которая уже лежит на месте этой и ждёт перезапуска.
static STAGED: Mutex<Option<Version>> = Mutex::new(None);

type Version = [u32; 3];

/// Откуда брать обновление.
#[derive(Debug, PartialEq)]
enum Place {
    File(PathBuf),
    /// Сервер, порт и путь на нём.
    Url(String, u16, String),
}

/// Понимает папку, ссылку на otkat.exe и хранилище на GitHub: ссылкой или как «автор/название».
fn place(text: &str) -> Option<Place> {
    let text = text.trim().trim_matches('"').trim_end_matches('/');
    if text.starts_with(r"\\") || text.get(1..3) == Some(r":\") {
        return Some(Place::File(Path::new(text).join("otkat.exe")));
    }
    let plain = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c));
    let github = text.strip_prefix("https://github.com/").unwrap_or(text);
    let parts: Vec<_> = github.split('/').collect();
    let project = matches!(&parts[..], [_, _] | [_, _, "releases"] | [_, _, "releases", "latest"]);
    if project && plain(parts[0]) && plain(parts[1]) {
        let path = format!("/{}/{}/releases/latest/download/otkat.exe", parts[0], parts[1].trim_end_matches(".git"));
        return Some(Place::Url("github.com".into(), 443, path));
    }
    // Без шифрования программу не качаем: её подменили бы по дороге.
    let (server, path) = text.strip_prefix("https://")?.split_once('/')?;
    let (host, port) = server.split_once(':').map_or(Some((server, 443)), |(h, p)| Some((h, p.parse().ok()?)))?;
    (plain(host) && path.to_lowercase().split('?').next()?.ends_with(".exe"))
        .then(|| Place::Url(host.into(), port, format!("/{path}")))
}

/// Откуда обновляться при такой настройке `update`. Пустая строка — ниоткуда.
pub fn source(setting: &str) -> &str {
    match setting {
        "" => HOME.unwrap_or_default(),
        "0" => "",
        own => own,
    }
}

/// Годится ли такой адрес.
pub fn fits(text: &str) -> bool {
    place(text).is_some()
}

/// Раз в секунду: не пора ли проверить. `NEXT` обнуляет смена адреса.
pub fn tick() {
    if now() >= NEXT.load(Relaxed) && !source(&CONFIG.lock().unwrap().update).is_empty() {
        check(false);
    }
}

/// Адрес поменяли, проверим сразу.
pub fn moved() {
    NEXT.store(0, Relaxed);
    STATE.lock().unwrap().clear();
}

/// `asked` — попросил пользователь: ставим сразу и обо всём говорим вслух.
pub fn check(asked: bool) {
    if BUSY.swap(true, Relaxed) {
        return;
    }
    NEXT.store(now() + EVERY, Relaxed);
    thread::spawn(move || {
        let (source, auto) = {
            let c = CONFIG.lock().unwrap();
            (source(&c.update).to_string(), c.update_auto)
        };
        let state = match look(&source, asked || auto) {
            Ok(None) => "Новее пока ничего нет.".into(),
            Ok(Some((version, true))) => {
                note(
                    &format!("Обновление {} готово", dots(version)),
                    "Включится сам, когда вы отойдёте от компьютера.".into(),
                );
                format!("Версия {} ждёт перезапуска.", dots(version))
            }
            Ok(Some((version, false))) => {
                let hint = "Поставить: Настройки → Программа.";
                note(&format!("Есть обновление {}", dots(version)), hint.into());
                format!("Есть версия {}.", dots(version))
            }
            Err(e) => {
                log(format!("Обновление: {e}"));
                if asked {
                    fail("Обновиться не получилось", e.to_string());
                }
                "Проверить не вышло, причина в otkat.log.".into()
            }
        };
        *STATE.lock().unwrap() = state;
        BUSY.store(false, Relaxed);
    });
}

/// Смотрит, что лежит по адресу. Возвращает версию новее нашей и поставлена ли она.
fn look(source: &str, install: bool) -> Result<Option<(Version, bool)>> {
    let bytes = match place(source).ok_or_else(|| wrong("Адрес обновления непонятен"))? {
        Place::File(path) => {
            let size = fs::metadata(&path)?.len();
            if size > LARGEST as u64 {
                return Err(wrong("Файл слишком большой"));
            }
            fs::read(path)?
        }
        Place::Url(host, port, path) => unsafe { download(&host, port, &path) }?,
    };
    let version = version(&bytes).ok_or_else(|| wrong("По этому адресу лежит не «Откат» или файл не целый"))?;
    let ours = numbers(black_box(MARK).trim_start_matches("otkat-version:").trim_end_matches(';')).unwrap_or_default();
    let mut staged = STAGED.lock().unwrap();
    if version <= staged.unwrap_or(ours) {
        return Ok(None);
    }
    if !install {
        return Ok(Some((version, false)));
    }
    replace(&bytes, staged.is_some())?;
    *staged = Some(version);
    Ok(Some((version, true)))
}

/// Кладёт новый файл на место нашего. Стереть работающую программу Windows не даёт, а переименовать — можно.
fn replace(bytes: &[u8], again: bool) -> Result<()> {
    let exe = std::env::current_exe()?;
    let (new, old) = (exe.with_extension("new"), exe.with_extension("old"));
    fs::write(&new, bytes)?;
    if !again {
        let _ = fs::remove_file(&old);
        fs::rename(&exe, &old)?;
    }
    if let Err(e) = fs::rename(&new, &exe) {
        if !again {
            fs::rename(&old, &exe)?; // без программы на месте не останемся
        }
        return Err(e.into());
    }
    Ok(())
}

/// Убирает прежнюю версию: теперь она не работает и стереть её можно. Возвращает, была ли она.
pub fn clean() -> bool {
    log(format!("Метка: {}", black_box(MARK)));
    let Ok(old) = std::env::current_exe().map(|exe| exe.with_extension("old")) else { return false };
    let was = old.exists();
    // Прежняя могла ещё не совсем закрыться.
    for _ in 0..20 {
        if !old.exists() || fs::remove_file(&old).is_ok() {
            break;
        }
        thread::sleep(Duration::from_millis(100));
    }
    was
}

/// Пора ли перезапуститься в новую версию самим: она уже на месте, спрашивать не велено,
/// и за компьютером пять минут никого нет. Про игру и запись знает тот, кто спрашивает.
pub fn due() -> bool {
    let mut last = LASTINPUTINFO { cbSize: size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
    let away = unsafe { GetLastInputInfo(&mut last).as_bool() && GetTickCount().wrapping_sub(last.dwTime) >= AWAY };
    away && staged() && CONFIG.lock().unwrap().update_auto
}

pub fn staged() -> bool {
    STAGED.lock().unwrap().is_some()
}

pub fn state() -> String {
    if BUSY.load(Relaxed) { "Проверяю…".into() } else { STATE.lock().unwrap().clone() }
}

fn wrong(text: &str) -> Error {
    Error::new(E_FAIL, text)
}

fn dots([a, b, c]: Version) -> String {
    format!("{a}.{b}.{c}")
}

fn numbers(text: &str) -> Option<Version> {
    let parts: Vec<u32> = text.split('.').map(|n| n.parse().ok()).collect::<Option<_>>()?;
    parts.try_into().ok()
}

/// Версия программы в файле. None — это не она или файл скопировался не до конца.
fn version(file: &[u8]) -> Option<Version> {
    if !whole(file)? {
        return None;
    }
    let key = MARK.split_inclusive(':').next()?.as_bytes();
    let found = file.windows(key.len()).enumerate().filter(|(_, part)| *part == key).filter_map(|(at, _)| {
        let rest = &file[at + key.len()..];
        let end = rest.iter().take(20).position(|b| *b == b';')?;
        numbers(std::str::from_utf8(&rest[..end]).ok()?)
    });
    found.max()
}

/// Все ли части программы, перечисленные в её заголовке, есть в файле.
fn whole(file: &[u8]) -> Option<bool> {
    let word = |at: usize| Some(u16::from_le_bytes(file.get(at..at + 2)?.try_into().ok()?) as usize);
    let long = |at: usize| Some(u32::from_le_bytes(file.get(at..at + 4)?.try_into().ok()?) as usize);
    let head = long(0x3C)?;
    if file.get(..2)? != b"MZ" || file.get(head..head + 4)? != b"PE\0\0" {
        return None;
    }
    let table = head + 24 + word(head + 20)?;
    let mut end = 0;
    for part in 0..word(head + 6)? {
        end = end.max(long(table + part * 40 + 16)? + long(table + part * 40 + 20)?);
    }
    Some(end <= file.len())
}

/// Закрывает соединение, когда больше не нужно.
struct Net(*mut c_void);

impl Net {
    fn new(handle: *mut c_void) -> Result<Self> {
        if handle.is_null() { Err(Error::from_thread()) } else { Ok(Self(handle)) }
    }
}

impl Drop for Net {
    fn drop(&mut self) {
        let _ = unsafe { WinHttpCloseHandle(self.0) };
    }
}

/// Сертификат проверяет Windows, а с https на http она по переадресации не уходит.
pub unsafe fn download(host: &str, port: u16, path: &str) -> Result<Vec<u8>> {
    let none = PCWSTR::null();
    let session = Net::new(WinHttpOpen(w!("Otkat"), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, none, none, 0))?;
    WinHttpSetTimeouts(session.0, 10_000, 10_000, 10_000, 30_000)?;
    let server = Net::new(WinHttpConnect(session.0, &HSTRING::from(host), port, 0))?;
    let path = HSTRING::from(path);
    let request =
        Net::new(WinHttpOpenRequest(server.0, w!("GET"), &path, none, none, null_mut(), WINHTTP_FLAG_SECURE))?;
    WinHttpSendRequest(request.0, None, None, 0, 0, 0)?;
    WinHttpReceiveResponse(request.0, null_mut())?;
    let (mut code, mut size) = (0u32, 4);
    let what = WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER;
    WinHttpQueryHeaders(request.0, what, none, Some(&raw mut code as _), &mut size, null_mut())?;
    if code != 200 {
        return Err(wrong(&format!("Сервер ответил: {code}")));
    }
    let (mut all, mut part) = (vec![], vec![0u8; 64 << 10]);
    loop {
        let mut got = 0;
        WinHttpReadData(request.0, part.as_mut_ptr() as _, part.len() as u32, &mut got)?;
        if got == 0 {
            return Ok(all);
        }
        all.extend(&part[..got as usize]);
        if all.len() > LARGEST {
            return Err(wrong("Файл слишком большой"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses() {
        let github = || Place::Url("github.com".into(), 443, "/danil/otkat/releases/latest/download/otkat.exe".into());
        for text in ["danil/otkat", "https://github.com/danil/otkat/", "https://github.com/danil/otkat/releases/latest"]
        {
            assert_eq!(place(text), Some(github()), "{text}");
        }
        assert_eq!(place(r"\\srv\soft\otkat"), Some(Place::File(r"\\srv\soft\otkat\otkat.exe".into())));
        assert_eq!(place(r" D:\Общая "), Some(Place::File(r"D:\Общая\otkat.exe".into())));
        let own = Place::Url("site.ru".into(), 8443, "/a/otkat.exe?v=2".into());
        assert_eq!(place("https://site.ru:8443/a/otkat.exe?v=2"), Some(own));
        for bad in ["", "otkat", "http://site.ru/otkat.exe", "https://site.ru/", "https://disk.ru/d/abc", "a b/c"] {
            assert_eq!(place(bad), None, "{bad}");
        }
    }

    #[test]
    fn where_from() {
        assert_eq!((source(""), source("0"), source("danil/otkat")), (HOME.unwrap_or_default(), "", "danil/otkat"));
        assert!(HOME.is_none_or(fits));
    }

    #[test]
    fn version_inside_the_file() {
        black_box(MARK);
        let me = fs::read(std::env::current_exe().unwrap()).unwrap();
        assert_eq!(version(&me), numbers(env!("CARGO_PKG_VERSION")));
        assert_eq!(version(&me[..me.len() / 2]), None); // скопировался наполовину
        assert_eq!((version(b"MZ"), version(b"<html>"), numbers("1.2"), numbers("1.x.3")), (None, None, None, None));
        assert!(numbers("0.10.0") > numbers("0.9.9"));
    }
}
