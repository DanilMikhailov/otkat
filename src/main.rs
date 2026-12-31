//! Откат — запись экрана и мгновенные повторы: держит в памяти последние минуты игры
//! и по горячей клавише сохраняет их в MP4. Живёт значком у часов.
#![cfg_attr(not(test), windows_subsystem = "windows")]
#![allow(unsafe_op_in_unsafe_fn)] // почти весь код — вызовы Windows API

mod amd;
mod audio;
mod autostart;
mod blend;
mod canvas;
mod chime;
mod clip;
mod clips;
mod codec;
mod config;
mod cut;
mod driver;
mod files;
mod frames;
mod game;
mod heat;
mod icon;
mod install;
mod intel;
mod lhm;
mod monitor;
mod mp4;
mod others;
mod panel;
mod pinned;
mod ring;
mod sensors;
mod settings;
mod share;
mod toast;
mod update;
mod user;
mod video;
mod view;
mod words;

use config::Config;
use panel::Panel;
use ring::SEC;
use settings::{Action, Kind, Page, Row};
use std::{
    fs,
    mem::size_of,
    os::windows::process::CommandExt,
    path::PathBuf,
    process::Command,
    sync::{
        Arc, LazyLock, Mutex,
        atomic::{AtomicBool, AtomicI64, Ordering::Relaxed},
    },
    thread,
    time::SystemTime,
};
use video::{Display, Track};
use windows::{
    Wdk::System::SystemServices::RtlGetVersion,
    Win32::{
        Foundation::*,
        Media::MediaFoundation::{MF_VERSION, MFSTARTUP_FULL, MFStartup},
        System::{
            Com::*,
            SystemInformation::{GetLocalTime, OSVERSIONINFOW},
            Threading::*,
        },
        UI::{HiDpi::*, Input::KeyboardAndMouse::*, Shell::*, WindowsAndMessaging::*},
    },
    core::{Error, HSTRING, PCWSTR, Result, w},
};
use words::tr;

/// Действующие настройки. Запись и звук сверяются с ними сами, поэтому перезапуск не нужен.
static CONFIG: LazyLock<Mutex<Config>> = LazyLock::new(|| Mutex::new(load()));
/// Экраны, которые снимаются. Кого отсюда убрали, тот сам заканчивает съёмку.
static TRACKS: Mutex<Vec<Arc<Track>>> = Mutex::new(Vec::new());
/// Звук компьютера и звук микрофонов.
static AUDIO: Mutex<[ring::Audio; 4]> = Mutex::new([const { ring::Audio::new() }; 4]);
/// Когда началась обычная запись. Ноль — не идёт.
static RECORDING: AtomicI64 = AtomicI64::new(0);
/// Прямо сейчас сохраняется повтор.
static SAVING: AtomicBool = AtomicBool::new(false);
/// Открыто окно выбора папки: панель под ним закрывать не надо.
static PICKING: AtomicBool = AtomicBool::new(false);
/// Сообщение, которое пора показать у часов.
static NOTE: Mutex<Option<(String, String)>> = Mutex::new(None);

const WM_TRAY: u32 = WM_APP;
const SECONDS: [u32; 6] = [30, 60, 120, 300, 600, 1200];
const MBPS: [u32; 5] = [10, 20, 35, 50, 80];
const FPS: [u32; 3] = [30, 60, 120];

fn main() {
    let words: Vec<_> = std::env::args().collect();
    if let [_, word, user] = &words[..]
        && word == frames::ALLOW
    {
        std::process::exit(unsafe { frames::allow(user) }.0 as i32); // нас попросила обычная копия, см. frames::ask
    }
    // Датчик процессора: ставит и убирает его копия с правами администратора, а работает он службой.
    let job: Option<unsafe fn() -> Result<()>> = match &words[..] {
        [_, word] if word == driver::INSTALL => Some(driver::install),
        [_, word] if word == driver::REMOVE => Some(driver::remove),
        [_, word] if word == driver::SERVICE => Some(driver::serve),
        _ => None,
    };
    if let Some(job) = job {
        let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        std::process::exit(unsafe { job() }.map_or_else(|e| e.code().0, |_| 0));
    }
    if let [_, word, choice, user] = &words[..]
        && word == install::RIGHTS
    {
        let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        let done = unsafe { install::rights(choice.parse().unwrap_or(0), user) };
        std::process::exit(done.map_or_else(|e| e.code().0, |_| 0));
    }
    if words.iter().any(|word| word == install::REMOVE) {
        let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        words::choose(load().language);
        let text = match install::remove() {
            Ok(text) => text.into(),
            Err(e) => e.to_string(),
        };
        unsafe { MessageBoxW(None, &HSTRING::from(tr(&text)), &HSTRING::from(tr("Откат")), MB_ICONINFORMATION) };
        install::erase();
        return;
    }
    if let Err(e) = unsafe { run() } {
        unsafe {
            MessageBoxW(None, &HSTRING::from(tr(&e.to_string())), &HSTRING::from(tr("Откат")), MB_ICONERROR)
        };
    }
}

unsafe fn run() -> Result<()> {
    words::choose(CONFIG.lock().unwrap().language);
    // Две копии мешали бы друг другу. Немного ждём: при перезапуске прежняя ещё закрывается.
    let single = CreateMutexW(None, false, w!("otkat"))?;
    if WaitForSingleObject(single, 3000) == WAIT_TIMEOUT {
        return Err(Error::new(E_FAIL, "Программа уже запущена, её значок — у часов."));
    }
    let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2); // координаты курсора в пикселях
    CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
    MFStartup(MF_VERSION, MFSTARTUP_FULL)?;

    log(format!("Откат {}, сборка Windows {}", env!("CARGO_PKG_VERSION"), windows_build()));
    let updated = update::clean();
    let mut cfg = CONFIG.lock().unwrap().clone();
    let old = fs::read_to_string(ini());
    if !old.as_ref().is_ok_and(|text| text.contains("\ntemps_log")) {
        if old.is_ok_and(|text| !text.contains("\nlanguage")) {
            cfg.language = 1; // прежние версии были только русскими: у их хозяев язык не меняем
            CONFIG.lock().unwrap().language = 1;
        }
        // Кто смотрел на температуру видеокарты, тому пригодится и процессор.
        if cfg.metrics.iter().any(|m| m == "gpu_temp") && !cfg.metrics.iter().any(|m| m == "cpu_temp") {
            cfg.metrics.push("cpu_temp".into());
            CONFIG.lock().unwrap().metrics.clone_from(&cfg.metrics);
        }
        let _ = fs::write(ini(), cfg.to_string()); // файла нет или он от прежней версии, без новых строк
    }
    dress(&cfg);
    install::refresh();
    let problem = register(&cfg);
    let words: Vec<_> = std::env::args().collect();
    let quiet = words.iter().any(|word| word == autostart::QUIET || word == install::SETUP);
    if let [_, word, choice, from] = &words[..]
        && word == install::SETUP
    {
        install::finish(choice.parse().unwrap_or(0), from.into());
    }
    if problem.is_some() || !quiet {
        let hint = problem.unwrap_or_else(|| {
            format!("{} — сохранить последние {}, {} — начать запись.", cfg.hotkey, human(cfg.seconds), cfg.record)
        });
        let open = match cfg.panel_key.as_str() {
            "" => "Щёлкните по этому значку, чтобы открыть панель.".into(),
            key => format!("Панель открывают {key} и щелчок по этому значку."),
        };
        note("Откат запущен", format!("{hint}\n{open}"));
    }
    if updated {
        note("«Откат» обновился", format!("Теперь версия {}.", env!("CARGO_PKG_VERSION")));
    }
    resize(&cfg);
    arrange();
    thread::spawn(|| {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let Err(e) = audio::record();
        fail("Звука в записи не будет", e.to_string());
    });

    // Невидимое окно нужно только как адрес для значка.
    let window = CreateWindowExW(
        Default::default(),
        w!("STATIC"),
        w!("Откат"),
        WS_OVERLAPPED,
        0,
        0,
        0,
        0,
        None,
        None,
        None,
        None,
    )?;
    SetWindowLongPtrW(window, GWLP_WNDPROC, window_proc as *const () as isize);
    SetTimer(Some(window), 1, 1000, None);
    let mut app = App {
        ini_time: modified(),
        window,
        icons: [dot(0xE53935, false)?, dot(0x9E9E9E, false)?, dot(0xE53935, true)?],
        patience: 5,
        panel: None,
        closed: 0,
        lost: false,
    };
    app.refresh();
    if cfg.ask_install && !quiet && !install::at_home() {
        app.open(Page::Setup, true);
    } else if cfg.pinned {
        app.open(Page::Main, false);
    }

    let mut msg = MSG::default();
    loop {
        // Пока панель открыта, рисуем кадр за кадром; иначе спим до следующего сообщения.
        let got = match app.panel {
            Some(_) => PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool(),
            None => GetMessageW(&mut msg, None, 0, 0).as_bool(),
        };
        if got {
            app.handle(&msg);
        } else if let Some(panel) = &mut app.panel {
            match panel.frame() {
                Ok(true) => {}
                Ok(false) => app.close(),
                Err(e) => {
                    log(format!("Панель: {e}"));
                    app.close();
                    app.lost = CONFIG.lock().unwrap().pinned;
                }
            }
        }
    }
}

/// Щелчки по значку и смену экранов Windows шлёт мимо очереди, прямо сюда. Перекладываем их в очередь,
/// чтобы все события разбирал один цикл в `run`.
unsafe extern "system" fn window_proc(window: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        WM_TRAY | WM_DISPLAYCHANGE => drop(PostMessageW(None, msg, w, l)),
        WM_ENDSESSION if w.0 != 0 => files::finish(), // компьютер выключают, после возврата нас закроют
        _ => {}
    }
    DefWindowProcW(window, msg, w, l)
}

struct App {
    ini_time: Option<SystemTime>,
    window: HWND,
    /// Повтор наготове, съёмка не идёт, идёт обычная запись.
    icons: [HICON; 3],
    /// Сколько секунд ждать удачного старта записи, прежде чем пожаловаться.
    patience: u32,
    panel: Option<Panel>,
    /// Когда панель закрылась в последний раз.
    closed: i64,
    /// Закреплённая панель пропала из-за видеокарты: сменился режим экрана или драйвер. Её надо вернуть.
    lost: bool,
}

impl App {
    unsafe fn handle(&mut self, msg: &MSG) {
        if let Some(panel) = &mut self.panel
            && msg.hwnd == panel.window
        {
            if let Some(action) = panel.message(msg) {
                return self.act(action);
            }
            if matches!(msg.message, WM_SYSKEYDOWN | WM_SYSKEYUP) {
                return; // иначе Alt уводит клавиатуру в системное меню окна, а его у панели нет
            }
        }
        match (msg.message, msg.lParam.0 as u32) {
            (WM_HOTKEY, _) => match msg.wParam.0 {
                2 => files::record(),
                3 => self.act(Action::Short),
                4 => self.toggle(),
                5 => {
                    let cfg = CONFIG.lock().unwrap().clone(); // отдельной строкой: при смене настроек замок понадобится снова
                    self.act(settings::overlay_switch(&cfg));
                }
                6 => self.act(Action::Measure),
                7 => self.act(Action::Mark),
                8 => self.act(Action::Heat),
                _ => self.act(Action::Save),
            },
            (WM_TIMER, _) => self.refresh(),
            (WM_CLOSE, _) if msg.hwnd == self.window => self.quit(None), // программу удаляют
            (WM_DISPLAYCHANGE, _) => {
                arrange();
                if CONFIG.lock().unwrap().pinned {
                    self.reopen(false); // размеры экрана уже другие
                }
            }
            (WM_TRAY, WM_LBUTTONUP) => self.toggle(),
            (WM_TRAY, WM_RBUTTONUP) => drop(self.menu()), // запись важнее меню
            (WM_TRAY, NIN_BALLOONUSERCLICK) => self.show_last(),
            _ => {
                DispatchMessageW(msg);
            }
        }
    }

    fn act(&mut self, action: Action) {
        match action {
            Action::Save => files::save(i64::MAX),
            Action::Short => {
                let seconds = CONFIG.lock().unwrap().short; // отдельной строкой: внутри save настройки понадобятся снова
                files::save(seconds as i64 * SEC);
            }
            Action::Record => files::record(),
            Action::Shrink => {
                let clips = files::LAST.lock().unwrap().clone();
                share::shrink(clips, true);
            }
            Action::Folder => self.open_folder(),
            Action::PickFolder => {
                pick_folder(self.panel.as_ref().map_or(self.window, |p| p.window), |c, path| c.folder = path)
            }
            Action::UpdateFolder => {
                pick_folder(self.panel.as_ref().map_or(self.window, |p| p.window), |c, path| c.update = path)
            }
            Action::UpdateLink => match unsafe { share::from_clipboard(self.window) } {
                Some(text) if update::fits(&text) => store(|c| c.update = text.trim().into()),
                _ => fail("В буфере нет подходящей ссылки", "Скопируйте https-ссылку на otkat.exe.".into()),
            },
            Action::Update => update::check(true),
            Action::Mark => files::mark(),
            Action::Clip(what) => {
                if clips::act(what)
                    && let Some(panel) = &mut self.panel
                {
                    panel.open_page(Page::Clips);
                }
            }
            Action::Compare(list, i) => monitor::compare(list, i),
            Action::Restart => self.quit(restart()),
            Action::Choose(bit) => drop(install::CHOICE.fetch_xor(bit, Relaxed)),
            Action::Install => match install::begin() {
                Ok(next) => self.quit(Some(next)),
                Err(e) => fail("Установить не получилось", e.to_string()),
            },
            Action::Later => {
                store(|c| c.ask_install = false);
                self.close();
            }
            Action::Try => {
                beep(true);
                let last = files::LAST.lock().unwrap().last().map(|saved| saved.path.clone());
                let last = last.or_else(clips::newest);
                tell(toast::Kind::Done, "Повтор сохранён", "Так выглядит уведомление.".into(), last);
            }
            // Из меню значка спрашиваем так же, как из панели.
            Action::Exit if CONFIG.lock().unwrap().ask_exit => unsafe { self.open(Page::Quit, true) },
            Action::Leave => self.quit(None),
            Action::Autostart(on) => {
                if let Err(e) = autostart::set(on) {
                    fail("Автозапуск не изменился", e.to_string());
                }
            }
            Action::Measure => monitor::measure(),
            Action::Heat => heat::measure(),
            Action::Sensor(on) => driver::set(on),
            Action::Trust => {
                if let Err(e) = driver::unmark() {
                    fail("Предупреждение не убралось", e.to_string());
                }
            }
            Action::Allow => frames::ask(),
            Action::Limit(fps) => {
                if !sensors::set_limit(fps) {
                    fail("Ограничение не изменилось", "Драйвер видеокарты его не принял.".into());
                }
            }
            Action::Open(page) => match &mut self.panel {
                Some(panel) => panel.open_page(page),
                None => unsafe { self.open(page, true) },
            },
            Action::Section(i) => {
                settings::OPEN.store(i, Relaxed);
                unsafe { self.open(Page::More, true) }
            }
            Action::Apply(cfg) => self.change(*cfg),
            Action::Close => self.close(),
            Action::Exit => self.quit(None),
        }
    }

    unsafe fn toggle(&mut self) {
        // Щелчок по значку сначала уводит фокус с панели, и она закрывается сама. Второй раз не открываем.
        if self.panel.is_some() || video::now() - self.closed < SEC / 3 {
            return self.close();
        }
        self.open(Page::Main, true);
    }

    /// `front` — сделать панель активной. Иначе она просто появится, не мешая тому, что впереди.
    unsafe fn open(&mut self, page: Page, front: bool) {
        self.panel = None; // прежняя, закрываясь, погасила бы экран под новой
        match Panel::open(page, front) {
            Ok(panel) => self.panel = Some(panel),
            Err(e) => fail("Панель не открылась", format!("Настройки есть в меню по правой кнопке. {e}")),
        }
    }

    unsafe fn reopen(&mut self, front: bool) {
        if let Some(page) = self.panel.as_ref().map(|p| p.page) {
            self.open(page, front);
        }
    }

    fn close(&mut self) {
        self.panel = None;
        self.closed = video::now();
    }

    /// Раз в секунду: игра, значок, подсказка, сообщения, правки в otkat.ini.
    fn refresh(&mut self) {
        game::look();
        // Счёт кадров готовим заранее, до игры: пока работает её античит, начать его нельзя.
        if !frames::ready()
            && !game::on()
            && frames::allowed()
            && let Err(e) = frames::open()
        {
            log(format!("Счёт кадров не начался: {e}"));
        }
        monitor::wake();
        update::tick();
        let busy = game::on()
            || RECORDING.load(Relaxed) != 0
            || SAVING.load(Relaxed)
            || PICKING.load(Relaxed)
            || share::SHRINKING.load(Relaxed)
            || monitor::measuring()
            || self.panel.is_some() && !CONFIG.lock().unwrap().pinned;
        if !busy && update::due() {
            log("Перезапуск в новую версию".into());
            self.quit(restart());
        }
        if std::mem::take(&mut self.lost) {
            unsafe { self.open(Page::Main, false) };
        }
        if idle() && game::stale() {
            TRACKS.lock().unwrap().iter().for_each(|t| t.video.lock().unwrap().clear());
            AUDIO.lock().unwrap().iter_mut().for_each(|line| line.clear());
        }
        let ready = std::mem::take(&mut *share::READY.lock().unwrap());
        if !ready.is_empty()
            && let Err(e) = unsafe { share::to_clipboard(self.window, &ready) }
        {
            log(format!("Буфер обмена: {e}"));
            *share::READY.lock().unwrap() = ready; // он занят другой программой, попробуем через секунду
        }
        if modified() != self.ini_time {
            self.ini_time = modified();
            self.apply(load());
        }
        let status = status();
        let game = game::name(i64::MAX).map_or(String::new(), |name| format!("\n{name}"));
        let (icon, tip) = match &status {
            _ if idle() => (self.icons[1], "Откат: жду игру\nСъёмка включится сама".into()),
            Err(why) if why.is_empty() => (self.icons[1], "Откат: запускаюсь…".into()),
            Err(why) => (self.icons[1], format!("Откат: экран не снимается\n{why}")),
            Ok(what) if RECORDING.load(Relaxed) != 0 => (self.icons[2], format!("Откат: идёт запись{game}\n{what}")),
            Ok(what) => (self.icons[0], format!("Откат: повтор наготове{game}\n{what}")),
        };
        match status {
            Ok(_) => self.patience = 0,
            Err(_) if idle() => {} // съёмка стоит нарочно, а перебор экранов не дал бы заснуть видеокарте
            Err(why) => {
                arrange(); // вдруг экран подключили заново или сменили основной
                if self.patience > 1 {
                    self.patience -= 1;
                } else if self.patience == 1 && !why.is_empty() {
                    self.patience = 0;
                    fail("Экран не снимается", why);
                }
            }
        }
        let mut data = self.icon_data();
        data.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
        data.uCallbackMessage = WM_TRAY;
        data.hIcon = icon;
        put(&mut data.szTip, &tr(&tip));
        if let Some((title, text)) = NOTE.lock().unwrap().take() {
            data.uFlags |= NIF_INFO;
            data.dwInfoFlags = NIIF_NOSOUND;
            put(&mut data.szInfoTitle, &tr(&title));
            put(&mut data.szInfo, &tr(&text));
        }
        // Если Проводник перезапускался, значка уже нет и изменить его нельзя — добавляем заново.
        if unsafe { !Shell_NotifyIconW(NIM_MODIFY, &data).as_bool() } {
            let _ = unsafe { Shell_NotifyIconW(NIM_ADD, &data) };
        }
    }

    /// Меню значка. Настройки в нём те же, что в панели, но прочтёт их и экранный диктор.
    unsafe fn menu(&mut self) -> Result<()> {
        let menu = CreatePopupMenu()?;
        let c = &CONFIG.lock().unwrap().clone();
        let record = match RECORDING.load(Relaxed) {
            0 => "Начать запись".into(),
            began => format!("Остановить запись {}", clock((video::now() - began) / SEC)),
        };
        let mut actions = vec![];
        for (text, action) in [
            (format!("Сохранить последние {}\t{}", human(c.seconds), c.hotkey), Action::Save),
            (format!("Сохранить последние {}\t{}", human(c.short), c.short_key), Action::Short),
            (format!("{record}\t{}", c.record), Action::Record),
            (format!("Сжать последний ролик до {} МБ", c.limit), Action::Shrink),
            ("Открыть папку".into(), Action::Folder),
        ] {
            item(menu, false, &text, action, &mut actions)?;
        }
        AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null())?;
        let text = format!("Мониторинг\t{}", c.monitor_key);
        item(menu, c.monitor, &text, settings::overlay_switch(c), &mut actions)?;
        let text = format!("{}\t{}", monitor::measure_label(), c.measure_key);
        item(menu, false, &text, Action::Measure, &mut actions)?;
        AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null())?;
        fill(menu, Page::Main, c, &mut actions)?;
        AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null())?;
        item(menu, false, "Выход", Action::Exit, &mut actions)?;

        let mut at = POINT::default();
        GetCursorPos(&mut at)?;
        let _ = SetForegroundWindow(self.window); // иначе меню не закроется щелчком мимо
        let flags = TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON;
        let id = TrackPopupMenu(menu, flags, at.x, at.y, None, self.window, None).0 as usize;
        DestroyMenu(menu)?;
        if id > 0 {
            self.act(actions.swap_remove(id - 1));
        }
        Ok(())
    }

    fn change(&mut self, cfg: Config) {
        if let Err(e) = fs::write(ini(), cfg.to_string()) {
            fail("Настройки не сохранились", e.to_string());
        }
        self.ini_time = modified();
        self.apply(cfg);
    }

    fn apply(&mut self, cfg: Config) {
        let old = std::mem::replace(&mut *CONFIG.lock().unwrap(), cfg.clone());
        dress(&cfg);
        resize(&cfg);
        arrange();
        monitor::wake();
        if old.update != cfg.update {
            update::moved();
        }
        if old.language != cfg.language
            || old.panel_scale != cfg.panel_scale
            || old.panel_place.is_some() && cfg.panel_place.is_none()
        {
            unsafe { self.reopen(true) };
        }
        if keys(&old) != keys(&cfg)
            && let Some(problem) = register(&cfg)
        {
            fail("Клавиша не работает", problem);
        }
    }

    fn open_folder(&self) {
        let folder = folder();
        let _ = fs::create_dir_all(&folder);
        let _ = Command::new("explorer").arg(folder).spawn();
    }

    /// Показывает в Проводнике только что сохранённый файл: он может лежать в папке игры.
    fn show_last(&self) {
        let last = files::LAST.lock().unwrap().first().map(|saved| saved.path.clone());
        match last.filter(|path| path.exists()) {
            Some(path) => drop(Command::new("explorer").raw_arg(format!("/select,\"{}\"", path.display())).spawn()),
            None => self.open_folder(),
        }
    }

    /// `next` — что запустить, когда всё закончено.
    fn quit(&mut self, next: Option<Command>) -> ! {
        self.panel = None;
        files::finish();
        monitor::finish();
        frames::stop();
        let _ = unsafe { Shell_NotifyIconW(NIM_DELETE, &self.icon_data()) };
        if let Some(mut next) = next {
            let _ = next.spawn(); // программа подождёт, пока мы закроемся
        }
        std::process::exit(0)
    }

    fn icon_data(&self) -> NOTIFYICONDATAW {
        NOTIFYICONDATAW { cbSize: size_of::<NOTIFYICONDATAW>() as u32, hWnd: self.window, uID: 1, ..Default::default() }
    }
}

/// Эта же программа заново, уже новая.
fn restart() -> Option<Command> {
    let mut next = Command::new(std::env::current_exe().ok()?);
    next.arg(autostart::QUIET);
    Some(next)
}

/// Строка меню. Её номер — место действия в списке, считая с единицы: ноль значит, что ничего не выбрано.
unsafe fn item(menu: HMENU, on: bool, text: &str, action: Action, actions: &mut Vec<Action>) -> Result<()> {
    actions.push(action);
    let text = HSTRING::from(tr(text).replace('&', "&&")); // иначе Windows подчеркнёт следующую букву
    AppendMenuW(menu, if on { MF_CHECKED } else { MF_STRING }, actions.len(), &text)
}

/// Страница настроек в виде меню.
unsafe fn fill(menu: HMENU, page: Page, c: &Config, actions: &mut Vec<Action>) -> Result<()> {
    // В меню разделы — это подменю, раскрывать их не нужно.
    let rows = if page == Page::More { settings::sections(c) } else { settings::rows(page, c) };
    fill_rows(menu, rows, c, actions)
}

unsafe fn fill_rows(menu: HMENU, rows: Vec<Row>, c: &Config, actions: &mut Vec<Action>) -> Result<()> {
    let list = |menu, title: &str, rows: &mut dyn FnMut(HMENU) -> Result<()>| {
        let sub = CreatePopupMenu()?;
        rows(sub)?;
        AppendMenuW(menu, MF_POPUP, sub.0 as usize, &HSTRING::from(tr(title)))
    };
    for row in rows {
        match row.kind {
            Kind::Clip(..) | Kind::Picture(..) | Kind::Range | Kind::Step(..) | Kind::Input(_) | Kind::Chart(..) => {}
            Kind::Note | Kind::Level(_) | Kind::Slide(..) | Kind::Heat(..) => {}
            Kind::Section(i, _) => {
                list(menu, &row.text, &mut |sub| fill_rows(sub, settings::section(i, c), c, actions))?
            }
            Kind::Value(value) | Kind::Mark(_, value) => {
                AppendMenuW(menu, MF_GRAYED, 0, &HSTRING::from(tr(&format!("{}\t{value}", row.text))))?
            }
            Kind::Head => AppendMenuW(menu, MF_GRAYED, 0, &HSTRING::from(tr(&row.text)))?,
            Kind::Switch(on, action) => item(menu, on, &row.text, action, actions)?,
            Kind::Do(action) => item(menu, false, &row.text, action, actions)?,
            Kind::Pick(values, now) => {
                let mut values = values.into_iter().enumerate();
                list(menu, &row.text, &mut |sub| {
                    values.try_for_each(|(i, (text, action))| item(sub, i == now, &text, action, actions))
                })?;
            }
            Kind::Open(page, _) => list(menu, &row.text, &mut |sub| fill(sub, page, c, actions))?,
            Kind::Key(key) => {
                let text = format!("{}…\t{}", tr(&row.text), key(&mut c.clone()));
                item(menu, false, &text, Action::Section(settings::KEYS), actions)?;
            }
        }
    }
    Ok(())
}

/// Меняет настройки из любого потока. Главный узнает об этом, как и о любой правке otkat.ini.
fn store(edit: impl FnOnce(&mut Config)) {
    let text = {
        let mut cfg = CONFIG.lock().unwrap();
        edit(&mut cfg);
        cfg.to_string()
    };
    if let Err(e) = fs::write(ini(), text) {
        fail("Настройки не сохранились", e.to_string());
    }
}

/// Спрашивает папку обычным окном Windows. Ему нужен свой поток: главный работает в другом режиме COM.
fn pick_folder(owner: HWND, put: fn(&mut Config, String)) {
    if PICKING.swap(true, Relaxed) {
        return;
    }
    let owner = owner.0 as isize;
    thread::spawn(move || {
        let ask = || unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
            let window: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
            window.SetOptions(window.GetOptions()? | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM)?;
            window.Show(Some(HWND(owner as _)))?;
            let path = window.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
            let text = String::from_utf16_lossy(path.as_wide());
            CoTaskMemFree(Some(path.0 as _));
            Result::Ok(text)
        };
        let answer = ask();
        let _ = unsafe { SetForegroundWindow(HWND(owner as _)) };
        match answer {
            Ok(folder) => store(|cfg| put(cfg, folder)),
            Err(e) if e.code() == ERROR_CANCELLED.to_hresult() => {}
            Err(e) => fail("Окно выбора папки не открылось", format!("Папку можно вписать в otkat.ini. {e}")),
        }
        PICKING.store(false, Relaxed);
    });
}

/// Настройки, которые действуют сейчас: у игры могут быть свои.
fn current() -> Config {
    let cfg = CONFIG.lock().unwrap().clone();
    match game::running() {
        Some(exe) => cfg.for_game(&exe),
        None => cfg,
    }
}

/// Съёмка стоит, потому что нужна только в игре, а игры нет.
fn idle() -> bool {
    CONFIG.lock().unwrap().only_games && !game::on() && !files::FOLLOWING.load(Relaxed)
}

fn note(title: &str, text: String) {
    tell(toast::Kind::Info, title, text, None);
}

/// То же о неудаче.
fn fail(title: &str, text: String) {
    tell(toast::Kind::Bad, title, text, None);
}

/// Показывает уведомление тем способом, который выбран, и пишет его в журнал. `file` — ролик, о котором речь.
fn tell(kind: toast::Kind, title: &str, text: String, file: Option<PathBuf>) {
    if kind != toast::Kind::Busy {
        log(format!("{title}. {text}"));
    }
    match toast::MODE.load(Relaxed) {
        1 => toast::show(kind, title, text, file),
        2 if !matches!(kind, toast::Kind::Busy | toast::Kind::Record) => {
            *NOTE.lock().unwrap() = Some((title.into(), text))
        }
        _ => {}
    }
}

/// Раздаёт настройки тем, кому заглядывать в них некогда или нельзя.
fn dress(cfg: &Config) {
    words::choose(cfg.language);
    toast::MODE.store(cfg.notices, Relaxed);
    chime::VOLUME.store(cfg.chime, Relaxed);
}

/// Пишет в otkat.log рядом с программой: по нему видно, что пошло не так на чужом компьютере.
/// Каждую строку — один раз за запуск, и не больше пятисот: повторы ничего не добавляют, а файл не должен расти.
fn log(text: String) {
    static LINES: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());
    let mut lines = LINES.lock().unwrap();
    let text = text.replace('\n', " ");
    if lines.len() < 500 && !lines.iter().any(|(_, old)| *old == text) {
        let t = unsafe { GetLocalTime() };
        lines.push((format!("{:02}:{:02}:{:02}", t.wHour, t.wMinute, t.wSecond), text));
        let all: String = lines.iter().map(|(time, text)| format!("{time}  {text}\r\n")).collect();
        let _ = fs::write(ini().with_extension("log"), all);
    }
}

fn windows_build() -> u32 {
    let mut v = OSVERSIONINFOW { dwOSVersionInfoSize: size_of::<OSVERSIONINFOW>() as u32, ..Default::default() };
    let _ = unsafe { RtlGetVersion(&mut v) };
    v.dwBuildNumber
}

fn human(seconds: u32) -> String {
    if seconds.is_multiple_of(60) { format!("{} мин", seconds / 60) } else { format!("{seconds} с") }
}

fn ini() -> PathBuf {
    std::env::current_exe().unwrap_or_default().with_extension("ini")
}

fn load() -> Config {
    fs::read(ini()).map(|text| Config::parse(&String::from_utf8_lossy(&text))).unwrap_or_default()
}

fn modified() -> Option<SystemTime> {
    fs::metadata(ini()).and_then(|m| m.modified()).ok()
}

fn memory(megabytes: u32) -> String {
    if megabytes < 1000 {
        format!("{megabytes} МБ")
    } else {
        format!("{:.1} ГБ", megabytes as f32 / 1000.0).replace('.', ",")
    }
}

/// 3725 → «1:02:05».
fn clock(seconds: i64) -> String {
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours > 0 { format!("{hours}:{minutes:02}:{seconds:02}") } else { format!("{minutes}:{seconds:02}") }
}

/// Ok — что и чем снимаем, Err — почему не снимаем. Пустая причина — ещё запускаемся.
fn status() -> std::result::Result<String, String> {
    let tracks = TRACKS.lock().unwrap();
    let one = |t: &Arc<Track>| {
        let status = t.status.lock().unwrap().clone();
        let title = |text| match tracks.len() {
            1 => text,
            _ => format!("Экран {}: {text}", t.number.load(Relaxed)),
        };
        status.map(title).map_err(|why| if why.is_empty() { why } else { title(why) })
    };
    if tracks.is_empty() {
        return Err(String::new());
    }
    Ok(tracks.iter().map(one).collect::<std::result::Result<Vec<_>, _>>()?.join("\n"))
}

/// Имена экранов и основного из них.
fn names(displays: &[Display]) -> (Vec<String>, String) {
    let main = displays.iter().find(|d| d.main()).or(displays.first()).map_or(String::new(), |d| d.name.clone());
    (displays.iter().map(|d| d.name.clone()).collect(), main)
}

/// Сверяет снимаемые экраны с выбранными и подключёнными: лишние убирает, недостающие запускает.
fn arrange() {
    let displays = unsafe { video::displays() }.unwrap_or_default();
    if displays.is_empty() {
        return; // экран погас или перезапускается драйвер: буфер ещё пригодится
    }
    let cfg = CONFIG.lock().unwrap().clone();
    let (names, main) = names(&displays);
    let chosen = cfg.chosen(&names, &main);
    let mut tracks = TRACKS.lock().unwrap();
    // Пропавший экран ждём десять секунд: он мог моргнуть при смене режима, а его буфер ещё пригодится.
    let blinked = |t: &Track| {
        let last = t.video.lock().unwrap().newest();
        !names.contains(&t.screen) && last.is_some_and(|last| video::now() - last < 10 * SEC)
    };
    tracks.retain(|t| chosen.contains(&t.screen) || blinked(t));
    for (i, name) in names.iter().enumerate().filter(|(_, name)| chosen.contains(name)) {
        let track = tracks.iter().find(|t| t.screen == *name).cloned().unwrap_or_else(|| {
            let track = Arc::new(Track::new(name, cfg.seconds as i64 * SEC));
            tracks.push(track.clone());
            let own = track.clone();
            thread::spawn(|| video::run(own));
            track
        });
        track.number.store(i + 1, Relaxed);
    }
    tracks.sort_by_key(|t| t.number.load(Relaxed));
}

fn resize(cfg: &Config) {
    for track in TRACKS.lock().unwrap().iter() {
        track.video.lock().unwrap().keep = cfg.seconds as i64 * SEC;
    }
    // Видео бывает длиннее на группу кадров.
    let keep = (cfg.seconds as usize + 10) * ring::RATE as usize;
    AUDIO.lock().unwrap().iter_mut().for_each(|line| line.keep = keep);
}

/// Номер сочетания, строка в otkat.ini и само сочетание.
fn keys(cfg: &Config) -> [(i32, &str, &String); 8] {
    [
        (1, "hotkey", &cfg.hotkey),
        (2, "record", &cfg.record),
        (3, "short_key", &cfg.short_key),
        (4, "panel_key", &cfg.panel_key),
        (5, "monitor_key", &cfg.monitor_key),
        (6, "measure_key", &cfg.measure_key),
        (7, "mark_key", &cfg.mark_key),
        (8, "temps_key", &cfg.temps_key),
    ]
}

/// Назначает горячие клавиши. Some — объяснение, что не вышло.
fn register(cfg: &Config) -> Option<String> {
    silence(cfg);
    let mut problems = vec![];
    for (id, name, text) in keys(cfg).into_iter().filter(|(.., text)| !text.is_empty()) {
        let Some((mods, key)) = config::parse_hotkey(text) else {
            problems.push(format!("Не понимаю клавишу «{text}». Исправьте {name} в otkat.ini."));
            continue;
        };
        if unsafe { RegisterHotKey(None, id, HOT_KEY_MODIFIERS(mods) | MOD_NOREPEAT, key) }.is_err() {
            problems.push(format!("{text} уже занята. Выберите другую: Настройки → Клавиши."));
        }
    }
    (!problems.is_empty()).then(|| problems.join("\n"))
}

/// Отключает горячие клавиши, чтобы их можно было нажать, выбирая новые.
fn silence(cfg: &Config) {
    for (id, ..) in keys(cfg) {
        let _ = unsafe { UnregisterHotKey(None, id) };
    }
}

fn beep(good: bool) {
    chime::play(if good { chime::Tune::Done } else { chime::Tune::Bad });
}

fn folder() -> PathBuf {
    let own = CONFIG.lock().unwrap().folder.clone();
    if !own.is_empty() {
        return PathBuf::from(own);
    }
    let videos = unsafe {
        SHGetKnownFolderPath(&FOLDERID_Videos, KF_FLAG_DEFAULT, None).map(|p| {
            let text = String::from_utf16_lossy(p.as_wide());
            CoTaskMemFree(Some(p.0 as _));
            text
        })
    };
    words::place(&PathBuf::from(videos.unwrap_or_default()), "Откаты")
}

/// Кладёт строку в массив фиксированной длины; лишнее отрезает, нуль в конце сохраняет.
fn put(to: &mut [u16], text: &str) {
    let max = to.len() - 1;
    for (to, c) in to[..max].iter_mut().zip(text.encode_utf16()) {
        *to = c;
    }
}

/// Значок: кружок 32×32 со сглаженным краем. Во время обычной записи внутри белая точка.
unsafe fn dot(rgb: u32, eye: bool) -> Result<HICON> {
    let pixels: Vec<u32> = (0..32 * 32)
        .map(|i| {
            let (x, y) = ((i % 32) as f32 - 15.5, (i / 32) as f32 - 15.5);
            let alpha = (13.5 - x.hypot(y)).clamp(0.0, 1.0) * 255.0;
            (alpha as u32) << 24 | if eye && x.hypot(y) < 5.5 { 0xFFFFFF } else { rgb }
        })
        .collect();
    CreateIcon(None, 32, 32, 1, 32, [0u8; 128].as_ptr(), pixels.as_ptr() as _)
}
