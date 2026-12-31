//! Сохранённые ролики: список, выбор куска, переименование, удаление и уборка старых повторов.

use crate::words::{everywhere, tr};
use crate::{
    CONFIG, beep, chime,
    clip::Saved,
    clock,
    cut::{Movie, Pick, Sound},
    fail, files, folder, log, share, tell,
    toast::Kind,
};
use std::{
    fs,
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::Command,
    sync::{Arc, Mutex, atomic::Ordering::Relaxed},
    thread,
    time::{Duration, SystemTime},
};
use windows::{
    Win32::{
        Foundation::E_FAIL,
        System::Com::{COINIT_MULTITHREADED, CoInitializeEx},
        UI::Shell::{FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_SILENT, SHFILEOPSTRUCTW, SHFileOperationW},
    },
    core::{Error, PCWSTR, Result},
};

#[derive(Clone)]
pub struct Item {
    pub path: PathBuf,
    pub bytes: u64,
    pub time: SystemTime,
}

/// Открытый ролик и выбранный в нём кусок, секунды.
#[derive(Clone)]
pub struct Edit {
    pub path: PathBuf,
    pub movie: Option<Arc<Movie>>,
    pub start: f64,
    pub end: f64,
    /// Какой кадр показывать.
    pub look: f64,
    /// Какой звук взять.
    pub sound: Sound,
}

/// Что сделать с открытым роликом.
#[derive(Clone)]
pub enum Act {
    Play,
    Show,
    Shrink,
    Delete,
    Rename(String),
    Start(f64),
    End(f64),
    /// Выбрать кусок вокруг метки.
    Mark(f64),
    Cut,
    Sound(Sound),
    /// Послушать, что получится, или остановить.
    Listen,
}

/// Ролики, начиная с нового. Порядок не меняется, пока список не прочтут заново.
pub static LIST: Mutex<Vec<Item>> = Mutex::new(Vec::new());
pub static EDIT: Mutex<Option<Edit>> = Mutex::new(None);

/// Самый новый ролик.
pub fn newest() -> Option<PathBuf> {
    all(&folder()).into_iter().next().map(|item| item.path)
}

/// Сколько роликов показывать в списке.
const SHOWN: usize = 100;

/// Все ролики в папке и в папках игр внутри неё, начиная с нового.
fn all(folder: &Path) -> Vec<Item> {
    let read = |folder: &Path| fs::read_dir(folder).into_iter().flatten().flatten().collect::<Vec<_>>();
    let (mut found, mut inner) = (vec![], vec![]);
    let mut take = |entry: &fs::DirEntry, inner: Option<&mut Vec<PathBuf>>| {
        let (path, Ok(about)) = (entry.path(), entry.metadata()) else { return };
        if about.is_dir() {
            inner.into_iter().for_each(|inner| inner.push(path.clone()));
        } else if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("mp4")) {
            found.push(Item { path, bytes: about.len(), time: about.modified().unwrap_or(SystemTime::UNIX_EPOCH) });
        }
    };
    read(folder).iter().for_each(|entry| take(entry, Some(&mut inner)));
    inner.iter().flat_map(|folder| read(folder)).for_each(|entry| take(&entry, None));
    found.sort_by_key(|item| std::cmp::Reverse(item.time));
    found
}

pub fn scan() {
    let mut list = all(&folder());
    list.truncate(SHOWN);
    *LIST.lock().unwrap() = list;
    crate::view::retry();
}

pub fn open(i: usize) {
    let path = LIST.lock().unwrap().get(i).map(|item| item.path.clone());
    *EDIT.lock().unwrap() = path.map(|path| {
        let movie = Movie::open(&path).inspect_err(|e| log(format!("{}: {e}", path.display()))).ok().map(Arc::new);
        let end = movie.as_ref().map_or(0.0, |m| m.seconds);
        let plain = Sound { pick: Pick::All, levels: vec![100], fade: 0 };
        let sound = movie.as_ref().map_or(plain, |m| m.plain());
        Edit { path, movie, start: 0.0, end, look: 0.0, sound }
    });
}

impl Edit {
    /// Меняли ли звук.
    pub fn tuned(&self) -> bool {
        self.movie.as_ref().is_some_and(|m| m.plain() != self.sound)
    }

    /// Выбран ли ролик целиком.
    pub fn whole(&self) -> bool {
        self.start == 0.0 && self.movie.as_ref().is_some_and(|m| self.end >= m.seconds)
    }

    fn set_start(&mut self, to: f64) {
        if let Some(movie) = &self.movie {
            // Кусок начнётся с ключевого кадра, его и показываем сразу, чтобы не обмануть.
            self.start = movie.key(to.clamp(0.0, (self.end - 1.0).max(0.0)));
            self.look = self.start;
        }
    }

    fn set_end(&mut self, to: f64) {
        if let Some(movie) = &self.movie {
            self.end = to.clamp((self.start + 1.0).min(movie.seconds), movie.seconds);
            self.look = (self.end - 0.05).max(0.0);
        }
    }
}

/// Выполняет просьбу. true — ролика больше нет, и страницу пора закрыть.
pub fn act(what: Act) -> bool {
    let mut guard = EDIT.lock().unwrap();
    let Some(edit) = &mut *guard else { return true };
    match what {
        Act::Start(to) => edit.set_start(to),
        Act::End(to) => edit.set_end(to),
        Act::Mark(at) => {
            let before = CONFIG.lock().unwrap().short as f64;
            (edit.start, edit.end) = (0.0, edit.movie.as_ref().map_or(0.0, |m| m.seconds));
            edit.set_end(at + 5.0); // нажать успевают чуть позже самого момента
            edit.set_start(at - before);
        }
        Act::Play => drop(Command::new("explorer").arg(&edit.path).spawn()),
        Act::Show => {
            drop(Command::new("explorer").raw_arg(format!("/select,\"{}\"", edit.path.display())).spawn());
        }
        Act::Shrink => {
            if let Some(m) = &edit.movie {
                let path = edit.path.clone();
                if edit.tuned() {
                    // Чат играет первую дорожку, поэтому сначала копия с нужным звуком, потом сжатие.
                    let (movie, sound) = (m.clone(), edit.sound.clone());
                    thread::spawn(move || {
                        let copy = cut(&path, &movie, 0.0, movie.seconds, &sound, true);
                        copy.into_iter().for_each(|copy| share::shrink(vec![copy], true));
                    });
                } else {
                    let saved = Saved { path, size: m.size, fps: m.fps, seconds: m.seconds, sound: m.sound };
                    share::shrink(vec![saved], true);
                }
            }
        }
        Act::Cut => {
            if let Some(movie) = edit.movie.clone() {
                let (path, start, end) = (edit.path.clone(), edit.start, edit.end);
                let (sound, whole) = (edit.sound.clone(), edit.whole());
                drop(guard);
                thread::spawn(move || cut(&path, &movie, start, end, &sound, whole));
            }
        }
        Act::Sound(sound) => edit.sound = sound,
        Act::Listen if chime::LISTENING.load(Relaxed) => chime::hush(),
        Act::Listen => {
            if let Some(movie) = edit.movie.clone() {
                let (path, start, sound) = (edit.path.clone(), edit.start, edit.sound.clone());
                let end = edit.end.min(start + 10.0);
                chime::LISTENING.store(true, Relaxed);
                thread::spawn(move || {
                    let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
                    match movie.listen(&path, start, end, &sound) {
                        Ok(pcm) => chime::listen(&pcm),
                        Err(e) => fail("Звук не проигрывается", e.to_string()),
                    }
                    chime::LISTENING.store(false, Relaxed);
                });
            }
        }
        Act::Rename(name) => {
            let old = edit.path.clone();
            let name = tidy_name(&name);
            if !name.is_empty() && Some(name.as_str()) != old.file_stem().and_then(|s| s.to_str()) {
                let new = files::free(old.parent().unwrap_or(&old), &name);
                match fs::rename(&old, &new) {
                    Ok(()) => {
                        edit.path = new.clone();
                        moved(&old, Some(&new));
                    }
                    Err(e) => fail("Ролик не переименован", e.to_string()),
                }
            }
        }
        Act::Delete => match unsafe { recycle(&edit.path) } {
            Ok(()) => {
                moved(&edit.path, None);
                *guard = None;
                return true;
            }
            Err(e) => fail("Ролик не удалён", e.to_string()),
        },
    }
    false
}

/// Имя без знаков, которых Windows не терпит.
fn tidy_name(name: &str) -> String {
    let bad = |c: char| c.is_control() || r#"<>:"/\|?*"#.contains(c);
    name.replace(bad, " ").trim().trim_end_matches(['.', ' ']).chars().take(120).collect()
}

/// Ролик переехал или исчез: поправляем список и то, что сжимает кнопка на главной странице.
fn moved(old: &Path, new: Option<&PathBuf>) {
    let mut list = LIST.lock().unwrap();
    let mut last = files::LAST.lock().unwrap();
    match new {
        Some(new) => {
            list.iter_mut().filter(|item| item.path == old).for_each(|item| item.path.clone_from(new));
            last.iter_mut().filter(|saved| saved.path == old).for_each(|saved| saved.path.clone_from(new));
        }
        None => {
            list.retain(|item| item.path != old);
            last.retain(|saved| saved.path != old);
        }
    }
}

/// Сохраняет кусок с выбранным звуком. `whole` — это весь ролик, поменяли только звук.
fn cut(path: &Path, movie: &Movie, start: f64, end: f64, sound: &Sound, whole: bool) -> Option<Saved> {
    let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    let name = format!(
        "{} {}",
        path.file_stem().unwrap_or_default().to_string_lossy(),
        tr(if whole { "копия" } else { "фрагмент" })
    );
    let to = files::free(path.parent().unwrap_or(path), &name);
    let done = movie.cut(path, &to, start, end, sound);
    beep(done.is_ok());
    match done {
        Ok(()) => {
            let seconds = end - movie.key(start);
            let about = format!("{}\n{}", to.file_name().unwrap().to_string_lossy(), clock(seconds as i64));
            let title = if whole { "Копия сохранена" } else { "Фрагмент сохранён" };
            tell(Kind::Done, title, about, Some(to.clone()));
            let sound = movie.sound && sound.pick != Pick::Mute;
            let saved = Saved { path: to, size: movie.size, fps: movie.fps, seconds, sound };
            *files::LAST.lock().unwrap() = vec![saved.clone()];
            Some(saved)
        }
        Err(e) => {
            let _ = fs::remove_file(&to);
            fail(
                if whole {
                    "Копия не сохранилась"
                } else {
                    "Фрагмент не сохранился"
                },
                e.to_string(),
            );
            None
        }
    }
}

/// В корзину: оттуда ролик можно вернуть.
unsafe fn recycle(path: &Path) -> Result<()> {
    let from: Vec<u16> = path.to_string_lossy().encode_utf16().chain([0, 0]).collect();
    let mut order = SHFILEOPSTRUCTW {
        wFunc: FO_DELETE,
        pFrom: PCWSTR(from.as_ptr()),
        fFlags: (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT).0 as u16,
        ..Default::default()
    };
    match SHFileOperationW(&mut order) {
        0 if !path.exists() => Ok(()),
        code => Err(Error::new(E_FAIL, format!("Windows не удалила файл, код {code}. Возможно, он открыт."))),
    }
}

/// Повтор ли это с именем, которое дала программа: «Игра 2026-12-28 20-03-46». Записи, куски, сжатые копии
/// и всё переименованное сюда не попадает, и уборка их не тронет.
fn plain_replay(stem: &str) -> bool {
    let screen = |(name, number): (&str, &str)| {
        number.parse::<u32>().ok()?;
        everywhere("экран").into_iter().find_map(|word| Some(name.strip_suffix(word)?.strip_suffix(' ')?.len()))
    };
    let stem = stem.rsplit_once(' ').and_then(screen).map_or(stem, |len| &stem[..len]);
    let Some(date) = stem.len().checked_sub(19).and_then(|at| stem.get(at..)) else { return false };
    let before = &stem[..stem.len() - 19];
    let shape = |(i, c): (usize, char)| match i {
        4 | 7 | 13 | 16 => c == '-',
        10 => c == ' ',
        _ => c.is_ascii_digit(),
    };
    (before.is_empty() || before.ends_with(' ')) && date.chars().enumerate().all(shape)
}

/// Удаляет самые старые повторы, пока остальные не уместятся в отведённое место. Насовсем: в корзине они занимали бы
/// то же место.
pub fn tidy() {
    let limit = CONFIG.lock().unwrap().space as u64 * 1_000_000_000;
    if limit == 0 {
        return;
    }
    let replays = all(&folder()).into_iter().filter(|item| {
        let old = item.time.elapsed().is_ok_and(|age| age > Duration::from_secs(600)); // свежее не трогаем никогда
        plain_replay(&item.path.file_stem().unwrap_or_default().to_string_lossy()) && old
    });
    let mut total = 0;
    for item in replays {
        total += item.bytes;
        if total > limit {
            match fs::remove_file(&item.path) {
                Ok(()) => log(format!("Убран старый повтор {}", item.path.display())),
                Err(e) => log(format!("Старый повтор {} не убран: {e}", item.path.display())),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_untouched_replays_are_cleaned() {
        for yes in [
            "2026-12-28 20-03-46",
            "Battlefield 1 2026-12-28 20-03-46",
            "Игра 2026-12-28 20-03-46 экран 2",
            "2026-12-28 20-03-46 screen 2",
        ] {
            assert!(plain_replay(yes), "{yes}");
        }
        for no in [
            "2026-12-28 20-03-46 запись",
            "2026-12-28 20-03-46 20 МБ",
            "2026-12-28 20-03-46 фрагмент",
            "Лучший бой",
            "Лучший бой 2026",
            "x2026-12-28 20-03-46",
            "",
            "эээээээээээ",
        ] {
            assert!(!plain_replay(no), "{no}");
        }
        assert_eq!(tidy_name(" Бой: финал?. "), "Бой  финал");
    }
}
