//! Съёмка. Экран снимает и сжимает видеокартой GPU Screen Recorder — отдельная программа, которая уже умеет Wayland, X11,
//! AMD, Intel и NVIDIA. Он держит повтор в памяти, а мы даём ему команды сигналами.

use crate::{
    Event,
    config::{Config, base, home},
    log, window,
};
use std::{
    collections::HashMap,
    env, fs,
    io::{BufRead, BufReader, Read},
    os::unix::process::{CommandExt, ExitStatusExt},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::mpsc::Sender,
    thread,
    time::{Duration, Instant, SystemTime},
};

pub const FLATPAK: &str = "com.dec05eba.gpu_screen_recorder";
const NAME: &str = "gpu-screen-recorder";
/// Команда «начать или закончить запись» у него SIGRTMIN. Число пишем сами: в libc бывает и другое.
const RECORD: i32 = 34;

/// Как запускать: установлен в системе или во Flatpak.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    System,
    Flatpak,
}

pub fn find() -> Option<Kind> {
    let quiet = |c: &mut Command| c.stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|s| s.success());
    if on_path(NAME) {
        Some(Kind::System)
    } else {
        quiet(Command::new("flatpak").args(["info", FLATPAK])).then_some(Kind::Flatpak)
    }
}

pub fn on_path(name: &str) -> bool {
    env::var_os("PATH").is_some_and(|all| env::split_paths(&all).any(|dir| dir.join(name).is_file()))
}

impl Kind {
    /// `folder` — куда ему нужно писать: Flatpak без спроса видит не все папки.
    pub fn command(self, folder: Option<&str>) -> Command {
        match self {
            Self::System => Command::new(NAME),
            Self::Flatpak => {
                let mut c = Command::new("flatpak");
                c.arg("run").args(folder.map(|f| format!("--filesystem={f}")));
                c.arg(format!("--command={NAME}")).arg(FLATPAK);
                c
            }
        }
    }

    /// Списки экранов и устройств: строки «имя|описание».
    pub fn list(self, what: &str) -> Vec<(String, String)> {
        let out = self.command(None).arg(what).stderr(Stdio::null()).stdin(Stdio::null()).output();
        let text = out.map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default();
        text.lines().filter_map(|l| l.split_once('|')).map(|(a, b)| (a.into(), b.into())).collect()
    }
}

/// Все экраны в одном видео, слева направо.
pub const ALL: &str = "all";
/// Просьба показать окно выбора экрана заново. В otkat.ini превращается в portal.
pub const ASK: &str = "ask";

/// Забывает экран, выбранный в окне системы: пока он записан, GPU Screen Recorder окно больше не показывает.
pub fn forget() {
    let own = home().join(".var/app").join(FLATPAK).join("config");
    for dir in [base("XDG_CONFIG_HOME", ".config"), own] {
        let _ = fs::remove_file(dir.join(NAME).join("restore_token"));
    }
}

/// Мониторы из списка того, что можно снимать: имя и ширина. Остальное в нём — камеры и окна.
pub fn monitors(list: &[(String, String)]) -> Vec<(&str, u32)> {
    let width = |size: &str| size.split_once('x').and_then(|(w, h)| h.parse::<u32>().ok().and(w.parse().ok()));
    let real = list.iter().filter(|(name, _)| !name.starts_with('/') && !["portal", "region"].contains(&name.as_str()));
    real.filter_map(|(name, size)| Some((name.as_str(), width(size)?))).collect()
}

/// Что снимать, чтобы экраны встали в ряд, и ширина всего ряда. `order` — имена слева направо.
fn beside(mut all: Vec<(&str, u32)>, order: &[String]) -> (String, u32) {
    all.sort_by_key(|(name, _)| order.iter().position(|o| o == name).unwrap_or(usize::MAX));
    let mut x = 0;
    let mut parts = vec![];
    for (name, w) in all {
        parts.push(if x == 0 { name.to_string() } else { format!("{name};x={x}") });
        x += w;
    }
    (parts.join("|"), x)
}

/// Под Wayland экран выбирают в окне системы, под X11 и в игровом режиме Steam Deck снимаем сразу первый экран.
pub fn target(screen: &str) -> &str {
    let has = |name| env::var_os(name).is_some_and(|v| !v.is_empty());
    match screen {
        "auto" if has("WAYLAND_DISPLAY") && !has("GAMESCOPE_WAYLAND_DISPLAY") => "portal",
        "auto" => "screen",
        own => own,
    }
}

/// `file` — обычная запись без повторов, сразу в этот файл.
fn args(c: &Config, target: &str, file: Option<&Path>) -> Vec<String> {
    let mut all: Vec<String> = vec!["-w".into(), target.into()];
    let mut add = |name: &str, value: String| all.extend([name.to_string(), value]);
    if target == "portal" {
        add("-restore-portal-session", "yes".into()); // чтобы спросить один раз, а не при каждом запуске
    }
    add("-f", c.fps.to_string());
    add("-k", c.codec.clone());
    add("-bm", "cbr".into());
    add("-q", (c.mbps * 1000).to_string());
    add("-ac", "aac".into()); // Opus в MP4 понимают не все плееры и чаты
    add("-c", "mp4".into());
    add("-v", "no".into());
    let device = |name: &str, usual: &str| match name {
        "default" => usual.to_string(),
        own => format!("device:{own}"),
    };
    let sounds = [(&c.sound, "default_output"), (&c.mic, "default_input")];
    let sounds: Vec<_> = sounds.iter().filter(|(n, _)| !n.is_empty()).map(|(n, usual)| device(n, usual)).collect();
    if !sounds.is_empty() {
        add("-a", sounds.join("|"));
    }
    if c.split && sounds.len() > 1 {
        sounds.into_iter().for_each(|s| add("-a", s));
    }
    match file {
        Some(file) => add("-o", file.to_string_lossy().into()),
        None => {
            add("-r", c.seconds.to_string());
            add("-o", c.folder.clone());
            add("-ro", c.folder.clone());
        }
    }
    all
}

/// Работающий GPU Screen Recorder.
pub struct Engine {
    child: Child,
    folder: PathBuf,
    /// Обычная запись без повторов.
    pub solo: bool,
    /// Номер запуска: по нему отличают вести от прежнего процесса.
    pub turn: u32,
    pub since: Instant,
    /// Когда попросили сохранить: если он не назовёт файл сам, найдём его в папке.
    pub waiting: Option<SystemTime>,
}

impl Engine {
    pub fn start(kind: Kind, c: &Config, file: Option<&Path>, turn: u32, tell: Sender<Event>) -> std::io::Result<Self> {
        fs::create_dir_all(&c.folder)?;
        let args = if c.screen == ALL {
            let list = kind.list("--list-capture-options");
            let (row, width) = beside(monitors(&list), &window::order());
            if row.is_empty() {
                return Err(std::io::Error::other("Экраны не нашлись."));
            }
            let mut c = c.clone();
            if width > 4096 && c.codec == "h264" {
                log(format!("Ширина {width}: H264 столько не умеет, беру HEVC"));
                c.codec = "hevc".into();
            }
            args(&c, &row, file)
        } else {
            args(c, target(&c.screen), file)
        };
        log(format!("Запускаю {kind:?}: {}", args.join(" ")));
        let mut command = kind.command(Some(&c.folder));
        command.args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        // Если «Откат» упадёт, съёмка не должна остаться без хозяина.
        unsafe {
            command.pre_exec(|| match libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGINT) {
                0 => Ok(()),
                _ => Err(std::io::Error::last_os_error()),
            })
        };
        let mut child = command.spawn()?;
        let (out, err) = (child.stdout.take().unwrap(), child.stderr.take().unwrap());
        let said = tell.clone();
        // Имя готового файла он печатает в вывод.
        let names = thread::spawn(move || {
            for line in BufReader::new(out).lines().map_while(Result::ok) {
                let path = PathBuf::from(line.trim());
                if path.is_absolute() && path.is_file() {
                    let _ = said.send(Event::Saved(path));
                } else if !line.trim().is_empty() {
                    log(format!("gsr: {line}"));
                }
            }
        });
        thread::spawn(move || {
            let why = errors(err);
            let _ = names.join();
            let _ = tell.send(Event::Ended(turn, why));
        });
        Ok(Self {
            child,
            folder: c.folder.clone().into(),
            solo: file.is_some(),
            turn,
            since: Instant::now(),
            waiting: None,
        })
    }

    pub fn save(&mut self) -> bool {
        self.ask(libc::SIGUSR1)
    }

    /// Последние тридцать секунд.
    pub fn short(&mut self) -> bool {
        self.ask(RECORD + 2)
    }

    /// Начинает или заканчивает обычную запись рядом с повтором.
    pub fn record(&mut self, stop: bool) -> bool {
        if stop { self.ask(RECORD) } else { self.signal(RECORD) }
    }

    /// Команда, после которой должен появиться файл.
    fn ask(&mut self, signal: i32) -> bool {
        let now = SystemTime::now();
        let sent = self.signal(signal);
        self.waiting = sent.then_some(now).or(self.waiting);
        sent
    }

    fn signal(&self, signal: i32) -> bool {
        let pids = recorders(self.child.id());
        pids.iter().for_each(|pid| {
            unsafe { libc::kill(*pid as i32, signal) };
        });
        !pids.is_empty()
    }

    /// Останавливает и ждёт: начатый файл он дописывает по SIGINT. Код завершения.
    pub fn stop(mut self) -> Option<i32> {
        self.signal(libc::SIGINT);
        for _ in 0..150 {
            if let Ok(Some(status)) = self.child.try_wait() {
                return status.code().or(status.signal().map(|s| -s));
            }
            thread::sleep(Duration::from_millis(100));
        }
        log("GPU Screen Recorder не остановился за 15 секунд, завершаю".into());
        self.signal(libc::SIGKILL);
        let _ = self.child.kill();
        let _ = self.child.wait();
        None
    }

    /// Файл, который появился после просьбы и уже две секунды не растёт.
    pub fn found(&self) -> Option<PathBuf> {
        let asked = self.waiting?;
        let files = fs::read_dir(&self.folder).ok()?.flatten().map(|f| f.path());
        let fresh = files.filter(|p| p.extension().is_some_and(|e| e == "mp4")).filter_map(|p| {
            let changed = fs::metadata(&p).ok()?.modified().ok()?;
            (changed >= asked && changed.elapsed().ok()? > Duration::from_secs(2)).then_some((changed, p))
        });
        fresh.max().map(|(_, p)| p)
    }
}

/// Пишет ошибки в журнал и отдаёт последние строки: в них причина.
fn errors(err: impl Read) -> String {
    let mut last: Vec<String> = vec![];
    for line in BufReader::new(err).lines().map_while(Result::ok).filter(|l| !l.trim().is_empty()) {
        log(format!("gsr: {line}"));
        let line = line.trim().trim_start_matches("gsr ").to_string();
        if let Some(line) = line.strip_prefix("error: ") {
            last.push(line.into());
        }
    }
    last.pop().unwrap_or_default()
}

/// Процессы самой съёмки среди потомков: у Flatpak между нами и ней стоят его обёртки, и сигналы до неё не доходят.
fn recorders(root: u32) -> Vec<u32> {
    let mut parents = HashMap::new();
    let mut named = vec![];
    for pid in fs::read_dir("/proc").into_iter().flatten().flatten() {
        let Some(pid) = pid.file_name().to_str().and_then(|n| n.parse::<u32>().ok()) else { continue };
        let Ok(stat) = fs::read_to_string(format!("/proc/{pid}/stat")) else { continue };
        let Some((name, parent)) = about(&stat) else { continue };
        parents.insert(pid, parent);
        if name == &NAME[..15] {
            named.push(pid); // ядро хранит только 15 букв имени
        }
    }
    let ours = |pid: &u32| std::iter::successors(Some(*pid), |p| parents.get(p).copied()).take(64).any(|p| p == root);
    named.into_iter().filter(ours).collect()
}

/// Имя и родитель из /proc/…/stat. В имени бывают и пробелы, и скобки.
fn about(stat: &str) -> Option<(&str, u32)> {
    let (head, tail) = stat.rsplit_once(')')?;
    Some((head.split_once('(')?.1, tail.split_whitespace().nth(1)?.parse().ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asks_for_what_is_chosen() {
        let has = |all: &[String], pair: [&str; 2]| all.windows(2).any(|w| w == pair);
        let mut c = Config { folder: "/v".into(), ..Config::default() };
        let all = args(&c, "portal", None);
        for pair in [
            ["-w", "portal"],
            ["-restore-portal-session", "yes"],
            ["-q", "20000"],
            ["-a", "default_output"],
            ["-r", "120"],
            ["-o", "/v"],
            ["-ro", "/v"],
        ] {
            assert!(has(&all, pair), "{pair:?} {all:?}");
        }
        (c.mic, c.split) = ("usb".into(), true);
        let all = args(&c, "DP-1", Some(Path::new("/v/a.mp4")));
        for pair in
            [["-a", "default_output|device:usb"], ["-a", "default_output"], ["-a", "device:usb"], ["-o", "/v/a.mp4"]]
        {
            assert!(has(&all, pair), "{pair:?} {all:?}");
        }
        assert!(!all.iter().any(|a| ["-r", "-ro", "-restore-portal-session"].contains(&a.as_str())));
        c.sound.clear();
        c.mic.clear();
        assert!(!args(&c, "screen", None).contains(&"-a".to_string()));
    }

    #[test]
    fn screens_stand_side_by_side() {
        let list = [("HDMI-A-1", "1920x1080"), ("DP-1", "2560x1440"), ("/dev/video0", "640x480"), ("region", "")];
        let list = list.map(|(a, b)| (a.to_string(), b.to_string()));
        let order = ["DP-1".to_string(), "HDMI-A-1".to_string()];
        assert_eq!(beside(monitors(&list), &order), ("DP-1|HDMI-A-1;x=2560".into(), 4480));
        assert_eq!(beside(monitors(&list), &[]), ("HDMI-A-1|DP-1;x=1920".into(), 4480));
        assert_eq!(beside(monitors(&list[..1]), &order), ("HDMI-A-1".into(), 1920));
    }

    #[test]
    fn finds_the_process_by_name_and_parent() {
        assert_eq!(about("7 (a) b (c) S 42 7 7"), Some(("a) b (c", 42)));
        assert!(recorders(std::process::id()).is_empty());
        assert_eq!(errors("warn\ngsr error: no encoder\n\ngsr info: bye\n".as_bytes()), "no encoder");
    }
}
