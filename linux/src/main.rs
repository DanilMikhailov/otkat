//! Откат для Linux — мгновенные повторы и запись экрана. Живёт значком у часов.
// ponytail: здесь нет стеклянной панели и мониторинга из версии для Windows; они — следующий шаг, если эта приживётся.

#[path = "../../src/chime.rs"]
#[allow(dead_code)]
mod chime;
mod config;
mod desk;
mod engine;
mod keys;
mod tray;
#[path = "../../src/words.rs"]
#[allow(dead_code)]
mod words;

use chime::Tune;
use config::{Config, base, home};
use engine::{Engine, Kind};
use ksni::blocking::{Handle, TrayMethods};
use std::{
    env, fs,
    io::{Read, Write},
    mem::replace,
    os::{
        fd::IntoRawFd,
        unix::{
            net::{UnixListener, UnixStream},
            process::CommandExt,
        },
    },
    path::{Path, PathBuf},
    process::{Command, Stdio, exit},
    sync::{
        Mutex,
        atomic::{AtomicI32, Ordering::Relaxed},
        mpsc::{Receiver, RecvTimeoutError, Sender, channel},
    },
    thread,
    time::{Duration, Instant, SystemTime},
};
use tray::Tray;
use words::tr;

#[derive(Clone)]
pub enum Event {
    Save,
    Record,
    Folder,
    Settings,
    Report,
    Install,
    /// Установка кончилась; если неудачей — почему.
    Installed(Option<String>),
    Startup(bool),
    Set(Box<Config>),
    /// Экраны и звуковые устройства.
    Lists(Vec<(String, String)>, Vec<(String, String)>),
    Saved(PathBuf),
    /// Съёмка закончилась: номер запуска и последняя ошибка.
    Ended(u32, String),
    /// Сочетания клавиш не достались; под Wayland ли это.
    NoKeys(bool),
    Hello,
    Quit,
}

const HELP: &str = "Откат для Linux

otkat           запустить
otkat save      сохранить повтор
otkat record    начать или остановить запись
otkat settings  открыть файл настроек
otkat report    собрать отчёт о работе для разработчика
otkat quit      выйти
otkat remove    убрать ярлык, автозапуск и настройки

Команды save и record можно назначить на клавиши в настройках системы.";

fn main() {
    let word = env::args().nth(1).unwrap_or_default();
    let mut config = Config::load();
    words::choose(config.language);
    match word.as_str() {
        "" => {}
        "save" | "record" | "quit" => {
            if !send(&word) {
                eprintln!("{}", tr("«Откат» не запущен."));
                exit(1);
            }
            return;
        }
        "settings" => return settings(&config),
        "report" => return println!("{}", report().display()),
        "remove" => {
            send("quit");
            return desk::remove();
        }
        "--version" => return println!("otkat {}", env!("CARGO_PKG_VERSION")),
        _ => return println!("{HELP}"),
    }
    if send("hello") {
        return;
    }
    let _ = fs::create_dir_all(journal().parent().unwrap());
    let _ = fs::rename(journal(), journal().with_extension("old.log"));
    log(format!("Откат {} для Linux", env!("CARGO_PKG_VERSION")));
    if !config::path().exists() {
        let _ = config.save();
    }
    config = Config::load();

    let (tell, events) = channel();
    signals(tell.clone());
    if let Err(e) = listen(tell.clone()) {
        log(format!("Команды из терминала не работают: {e}"));
    }
    if let Err(e) = desk::register() {
        log(format!("Ярлык не записался: {e}"));
    }
    keys::watch([(Event::Save, config.hotkey.clone()), (Event::Record, config.record.clone())], tell.clone());
    let tray = Tray {
        config: config.clone(),
        live: false,
        recording: false,
        ready: true,
        screens: vec![],
        sounds: vec![],
        tell: tell.clone(),
    };
    // При автозапуске часы с местом для значков могут появиться позже нас.
    let tray = tray.assume_sni_available(true).spawn().map_err(|e| log(format!("Значок: {e}"))).ok();
    App::new(config, tray, tell, events).run();
    let _ = fs::remove_file(socket());
}

struct App {
    config: Config,
    /// Каким otkat.ini был, когда его читали.
    stamp: Option<SystemTime>,
    kind: Option<Kind>,
    engine: Option<Engine>,
    turn: u32,
    recording: bool,
    /// Настройки поменяли во время записи: применим их после неё.
    changed: bool,
    /// Сколько раз подряд съёмка не удержалась и когда пробовать снова.
    tries: u32,
    again: Option<Instant>,
    tray: Option<Handle<Tray>>,
    tell: Sender<Event>,
    events: Receiver<Event>,
}

impl App {
    fn new(config: Config, tray: Option<Handle<Tray>>, tell: Sender<Event>, events: Receiver<Event>) -> Self {
        let kind = engine::find();
        let mut app = Self {
            config,
            stamp: stamp(),
            kind,
            engine: None,
            turn: 0,
            recording: false,
            changed: false,
            tries: 0,
            again: None,
            tray,
            tell,
            events,
        };
        chime::VOLUME.store(app.config.chime, Relaxed);
        app.found();
        if app.kind.is_none() {
            let text = "Экран снимает программа GPU Screen Recorder. Установите её через меню значка.";
            app.note("Осталось одно", text, true);
        } else {
            let c = &app.config;
            app.note(
                "Откат запущен",
                &format!("{} — сохранить повтор, {} — начать запись.", c.hotkey, c.record),
                false,
            );
        }
        app
    }

    fn run(mut self) {
        let mut looked = Instant::now();
        loop {
            match self.events.recv_timeout(Duration::from_millis(500)) {
                Ok(Event::Quit) | Err(RecvTimeoutError::Disconnected) => break,
                Ok(event) => self.act(event),
                Err(RecvTimeoutError::Timeout) => {}
            }
            self.tick();
            if looked.elapsed() > Duration::from_secs(5) {
                looked = Instant::now();
                self.look();
            }
        }
        self.halt();
        log("Выход".into());
        if let Some(tray) = &self.tray {
            tray.shutdown().wait();
        }
    }

    fn act(&mut self, event: Event) {
        match event {
            Event::Save => self.save(),
            Event::Record => self.record(),
            Event::Folder => {
                let _ = fs::create_dir_all(&self.config.folder);
                desk::open(Path::new(&self.config.folder));
            }
            Event::Settings => settings(&self.config),
            Event::Report => drop(thread::spawn(|| desk::open(&report()))),
            Event::Install => self.install(),
            Event::Installed(why) => match why {
                None => self.look(),
                Some(why) => self.note("Установить не получилось", &why, true),
            },
            Event::Startup(on) => {
                if let Err(e) = desk::autostart(on) {
                    self.note("Автозапуск не изменился", &e.to_string(), true);
                }
                self.show();
            }
            Event::Set(config) => self.set(*config),
            Event::Lists(screens, sounds) => {
                if let Some(tray) = &self.tray {
                    tray.update(|t| (t.screens, t.sounds) = (screens, sounds));
                }
            }
            Event::Saved(path) => self.saved(path),
            Event::Ended(turn, why) => self.ended(turn, why),
            Event::NoKeys(wayland) => {
                let text = match wayland {
                    true => "Назначьте в настройках клавиатуры команды otkat save и otkat record.",
                    false => "Выберите другие в файле настроек.",
                };
                self.note("Клавиши не достались", text, true);
            }
            Event::Hello => self.note("Откат уже запущен", "Он живёт значком у часов.", false),
            Event::Quit => {}
        }
    }

    /// GPU Screen Recorder на месте: включает повторы и узнаёт, из чего выбирать экран и звук.
    fn found(&mut self) {
        if let Some(kind) = self.kind {
            let tell = self.tell.clone();
            thread::spawn(move || {
                let mut screens = kind.list("--list-capture-options");
                screens.retain(|(name, _)| !name.starts_with('/')); // это веб-камеры
                let mut sounds = kind.list("--list-audio-devices");
                sounds.retain(|(name, _)| !name.starts_with("default_"));
                let _ = tell.send(Event::Lists(screens, sounds));
            });
            self.replay();
        }
        self.show();
    }

    /// Раз в несколько секунд: не поставили ли GPU Screen Recorder, не поправили ли otkat.ini.
    fn look(&mut self) {
        if self.kind.is_none() {
            self.kind = engine::find();
            if self.kind.is_some() {
                self.note("Всё готово", "Повторы включены.", false);
                self.found();
            }
        }
        let stamp = stamp();
        if stamp.is_none() || stamp == self.stamp || self.recording {
            return;
        }
        self.stamp = stamp;
        let new = Config::load();
        let keys = |c: &Config| (c.hotkey.clone(), c.record.clone());
        if keys(&new) != keys(&self.config) {
            // Сочетания берутся один раз при запуске, поэтому начинаем заново.
            log("Клавиши поменялись, перезапускаюсь".into());
            self.halt();
            let _ = fs::remove_file(socket());
            let e = env::current_exe().map(|me| Command::new(me).exec());
            log(format!("Перезапуск: {e:?}"));
            exit(1);
        }
        self.set(new);
    }

    fn set(&mut self, new: Config) {
        let filmed = |c: &Config| Config { chime: 0, notify: true, language: 0, ..c.clone() };
        let same = filmed(&new) == filmed(&self.config);
        self.config = new;
        words::choose(self.config.language);
        chime::VOLUME.store(self.config.chime, Relaxed);
        if let Err(e) = self.config.save() {
            self.note("Настройки не сохранились", &e.to_string(), true);
        }
        self.stamp = stamp();
        if !same && self.recording {
            self.changed = true;
        } else if !same {
            self.restart();
        }
        self.show();
    }

    fn restart(&mut self) {
        self.changed = false;
        self.tries = 0;
        self.halt();
        self.replay();
        self.show();
    }

    /// Включает повторы, если они нужны.
    fn replay(&mut self) {
        self.again = None;
        if self.config.seconds > 0 && self.engine.is_none() {
            self.start(None);
        }
    }

    fn start(&mut self, file: Option<&Path>) -> bool {
        let Some(kind) = self.kind else { return false };
        self.turn += 1;
        match Engine::start(kind, &self.config, file, self.turn, self.tell.clone()) {
            Ok(engine) => self.engine = Some(engine),
            Err(e) => self.note("Экран не снимается", &e.to_string(), true),
        }
        self.engine.is_some()
    }

    fn save(&mut self) {
        if self.config.seconds == 0 {
            let text = "Повторы выключены: выберите длину повтора в меню значка.";
            return self.note("Повтор не сохранился", text, true);
        }
        if let Some(engine) = &mut self.engine
            && (engine.waiting.is_some() || engine.save())
        {
            return; // о готовом файле расскажет `saved`
        }
        self.tries = 0;
        self.replay();
        self.show();
        self.note("Повтор не сохранился", "Экран не снимался. Пробую включить съёмку снова.", true);
    }

    fn record(&mut self) {
        if self.recording {
            return self.finish();
        }
        chime::play(Tune::Start);
        thread::sleep(Duration::from_secs_f32(chime::START)); // чтобы этот звук не попал в запись
        let started = if self.config.seconds > 0 {
            self.replay();
            self.engine.as_mut().is_some_and(|e| e.record(false))
        } else {
            let file = free(Path::new(&self.config.folder), &clock());
            self.start(Some(&file))
        };
        self.recording = started;
        if started {
            self.note("Идёт запись", &format!("{} — остановить", self.config.record), false);
        } else {
            self.note("Запись не началась", "Экран не снимается.", true);
        }
        self.show();
    }

    /// Заканчивает запись. О готовом файле расскажет `saved`.
    fn finish(&mut self) {
        match &mut self.engine {
            Some(engine) if !engine.solo && !self.changed => {
                engine.record(true);
                self.recording = false;
                self.show();
            }
            _ => self.restart(),
        }
    }

    /// Останавливает съёмку, но сначала дожидается начатой записи.
    fn halt(&mut self) {
        let Some(mut engine) = self.engine.take() else { return };
        // Без повторов файл дописывает сама остановка, а запись рядом с повтором надо закончить и подождать.
        if replace(&mut self.recording, false) && !engine.solo {
            engine.record(true);
        }
        let until = Instant::now() + Duration::from_secs(20);
        while engine.waiting.is_some() && Instant::now() < until {
            let path = match self.events.recv_timeout(Duration::from_millis(300)) {
                Ok(Event::Saved(path)) => Some(path),
                Ok(Event::Ended(..)) => break,
                _ => engine.found(),
            };
            if let Some(path) = path {
                engine.waiting = None;
                self.saved(path);
            }
        }
        engine.stop();
        self.show();
    }

    fn saved(&mut self, path: PathBuf) {
        if let Some(engine) = &mut self.engine {
            engine.waiting = None;
        }
        if desk::LAST.lock().unwrap().replace(path.clone()) == Some(path.clone()) {
            return; // об этом файле уже рассказали
        }
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let size = fs::metadata(&path).map_or(0, |m| m.len()) / 1_000_000;
        let title =
            if name.contains("Replay") { "Повтор сохранён" } else { "Запись сохранена" };
        chime::play(Tune::Done);
        self.note(title, &format!("{name}\n{size} МБ"), false);
    }

    fn ended(&mut self, turn: u32, why: String) {
        /// Так GPU Screen Recorder выходит, если в окне системы нажали «Отмена».
        const REFUSED: i32 = 60;
        if self.engine.as_ref().is_none_or(|e| e.turn != turn) {
            return; // прежний, его остановили мы сами
        }
        let engine = self.engine.take().unwrap();
        let lived = engine.since.elapsed();
        let code = engine.stop();
        log(format!("Съёмка закончилась сама: код {code:?}, проработала {} с", lived.as_secs()));
        if replace(&mut self.recording, false) {
            chime::play(Tune::Bad);
            self.note("Запись остановилась", &why, true);
        }
        self.tries = if lived > Duration::from_secs(60) { 1 } else { self.tries + 1 };
        // Выбор экрана лишний раз не переспрашиваем.
        let most = if engine::target(&self.config.screen) == "portal" { 1 } else { 3 };
        if code == Some(REFUSED) {
            self.note("Экран не снимается", "Съёмку не разрешили. Чтобы выбрать экран снова, сохраните повтор.", true);
        } else if self.config.seconds > 0 && (self.tries < most || lived > Duration::from_secs(60)) {
            self.again = Some(Instant::now() + Duration::from_secs(3));
        } else {
            chime::play(Tune::Bad);
            let why = if why.is_empty() {
                "Причина в отчёте о работе: он в меню значка.".into()
            } else {
                why
            };
            self.note("Экран не снимается", &why, true);
        }
        self.show();
    }

    fn tick(&mut self) {
        if self.again.is_some_and(|at| at <= Instant::now()) {
            self.replay();
            self.show();
        }
        let Some(engine) = &mut self.engine else { return };
        let Some(waited) = engine.waiting.and_then(|w| w.elapsed().ok()) else { return };
        if waited > Duration::from_secs(5)
            && let Some(path) = engine.found()
        {
            self.saved(path);
        } else if waited > Duration::from_secs(60) {
            engine.waiting = None;
            chime::play(Tune::Bad);
            self.note("Повтор не сохранился", "Файл так и не появился.", true);
        }
    }

    fn install(&mut self) {
        if !engine::on_path("flatpak") {
            desk::open(Path::new("https://git.dec05eba.com/gpu-screen-recorder/about/"));
            return self.note(
                "Установить не получилось",
                "Поставьте пакет gpu-screen-recorder из магазина системы.",
                true,
            );
        }
        // Чтобы снимать экран без окна выбора, он должен стоять для всей системы: тогда она спросит пароль.
        let scope = if engine::target(&self.config.screen) == "portal" { "--user" } else { "--system" };
        self.note("Устанавливаю GPU Screen Recorder", "Это займёт пару минут.", false);
        let tell = self.tell.clone();
        thread::spawn(move || {
            let run = |args: &[&str]| -> Option<String> {
                match Command::new("flatpak").args(args).stdin(Stdio::null()).output() {
                    Ok(out) if out.status.success() => None,
                    Ok(out) => {
                        let text = String::from_utf8_lossy(&out.stderr).into_owned();
                        log(format!("flatpak: {text}"));
                        Some(text.lines().last().unwrap_or_default().into())
                    }
                    Err(e) => Some(e.to_string()),
                }
            };
            let from = "https://dl.flathub.org/repo/flathub.flatpakrepo";
            let why = run(&["remote-add", scope, "--if-not-exists", "flathub", from])
                .or_else(|| run(&["install", scope, "-y", "--noninteractive", "flathub", engine::FLATPAK]));
            let _ = tell.send(Event::Installed(why));
        });
    }

    fn note(&self, title: &str, text: &str, bad: bool) {
        if self.config.notify || bad {
            desk::note(title, text, bad);
        } else {
            log(format!("{title}. {text}"));
        }
    }

    fn show(&self) {
        if let Some(tray) = &self.tray {
            let (live, recording, ready) = (self.engine.is_some(), self.recording, self.kind.is_some());
            let config = self.config.clone();
            tray.update(|t| (t.live, t.recording, t.ready, t.config) = (live, recording, ready, config));
        }
    }
}

fn stamp() -> Option<SystemTime> {
    fs::metadata(config::path()).and_then(|m| m.modified()).ok()
}

/// Свободное имя для обычной записи.
fn free(folder: &Path, name: &str) -> PathBuf {
    let names = (1..).map(|n| if n == 1 { format!("{name}.mp4") } else { format!("{name} ({n}).mp4") });
    names.map(|n| folder.join(n)).find(|p| !p.exists()).unwrap()
}

/// Местное время вида 2026-12-31 20-15-00.
fn clock() -> String {
    unsafe {
        let mut t = std::mem::zeroed();
        libc::localtime_r(&libc::time(std::ptr::null_mut()), &mut t);
        let (year, month) = (t.tm_year + 1900, t.tm_mon + 1);
        format!("{year}-{month:02}-{:02} {:02}-{:02}-{:02}", t.tm_mday, t.tm_hour, t.tm_min, t.tm_sec)
    }
}

pub fn journal() -> PathBuf {
    base("XDG_STATE_HOME", ".local/state").join("otkat/otkat.log")
}

pub fn log(text: String) {
    static TURN: Mutex<()> = Mutex::new(());
    let _turn = TURN.lock().unwrap();
    let line = format!("{}  {}\n", clock()[11..].replace('-', ":"), text.replace('\n', " "));
    eprint!("{line}");
    if let Ok(mut file) = fs::OpenOptions::new().create(true).append(true).open(journal()) {
        let _ = file.write_all(line.as_bytes());
    }
}

fn socket() -> PathBuf {
    let own = env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).filter(|p| p.is_dir());
    own.map_or_else(|| journal().with_file_name("otkat.sock"), |dir| dir.join("otkat.sock"))
}

/// Передаёт команду запущенной программе. Нет её — нет и ответа.
fn send(word: &str) -> bool {
    let Ok(mut to) = UnixStream::connect(socket()) else { return false };
    let _ = to.set_read_timeout(Some(Duration::from_secs(5)));
    let mut answer = String::new();
    let sent = to.write_all(word.as_bytes()).and_then(|_| to.shutdown(std::net::Shutdown::Write));
    sent.is_ok() && to.read_to_string(&mut answer).is_ok() && answer == "ok"
}

fn listen(tell: Sender<Event>) -> std::io::Result<()> {
    let _ = fs::remove_file(socket()); // остался от прошлого раза: живой хозяин уже ответил бы
    let socket = UnixListener::bind(socket())?;
    thread::spawn(move || {
        for mut from in socket.incoming().flatten() {
            let _ = from.set_read_timeout(Some(Duration::from_secs(1)));
            let mut word = String::new();
            let _ = (&from).take(64).read_to_string(&mut word);
            let event = match word.as_str() {
                "save" => Event::Save,
                "record" => Event::Record,
                "hello" => Event::Hello,
                "quit" => Event::Quit,
                _ => continue,
            };
            let _ = tell.send(event);
            let _ = from.write_all(b"ok");
        }
    });
    Ok(())
}

/// Выход из системы и Ctrl+C: успеваем дописать начатый ролик.
fn signals(tell: Sender<Event>) {
    static BELL: AtomicI32 = AtomicI32::new(-1);
    // Не маской сигналов: её унаследовали бы и съёмка, и все открытые нами программы.
    extern "C" fn ring(_: i32) {
        unsafe { libc::write(BELL.load(Relaxed), [0u8].as_ptr().cast(), 1) };
    }
    let Ok((mut heard, bell)) = UnixStream::pair() else { return };
    BELL.store(bell.into_raw_fd(), Relaxed);
    for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
        unsafe { libc::signal(signal, ring as extern "C" fn(i32) as usize) };
    }
    thread::spawn(move || while heard.read_exact(&mut [0]).is_ok() && tell.send(Event::Quit).is_ok() {});
}

fn settings(config: &Config) {
    if !config::path().exists() {
        let _ = config.save();
    }
    desk::open(&config::path());
}

/// Всё, что нужно, чтобы разобраться с чужим компьютером издалека.
fn report() -> PathBuf {
    let read = |path: &str| fs::read_to_string(path).unwrap_or_default();
    let vars =
        ["XDG_CURRENT_DESKTOP", "XDG_SESSION_TYPE", "WAYLAND_DISPLAY", "DISPLAY", "GAMESCOPE_WAYLAND_DISPLAY", "LANG"];
    let vars = vars.map(|v| format!("{v} = {}\n", env::var(v).unwrap_or_default())).concat();
    let kind = engine::find();
    let ask = |what: &str| {
        let out = kind.map(|k| k.command(None).arg(what).stdin(Stdio::null()).output());
        let text =
            |o: std::process::Output| [o.stdout, o.stderr].map(|b| String::from_utf8_lossy(&b).into_owned()).concat();
        out.and_then(Result::ok).map_or_else(|| "—\n".into(), text)
    };
    let log = read(&journal().to_string_lossy());
    let lines: Vec<_> = log.lines().collect();
    let text = format!(
        "Откат {} для Linux\n\n{}\n{}\n{vars}\nGPU Screen Recorder: {kind:?} {}\n{}\n{}\n{}\n--- otkat.ini\n{}\n--- журнал\n{}\n",
        env!("CARGO_PKG_VERSION"),
        read("/etc/os-release").lines().filter(|l| l.starts_with("PRETTY")).collect::<String>(),
        read("/proc/version"),
        ask("--version"),
        ask("--info"),
        ask("--list-capture-options"),
        ask("--list-audio-devices"),
        read(&config::path().to_string_lossy()),
        lines[lines.len().saturating_sub(300)..].join("\n"),
    );
    let path = home().join("otkat-report.txt");
    let _ = fs::write(&path, text.replace(&*home().to_string_lossy(), "~")); // имя пользователя никому не нужно
    path
}
