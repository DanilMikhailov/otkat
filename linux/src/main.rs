//! Откат для Linux — мгновенные повторы и запись экрана. Живёт значком у часов.
// ponytail: мониторинга, как в версии для Windows, здесь нет: в Linux его делает MangoHud.

mod canvas;
#[path = "../../src/chime.rs"]
#[allow(dead_code)]
mod chime;
mod clips;
mod config;
mod desk;
mod engine;
mod glass;
#[path = "../../src/icon.rs"]
#[allow(dead_code)]
mod icon;
mod keys;
mod net;
mod panel;
mod report;
mod toast;
mod tray;
mod update;
mod window;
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
        LazyLock, Mutex,
        atomic::{AtomicI32, Ordering::Relaxed},
        mpsc::{Receiver, RecvTimeoutError, Sender, channel},
    },
    thread,
    time::{Duration, Instant, SystemTime},
};
use tray::Tray;
use words::tr;

/// Что сейчас происходит: отсюда это берут панель, карточки и меню.
#[derive(Clone)]
pub struct Look {
    config: Config,
    live: bool,
    ready: bool,
    recording: Option<Instant>,
    /// С какого момента копится повтор.
    since: Option<Instant>,
    why: String,
    /// Поставленная версия, которая ждёт перезапуска.
    update: Option<String>,
    screens: Vec<(String, String)>,
    sounds: Vec<(String, String)>,
}

pub static LOOK: LazyLock<Mutex<Look>> = LazyLock::new(|| {
    Mutex::new(Look {
        config: Config::default(),
        live: false,
        ready: true,
        recording: None,
        since: None,
        why: String::new(),
        update: None,
        screens: vec![],
        sounds: vec![],
    })
});

impl Config {
    /// Экран, выбранный в меню. Окно системы показываем при каждом выборе, иначе другой экран в нём не назвать.
    fn pick(&mut self, screen: String) {
        self.screen = if screen == "portal" { engine::ASK.into() } else { screen };
    }
}

impl Look {
    /// Что можно снимать: значение для otkat.ini и название.
    fn targets(&self) -> Vec<(String, String)> {
        let mut all = vec![("auto".into(), tr("сам")), ("portal".into(), tr("выбрать в окне системы"))];
        if engine::monitors(&self.screens).len() > 1 || self.config.screen == engine::ALL {
            all.push((engine::ALL.into(), tr("все экраны рядом")));
        }
        let own = |(name, size): &(String, String)| (name.clone(), format!("{name}, {size}"));
        all.extend(self.screens.iter().filter(|(name, _)| !["portal", "region"].contains(&name.as_str())).map(own));
        all
    }

    /// Колонки или микрофоны. Первая строка — «нет».
    fn devices(&self, out: bool) -> Vec<(String, String)> {
        // Звук колонок система отдаёт под именем вывода с хвостом .monitor, остальное — микрофоны.
        let fits = |(name, _): &&(String, String)| name.ends_with(".monitor") == out;
        let mut all = vec![(String::new(), tr("нет")), ("default".into(), tr("как в системе"))];
        all.extend(self.sounds.iter().filter(fits).cloned());
        all
    }
}

#[derive(Clone)]
pub enum Event {
    Save,
    /// Последние тридцать секунд.
    Short,
    Record,
    Panel,
    /// Сжать для чата этот ролик, а если не назван — последний.
    Shrink(Option<PathBuf>),
    Reveal(PathBuf),
    /// Готов файл, который сделали из ролика.
    Made(&'static str, PathBuf),
    Failed(&'static str, String),
    Told(&'static str, &'static str),
    /// Показать, как выглядит карточка.
    Try,
    /// Проверить обновление, поставлена новая версия, перейти на неё.
    Check,
    Updated(String),
    Restart,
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
otkat panel     открыть панель
otkat settings  открыть файл настроек
otkat report    собрать отчёт о работе для разработчика
otkat test      отправить пробный отчёт об ошибке
otkat quit      выйти
otkat remove    убрать ярлык, автозапуск и настройки

Команды save и record можно назначить на клавиши в настройках системы.";

fn main() {
    let word = env::args().nth(1).unwrap_or_default();
    let _ = desk::me(); // пока файл точно на месте
    let mut config = Config::load();
    words::choose(config.language);
    match word.as_str() {
        "" => {}
        "save" | "record" | "panel" | "quit" => {
            if !send(&word) {
                eprintln!("{}", tr("«Откат» не запущен."));
                exit(1);
            }
            return;
        }
        "settings" => return settings(&config),
        "report" => return println!("{}", report().display()),
        "test" => {
            // Раз команду набрали руками, согласие уже есть.
            LOOK.lock().unwrap().config = Config { reports: 1, ..config };
            let sending = report::problem("Проверка связи", "Это не ошибка, а проверка отчётов.");
            return drop(sending.map(|s| s.join()));
        }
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
    let keys = [(Event::Save, &config.hotkey), (Event::Record, &config.record), (Event::Panel, &config.panel)];
    keys::watch(keys.map(|(event, key)| (event, key.clone())), tell.clone());
    let usual = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |why| {
        log(format!("Сбой: {why}"));
        // Если это главный поток, программа сейчас закончится: даём отчёту уйти.
        if let Some(sending) = report::problem("Сбой", &why.to_string()) {
            let _ = sending.join();
        }
        usual(why);
    }));
    let tray = Tray { config: config.clone(), live: false, recording: false, ready: true, tell: tell.clone() };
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
    recording: Option<Instant>,
    /// Почему экран не снимается.
    why: String,
    /// Когда проверять обновление и какая версия уже поставлена.
    checking: Instant,
    update: Option<String>,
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
            recording: None,
            why: String::new(),
            checking: Instant::now() + Duration::from_secs(30),
            update: None,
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
            app.note("Откат запущен", &format!("{} — сохранить повтор, {} — панель.", c.hotkey, c.panel), false);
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
            Event::Save => self.save(false),
            Event::Short => self.save(true),
            Event::Panel => panel::toggle(self.tell.clone()),
            Event::Shrink(path) => match path.or_else(|| clips::last(&self.config)) {
                _ if !clips::able() => self.note("Ролик не сжался", "Нужна программа ffmpeg.", true),
                Some(path) => {
                    self.note("Сжимаю для чата", "Это займёт время, играть можно дальше.", false);
                    clips::shrink(path, self.config.limit, self.tell.clone());
                }
                None => self.note("Ролик не сжался", "Пока нет ни одного ролика.", true),
            },
            Event::Reveal(path) => drop(thread::spawn(move || desk::reveal(&path))),
            Event::Made(title, path) => self.ready(title, path),
            Event::Failed(title, why) => self.note(title, &why, true),
            Event::Told(title, text) => self.note(title, text, false),
            Event::Try => {
                chime::play(Tune::Done);
                match clips::last(&self.config).filter(|_| self.config.notify) {
                    Some(path) => {
                        toast::show(toast::Kind::Done, tr("Повтор сохранён"), tr("Так это выглядит."), Some(path))
                    }
                    None => self.note("Повтор сохранён", "Так это выглядит.", false),
                }
            }
            Event::Check => update::check(self.tell.clone(), true),
            Event::Updated(version) => {
                self.note(&format!("Обновление {version} готово"), "Включится при следующем запуске.", false);
                self.update = Some(version);
                self.show();
            }
            Event::Restart => self.again_from_start(),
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
                {
                    let mut look = LOOK.lock().unwrap();
                    (look.screens, look.sounds) = (screens, sounds);
                }
                self.show();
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
            Event::Hello => panel::toggle(self.tell.clone()),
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
        if stamp.is_none() || stamp == self.stamp || self.recording.is_some() {
            return;
        }
        self.stamp = stamp;
        let new = Config::load();
        let keys = |c: &Config| (c.hotkey.clone(), c.record.clone(), c.panel.clone());
        if keys(&new) != keys(&self.config) {
            // Сочетания берутся один раз при запуске, поэтому начинаем заново.
            log("Клавиши поменялись".into());
            self.again_from_start();
        }
        self.set(new);
    }

    /// Начинает программу заново на том же месте. Начатая запись при этом сохраняется.
    fn again_from_start(&mut self) {
        log("Перезапускаюсь".into());
        self.halt();
        let _ = fs::remove_file(socket());
        let e = Command::new(desk::me()).exec();
        log(format!("Перезапуск не удался: {e}"));
        exit(1);
    }

    fn set(&mut self, mut new: Config) {
        let asked = new.screen == engine::ASK;
        if asked {
            engine::forget();
            new.screen = "portal".into();
        }
        // Из-за чего съёмку надо включать заново. Остальное меняется на ходу и повтора не стоит.
        let filmed = |c: &Config| {
            let sound = (c.sound.clone(), c.mic.clone(), c.split);
            (c.seconds, c.fps, c.mbps, c.codec.clone(), c.screen.clone(), c.folder.clone(), sound)
        };
        let same = !asked && filmed(&new) == filmed(&self.config);
        self.config = new;
        words::choose(self.config.language);
        chime::VOLUME.store(self.config.chime, Relaxed);
        if let Err(e) = self.config.save() {
            self.note("Настройки не сохранились", &e.to_string(), true);
        }
        self.stamp = stamp();
        if !same && self.recording.is_some() {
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
            Ok(engine) => {
                self.why.clear();
                self.engine = Some(engine);
            }
            Err(e) => self.note("Экран не снимается", &e.to_string(), true),
        }
        self.engine.is_some()
    }

    fn save(&mut self, short: bool) {
        if self.config.seconds == 0 {
            let text = "Повторы выключены: выберите длину повтора в меню значка.";
            return self.note("Повтор не сохранился", text, true);
        }
        if let Some(engine) = &mut self.engine
            && (engine.waiting.is_some() || if short { engine.short() } else { engine.save() })
        {
            return; // о готовом файле расскажет `saved`
        }
        self.tries = 0;
        self.replay();
        self.show();
        self.note("Повтор не сохранился", "Экран не снимался. Пробую включить съёмку снова.", true);
    }

    fn record(&mut self) {
        if self.recording.is_some() {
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
        self.recording = started.then(Instant::now);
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
                self.recording = None;
                self.show();
            }
            _ => self.restart(),
        }
    }

    /// Останавливает съёмку, но сначала дожидается начатой записи.
    fn halt(&mut self) {
        let Some(mut engine) = self.engine.take() else { return };
        // Без повторов файл дописывает сама остановка, а запись рядом с повтором надо закончить и подождать.
        if self.recording.take().is_some() && !engine.solo {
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
        if desk::LAST.lock().unwrap().as_ref() == Some(&path) {
            return; // об этом файле уже рассказали
        }
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let title =
            if name.contains("Replay") { "Повтор сохранён" } else { "Запись сохранена" };
        self.ready(title, path.clone());
    }

    /// Говорит о готовом ролике.
    fn ready(&self, title: &str, path: PathBuf) {
        chime::play(Tune::Done);
        *desk::LAST.lock().unwrap() = Some(path.clone());
        let name = path.file_stem().unwrap_or_default().to_string_lossy().replace('_', " ");
        let text = format!("{name}\n{}", clips::weight(fs::metadata(&path).map_or(0, |m| m.len())));
        log(format!("{title}. {}", path.display()));
        if self.config.notify {
            toast::show(toast::Kind::Done, tr(title), text, Some(path));
        }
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
        if self.recording.take().is_some() {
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
            self.why = why.clone();
            self.note("Экран не снимается", &why, true);
        }
        self.show();
    }

    fn tick(&mut self) {
        if self.config.update && self.update.is_none() && self.checking <= Instant::now() {
            self.checking = Instant::now() + update::EVERY;
            update::check(self.tell.clone(), false);
        }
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
        log(format!("{title}. {text}"));
        if bad {
            let _ = report::problem(title, text);
        }
        if self.config.notify || bad {
            let kind = match bad {
                true => toast::Kind::Bad,
                false if self.recording.is_some() => toast::Kind::Record,
                false => toast::Kind::Info,
            };
            toast::show(kind, tr(title), tr(text), None);
        }
    }

    fn show(&self) {
        let (live, recording, ready) = (self.engine.is_some(), self.recording.is_some(), self.kind.is_some());
        let config = self.config.clone();
        {
            let mut look = LOOK.lock().unwrap();
            (look.config, look.live, look.ready, look.recording) = (config.clone(), live, ready, self.recording);
            look.since = self.engine.as_ref().map(|e| e.since);
            (look.why, look.update) = (self.why.clone(), self.update.clone());
        }
        if let Some(tray) = &self.tray {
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
    local(unsafe { libc::time(std::ptr::null_mut()) })
}

pub fn local(seconds: i64) -> String {
    unsafe {
        let mut t = std::mem::zeroed();
        libc::localtime_r(&seconds, &mut t);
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
                "panel" => Event::Panel,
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

fn report() -> PathBuf {
    let path = home().join("otkat-report.txt");
    let _ = fs::write(&path, summary());
    path
}

/// Всё, что нужно, чтобы разобраться с чужим компьютером издалека.
pub fn summary() -> String {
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
    nameless(&text)
}

/// Домашняя папка выдаёт имя пользователя, а оно никому не нужно.
pub fn nameless(text: &str) -> String {
    text.replace(&*home().to_string_lossy(), "~")
}
