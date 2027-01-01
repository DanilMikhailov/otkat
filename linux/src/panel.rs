//! Панель: тот же вид и те же размеры, что в версии для Windows. Открывается поверх игры своей клавишей.

use crate::{
    Event, LOOK, Look,
    canvas::{BUTTON, Canvas, LABEL, RED, Rect, SMALL, Side, Style, TITLE, VALUE},
    clips::{self, Clip, Edit},
    config::{CODECS, Config},
    desk,
    engine::ASK,
    glass::{Drop, Slab},
    icon::{self, Icon},
    log, report,
    window::{Want, Window},
    words::{LANGS, tr},
};
use std::{
    error::Error,
    path::PathBuf,
    sync::{
        atomic::{AtomicU8, Ordering::Relaxed},
        mpsc::Sender,
    },
    thread,
    time::{Duration, Instant},
};
use x11rb::protocol::Event as X;

const MARGIN: f32 = 36.0;
const WIDTH: f32 = 380.0;
const HEIGHT: f32 = 672.0;
const PAD: f32 = 30.0;
const INNER: f32 = WIDTH - 2.0 * PAD;
const THUMB: (f32, f32) = (21.0, 13.0);
const TUCK: f32 = THUMB.0 - 4.0;
const TRACK: f32 = 38.0;
const LEFT: f32 = PAD + THUMB.0 - 3.0;
const RIGHT: f32 = WIDTH - PAD - THUMB.0 + 3.0;
const SEGMENT: f32 = 56.0;
const SEGMENTS: f32 = WIDTH - PAD - 3.0 * SEGMENT;
const HALF: f32 = (INNER - 10.0) / 2.0;
const TOP: f32 = 64.0;
const BOTTOM: f32 = HEIGHT - 16.0;
const SWITCH: f32 = WIDTH - PAD - 62.0;
const STEPPER: f32 = WIDTH - PAD - 150.0;
const DEEP: [f32; 3] = [0.72, 0.07, 0.06];

const SECONDS: [u32; 6] = [30, 60, 120, 300, 600, 1200];
const MBPS: [u32; 5] = [10, 20, 35, 50, 80];
const FPS: [u32; 3] = [30, 60, 120];
const LIMITS: [u32; 5] = [10, 20, 50, 100, 500];
const SECTIONS: [(Icon, &str); 6] = [
    (Icon::Camera, "Запись"),
    (Icon::Bell, "Уведомления"),
    (Icon::Keyboard, "Клавиши"),
    (Icon::Folder, "Файлы"),
    (Icon::Glass, "Панель"),
    (Icon::Gear, "Программа"),
];

#[derive(Clone, Copy, PartialEq, Debug)]
enum Page {
    Main,
    Sound,
    Mic,
    Screens,
    Clips,
    Clip,
    More,
    Quit,
    /// Можно ли отправлять отчёты об ошибках.
    Ask,
}

/// Что сделает строка или кнопка.
#[derive(Clone)]
enum Do {
    Send(Event),
    Go(Page),
    Open(PathBuf),
    Unfold(usize),
    Edit(fn(&mut Edit, f64), f64),
    Cut,
    Delete,
}

enum Kind {
    Note,
    Section(usize, String),
    Switch(bool, Do),
    Pick(Vec<(String, Do)>, usize),
    Step(String, Do, Do),
    Value(String),
    Do(Do),
    Clip(Clip),
    Picture(PathBuf, f64),
    Range,
}

struct Row {
    text: String,
    kind: Kind,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Part {
    Save,
    Record,
    Short,
    Shrink,
    Seconds,
    Mbps,
    Fps,
    Screen,
    Sound,
    Mic,
    Clips,
    Exit,
    More,
    Close,
    Back,
    Line(usize),
}
use Part::*;

/// Капля на пружине: догоняет своё место и по дороге вытягивается.
#[derive(Clone, Copy, Default)]
struct Bead {
    at: f32,
    speed: f32,
    press: f32,
}

impl Bead {
    fn step(&mut self, target: f32, pressed: bool, dt: f32) {
        for _ in 0..4 {
            let dt = dt / 4.0;
            self.speed += ((target - self.at) * 900.0 - self.speed * 44.0) * dt;
            self.at += self.speed * dt;
        }
        self.press += (pressed as u8 as f32 - self.press) * (1.0 - (-16.0 * dt).exp());
    }

    fn calm(&self, target: f32, pressed: bool) -> bool {
        (self.at - target).abs() < 0.1 && self.speed.abs() < 1.0 && (self.press - pressed as u8 as f32).abs() < 0.01
    }
}

struct Shape {
    part: Part,
    x: f32,
    y: f32,
    half: (f32, f32),
    radius: f32,
    rim: f32,
    lift: f32,
}

/// 0 — закрыта, 1 — открыта, 2 — просят закрыть.
static STATE: AtomicU8 = AtomicU8::new(0);

/// Открывает панель, а открытую закрывает.
pub fn toggle(tell: Sender<Event>) {
    if STATE.compare_exchange(0, 1, Relaxed, Relaxed).is_err() {
        return STATE.store(2, Relaxed);
    }
    thread::spawn(move || {
        // Сбой в панели не должен стоить пользователю повтора.
        let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(&tell)));
        STATE.store(0, Relaxed);
        if let Ok(Err(e)) = done {
            log(format!("Панель: {e}"));
            let _ = tell.send(Event::Failed("Панель не открылась", e.to_string()));
        }
    });
}

fn run(tell: &Sender<Event>) -> Result<(), Box<dyn Error>> {
    let place = |field: (f32, f32), size: (f32, f32)| (field.0 - size.0, (field.1 - size.1) / 2.0);
    let want = Want { size: (WIDTH + 2.0 * MARGIN, HEIGHT + 2.0 * MARGIN), margin: MARGIN, place, live: true };
    let window = Window::open(&want)?;
    let look = LOOK.lock().unwrap().clone();
    let middle = [MARGIN + WIDTH / 2.0, MARGIN + HEIGHT / 2.0, WIDTH / 2.0, HEIGHT / 2.0].map(|v| v * window.unit);
    let day = (window.backdrop.brightness(middle) > 0.5) as u8 as f32;
    let page = if report::ready() && look.config.reports == 0 { Page::Ask } else { Page::Main };
    let mut p = Panel {
        window,
        day,
        look,
        page,
        rows: vec![],
        top: 0,
        section: usize::MAX,
        beads: vec![],
        hover: None,
        held: None,
        grip: None,
        focus: None,
        clips: vec![],
        edit: None,
        sure: false,
        turn: 1.0,
        moving: desk::moving(),
        tell: tell.clone(),
    };
    p.fill();
    p.paint(0.0)?;
    p.window.show(true)?;
    let (opened, mut last, mut drawn) = (Instant::now(), Instant::now(), Instant::now());
    let mut closing: Option<Instant> = None;
    loop {
        let mut fresh = false;
        while let Some((event, veil)) = p.window.event()? {
            fresh = true;
            if !p.message(&event, veil) {
                closing.get_or_insert(Instant::now());
            }
        }
        if STATE.load(Relaxed) == 2 {
            closing.get_or_insert(Instant::now());
        }
        let long = |from: Instant| if p.moving { (from.elapsed().as_secs_f32() / 0.16).min(1.0) } else { 1.0 };
        let shown = closing.map_or(long(opened), |from| 1.0 - long(from));
        if closing.is_some() && shown == 0.0 {
            return Ok(());
        }
        let dt = last.elapsed().as_secs_f32().min(0.05);
        last = Instant::now();
        let still = p.step(dt);
        // Сколько накоплено, готов ли кадр: такое меняется само.
        if fresh || drawn.elapsed() > Duration::from_millis(300) {
            p.refresh();
            fresh = true;
        }
        if fresh || !still || shown < 1.0 {
            p.paint(shown)?;
            drawn = Instant::now();
        }
        let idle = still && shown == 1.0;
        p.window.wait(Duration::from_millis(if idle { 100 } else { 10 }));
    }
}

struct Panel {
    window: Window,
    day: f32,
    look: Look,
    page: Page,
    rows: Vec<Row>,
    /// Первая видимая строка.
    top: usize,
    /// Раскрытый раздел настроек.
    section: usize,
    beads: Vec<(Part, Bead)>,
    hover: Option<Part>,
    held: Option<Part>,
    /// За какой край куска держатся: true — начало.
    grip: Option<bool>,
    focus: Option<Part>,
    clips: Vec<Clip>,
    edit: Option<Edit>,
    /// «Удалить» уже нажали один раз.
    sure: bool,
    /// Насколько проступило содержимое страницы.
    turn: f32,
    moving: bool,
    tell: Sender<Event>,
}

fn row(text: impl Into<String>, kind: Kind) -> Row {
    Row { text: text.into(), kind }
}

fn human(seconds: u32) -> String {
    if seconds.is_multiple_of(60) { format!("{} мин", seconds / 60) } else { format!("{seconds} с") }
}

fn clock(seconds: u64) -> String {
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

fn moment(seconds: f64) -> String {
    format!("{}:{:04.1}", seconds as u64 / 60, seconds % 60.0)
}

/// Место значения на шкале с делениями, 0…1.
fn position(marks: &[u32], value: u32) -> f32 {
    let i = marks.partition_point(|&m| m <= value);
    let whole = match i {
        0 => 0.0,
        i if i == marks.len() => (i - 1) as f32,
        i => (i - 1) as f32 + (value - marks[i - 1]) as f32 / (marks[i] - marks[i - 1]) as f32,
    };
    whole / (marks.len() - 1) as f32
}

fn shift(marks: &[u32], value: u32, by: i32) -> u32 {
    let last = marks.len() as i32 - 1;
    marks[((position(marks, value) * last as f32).round() as i32 + by).clamp(0, last) as usize]
}

impl Panel {
    fn set(&self, edit: impl FnOnce(&mut Config)) -> Do {
        let mut config = self.look.config.clone();
        edit(&mut config);
        Do::Send(Event::Set(config.into()))
    }

    fn apply(&mut self) {
        let _ = self.tell.send(Event::Set(self.look.config.clone().into()));
    }

    fn switch(&self, text: &str, on: bool, edit: impl FnOnce(&mut Config)) -> Row {
        row(text, Kind::Switch(on, self.set(edit)))
    }

    fn pick(&self, text: &str, values: &[u32], now: u32, name: fn(u32) -> String, set: fn(&mut Config, u32)) -> Row {
        let mut values = values.to_vec();
        if !values.contains(&now) {
            values.push(now); // своё значение из otkat.ini
        }
        let at = values.iter().position(|v| *v == now).unwrap_or(0);
        row(text, Kind::Pick(values.into_iter().map(|v| (name(v), self.set(|c| set(c, v)))).collect(), at))
    }

    // --- страницы ------------------------------------------------------------------------------

    fn refresh(&mut self) {
        // Пока тянут ползунок, свежие настройки не должны выдернуть его из-под пальца.
        if self.held.is_none() {
            self.look = LOOK.lock().unwrap().clone();
        }
        self.fill();
    }

    fn fill(&mut self) {
        self.rows = match self.page {
            Page::Main => vec![],
            Page::Sound | Page::Mic => self.devices(),
            Page::Screens => self.screens(),
            Page::Clips => self.library(),
            Page::Clip => self.clip(),
            Page::More => self.sections(),
            Page::Quit => vec![
                row(format!("Последние {} пропадут, если их", human(self.look.config.seconds)), Kind::Note),
                row("не сохранить, а клавиши перестанут работать.", Kind::Note),
                row("Выйти из «Отката»", Kind::Do(Do::Send(Event::Quit))),
                row("Остаться", Kind::Do(Do::Go(Page::Main))),
            ],
            Page::Ask => vec![
                row("Если что-то сломается, «Откат» может сам", Kind::Note),
                row("отправить отчёт разработчику: система,", Kind::Note),
                row("видеокарта, настройки и журнал программы.", Kind::Note),
                row("Роликов и имени пользователя в нём нет.", Kind::Note),
                row("Отправлять отчёты", Kind::Do(self.set(|c| c.reports = 1))),
                row("Не отправлять", Kind::Do(self.set(|c| c.reports = 2))),
            ],
        };
        if self.page == Page::Ask && self.look.config.reports != 0 {
            self.go(Page::Main);
        }
        self.top = self.top.min(self.rows.len().saturating_sub(1));
    }

    fn title(&self) -> &'static str {
        match self.page {
            Page::Main => "Откат",
            Page::Sound => "Звук",
            Page::Mic => "Микрофон",
            Page::Screens => "Экран",
            Page::Clips => "Ролики",
            Page::Clip => "Ролик",
            Page::More => "Настройки",
            Page::Quit => "Выход",
            Page::Ask => "Отчёты об ошибках",
        }
    }

    fn devices(&self) -> Vec<Row> {
        let out = self.page == Page::Sound;
        let now = if out { &self.look.config.sound } else { &self.look.config.mic };
        let one = |(id, name): (String, String)| {
            let on = *now == id;
            let set =
                self.set(|c| *(if out { &mut c.sound } else { &mut c.mic }) = if on { String::new() } else { id });
            row(name, Kind::Switch(on, set))
        };
        let mut all: Vec<_> = self.look.devices(out).into_iter().skip(1).map(one).collect();
        all.push(self.switch("Отдельные дорожки", self.look.config.split, |c| c.split ^= true));
        all.push(row("Компьютер и микрофон — ещё и порознь.", Kind::Note));
        all
    }

    fn screens(&self) -> Vec<Row> {
        let one = |(id, name): (String, String)| {
            row(name, Kind::Switch(self.look.config.screen == id, self.set(|c| c.pick(id))))
        };
        self.look.targets().into_iter().map(one).collect()
    }

    fn library(&self) -> Vec<Row> {
        if self.clips.is_empty() {
            return vec![row("Здесь появятся сохранённые ролики.", Kind::Note)];
        }
        let name = |c: &Clip| c.path.file_stem().unwrap_or_default().to_string_lossy().replace('_', " ");
        self.clips.iter().map(|c| row(name(c), Kind::Clip(c.clone()))).collect()
    }

    fn clip(&self) -> Vec<Row> {
        let Some(e) = &self.edit else {
            return vec![
                row("Для кадров и обрезки нужна программа ffmpeg.", Kind::Note),
                row("Поставьте её из магазина системы.", Kind::Note),
            ];
        };
        let step = |set: fn(&mut Edit, f64), now: f64| {
            Kind::Step(moment(now), Do::Edit(set, now - 0.5), Do::Edit(set, now + 0.5))
        };
        let mut all = vec![
            row("", Kind::Picture(e.path.clone(), e.look)),
            row("", Kind::Range),
            row("Начало", step(start, e.start)),
            row("Конец", step(end, e.end)),
        ];
        if e.tracks > 0 {
            let names = match e.tracks {
                1 => vec!["как есть".to_string()],
                3 => ["все дорожки", "Всё вместе", "Компьютер", "Микрофон"].map(String::from).into(),
                n => [vec!["все дорожки".into()], (1..=n).map(|i| format!("Дорожка {i}")).collect()].concat(),
            };
            let mute = e.tracks + 1;
            let voice: fn(&mut Edit, f64) = |e, v| e.voice = v as usize;
            let mut picks: Vec<_> =
                names.into_iter().enumerate().map(|(i, n)| (n, Do::Edit(voice, i as f64))).collect();
            picks.push(("без звука".into(), Do::Edit(voice, mute as f64)));
            let at = if e.voice == mute { picks.len() - 1 } else { e.voice.min(picks.len() - 1) };
            all.push(row("Дорожка", Kind::Pick(picks, at)));
            if e.voice != mute {
                let set: fn(&mut Edit, f64) = |e, v| e.volume = v.clamp(0.0, 200.0) as u32;
                let now = e.volume as f64;
                let volume = Kind::Step(format!("{now} %"), Do::Edit(set, now - 10.0), Do::Edit(set, now + 10.0));
                all.push(row("Громкость", volume));
                let fades = [0, 5, 10, 20, 30];
                let name = |v: u32| if v == 0 { "нет".into() } else { format!("{},{} с", v / 10, v % 10) };
                let set: fn(&mut Edit, f64) = |e, v| e.fade = v as u32;
                let at = fades.iter().position(|v| *v == e.fade).unwrap_or(0);
                let fades = fades.map(|v| (name(v), Do::Edit(set, v as f64))).into();
                all.push(row("Плавные края", Kind::Pick(fades, at)));
            }
        }
        all.push(row(format!("Вырезать {}", moment(e.end - e.start)), Kind::Do(Do::Cut)));
        all.push(row("Смотреть", Kind::Do(Do::Open(e.path.clone()))));
        all.push(row("Показать в папке", Kind::Do(Do::Send(Event::Reveal(e.path.clone())))));
        let limit = self.look.config.limit;
        all.push(row(format!("Сжать до {limit} МБ"), Kind::Do(Do::Send(Event::Shrink(Some(e.path.clone()))))));
        all.push(row(if self.sure { "Точно в корзину?" } else { "Удалить в корзину" }, Kind::Do(Do::Delete)));
        all
    }

    fn sections(&self) -> Vec<Row> {
        let c = &self.look.config;
        let about = |i| match i {
            0 => c.codec.to_uppercase(),
            1 => if c.notify { "свои" } else { "выключены" }.into(),
            2 => c.hotkey.clone(),
            3 => c.folder.rsplit('/').next().unwrap_or_default().into(),
            4 => if c.matte { "матовое" } else { "жидкое" }.into(),
            _ if self.look.update.is_some() => "есть обновление".into(),
            _ => env!("CARGO_PKG_VERSION").into(),
        };
        let mut all = vec![];
        for (i, (_, title)) in SECTIONS.iter().enumerate() {
            all.push(row(*title, Kind::Section(i, about(i))));
            if i == self.section {
                all.extend(self.inside(i));
            }
        }
        all
    }

    fn inside(&self, i: usize) -> Vec<Row> {
        let c = &self.look.config;
        let send = |text: &str, event: Event| row(text, Kind::Do(Do::Send(event)));
        match i {
            0 => {
                let codec = CODECS.iter().position(|v| *v == c.codec).unwrap_or(0) as u32;
                vec![
                    self.pick(
                        "Сжатие видео",
                        &[0, 1, 2],
                        codec,
                        |v| CODECS[v as usize].to_uppercase(),
                        |c, v| c.codec = CODECS[v as usize].into(),
                    ),
                    row("HEVC и AV1 чётче при том же размере файла,", Kind::Note),
                    row("но открывают их не все плееры и чаты.", Kind::Note),
                    self.pick("Размер ролика", &LIMITS, c.limit, |v| format!("до {v} МБ"), |c, v| c.limit = v),
                ]
            }
            1 => vec![
                self.switch("Карточка поверх игры", c.notify, |c| c.notify ^= true),
                self.switch("Звуки программы", c.chime > 0, |c| {
                    c.chime = if c.chime > 0 { 0 } else { 60 }
                }),
                send("Проверить", Event::Try),
            ],
            2 => vec![
                row("Сохранить повтор", Kind::Value(c.hotkey.clone())),
                row("Запись", Kind::Value(c.record.clone())),
                row("Панель", Kind::Value(c.panel.clone())),
                row("Меняются в файле настроек, а под Wayland", Kind::Note),
                row("ещё и в настройках клавиатуры системы.", Kind::Note),
                send("Файл настроек", Event::Settings),
            ],
            3 => vec![send("Открыть папку", Event::Folder)],
            4 => {
                let refraction = |by: f32| self.set(|c| c.refraction = (c.refraction + by).clamp(1.0, 2.4));
                let frost = |by: i32| self.set(|c| c.frost = (c.frost as i32 + by).clamp(0, 100) as u32);
                vec![
                    self.switch("Матовое стекло", c.matte, |c| c.matte ^= true),
                    match c.matte {
                        true => row("Матовость", Kind::Step(format!("{} %", c.frost), frost(-10), frost(10))),
                        false => {
                            let value = format!("{:.2}", c.refraction).replace('.', ",");
                            row("Преломление", Kind::Step(value, refraction(-0.1), refraction(0.1)))
                        }
                    },
                ]
            }
            _ => {
                let language =
                    |v: u32| if v == 0 { "как в системе".into() } else { LANGS[v as usize].1.into() };
                let langs: Vec<u32> = (0..LANGS.len() as u32).collect();
                let mut all = vec![
                    row(
                        "Запускать вместе с системой",
                        Kind::Switch(desk::starts(), Do::Send(Event::Startup(!desk::starts()))),
                    ),
                    self.switch("Обновлять самому", c.update, |c| c.update ^= true),
                ];
                match &self.look.update {
                    Some(version) => all.push(send(&format!("Перейти на {version}"), Event::Restart)),
                    None => all.push(send("Проверить обновление", Event::Check)),
                }
                if report::ready() {
                    let on = c.reports == 1;
                    all.push(self.switch("Отчёты об ошибках", on, |c| c.reports = if on { 2 } else { 1 }));
                }
                all.push(self.pick("Язык", &langs, c.language, language, |c, v| c.language = v));
                all.push(send("Отчёт о работе", Event::Report));
                all
            }
        }
    }

    // --- раскладка -----------------------------------------------------------------------------

    fn parts(&self) -> Vec<Part> {
        if self.page == Page::Main {
            return vec![Save, Record, Short, Shrink, Seconds, Mbps, Fps, Screen, Sound, Mic, Clips, Exit, More, Close];
        }
        let dead = |k: &Kind| matches!(k, Kind::Note | Kind::Value(_) | Kind::Picture(..));
        let live = (0..self.rows.len()).filter(|i| !dead(&self.rows[*i].kind)).map(Line);
        [Back].into_iter().chain(live).chain([Close]).collect()
    }

    fn rect(&self, part: Part) -> Rect {
        let row = |y, h| Rect { x: PAD, y, w: INNER, h };
        let head = |x| Rect { x, y: 21.0, w: 28.0, h: 28.0 };
        match part {
            Save => row(72.0, 52.0),
            Record => row(134.0, 52.0),
            Short => Rect { x: PAD, y: 196.0, w: HALF, h: 40.0 },
            Shrink => Rect { x: WIDTH - PAD - HALF, y: 196.0, w: HALF, h: 40.0 },
            Seconds => row(262.0, 52.0),
            Mbps => row(328.0, 52.0),
            Fps => row(398.0, 36.0),
            Screen => row(456.0, 34.0),
            Sound => row(494.0, 34.0),
            Mic => row(532.0, 34.0),
            Clips => Rect { x: PAD, y: 592.0, w: HALF, h: 46.0 },
            Exit => Rect { x: WIDTH - PAD - HALF, y: 592.0, w: HALF, h: 46.0 },
            More => head(WIDTH - PAD - 60.0),
            Close => head(WIDTH - PAD - 26.0),
            Back => Rect { x: PAD, y: 18.0, w: INNER - 40.0, h: 34.0 },
            Line(i) => self.line(i).unwrap_or_default(),
        }
    }

    /// Место строки на странице. None — она прокручена за край.
    fn line(&self, i: usize) -> Option<Rect> {
        let size = |i: usize| match self.rows[i].kind {
            Kind::Section(..) => (48.0, 5.0),
            Kind::Clip(..) => (58.0, 6.0),
            Kind::Picture(..) => (INNER * 9.0 / 16.0, 10.0),
            Kind::Range => (30.0, 4.0),
            Kind::Value(_) => (24.0, 2.0),
            Kind::Note if matches!(self.rows.get(i + 1).map(|row| &row.kind), Some(Kind::Note)) => (20.0, 0.0),
            Kind::Note => (20.0, 10.0),
            Kind::Do(_) => (36.0, 10.0),
            _ => (36.0, 4.0),
        };
        if i < self.top || i >= self.rows.len() {
            return None;
        }
        let y = TOP + (self.top..i).map(size).map(|(h, gap)| h + gap).sum::<f32>();
        let h = size(i).0;
        (y + h <= BOTTOM).then_some(Rect { x: PAD, y, w: INNER, h })
    }

    fn scroll(&mut self, by: i32) {
        for _ in 0..by.abs() {
            if by < 0 {
                self.top = self.top.saturating_sub(1);
            } else if self.line(self.rows.len().saturating_sub(1)).is_none() {
                self.top += 1;
            }
        }
    }

    fn shapes(&self) -> Vec<Shape> {
        let c = &self.look.config;
        let whole = |part, radius, rim| {
            let r = self.rect(part);
            let (x, y, half) = (r.x + r.w / 2.0, r.y + r.h / 2.0, (r.w / 2.0, r.h / 2.0));
            Shape { part, x, y, half, radius, rim, lift: 0.0 }
        };
        let small = |part, x, y, half: (f32, f32), rim, lift| {
            let y = self.rect(part).y + y;
            Shape { part, x, y, half, radius: half.1, rim, lift }
        };
        let thumb = |part, at: f32| small(part, LEFT + at * (RIGHT - LEFT), TRACK, THUMB, 13.0, 0.09);
        if self.page != Page::Main {
            let shape = |i: usize| match self.rows[i].kind {
                Kind::Switch(on, _) => {
                    let x = SWITCH + if on { 42.0 } else { 20.0 };
                    Some(small(Line(i), x, 18.0, (17.0, 12.5), 12.0, 0.09))
                }
                Kind::Do(_) => Some(whole(Line(i), 18.0, 10.0)),
                _ => None,
            };
            return (0..self.rows.len()).filter(|i| self.line(*i).is_some()).filter_map(shape).collect();
        }
        let fps = SEGMENTS + SEGMENT * (0.5 + 2.0 * position(&FPS, c.fps));
        vec![
            whole(Save, 26.0, 13.0),
            whole(Record, 26.0, 13.0),
            whole(Short, 20.0, 11.0),
            whole(Shrink, 20.0, 11.0),
            thumb(Seconds, position(&SECONDS, c.seconds)),
            thumb(Mbps, position(&MBPS, c.mbps)),
            whole(Clips, 23.0, 12.0),
            whole(Exit, 23.0, 12.0),
            small(Fps, fps, 18.0, (27.0, 16.0), 7.0, 0.03),
        ]
    }

    /// Двигает капли. true — всё уже на местах.
    fn step(&mut self, dt: f32) -> bool {
        let mut still = self.turn >= 1.0;
        self.turn = if self.moving { (self.turn + dt / 0.18).min(1.0) } else { 1.0 };
        let shapes = self.shapes();
        self.beads.retain(|(p, _)| shapes.iter().any(|s| s.part == *p));
        for s in shapes {
            let pressed = self.held == Some(s.part);
            let i = self.beads.iter().position(|(p, _)| *p == s.part).unwrap_or_else(|| {
                self.beads.push((s.part, Bead { at: s.x, ..Default::default() }));
                self.beads.len() - 1
            });
            let bead = &mut self.beads[i].1;
            if self.moving {
                bead.step(s.x, pressed, dt);
                still &= bead.calm(s.x, pressed);
            } else {
                *bead = Bead { at: s.x, ..Default::default() };
            }
        }
        still
    }

    fn bead(&self, part: Part) -> Bead {
        self.beads.iter().find(|(p, _)| *p == part).map(|(_, b)| *b).unwrap_or_default()
    }

    // --- мышь и клавиатура ---------------------------------------------------------------------

    /// false — пора закрываться.
    fn message(&mut self, event: &X, veil: bool) -> bool {
        if veil {
            return false;
        }
        let u = self.window.unit;
        let at = |x: i16, y: i16| (x as f32 / u - MARGIN, y as f32 / u - MARGIN);
        match event {
            X::MotionNotify(m) => {
                let mouse = at(m.event_x, m.event_y);
                self.hover = self.under(mouse);
                if let Some(start) = self.grip {
                    self.pull(start, mouse.0);
                } else if let Some(part) = self.held {
                    self.slide(part, mouse.0);
                }
            }
            X::LeaveNotify(_) => self.hover = None,
            X::ButtonPress(b) if b.detail == 4 || b.detail == 5 => self.scroll(if b.detail == 4 { -2 } else { 2 }),
            X::ButtonPress(b) if b.detail == 1 => {
                let mouse = at(b.event_x, b.event_y);
                self.focus = None;
                self.held = self.under(mouse);
                if let (Some(Line(i)), Some(e)) = (self.held, &self.edit)
                    && matches!(self.rows.get(i).map(|r| &r.kind), Some(Kind::Range))
                {
                    let start = (mouse.0 - place_of(e, e.start)).abs() < (mouse.0 - place_of(e, e.end)).abs();
                    self.grip = Some(start);
                    self.pull(start, mouse.0);
                } else if let Some(part) = self.held {
                    self.slide(part, mouse.0);
                }
                // Щелчок по тени вокруг панели — это тоже мимо неё.
                return (Rect { x: 0.0, y: 0.0, w: WIDTH, h: HEIGHT }).has(mouse);
            }
            X::ButtonRelease(b) if b.detail == 1 => {
                let mouse = at(b.event_x, b.event_y);
                let held = self.held.take();
                if self.grip.take().is_some() {
                    return true;
                }
                match held {
                    Some(Seconds | Mbps | Fps) => self.apply(),
                    Some(part) if self.under(mouse) == held => {
                        let back = mouse.0 >= STEPPER && mouse.0 < STEPPER + 75.0;
                        return self.press(part, if back { -1 } else { 1 });
                    }
                    _ => {}
                }
            }
            X::KeyPress(k) => return self.key(self.window.key(k.detail), u16::from(k.state) & 1 != 0),
            _ => {}
        }
        true
    }

    fn under(&self, mouse: (f32, f32)) -> Option<Part> {
        self.parts().into_iter().find(|p| self.rect(*p).has(mouse))
    }

    fn slide(&mut self, part: Part, x: f32) {
        let at = ((x - LEFT) / (RIGHT - LEFT)).clamp(0.0, 1.0);
        let pick = |values: &[u32]| values[(at * (values.len() - 1) as f32).round() as usize];
        match part {
            Seconds => self.look.config.seconds = pick(&SECONDS),
            Mbps => self.look.config.mbps = pick(&MBPS),
            Fps if x >= SEGMENTS => self.look.config.fps = FPS[(((x - SEGMENTS) / SEGMENT) as usize).min(2)],
            _ => {}
        }
    }

    fn pull(&mut self, start_side: bool, x: f32) {
        if let Some(e) = &mut self.edit {
            let to = ((x - PAD) / INNER).clamp(0.0, 1.0) as f64 * e.seconds;
            if start_side { start(e, to) } else { end(e, to) }
        }
    }

    fn go(&mut self, page: Page) {
        if page == Page::Clips && self.page != Page::Clip {
            self.clips = clips::scan(&self.look.config.folder);
        }
        (self.page, self.top, self.sure, self.turn) = (page, 0, false, 0.0);
        self.beads.clear();
        self.fill();
        self.focus = self.focus.and_then(|_| self.parts().get(1).copied());
    }

    fn press(&mut self, part: Part, by: i32) -> bool {
        let send = |event| drop(self.tell.send(event));
        match part {
            Save => send(if self.look.ready { Event::Save } else { Event::Install }),
            Record => send(Event::Record),
            Short => send(Event::Short),
            Shrink => send(Event::Shrink(None)),
            Screen => self.go(Page::Screens),
            Sound => self.go(Page::Sound),
            Mic => self.go(Page::Mic),
            Clips => self.go(Page::Clips),
            Exit => self.go(Page::Quit),
            More => self.go(Page::More),
            Close => return false,
            Back => self.go(if self.page == Page::Clip { Page::Clips } else { Page::Main }),
            Line(i) => {
                let what = match self.rows.get(i).map(|r| &r.kind) {
                    Some(Kind::Switch(_, what) | Kind::Do(what)) => what.clone(),
                    Some(Kind::Pick(values, now)) => {
                        values[(*now as i32 + by).rem_euclid(values.len() as i32) as usize].1.clone()
                    }
                    Some(Kind::Step(_, back, forward)) => if by < 0 { back } else { forward }.clone(),
                    Some(Kind::Section(n, _)) => Do::Unfold(*n),
                    Some(Kind::Clip(clip)) => {
                        self.edit = clips::able().then(|| clips::open(&clip.path)).flatten();
                        Do::Go(Page::Clip)
                    }
                    _ => return true,
                };
                return self.act(what);
            }
            Seconds | Mbps | Fps => {}
        }
        true
    }

    fn act(&mut self, what: Do) -> bool {
        if !matches!(what, Do::Delete) {
            self.sure = false;
        }
        match what {
            Do::Send(event) => {
                let mut away = matches!(
                    event,
                    Event::Folder | Event::Settings | Event::Report | Event::Reveal(_) | Event::Quit | Event::Restart
                );
                if let Event::Set(config) = &event {
                    away = config.screen == ASK; // панель закрыла бы собой окно системы
                    self.look.config = (**config).clone(); // видно сразу, не дожидаясь ответа
                }
                let _ = self.tell.send(event);
                self.fill();
                return !away; // открытое окно окажется под панелью
            }
            Do::Go(page) => self.go(page),
            Do::Open(path) => {
                desk::open(&path);
                return false;
            }
            Do::Unfold(n) => {
                self.section = if self.section == n { usize::MAX } else { n };
                self.top = 0;
                self.beads.clear();
                self.fill();
                let at = self.rows.iter().position(|r| matches!(r.kind, Kind::Section(m, _) if m == n)).unwrap_or(0);
                while self.section == n && self.top < at && self.line(self.rows.len() - 1).is_none() {
                    self.top += 1;
                }
                self.turn = 0.35;
            }
            Do::Edit(set, value) => {
                if let Some(e) = &mut self.edit {
                    set(e, value);
                }
                self.fill();
            }
            Do::Cut => {
                if let Some(e) = self.edit.clone() {
                    clips::cut(e, self.tell.clone());
                }
            }
            Do::Delete if !self.sure => {
                self.sure = true;
                self.fill();
            }
            Do::Delete => {
                if let Some(e) = self.edit.take() {
                    if let Err(why) = clips::delete(&e.path) {
                        let _ = self.tell.send(Event::Failed("Ролик не удалён", why));
                    }
                    self.page = Page::Main; // чтобы список перечитался
                    self.go(Page::Clips);
                }
            }
        }
        true
    }

    fn key(&mut self, key: u32, shifted: bool) -> bool {
        let by = match key {
            0xFF1B if self.page == Page::Main => return false,
            0xFF1B => return self.press(Back, 1),
            0xFF09 | 0xFE20 => {
                let parts = self.parts();
                let step = if shifted { parts.len() - 1 } else { 1 };
                let now = parts.iter().position(|p| Some(*p) == self.focus);
                let next = parts[now.map_or(0, |i| (i + step) % parts.len())];
                self.focus = Some(next);
                if let Line(i) = next {
                    self.top = self.top.min(i);
                    while self.line(i).is_none() {
                        self.top += 1;
                    }
                }
                return true;
            }
            0xFF0D | 0xFF8D | 0x20 => return self.focus.is_none_or(|part| self.press(part, 1)),
            0xFF55 | 0xFF56 => {
                self.scroll(if key == 0xFF56 { 8 } else { -8 });
                return true;
            }
            0xFF51 | 0xFF54 => -1,
            0xFF52 | 0xFF53 => 1,
            _ => return true,
        };
        let c = &mut self.look.config;
        match self.focus {
            Some(Seconds) => c.seconds = shift(&SECONDS, c.seconds, by),
            Some(Mbps) => c.mbps = shift(&MBPS, c.mbps, by),
            Some(Fps) => c.fps = shift(&FPS, c.fps, by),
            Some(Line(i)) if matches!(self.rows.get(i).map(|r| &r.kind), Some(Kind::Pick(..) | Kind::Step(..))) => {
                return self.press(Line(i), by);
            }
            _ => return true,
        }
        self.apply();
        true
    }

    // --- рисунок -------------------------------------------------------------------------------

    fn paint(&mut self, shown: f32) -> Result<(), Box<dyn Error>> {
        self.window.canvas.clear();
        self.window.canvas.fade.set(self.turn);
        match self.page {
            Page::Main => self.paint_main(),
            _ => self.paint_page(),
        }
        self.paint_head();
        let u = self.window.unit;
        let bead = |s: Shape| {
            let b = self.bead(s.part);
            let half = match s.half.0 > 60.0 {
                true => (s.half.0 - 2.0 * b.press, s.half.1 - b.press),
                false => {
                    let (stretch, swell) = ((b.speed.abs() * 0.0005).min(0.4), 1.0 + 0.2 * b.press);
                    (s.half.0 * swell * (1.0 + stretch), s.half.1 * swell * (1.0 - stretch * 0.45))
                }
            };
            Drop {
                at: ((MARGIN + b.at) * u, (MARGIN + s.y) * u),
                half: (half.0 * u, half.1 * u),
                radius: s.radius * u * half.1 / s.half.1,
                press: b.press,
                rim: s.rim * u,
                lift: s.lift,
            }
        };
        let beads: Vec<_> = self.shapes().into_iter().map(bead).collect();
        let how = Slab {
            unit: u,
            index: self.look.config.index(),
            panel: [(MARGIN + WIDTH / 2.0) * u, (MARGIN + HEIGHT / 2.0) * u, WIDTH / 2.0 * u, HEIGHT / 2.0 * u],
            light: -2.2,
            day: self.day,
            form: (38.0, 1.0),
        };
        self.window.draw(&how, &beads, shown)
    }

    fn ink(&self) -> [f32; 3] {
        [0.06, 0.06, 0.09].map(|dark| 1.0 + (dark - 1.0) * self.day)
    }

    fn c(&self) -> &Canvas {
        &self.window.canvas
    }

    fn say(&self, text: &str, style: Style, side: Side, r: Rect, alpha: f32) {
        self.c().text(self.ink(), &tr(text), style, side, r, alpha);
    }

    fn paint_head(&self) {
        let (c, ink) = (self.c(), self.ink());
        for part in [More, Close].into_iter().filter(|p| *p == Close || self.page == Page::Main) {
            let (r, on) = (self.rect(part), self.hover == Some(part));
            if on {
                c.block(r, 8.0, ink, 0.12);
            }
            let alpha = if on { 1.0 } else { 0.85 };
            if part == More {
                let r = Rect { x: r.x + 3.0, y: r.y + 3.0, w: 22.0, h: 22.0 };
                unsafe { icon::draw(c, Icon::Gear, r, ink, alpha, 1.5, 1.0) };
            } else {
                let (x, y) = (r.x + 14.0, r.y + 14.0);
                c.line(&[(x - 6.0, y - 6.0), (x + 6.0, y + 6.0)], ink, alpha, 1.7);
                c.line(&[(x - 6.0, y + 6.0), (x + 6.0, y - 6.0)], ink, alpha, 1.7);
            }
        }
        if let Some(part) = self.focus {
            let r = self.rect(part);
            c.frame(Rect { x: r.x - 7.0, y: r.y - 3.0, w: r.w + 14.0, h: r.h + 6.0 }, 18.0, ink, 0.95, 2.0);
        }
    }

    fn paint_main(&self) {
        let (g, look, ink) = (self.c(), &self.look, self.ink());
        let c = &look.config;
        let lit = |part| if self.hover == Some(part) { 1.0 } else { 0.85 };
        let (dot, alpha) = if look.live { (RED, 1.0) } else { (ink, 0.45) };
        g.fill(PAD, 30.0, 11.0, 11.0, dot, alpha);
        self.say("Откат", TITLE, Side::Left, Rect { x: PAD + 21.0, y: 21.0, w: 160.0, h: 28.0 }, 1.0);
        let word = match (look.ready, look.recording.is_some(), look.live) {
            (false, ..) => "нужен GPU Screen Recorder",
            (_, true, _) => "Идёт запись",
            (_, _, true) => "Повтор наготове",
            _ if c.seconds == 0 => "съёмка выключена",
            _ => "Экран не снимается",
        };
        self.say(word, SMALL, Side::Right, Rect { x: PAD + 100.0, y: 21.0, w: INNER - 172.0, h: 28.0 }, 0.85);
        let about = Rect { x: PAD, y: 49.0, w: INNER, h: 20.0 };
        self.say(&look.why, SMALL, Side::Left, about, 0.85);

        let kept = look.since.filter(|_| c.seconds > 0).map_or(0, |s| s.elapsed().as_secs().min(c.seconds as u64));
        let label = match kept {
            _ if !look.ready => "Установить съёмку".into(),
            0 => "Пока нечего сохранять".into(),
            k if k >= c.seconds as u64 => format!("Сохранить {}", human(c.seconds)),
            k => format!("Сохранить {}", clock(k)),
        };
        let press = |part| if self.hover == Some(part) { 0.1 } else { 0.06 };
        let r = self.rect(Save);
        g.fill(r.x, r.y, r.w, r.h, ink, press(Save));
        self.say(&label, BUTTON, Side::Left, Rect { x: r.x + 24.0, w: 220.0, ..r }, 1.0);
        if kept > 0 && c.hotkey.len() <= 18 {
            g.text(ink, &c.hotkey, SMALL, Side::Right, Rect { w: r.w - 24.0, ..r }, 1.0);
        }

        let r = self.rect(Record);
        g.fill(r.x, r.y, r.w, r.h, ink, press(Record));
        let (label, x) = match look.recording {
            None => {
                g.fill(r.x + 24.0, r.y + r.h / 2.0 - 6.0, 12.0, 12.0, RED, 1.0);
                ("Начать запись".into(), 46.0)
            }
            Some(since) => {
                g.fill(r.x, r.y, r.w, r.h, DEEP, 0.75);
                (format!("Остановить {}", clock(since.elapsed().as_secs())), 24.0)
            }
        };
        let on = if look.recording.is_some() { [1.0; 3] } else { ink };
        g.text(on, &tr(&label), BUTTON, Side::Left, Rect { x: r.x + x, w: 210.0, ..r }, 1.0);
        g.text(on, &c.record, SMALL, Side::Right, Rect { w: r.w - 24.0, ..r }, 1.0);

        let shrink = match clips::SHRINKING.load(Relaxed) {
            true => "Сжимаю…".into(),
            false => format!("Сжать до {} МБ", c.limit),
        };
        for (part, label) in [(Short, "Последние 30 с".to_string()), (Shrink, shrink)] {
            let r = self.rect(part);
            g.fill(r.x, r.y, r.w, r.h, ink, press(part));
            self.say(&label, LABEL, Side::Center, r, 1.0);
        }

        let size = match c.seconds * c.mbps / 8 {
            big if big >= 1000 => format!("{},{} ГБ", big / 1000, big % 1000 / 100),
            big => format!("{big} МБ"),
        };
        let length =
            if c.seconds == 0 { tr("выключен") } else { format!("{}, {}", tr(&human(c.seconds)), tr(&size)) };
        self.track(Seconds, "Длина повтора", &length);
        let end = self.bead(Seconds).at - PAD - TUCK;
        let full = (kept as f32 / c.seconds.max(1) as f32).min(1.0) * end;
        g.fill(PAD, self.rect(Seconds).y + TRACK - 3.0, full.max(0.0), 6.0, RED, 1.0);
        self.track(Mbps, "Качество", &tr(&format!("{} Мбит/с", c.mbps)));

        let r = self.rect(Fps);
        let own = if FPS.contains(&c.fps) { String::new() } else { format!(": {}", c.fps) };
        let label = Rect { w: SEGMENTS - PAD - 8.0, ..r };
        g.text(ink, &format!("{}{own}", tr("Кадров в секунду")), LABEL, Side::Left, label, 1.0);
        g.fill(SEGMENTS, r.y, 3.0 * SEGMENT, r.h, ink, 0.08);
        for (i, fps) in FPS.iter().enumerate() {
            let cell = Rect { x: SEGMENTS + i as f32 * SEGMENT, w: SEGMENT, ..r };
            g.text(ink, &fps.to_string(), VALUE, Side::Center, cell, if c.fps == *fps { 1.0 } else { 0.9 });
        }

        let named = |all: Vec<(String, String)>, id: &str| {
            all.into_iter().find(|(known, _)| known == id).map_or_else(|| id.to_string(), |(_, name)| name)
        };
        for (part, name, value) in [
            (Screen, "Экран", named(look.targets(), &c.screen)),
            (Sound, "Звук", named(look.devices(true), &c.sound)),
            (Mic, "Микрофон", named(look.devices(false), &c.mic)),
        ] {
            let r = self.rect(part);
            self.say(name, LABEL, Side::Left, r, 1.0);
            let place = Rect { x: r.x + 84.0, w: r.w - 84.0 - 18.0, ..r };
            g.text(ink, &value, VALUE, Side::Right, place, lit(part));
            g.text(ink, "›", BUTTON, Side::Right, Rect { y: r.y - 2.0, ..r }, lit(part));
        }

        for (part, name, icon) in [(Clips, "Ролики", Icon::Film), (Exit, "Выход", Icon::Exit)] {
            let r = self.rect(part);
            g.fill(r.x, r.y, r.w, r.h, ink, press(part));
            let wide = g.wide(&tr(name), LABEL).min(r.w - 60.0);
            let x = r.x + (r.w - wide - 30.0) / 2.0;
            unsafe { icon::draw(g, icon, Rect { x, y: r.y + 12.5, w: 21.0, h: 21.0 }, ink, 0.95, 1.5, 1.0) };
            self.say(name, LABEL, Side::Left, Rect { x: x + 30.0, w: wide + 4.0, ..r }, 1.0);
        }
    }

    fn paint_page(&self) {
        let (g, ink) = (self.c(), self.ink());
        let lit = |part| if self.hover == Some(part) { 1.0 } else { 0.9 };
        self.say(&format!("←  {}", tr(self.title())), TITLE, Side::Left, self.rect(Back), lit(Back));
        for (i, row) in self.rows.iter().enumerate() {
            let Some(r) = self.line(i) else { continue };
            let text = |w: f32| self.say(&row.text, LABEL, Side::Left, Rect { w, ..r }, 1.0);
            match &row.kind {
                Kind::Section(n, about) => {
                    let open = self.section == *n;
                    g.block(r, 12.0, ink, if self.hover == Some(Line(i)) { 0.13 } else { 0.07 });
                    let place = Rect { x: r.x + 13.0, y: r.y + 13.0, w: 22.0, h: 22.0 };
                    unsafe { icon::draw(g, SECTIONS[*n].0, place, ink, 0.95, 1.5, 1.0) };
                    self.say(&row.text, VALUE, Side::Left, Rect { x: r.x + 48.0, w: 130.0, ..r }, 1.0);
                    let value = Rect { x: r.x + 176.0, w: r.w - 176.0 - 34.0, ..r };
                    self.say(about, SMALL, Side::Right, value, 0.85);
                    let (x, y, k) = (r.x + r.w - 19.0, r.y + 24.0, if open { -1.0 } else { 1.0 });
                    g.line(&[(x - 5.0, y - 2.5 * k), (x, y + 2.5 * k), (x + 5.0, y - 2.5 * k)], ink, 0.9, 1.6);
                }
                Kind::Note => self.say(&row.text, SMALL, Side::Left, r, 0.85),
                Kind::Value(value) => {
                    text(r.w - 130.0);
                    g.text(ink, value, VALUE, Side::Right, r, 1.0);
                }
                Kind::Switch(on, _) => {
                    text(SWITCH - PAD - 8.0);
                    let (rgb, alpha) = if *on { (RED, 0.9) } else { (ink, 0.2) };
                    g.fill(SWITCH, r.y + 6.0, 62.0, 24.0, rgb, alpha);
                }
                Kind::Pick(values, now) => self.stepper(i, r, &row.text, &values[*now].0),
                Kind::Step(value, ..) => self.stepper(i, r, &row.text, value),
                Kind::Clip(clip) => {
                    g.block(r, 10.0, ink, if self.hover == Some(Line(i)) { 0.12 } else { 0.05 });
                    let small = Rect { x: r.x + 5.0, y: r.y + 5.0, w: 85.0, h: 48.0 };
                    g.block(small, 7.0, ink, 0.12);
                    if let Some(picture) = clips::picture(&clip.path, 0.0, 192) {
                        g.picture(&picture, small, 1.0, 7.0, 1.0);
                    }
                    let line = Rect { x: r.x + 100.0, y: r.y + 7.0, w: r.w - 108.0, h: 22.0 };
                    g.text(ink, &row.text, LABEL, Side::Left, line, 1.0);
                    g.text(ink, &clip.about, SMALL, Side::Left, Rect { y: line.y + 22.0, ..line }, 0.85);
                }
                Kind::Picture(path, seconds) => {
                    g.block(r, 10.0, ink, 0.12);
                    match clips::picture(path, *seconds, 640) {
                        Some(picture) => {
                            let (w, h) = (picture.size.0 as f32, picture.size.1 as f32);
                            let k = (r.w / w).min(r.h / h);
                            let (w, h) = (w * k, h * k);
                            let inside = Rect { x: r.x + (r.w - w) / 2.0, y: r.y + (r.h - h) / 2.0, w, h };
                            g.picture(&picture, inside, 1.0, 10.0, 1.0);
                        }
                        None => self.say("Кадра пока нет", SMALL, Side::Center, r, 0.85),
                    }
                }
                Kind::Range => {
                    let Some(edit) = &self.edit else { continue };
                    let (from, to) = (place_of(edit, edit.start), place_of(edit, edit.end));
                    g.fill(r.x, r.y + 12.0, r.w, 6.0, ink, 0.2);
                    g.fill(from, r.y + 12.0, (to - from).max(6.0), 6.0, ink, 0.9);
                    for x in [from, to] {
                        g.fill((x - 5.0).clamp(r.x, r.x + r.w - 10.0), r.y + 4.0, 10.0, 22.0, ink, 1.0);
                    }
                }
                Kind::Do(_) => {
                    g.fill(r.x, r.y, r.w, r.h, ink, if self.hover == Some(Line(i)) { 0.1 } else { 0.06 });
                    self.say(&row.text, LABEL, Side::Center, r, 1.0);
                }
            }
        }
        // Полоска справа показывает, что список длиннее страницы.
        let count = self.rows.len() as f32;
        let seen = (0..self.rows.len()).filter(|i| self.line(*i).is_some()).count() as f32;
        if seen < count {
            let height = BOTTOM - TOP;
            g.fill(WIDTH - 12.0, TOP, 4.0, height, ink, 0.15);
            g.fill(WIDTH - 12.0, TOP + height * self.top as f32 / count, 4.0, height * seen / count, ink, 0.6);
        }
    }

    fn stepper(&self, i: usize, r: Rect, text: &str, value: &str) {
        let alpha = if self.hover == Some(Line(i)) { 1.0 } else { 0.9 };
        self.say(text, LABEL, Side::Left, Rect { w: STEPPER - PAD - 8.0, ..r }, 1.0);
        let cell = Rect { x: STEPPER, w: 150.0, ..r };
        let arrows = Rect { y: r.y - 2.0, ..cell };
        self.say("‹", BUTTON, Side::Left, arrows, alpha);
        self.say(value, VALUE, Side::Center, Rect { x: cell.x + 14.0, w: cell.w - 28.0, ..cell }, alpha);
        self.say("›", BUTTON, Side::Right, arrows, alpha);
    }

    fn track(&self, part: Part, name: &str, value: &str) {
        let (g, ink) = (self.c(), self.ink());
        let line = Rect { h: 22.0, ..self.rect(part) };
        self.say(name, LABEL, Side::Left, line, 1.0);
        g.text(ink, value, VALUE, Side::Right, line, 1.0);
        let y = line.y + TRACK - 3.0;
        g.fill(PAD, y, INNER, 6.0, ink, 0.22);
        g.fill(PAD, y, (self.bead(part).at - PAD - TUCK).max(0.0), 6.0, ink, 0.6);
    }
}

/// Короче секунды кусок не бывает.
fn start(e: &mut Edit, to: f64) {
    e.start = to.clamp(0.0, (e.end - 1.0).max(0.0));
    e.look = e.start;
}

fn end(e: &mut Edit, to: f64) {
    e.end = to.clamp((e.start + 1.0).min(e.seconds), e.seconds);
    e.look = (e.end - 0.1).max(0.0);
}

fn place_of(e: &Edit, seconds: f64) -> f32 {
    PAD + INNER * (seconds / e.seconds.max(0.1)).clamp(0.0, 1.0) as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scales_and_ranges() {
        assert_eq!((position(&SECONDS, 30), position(&SECONDS, 90), position(&SECONDS, 0)), (0.0, 0.3, 0.0));
        assert_eq!((shift(&FPS, 120, 1), shift(&SECONDS, 120, 1)), (120, 300));
        let mut e = Edit {
            path: PathBuf::new(),
            seconds: 10.0,
            tracks: 1,
            start: 0.0,
            end: 10.0,
            look: 0.0,
            voice: 0,
            volume: 100,
            fade: 0,
        };
        start(&mut e, 20.0);
        assert_eq!((e.start, moment(e.start)), (9.0, "0:09.0".into()));
        end(&mut e, 0.0);
        assert_eq!(e.end, 10.0);
    }
}
