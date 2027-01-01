//! Настройки в ~/.config/otkat/otkat.ini. Названия те же, что в версии для Windows.

use crate::words::LANGS;
use std::{env, fs, io, path::PathBuf};

#[derive(Clone, PartialEq, Debug)]
pub struct Config {
    /// Длина повтора; ноль — повторы выключены, работает только обычная запись.
    pub seconds: u32,
    pub fps: u32,
    pub mbps: u32,
    pub codec: String,
    /// Что снимать: auto, portal (экран выбирают в окне системы), all (все экраны рядом) или имя экрана, например DP-1.
    pub screen: String,
    /// Имена звуковых устройств; пусто — не писать, default — то, что выбрано в системе.
    pub sound: String,
    pub mic: String,
    /// Компьютер и микрофон ещё и на отдельных дорожках.
    pub split: bool,
    pub hotkey: String,
    pub record: String,
    pub panel: String,
    pub folder: String,
    pub chime: u32,
    pub notify: bool,
    /// Стекло панели и карточек: матовое ли, плотность матового и преломление жидкого.
    pub matte: bool,
    pub frost: u32,
    pub refraction: f32,
    /// До скольких мегабайт сжимать ролик для чата.
    pub limit: u32,
    pub update: bool,
    /// Отчёты об ошибках: 0 — ещё не спрашивали, 1 — отправлять, 2 — нет.
    pub reports: u32,
    pub language: u32,
}

pub const CODECS: [&str; 3] = ["h264", "hevc", "av1"];

impl Default for Config {
    fn default() -> Self {
        Self {
            seconds: 120,
            fps: 60,
            mbps: 20,
            codec: CODECS[0].into(),
            screen: "auto".into(),
            sound: "default".into(),
            mic: String::new(),
            split: false,
            hotkey: "Alt+F10".into(),
            record: "Alt+F9".into(),
            panel: "Alt+F8".into(),
            folder: videos().join("Otkat").to_string_lossy().into(),
            chime: 60,
            notify: true,
            matte: false,
            frost: 60,
            refraction: 1.52,
            limit: 20,
            update: true,
            reports: 0,
            language: 0,
        }
    }
}

impl Config {
    /// Показатель преломления, а у матового стекла минус плотность: так его ждёт glass.rs.
    pub fn index(&self) -> f32 {
        if self.matte { self.frost as f32 / -100.0 } else { self.refraction }
    }

    pub fn parse(text: &str) -> Self {
        let mut c = Self::default();
        for (name, value) in text.lines().filter_map(|line| line.split_once('=')) {
            let value = value.trim();
            let num = |old: u32, from: u32, to: u32| value.parse().map_or(old, |v: u32| v.clamp(from, to));
            match name.trim() {
                "seconds" => c.seconds = if value == "0" { 0 } else { num(c.seconds, 5, 3600) },
                "fps" => c.fps = num(c.fps, 10, 240),
                "mbps" => c.mbps = num(c.mbps, 1, 200),
                "codec" if CODECS.contains(&value) => c.codec = value.into(),
                "screen" if !value.is_empty() => c.screen = value.into(),
                "sound" => c.sound = value.into(),
                "mic" => c.mic = value.into(),
                "split" => c.split = value == "1",
                "hotkey" => c.hotkey = value.into(),
                "record" => c.record = value.into(),
                "panel" => c.panel = value.into(),
                "folder" if value.starts_with('/') => c.folder = value.into(),
                "chime" => c.chime = num(c.chime, 0, 100),
                "notify" => c.notify = value != "0",
                "matte" => c.matte = value == "1",
                "frost" => c.frost = num(c.frost, 0, 100),
                "refraction" => {
                    let new = value.replace(',', ".").parse::<f32>().ok().filter(|n| n.is_finite());
                    c.refraction = new.map_or(c.refraction, |n| n.clamp(1.0, 2.4));
                }
                "limit" => c.limit = num(c.limit, 5, 4000),
                "update" => c.update = value != "0",
                "reports" => c.reports = num(c.reports, 0, 2),
                "language" => c.language = LANGS.iter().position(|l| l.0 == value).unwrap_or(0) as u32,
                _ => {}
            }
        }
        c
    }

    pub fn text(&self) -> String {
        format!(
            "# Откат для Linux. Изменения подхватываются сами, как только файл сохранён.\n\
             # Длина повтора в секундах, 0 — повторы выключены\nseconds = {}\nfps = {}\nmbps = {}\n\
             # h264, hevc или av1\ncodec = {}\n\
             # auto, portal (экран выбирают в окне системы), all (все экраны рядом) или имя экрана, например DP-1\nscreen = {}\n\
             # default, имя устройства или пусто\nsound = {}\nmic = {}\n\
             # 1 — компьютер и микрофон ещё и на отдельных дорожках\nsplit = {}\n\
             # Клавиши: сохранить повтор, начать и закончить запись, открыть панель\nhotkey = {}\nrecord = {}\npanel = {}\n\
             folder = {}\n# Громкость звуков программы, 0–100\nchime = {}\n# Карточки поверх игры: 1 или 0\nnotify = {}\n\
             # Стекло: матовое ли, плотность матового 0–100, преломление жидкого 1–2,4\nmatte = {}\nfrost = {}\nrefraction = {}\n\
             # До скольких мегабайт сжимать для чата\nlimit = {}\n\
             # Обновляться самому: 1 или 0\nupdate = {}\n\
             # Отчёты об ошибках: 0 — спросить, 1 — отправлять, 2 — нет\nreports = {}\n\
             # auto, ru, en, de, es, fr, zh\nlanguage = {}\n",
            self.seconds,
            self.fps,
            self.mbps,
            self.codec,
            self.screen,
            self.sound,
            self.mic,
            self.split as u8,
            self.hotkey,
            self.record,
            self.panel,
            self.folder,
            self.chime,
            self.notify as u8,
            self.matte as u8,
            self.frost,
            self.refraction,
            self.limit,
            self.update as u8,
            self.reports,
            LANGS[self.language as usize].0,
        )
    }

    pub fn load() -> Self {
        fs::read_to_string(path()).map_or_else(|_| Self::default(), |text| Self::parse(&text))
    }

    pub fn save(&self) -> io::Result<()> {
        let path = path();
        fs::create_dir_all(path.parent().unwrap())?;
        let new = path.with_extension("new"); // чтобы сбой посреди записи не стёр настройки
        fs::write(&new, self.text())?;
        fs::rename(new, path)
    }
}

pub fn home() -> PathBuf {
    env::var_os("HOME").map_or_else(|| "/".into(), PathBuf::from)
}

/// Папка из переменной окружения или та, что положена по умолчанию.
pub fn base(name: &str, or: &str) -> PathBuf {
    env::var_os(name).map(PathBuf::from).filter(|p| p.is_absolute()).unwrap_or_else(|| home().join(or))
}

pub fn path() -> PathBuf {
    base("XDG_CONFIG_HOME", ".config").join("otkat/otkat.ini")
}

/// Папка «Видео»: в каждой системе и на каждом языке она называется по-своему.
fn videos() -> PathBuf {
    let dirs = fs::read_to_string(base("XDG_CONFIG_HOME", ".config").join("user-dirs.dirs")).unwrap_or_default();
    let line = dirs.lines().find_map(|line| line.trim().strip_prefix("XDG_VIDEOS_DIR="));
    let found = line.map(|v| v.trim_matches('"').replace("$HOME", &home().to_string_lossy()));
    found.map(PathBuf::from).filter(|p| p.is_absolute() && *p != home()).unwrap_or_else(|| home().join("Videos"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_survive_a_round_trip() {
        let c = Config {
            seconds: 0,
            mic: "alsa_input.usb-Rode_NT=1".into(),
            split: true,
            refraction: 1.77,
            reports: 2,
            screen: "DP-1".into(),
            folder: "/mnt/Игры и видео".into(),
            language: 2,
            ..Config::default()
        };
        assert_eq!(Config::parse(&c.text()), c);
        let bad = Config::parse("fps = 9999\nmbps = много\ncodec = vp8\nfolder = ../etc\nseconds = 1\nязык");
        let normal = Config::default();
        assert_eq!((bad.fps, bad.mbps, bad.seconds), (240, normal.mbps, 5));
        assert_eq!((bad.codec, bad.folder), (normal.codec, normal.folder));
    }
}
