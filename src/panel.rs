//! Панель настроек из жидкого стекла.
//! Экран под окном отдаёт video.rs, стекло рисует glass.hlsl, надписи — Direct2D.
//! Пока панель закрыта, от неё не остаётся ничего: ни окна, ни памяти видеокарты.

use crate::words::tr;
use crate::{
    CONFIG, FPS, MBPS, PICKING, RECORDING, SAVING, SECONDS, TRACKS,
    canvas::{CENTER, Canvas, Hold, LEADING, RED, Rect, TRAILING, composed, stay_on_top},
    clips, clock,
    config::{Config, hotkey_text},
    frames, game, human,
    icon::{self, Icon},
    idle, memory,
    monitor::{PLACING, VOLTAGE, place, seat},
    names, register,
    ring::SEC,
    settings::{self, Action, Kind, Page, Row, rows},
    share::SHRINKING,
    silence, status,
    video::{self, BACKDROP, PANEL, now, open_device, texture},
    view, windows_build,
};
use std::{
    mem::{replace, size_of},
    sync::atomic::Ordering::Relaxed,
    thread,
};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::{
            Direct3D::{Fxc::D3DCompile, *},
            Direct3D11::*,
            DirectWrite::*,
            Dxgi::{Common::*, *},
            Gdi::{MONITOR_DEFAULTTOPRIMARY, MonitorFromPoint},
        },
        UI::{HiDpi::*, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
    },
    core::{BOOL, Error, Interface, PCSTR, Result, s, w},
};

mod glass;
use glass::*;

// Размеры макета в точках; одна точка — это пиксель при масштабе экрана 100 %.
const MARGIN: f32 = 36.0; // место вокруг панели под тень
const WIDTH: f32 = 380.0;
const HEIGHT: f32 = 672.0;
const PAD: f32 = 30.0;
const INNER: f32 = WIDTH - 2.0 * PAD;
const THUMB: (f32, f32) = (21.0, 13.0); // полуразмеры ползунка
const TUCK: f32 = THUMB.0 - 4.0; // дорожка заходит под ползунок только краем: внутри капли её конец не виден
const TRACK: f32 = 38.0; // от верха строки до середины дорожки
/// Крайние положения середины ползунка.
const LEFT: f32 = PAD + THUMB.0 - 3.0;
const RIGHT: f32 = WIDTH - PAD - THUMB.0 + 3.0;
const SEGMENT: f32 = 56.0;
const HALF: f32 = (INNER - 10.0) / 2.0; // две небольшие кнопки в одну строку
const SEGMENTS: f32 = WIDTH - PAD - 3.0 * SEGMENT;
// Страницы настроек: где список начинается и кончается, левый край переключателя, выбора и клавиши.
const TOP: f32 = 64.0;
const BOTTOM: f32 = HEIGHT - 16.0;
const SWITCH: f32 = WIDTH - PAD - 62.0;
const STEPPER: f32 = WIDTH - PAD - 150.0;
#[derive(Clone, Copy, PartialEq)]
enum Part {
    Save,
    Record,
    Short,
    Shrink,
    Seconds,
    Mbps,
    Fps,
    /// Экран по порядку слева направо.
    Screen(usize),
    Sound,
    Mic,
    /// Внизу главной страницы — кнопки, а настройки — шестерёнка в шапке.
    Clips,
    Exit,
    More,
    /// Булавка: закрепить панель на экране.
    Pin,
    /// Страница настроек: заголовок, он же возврат, и строки.
    Back,
    Line(usize),
}
use Part::*;

/// Капля стекла: где лежит и какой формы.
struct Shape {
    part: Part,
    x: f32,
    y: f32,
    half: (f32, f32),
    radius: f32,
    /// Ширина преломляющей кромки и осветление. У капель с надписями кромка узкая, чтобы не дробить
    /// буквы, и осветления почти нет, чтобы белое на них читалось.
    rim: f32,
    lift: f32,
}

/// Капля на пружине: догоняет своё место и по дороге вытягивается.
#[derive(Clone, Copy, Default)]
struct Bead {
    at: f32,
    speed: f32,
    press: f32,
}

impl Bead {
    fn step(&mut self, target: f32, pressed: bool, dt: f32) {
        // Мелкие шаги, чтобы пружину не разнесло на долгом кадре.
        for _ in 0..4 {
            let dt = dt / 4.0;
            self.speed += ((target - self.at) * 900.0 - self.speed * 44.0) * dt;
            self.at += self.speed * dt;
        }
        self.press += (pressed as u8 as f32 - self.press) * (1.0 - (-16.0 * dt).exp());
    }

    /// Полуразмеры с учётом скорости и нажатия.
    fn half(&self, (w, h): (f32, f32)) -> (f32, f32) {
        let stretch = (self.speed.abs() * 0.0005).min(0.4);
        let swell = 1.0 + 0.2 * self.press;
        (w * swell * (1.0 + stretch), h * swell * (1.0 - stretch * 0.45))
    }
}

/// Сколько капель помещается в кадр, столько же в glass.hlsl.
const DROPS: usize = 16;

/// Всё, что шейдер узнаёт о кадре. Раскладка совпадает с cbuffer Frame в glass.hlsl.
#[repr(C)]
#[derive(Clone, Copy)]
struct Frame {
    window: [f32; 2],
    origin: [f32; 2],
    screen: [f32; 2],
    unit: f32,
    index: f32,
    panel: [f32; 4],
    light: [f32; 2],
    shown: f32,
    day: f32,
    drops: [[[f32; 4]; 3]; DROPS],
}

pub struct Panel {
    pub window: HWND,
    unit: f32,
    origin: (i32, i32),
    /// То, что показано. Пока ползунок тянут, отличается от действующих настроек.
    cfg: Config,
    /// Подключённые экраны, их размеры и основной из них.
    screens: Vec<String>,
    sizes: Vec<(u32, u32)>,
    main: String,
    /// Открытая страница, её строки и первая из видимых.
    pub page: Page,
    rows: Vec<Row>,
    top: usize,
    /// Строки пора описать заново: что-то нажали.
    stale: bool,
    /// Был ли в прошлый раз виден точный FPS: от этого зависят строки мониторинга.
    exact: bool,
    /// Строка, которая ждёт новое сочетание клавиш.
    listen: Option<usize>,
    /// Имя, которое сейчас вписывают.
    typing: Option<String>,
    /// За какой край куска взяли на полосе: true — за начало.
    grip: Option<bool>,
    /// Страница проступает после перехода: 0…1.
    turn: f32,
    held: Option<Part>,
    /// Панель тащат: за какую точку взяли и где она стояла.
    drag: Option<((i32, i32), (i32, i32))>,
    hover: Option<Part>,
    /// Элемент, выбранный клавишей Tab.
    focus: Option<Part>,
    light: f32,
    shown: Bead,
    /// Светлое ли стекло: 0…1, меняется плавно.
    day: f32,
    bright: bool,
    beads: Vec<(Part, Bead)>,
    last: i64,
    animate: bool,
    /// Windows не показывает панель в записи экрана, и под стеклом можно держать живую картинку.
    live: bool,
    active: bool,
    graphics: Graphics,
}

impl Panel {
    pub unsafe fn open(page: Page, front: bool) -> Result<Self> {
        let cfg = CONFIG.lock().unwrap().clone();
        let displays = video::displays()?;
        let (screens, main) = names(&displays);
        let home = displays.iter().find(|d| d.name == main).ok_or_else(|| Error::from(DXGI_ERROR_NOT_FOUND))?;

        let (mut dpi, mut work) = (96, RECT::default());
        let monitor = MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY);
        GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut 0)?;
        SystemParametersInfoW(SPI_GETWORKAREA, 0, Some(&raw mut work as _), Default::default())?;
        // На низком экране с крупным масштабом панель уменьшается, чтобы влезть целиком.
        let wish = dpi as f32 / 96.0 * cfg.panel_scale as f32 / 100.0;
        let unit = wish.min((work.bottom - work.top) as f32 / (HEIGHT + 2.0 * MARGIN));
        let size = [WIDTH, HEIGHT].map(|v| ((v + 2.0 * MARGIN) * unit).ceil() as u32);
        let origin = match cfg.panel_place {
            Some(at) => seat(field(unit), size.map(|v| v as i32), at),
            None => (work.right - size[0] as i32, work.bottom - size[1] as i32),
        };
        let mut animate = BOOL(1);
        let _ = SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, Some(&raw mut animate as _), Default::default());

        let window = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOREDIRECTIONBITMAP,
            w!("STATIC"),
            &windows::core::HSTRING::from(tr("Откат")),
            WS_POPUP,
            origin.0,
            origin.1,
            size[0] as i32,
            size[1] as i32,
            None,
            None,
            None,
            None,
        )?;
        SetWindowLongPtrW(window, GWLP_WNDPROC, crate::window_proc as *const () as isize);
        // Просим Windows не показывать панель в записи экрана: иначе она преломляла бы саму себя.
        // До Windows 10 2004 на её месте записался бы чёрный прямоугольник, поэтому там не просим,
        // и стекло застывает на кадре, снятом до открытия.
        let live = windows_build() >= 19041 && SetWindowDisplayAffinity(window, WDA_EXCLUDEFROMCAPTURE).is_ok();
        PANEL.store(if live { 3 } else { 1 }, Relaxed);
        let under = main.clone();
        thread::spawn(|| video::lens(under));

        let graphics = Graphics::new(window, size, unit, &home.adapter).inspect_err(|_| {
            PANEL.store(0, Relaxed);
            let _ = DestroyWindow(window);
        })?;
        let _ = ShowWindow(window, if front { SW_SHOW } else { SW_SHOWNOACTIVATE });
        if front {
            let _ = SetForegroundWindow(window);
        }
        Ok(Self {
            window,
            unit,
            origin,
            cfg,
            screens,
            sizes: displays.iter().map(|d| d.size()).collect(),
            main,
            page,
            rows: vec![],
            top: 0,
            stale: true,
            exact: false,
            listen: None,
            typing: None,
            grip: None,
            turn: 1.0,
            held: None,
            drag: None,
            hover: None,
            focus: None,
            light: -2.2,
            shown: Bead::default(),
            day: 0.0,
            bright: false,
            beads: vec![],
            last: now(),
            animate: animate.as_bool(),
            live,
            active: false,
            graphics,
        })
    }

    /// Рисует кадр. Ok(false) — пользователь ушёл в другое окно, панель пора закрыть.
    pub unsafe fn frame(&mut self) -> Result<bool> {
        let foreground = GetForegroundWindow() == self.window;
        if PICKING.load(Relaxed) {
            self.active = false; // впереди наше же окно выбора папки; ждём, пока вернёмся
        }
        if self.active && !foreground && !self.cfg.pinned {
            return Ok(false);
        }
        self.active |= foreground;
        PLACING.store(self.page == Page::Look, Relaxed);
        VOLTAGE.store(self.page == Page::Volts, Relaxed);
        if !foreground && !self.under_mouse() {
            // Закреплённая панель, которой никто не занят, не должна отнимать видеокарту у игры.
            // Десяти кадров в секунду ей хватает, и экран под стеклом нужен только к ним.
            self.hover = None;
            let left = self.last + SEC / 10 - now();
            if left > 0 && self.shown.at > 0.99 {
                MsgWaitForMultipleObjectsEx(None, (left * 1000 / SEC) as u32 + 1, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
                return Ok(true);
            }
            stay_on_top(self.window);
            if self.live {
                PANEL.store(5, Relaxed);
            }
        } else if self.live {
            PANEL.fetch_or(2, Relaxed);
        }
        let exact = frames::ready();
        self.stale |= replace(&mut self.exact, exact) != exact;
        // Показания датчиков меняются раз в секунду, громкость — всё время.
        let every = match self.page {
            Page::Volts | Page::More => SEC,
            Page::Tune(..) => SEC / 10,
            _ => i64::MAX,
        };
        self.stale |= now() / every != self.last / every;
        if self.held.is_none() {
            let cfg = CONFIG.lock().unwrap().clone(); // настройки могли поменять в меню или в otkat.ini
            if cfg != replace(&mut self.cfg, cfg.clone()) || replace(&mut self.stale, false) {
                self.rows = if self.page == Page::Main { vec![] } else { rows(self.page, &cfg) };
            }
        }

        let time = now();
        let dt = ((time - self.last) as f32 / SEC as f32).min(0.05);
        self.last = time;
        let mut beads = vec![];
        for shape in self.shapes() {
            // Новая капля появляется набухшей и опадает. При открытии панели все уже спокойно лежат на местах.
            let press = if self.shown.at > 0.9 { 1.0 } else { 0.0 };
            let mut bead = self.bead(shape.part).unwrap_or(Bead { at: shape.x, press, speed: 0.0 });
            let held = self.held == Some(shape.part);
            bead.step(shape.x, held, dt);
            if !self.animate {
                bead = Bead { at: shape.x, speed: 0.0, press: held as u8 as f32 };
            }
            beads.push((shape.part, bead));
        }
        self.beads = beads;
        self.shown.step(1.0, false, dt);
        self.turn += (1.0 - self.turn) * (1.0 - (-12.0 * dt).exp());
        if !self.animate {
            (self.shown.at, self.turn) = (1.0, 1.0);
        }
        self.light += (self.wanted_light() - self.light) * (1.0 - (-6.0 * dt).exp());

        // Порог с запасом в обе стороны, чтобы стекло не мигало на пёстрой картинке.
        let brightness = self.graphics.brightness()?;
        self.bright = brightness > if self.bright { 0.45 } else { 0.58 };
        let day = self.bright as u8 as f32;
        // Пока панель проступает, тон выбираем сразу; потом меняем плавно.
        let settled = self.animate && self.shown.at > 0.9;
        self.day += (day - self.day) * if settled { 1.0 - (-14.0 * dt).exp() } else { 1.0 };

        self.graphics.canvas.fade = self.turn;
        self.paint()?;
        self.graphics.draw(&self.describe())
    }

    unsafe fn under_mouse(&self) -> bool {
        let mut mouse = POINT::default();
        let _ = GetCursorPos(&mut mouse);
        let at = |mouse: i32, origin: i32| (mouse - origin) as f32 / self.unit - MARGIN;
        (Rect { x: 0.0, y: 0.0, w: WIDTH, h: HEIGHT }).has((at(mouse.x, self.origin.0), at(mouse.y, self.origin.1)))
    }

    /// Свет падает со стороны курсора, и блики поворачиваются вслед за ним.
    unsafe fn wanted_light(&self) -> f32 {
        let mut mouse = POINT::default();
        let _ = GetCursorPos(&mut mouse);
        let x = mouse.x as f32 - self.origin.0 as f32 - (MARGIN + WIDTH / 2.0) * self.unit;
        let y = mouse.y as f32 - self.origin.1 as f32 - (MARGIN + HEIGHT / 2.0) * self.unit;
        let angle = y.atan2(x);
        // Поворачиваем кратчайшим путём, без оборота через ±180°.
        self.light + (angle - self.light + std::f32::consts::PI).rem_euclid(std::f32::consts::TAU)
            - std::f32::consts::PI
    }

    // --- раскладка -----------------------------------------------------------------------------

    /// Что есть на странице, в порядке обхода клавишей Tab.
    fn parts(&self) -> Vec<Part> {
        if self.page != Page::Main {
            let live = |i: &usize| !dead(&self.rows[*i].kind);
            return [Back].into_iter().chain((0..self.rows.len()).filter(live).map(Line)).chain([Pin]).collect();
        }
        let mut all = vec![Save, Record, Short, Shrink, Seconds, Mbps, Fps];
        if self.screens.len() > 1 {
            all.extend((0..self.screens.len()).map(Screen));
        }
        all.extend([Sound, Mic, Clips, Exit, More, Pin]);
        all
    }

    /// Тянут ли этот элемент, а не нажимают.
    fn slider(&self, part: Part) -> bool {
        match part {
            Line(i) => matches!(self.rows.get(i), Some(Row { kind: Kind::Slide(..), .. })),
            part => matches!(part, Seconds | Mbps),
        }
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
            Screen(i) => self.tile(i),
            Sound => row(494.0, 34.0),
            Mic => row(532.0, 34.0),
            Clips => Rect { x: PAD, y: 592.0, w: HALF, h: 46.0 },
            Exit => Rect { x: WIDTH - PAD - HALF, y: 592.0, w: HALF, h: 46.0 },
            More => head(WIDTH - PAD - 60.0),
            Pin => head(WIDTH - PAD - 26.0),
            Back => Rect { x: PAD, y: 18.0, w: INNER - 40.0, h: 34.0 },
            Line(i) => self.line(i).unwrap_or(Rect { x: 0.0, y: 0.0, w: 0.0, h: 0.0 }),
        }
    }

    /// Место строки на странице настроек. None — она прокручена за край. Прокрутка идёт целыми строками,
    /// поэтому разрезанных пополам не бывает.
    fn line(&self, i: usize) -> Option<Rect> {
        // Сколько места занимает строка и сколько оставляет под собой.
        let size = |i: usize| match self.rows[i].kind {
            Kind::Head => (30.0, 2.0),
            Kind::Section(..) => (48.0, 5.0),
            Kind::Slide(..) => (56.0, 6.0),
            Kind::Clip(..) => (58.0, 6.0),
            Kind::Picture(..) => (INNER * 9.0 / 16.0, 10.0),
            Kind::Range => (30.0, 4.0),
            Kind::Chart(_) => (120.0, 10.0),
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

    /// Экраны нарисованы в своих пропорциях, чтобы их было легко узнать.
    fn tile(&self, i: usize) -> Rect {
        let wide = |(w, h): &(u32, u32)| (30.0 * *w as f32 / *h as f32).clamp(24.0, 64.0);
        let gaps = 8.0 * (self.sizes.len() - 1) as f32;
        let squeeze = ((INNER - 110.0 - gaps) / self.sizes.iter().map(wide).sum::<f32>()).min(1.0);
        let right: f32 = self.sizes[i + 1..].iter().map(|s| wide(s) * squeeze + 8.0).sum();
        let w = wide(&self.sizes[i]) * squeeze;
        Rect { x: WIDTH - PAD - right - w, y: 451.0, w, h: 30.0 }
    }

    /// Какие капли лежат на странице.
    fn shapes(&self) -> Vec<Shape> {
        let c = &self.cfg;
        let whole = |part, radius, rim, lift| {
            let r = self.rect(part);
            Shape { part, x: r.x + r.w / 2.0, y: r.y + r.h / 2.0, half: (r.w / 2.0, r.h / 2.0), radius, rim, lift }
        };
        let small = |part, x, y, half: (f32, f32), rim, lift| Shape {
            part,
            x,
            y: self.rect(part).y + y,
            half,
            radius: half.1,
            rim,
            lift,
        };
        let thumb = |part, at: f32| small(part, LEFT + at * (RIGHT - LEFT), TRACK, THUMB, 13.0, 0.09);
        if self.page != Page::Main {
            let shape = |i: usize| match self.rows[i].kind {
                Kind::Switch(on, _) => {
                    let x = SWITCH + if on { 42.0 } else { 20.0 };
                    Some(small(Line(i), x, 18.0, (17.0, 12.5), 12.0, 0.09))
                }
                Kind::Do(_) => Some(whole(Line(i), 18.0, 10.0, 0.0)),
                Kind::Slide(at, ..) => Some(thumb(Line(i), at(c))),
                _ => None,
            };
            return (0..self.rows.len()).filter(|i| self.line(*i).is_some()).filter_map(shape).collect();
        }
        let fps = SEGMENTS + SEGMENT * (0.5 + 2.0 * position(&FPS, c.fps));
        let mut all = vec![
            whole(Save, 26.0, 13.0, 0.0),
            whole(Record, 26.0, 13.0, 0.0),
            whole(Short, 20.0, 11.0, 0.0),
            whole(Shrink, 20.0, 11.0, 0.0),
            thumb(Seconds, position(&SECONDS, c.seconds)),
            thumb(Mbps, position(&MBPS, c.mbps)),
            whole(Clips, 23.0, 12.0, 0.0),
            whole(Exit, 23.0, 12.0, 0.0),
            small(Fps, fps, 18.0, (27.0, 16.0), 7.0, 0.03),
        ];
        if self.screens.len() > 1 {
            let chosen = c.chosen(&self.screens, &self.main);
            let on = (0..self.screens.len()).filter(|i| chosen.contains(&self.screens[*i]));
            all.extend(on.map(|i| whole(Screen(i), 8.0, 7.0, 0.03)));
        }
        all
    }

    fn bead(&self, part: Part) -> Option<Bead> {
        self.beads.iter().find(|(p, _)| *p == part).map(|(_, bead)| *bead)
    }

    fn describe(&self) -> Frame {
        let u = self.unit;
        let shown = self.shown.at.clamp(0.0, 1.0);
        let scale = 0.94 + 0.06 * shown;
        let middle = ((MARGIN + WIDTH / 2.0) * u, (MARGIN + HEIGHT / 2.0) * u);
        let mut drops = [[[0.0; 4]; 3]; DROPS];
        for (drop, shape) in drops.iter_mut().zip(self.shapes()) {
            let bead = self.bead(shape.part).unwrap_or_default();
            // Широкую кнопку не увеличиваем: надпись ушла бы за край.
            let wide = shape.half.0 > 60.0;
            let half =
                if wide { (shape.half.0 - 2.0 * bead.press, shape.half.1 - bead.press) } else { bead.half(shape.half) };
            let zoom = if wide { 0.0 } else { 0.22 * bead.press };
            let (x, y) = ((MARGIN + bead.at) * u, (MARGIN + shape.y) * u);
            let (x, y) = (middle.0 + (x - middle.0) * scale, middle.1 + (y - middle.1) * scale);
            let u = u * scale;
            *drop = [
                [x, y, half.0 * u, half.1 * u],
                [bead.press, shape.rim * u, shape.lift, zoom],
                [shape.radius * u * half.1 / shape.half.1, 0.0, 0.0, 0.0],
            ];
        }
        Frame {
            window: [0.0; 2], // размеры окна и экрана допишет Graphics
            origin: [self.origin.0 as f32, self.origin.1 as f32],
            screen: [0.0; 2],
            unit: u,
            index: if self.cfg.matte { self.cfg.frost as f32 / -100.0 } else { self.cfg.refraction },
            panel: [middle.0, middle.1, WIDTH / 2.0 * u, HEIGHT / 2.0 * u],
            light: [self.light.cos(), self.light.sin()],
            shown,
            day: self.day,
            drops,
        }
    }

    // --- мышь и клавиатура ---------------------------------------------------------------------

    pub unsafe fn message(&mut self, msg: &MSG) -> Option<Action> {
        let at = |v: isize| (v as i16 as f32 / self.unit) - MARGIN;
        let mouse = (at(msg.lParam.0), at(msg.lParam.0 >> 16));
        let part = self.parts().into_iter().find(|p| self.rect(*p).has(mouse));
        match msg.message {
            WM_MOUSEMOVE => {
                self.hover = part;
                if let Some(((x, y), _)) = self.drag {
                    self.travel(x, y);
                } else if let Some(start) = self.grip {
                    self.pull(start, mouse.0);
                } else if let Some(p) = self.held.filter(|p| self.slider(*p)) {
                    self.slide(p, mouse.0);
                }
            }
            WM_MOUSEWHEEL if self.page != Page::Main => self.scroll(-((msg.wParam.0 >> 16) as i16 as i32) / 60),
            WM_LBUTTONDOWN => {
                self.deafen();
                SetCapture(self.window);
                self.focus = None;
                self.held = part;
                match part {
                    Some(Line(i)) if matches!(self.rows.get(i)?.kind, Kind::Range) => {
                        // Берёмся за тот край, который ближе.
                        let start = clips::EDIT.lock().unwrap().as_ref().is_some_and(|edit| {
                            let at = |seconds| place_of(edit, seconds);
                            (mouse.0 - at(edit.start)).abs() < (mouse.0 - at(edit.end)).abs()
                        });
                        self.grip = Some(start);
                        self.pull(start, mouse.0);
                    }
                    Some(p) if self.slider(p) => self.slide(p, mouse.0),
                    Some(Fps) => self.cfg.fps = FPS[third(mouse.0)?],
                    Some(_) => {}
                    None if (Rect { x: 0.0, y: 0.0, w: WIDTH, h: HEIGHT }).has(mouse) => {
                        let mut p = POINT::default();
                        GetCursorPos(&mut p).ok()?;
                        self.drag = Some(((p.x - self.origin.0, p.y - self.origin.1), self.origin));
                    }
                    None if self.cfg.pinned => {}
                    None => return Some(Action::Close), // щелчок по тени — это мимо панели
                }
            }
            WM_LBUTTONUP => {
                let _ = ReleaseCapture();
                if self.drag.take().is_some_and(|(_, from)| from != self.origin) {
                    let at = place(field(self.unit), self.graphics.size.map(|v| v as i32), self.origin);
                    self.cfg.panel_place = Some(at);
                    return Some(Action::Apply(self.cfg.clone().into()));
                }
                let held = self.held.take()?;
                if self.grip.take().is_some() {
                    return None;
                }
                if self.slider(held) || held == Fps {
                    return Some(Action::Apply(self.cfg.clone().into()));
                }
                // У выбора из нескольких значений левая стрелка листает назад, остальная строка — вперёд.
                let back = mouse.0 >= STEPPER && mouse.0 < STEPPER + 75.0;
                return if part == Some(held) { self.press(held, if back { -1 } else { 1 }) } else { None };
            }
            WM_KEYDOWN if self.typing.is_some() => match VIRTUAL_KEY(msg.wParam.0 as u16) {
                VK_ESCAPE => self.typing = None,
                VK_RETURN => {
                    self.stale = true;
                    return self.typing.take().map(|name| Action::Clip(clips::Act::Rename(name)));
                }
                VK_BACK => drop(self.typing.as_mut()?.pop()),
                _ => drop(TranslateMessage(msg)), // дальше придёт WM_CHAR с самой буквой
            },
            WM_CHAR => {
                let letter =
                    char::from_u32(msg.wParam.0 as u32).filter(|c| !c.is_control() && !r#"<>:"/\|?*"#.contains(*c));
                if let (Some(letter), Some(name)) = (letter, &mut self.typing)
                    && name.chars().count() < 100
                {
                    name.push(letter);
                }
            }
            WM_KEYDOWN | WM_SYSKEYDOWN => {
                let key = VIRTUAL_KEY(msg.wParam.0 as u16);
                return if self.listen.is_some() { self.hear(key) } else { self.key(key) };
            }
            _ => {}
        }
        None
    }

    fn press(&mut self, part: Part, by: i32) -> Option<Action> {
        match part {
            Save => return Some(Action::Save),
            Record => return Some(Action::Record),
            Short => return Some(Action::Short),
            Shrink => return Some(Action::Shrink),
            Clips => self.open_page(Page::Clips),
            Exit => return Some(Action::Exit),
            Pin => {
                self.cfg.pinned = !self.cfg.pinned;
                return Some(Action::Apply(self.cfg.clone().into()));
            }
            More => self.open_page(Page::More),
            Sound => self.open_page(Page::Sound),
            Mic => self.open_page(Page::Mic),
            Back => self.open_page(self.page.parent()),
            Screen(i) => {
                self.cfg.flip_screen(&self.screens[i], &self.screens, &self.main);
                return Some(Action::Apply(self.cfg.clone().into()));
            }
            Line(i) => {
                self.stale = true;
                match &self.rows.get(i)?.kind {
                    Kind::Section(n, _) => {
                        // Раскрытый раздел встаёт наверх, чтобы было видно, что внутри.
                        let n = *n;
                        settings::unfold(n);
                        self.rows = rows(self.page, &self.cfg);
                        let at = self.rows.iter().position(|row| matches!(row.kind, Kind::Section(m, _) if m == n));
                        self.beads.clear();
                        self.top = 0;
                        while settings::OPEN.load(Relaxed) == n
                            && at.is_some_and(|at| self.top < at)
                            && self.line(self.rows.len() - 1).is_none()
                        {
                            self.top += 1;
                        }
                        self.focus = self.focus.and(at).map(Line);
                        self.turn = 0.35;
                    }
                    Kind::Switch(_, action) | Kind::Do(action) => return Some(action.clone()),
                    Kind::Pick(values, now) => {
                        let next = (*now as i32 + by).rem_euclid(values.len() as i32);
                        return Some(values[next as usize].1.clone());
                    }
                    Kind::Open(page, _) => {
                        let page = *page;
                        self.open_page(page);
                    }
                    Kind::Key(_) => {
                        self.listen = Some(i);
                        silence(&self.cfg); // иначе нынешние сочетания сработают, а не выберутся
                    }
                    Kind::Clip(_, _, page) => {
                        let page = *page;
                        self.open_page(page);
                    }
                    Kind::Step(_, back, forward) => {
                        return Some(if by < 0 { back.clone() } else { forward.clone() });
                    }
                    Kind::Input(name) => self.typing = Some(name.clone()),
                    _ => {}
                }
            }
            Seconds | Mbps | Fps => {}
        }
        None
    }

    pub fn open_page(&mut self, page: Page) {
        self.deafen();
        match page {
            // После ролика список не перечитываем: номера в нём должны остаться прежними, пока его смотрят.
            Page::Clips if !matches!(self.page, Page::Clip(_)) => clips::scan(),
            Page::Clip(i) => clips::open(i),
            _ => {}
        }
        let from = replace(&mut self.page, page);
        self.rows = if page == Page::Main { vec![] } else { rows(page, &self.cfg) };
        (self.turn, self.top) = (0.0, 0);
        self.beads.clear();
        // С клавиатуры попадаем на первую строку, а при возврате — туда, откуда ушли.
        let came =
            self.rows.iter().position(|row| matches!(row.kind, Kind::Open(p, _) | Kind::Clip(_, _, p) if p == from));
        let first = *self.parts().get(1).unwrap_or(&Back);
        self.focus = self.focus.map(|_| match (page, from) {
            (Page::Main, Page::Sound) => Sound,
            (Page::Main, Page::Mic) => Mic,
            (Page::Main, Page::Clips) => Clips,
            (Page::Main, Page::Quit) => Exit,
            (Page::Main, _) => More,
            _ => came.map_or(first, Line),
        });
    }

    /// Перестаёт ждать имя или новое сочетание и возвращает прежние.
    fn deafen(&mut self) {
        self.typing = None;
        if self.listen.take().is_some() {
            let cfg = CONFIG.lock().unwrap().clone();
            register(&cfg);
        }
    }

    /// Клавиша нажата, пока строка ждёт новое сочетание.
    unsafe fn hear(&mut self, key: VIRTUAL_KEY) -> Option<Action> {
        let held = |keys: &[VIRTUAL_KEY]| keys.iter().any(|key| GetKeyState(key.0 as i32) < 0) as u32;
        let mods =
            held(&[VK_MENU]) | held(&[VK_CONTROL]) << 1 | held(&[VK_SHIFT]) << 2 | held(&[VK_LWIN, VK_RWIN]) << 3;
        let text = match key {
            VK_ESCAPE => None,
            VK_BACK => Some(String::new()),
            // Нажат пока только Ctrl или Alt, либо такое сочетание не годится. Ждём дальше.
            _ => Some(hotkey_text(mods, key.0 as u32)?),
        };
        let mut cfg = self.cfg.clone();
        if let (Some(text), Kind::Key(place)) = (text, &self.rows.get(self.listen?)?.kind) {
            *place(&mut cfg) = text;
        }
        self.deafen();
        (cfg != self.cfg).then_some(Action::Apply(cfg.into()))
    }

    unsafe fn key(&mut self, key: VIRTUAL_KEY) -> Option<Action> {
        let by = match key {
            VK_F4 if GetKeyState(VK_MENU.0 as i32) < 0 => return Some(Action::Close),
            VK_ESCAPE if self.page != Page::Main => {
                self.open_page(self.page.parent());
                return None;
            }
            VK_ESCAPE => return Some(Action::Close),
            VK_TAB => {
                let parts = self.parts();
                let step = if GetKeyState(VK_SHIFT.0 as i32) < 0 { parts.len() - 1 } else { 1 };
                let i = parts.iter().position(|p| Some(*p) == self.focus);
                let next = parts[i.map_or(0, |i| (i + step) % parts.len())];
                self.focus = Some(next);
                if let Line(i) = next {
                    self.top = self.top.min(i);
                    while self.line(i).is_none() {
                        self.top += 1; // выбранная строка всегда на виду
                    }
                }
                return None;
            }
            VK_SPACE | VK_RETURN => {
                let part = self.focus?;
                return self.press(part, 1);
            }
            VK_PRIOR | VK_NEXT => {
                self.scroll(if key == VK_NEXT { 8 } else { -8 });
                return None;
            }
            VK_LEFT | VK_DOWN => -1,
            VK_RIGHT | VK_UP => 1,
            _ => return None,
        };
        if let Some(Line(i)) = self.focus {
            if let Kind::Slide(at, set, _) = &self.rows.get(i)?.kind {
                let to = (at(&self.cfg) + by as f32 * 0.05).clamp(0.0, 1.0);
                set(&mut self.cfg, to);
                return Some(Action::Apply(self.cfg.clone().into()));
            }
            let pick = matches!(self.rows.get(i)?.kind, Kind::Pick(..) | Kind::Step(..));
            return if pick { self.press(Line(i), by) } else { None };
        }
        let c = &mut self.cfg;
        match self.focus? {
            Seconds => c.seconds = shift(&SECONDS, c.seconds, by),
            Mbps => c.mbps = shift(&MBPS, c.mbps, by),
            Fps => c.fps = shift(&FPS, c.fps, by),
            _ => return None,
        }
        Some(Action::Apply(self.cfg.clone().into()))
    }

    /// Тянет край куска на полосе.
    fn pull(&mut self, start: bool, x: f32) {
        let length = clips::EDIT.lock().unwrap().as_ref().and_then(|e| Some(e.movie.as_ref()?.seconds)).unwrap_or(0.0);
        let to = ((x - PAD) / INNER).clamp(0.0, 1.0) as f64 * length;
        clips::act(if start { clips::Act::Start(to) } else { clips::Act::End(to) });
        self.stale = true;
    }

    fn slide(&mut self, part: Part, x: f32) {
        let at = ((x - LEFT) / (RIGHT - LEFT)).clamp(0.0, 1.0);
        let pick = |values: &[u32]| values[(at * (values.len() - 1) as f32).round() as usize];
        match part {
            Seconds => self.cfg.seconds = pick(&SECONDS),
            Mbps => self.cfg.mbps = pick(&MBPS),
            Line(i) => {
                if let Some(Row { kind: Kind::Slide(_, set, _), .. }) = self.rows.get(i) {
                    set(&mut self.cfg, at);
                }
            }
            _ => {}
        }
    }

    unsafe fn travel(&mut self, dx: i32, dy: i32) {
        let mut mouse = POINT::default();
        let Ok(()) = GetCursorPos(&mut mouse) else {
            return;
        };
        let field = field(self.unit);
        let [w, h] = self.graphics.size.map(|v| v as i32);
        let fit = |at: i32, from: i32, to: i32| at.clamp(from, to.max(from));
        self.origin = (fit(mouse.x - dx, field.left, field.right - w), fit(mouse.y - dy, field.top, field.bottom - h));
        let _ = SetWindowPos(
            self.window,
            None,
            self.origin.0,
            self.origin.1,
            0,
            0,
            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }

    // --- надписи и дорожки ---------------------------------------------------------------------

    unsafe fn paint(&self) -> Result<()> {
        let g = &self.graphics;
        g.canvas.target.BeginDraw();
        g.canvas.target.Clear(None);
        match self.page {
            Page::Main => self.paint_main(),
            _ => self.paint_page(),
        }
        self.paint_pin();
        if self.page == Page::Main {
            let (r, on) = (self.rect(More), self.hover == Some(More));
            if on {
                g.canvas.block(r, 8.0, self.ink(), 0.12);
            }
            let r = Rect { x: r.x + 3.0, y: r.y + 3.0, w: 22.0, h: 22.0 };
            icon::draw(&g.canvas, Icon::Gear, r, self.ink(), if on { 1.0 } else { 0.85 }, 1.5, 1.0);
        }
        if let Some(part) = self.focus {
            let r = self.rect(part);
            let r = Rect { x: r.x - 7.0, y: r.y - 3.0, w: r.w + 14.0, h: r.h + 6.0 };
            g.canvas.frame(r, 18.0, self.ink(), 0.95, 2.0);
        }
        g.canvas.target.EndDraw(None, None)
    }

    /// Булавка: у закреплённой панели воткнута прямо, у обычной лежит наискосок.
    unsafe fn paint_pin(&self) {
        let (c, ink, r) = (&self.graphics.canvas, self.ink(), self.rect(Pin));
        if self.cfg.pinned {
            c.block(r, 8.0, ink, 0.2);
        }
        let alpha = if self.cfg.pinned || self.hover == Some(Pin) { 1.0 } else { 0.8 };
        let turn = if self.cfg.pinned { 0.0 } else { std::f32::consts::FRAC_PI_4 };
        let at = |(x, y): (f32, f32)| {
            (r.x + 14.0 + x * turn.cos() - y * turn.sin(), r.y + 14.0 + x * turn.sin() + y * turn.cos())
        };
        let head = [(-3.0, -8.0), (-3.0, -1.5), (-5.5, 2.0), (5.5, 2.0), (3.0, -1.5), (3.0, -8.0)].map(at);
        c.line(&head, ink, alpha, 1.6);
        c.line(&[(-4.5, -8.0), (4.5, -8.0)].map(at), ink, alpha, 1.6);
        c.line(&[(0.0, 2.0), (0.0, 8.5)].map(at), ink, alpha, 1.6);
    }

    unsafe fn paint_main(&self) {
        let g = &self.graphics;
        let c = &self.cfg;
        let ink = self.ink();
        let began = RECORDING.load(Relaxed);
        let lit = |part| if self.hover == Some(part) { 1.0 } else { 0.85 };

        let status = status();
        let (dot, alpha) = if status.is_ok() { (RED, 1.0) } else { (ink, 0.45) };
        g.canvas.fill(PAD, 30.0, 11.0, 11.0, dot, alpha);
        g.text(ink, "Откат", Font::Title, LEADING, Rect { x: PAD + 21.0, y: 21.0, w: 160.0, h: 28.0 }, 1.0);
        let game = game::name(i64::MAX).unwrap_or_default();
        let (word, why) = match &status {
            _ if idle() => ("Жду игру", "Съёмка включится сама."),
            Ok(_) if began != 0 => ("Идёт запись", game.as_str()),
            Ok(_) => ("Повтор наготове", game.as_str()),
            Err(why) if why.is_empty() => ("Запускаюсь…", ""),
            Err(why) => ("Экран не снимается", why.as_str()),
        };
        g.text(ink, word, Font::Small, TRAILING, Rect { x: PAD + 100.0, y: 21.0, w: INNER - 172.0, h: 28.0 }, 0.85);
        g.text(ink, why, Font::Small, LEADING, Rect { x: PAD, y: 49.0, w: INNER, h: 20.0 }, 0.85);

        // Кнопка говорит, сколько именно сохранится, если нажать прямо сейчас.
        let (kept, count) = {
            let tracks = TRACKS.lock().unwrap();
            let kept = tracks.iter().map(|t| t.video.lock().unwrap().length()).max();
            (kept.unwrap_or(0) / SEC, tracks.len().max(1) as u32)
        };
        let label = if SAVING.load(Relaxed) {
            "Сохраняю…".into()
        } else if kept == 0 {
            "Пока нечего сохранять".into()
        } else if kept >= c.seconds as i64 {
            format!("Сохранить {}", human(c.seconds))
        } else {
            format!("Сохранить {}", clock(kept))
        };
        let press = |part| if self.hover == Some(part) { 0.1 } else { 0.06 };
        let r = self.rect(Save);
        g.canvas.fill(r.x, r.y, r.w, r.h, ink, press(Save));
        g.text(ink, &label, Font::Button, LEADING, Rect { x: r.x + 24.0, w: 220.0, ..r }, 1.0);
        // Длинное сочетание рядом с надписью не поместится; его видно в меню.
        if kept > 0 && c.hotkey.len() <= 18 {
            g.text(ink, &c.hotkey, Font::Small, TRAILING, Rect { w: r.w - 24.0, ..r }, 1.0);
        }

        let r = self.rect(Record);
        g.canvas.fill(r.x, r.y, r.w, r.h, ink, press(Record));
        let (label, x) = if began == 0 {
            g.canvas.fill(r.x + 24.0, r.y + r.h / 2.0 - 6.0, 12.0, 12.0, RED, 1.0);
            ("Начать запись".into(), 46.0)
        } else {
            g.canvas.fill(r.x, r.y, r.w, r.h, DEEP, 0.75);
            (format!("Остановить {}", clock((now() - began) / SEC)), 24.0)
        };
        let ink_on = if began == 0 { ink } else { [1.0; 3] };
        g.text(ink_on, &label, Font::Button, LEADING, Rect { x: r.x + x, w: 210.0, ..r }, 1.0);
        if c.record.len() <= 12 {
            g.text(ink_on, &c.record, Font::Small, TRAILING, Rect { w: r.w - 24.0, ..r }, 1.0);
        }

        let shrink = if SHRINKING.load(Relaxed) {
            "Сжимаю…".into()
        } else {
            format!("Сжать до {} МБ", c.limit)
        };
        for (part, label) in [(Short, format!("Последние {}", human(c.short))), (Shrink, shrink)] {
            let r = self.rect(part);
            g.canvas.fill(r.x, r.y, r.w, r.h, ink, press(part));
            g.text(ink, &label, Font::Label, CENTER, r, 1.0);
        }

        // Красным на дорожке — то, что уже накоплено.
        let size = memory(c.seconds * c.mbps / 8 * count);
        self.track(Seconds, "Длина повтора", &format!("{}, до {size}", human(c.seconds)));
        let end = self.bead(Seconds).unwrap_or_default().at - PAD - TUCK;
        let full = (kept as f32 / c.seconds as f32).min(1.0) * end;
        g.canvas.fill(PAD, self.rect(Seconds).y + TRACK - 3.0, full.max(0.0), 6.0, RED, 1.0);

        self.track(Mbps, "Качество", &format!("{} Мбит/с", c.mbps));

        let r = self.rect(Fps);
        // Своё значение из otkat.ini между делениями не прочесть, поэтому пишем его словами.
        let own = if FPS.contains(&c.fps) { String::new() } else { format!(": {}", c.fps) };
        g.text(ink, &format!("Кадров в секунду{own}"), Font::Label, LEADING, r, 1.0);
        g.canvas.fill(SEGMENTS, r.y, 3.0 * SEGMENT, r.h, ink, 0.08);
        for (i, fps) in FPS.iter().enumerate() {
            let cell = Rect { x: SEGMENTS + i as f32 * SEGMENT, w: SEGMENT, ..r };
            g.text(ink, &fps.to_string(), Font::Value, CENTER, cell, if c.fps == *fps { 1.0 } else { 0.9 });
        }

        self.paint_screens();
        for (part, name, list) in [(Sound, "Звук", &c.sound), (Mic, "Микрофон", &c.mic)] {
            let r = self.rect(part);
            g.text(ink, name, Font::Label, LEADING, r, 1.0);
            g.text(
                ink,
                &settings::chosen(list),
                Font::Value,
                TRAILING,
                Rect { x: r.x + 84.0, w: r.w - 84.0 - 18.0, ..r },
                lit(part),
            );
            g.text(ink, "›", Font::Button, TRAILING, Rect { y: r.y - 2.0, ..r }, lit(part));
        }

        for (part, name, icon) in [(Clips, "Ролики", Icon::Film), (Exit, "Выход", Icon::Exit)] {
            let r = self.rect(part);
            g.canvas.fill(r.x, r.y, r.w, r.h, ink, press(part));
            // Значок и слово вместе стоят посередине кнопки.
            let wide = g.canvas.wide(&tr(name), &g.fonts[Font::Label as usize]).min(r.w - 60.0);
            let x = r.x + (r.w - wide - 30.0) / 2.0;
            icon::draw(&g.canvas, icon, Rect { x, y: r.y + 12.5, w: 21.0, h: 21.0 }, ink, 0.95, 1.5, 1.0);
            g.text(ink, name, Font::Label, LEADING, Rect { x: x + 30.0, w: wide + 4.0, ..r }, 1.0);
        }
    }

    unsafe fn paint_screens(&self) {
        let g = &self.graphics;
        let ink = self.ink();
        let row = Rect { x: PAD, y: 448.0, w: INNER, h: 36.0 };
        let size = |i: usize| format!("{}×{}", self.sizes[i].0, self.sizes[i].1);
        if self.screens.len() == 1 {
            g.text(ink, "Экран", Font::Label, LEADING, row, 1.0);
            return g.text(ink, &size(0), Font::Value, TRAILING, row, 1.0);
        }
        // Под курсором или под фокусом вместо общей надписи — размер экрана: так понятнее, который это.
        let aim = self.hover.into_iter().chain(self.focus).find_map(|p| if let Screen(i) = p { Some(i) } else { None });
        g.text(ink, &aim.map_or("Экраны".into(), size), Font::Label, LEADING, row, 1.0);
        let chosen = self.cfg.chosen(&self.screens, &self.main);
        for (i, name) in self.screens.iter().enumerate() {
            let r = self.tile(i);
            let on = chosen.contains(name);
            g.canvas.block(r, 8.0, ink, if on { 0.2 } else { 0.08 });
            g.text(ink, &(i + 1).to_string(), Font::Value, CENTER, r, if on { 1.0 } else { 0.9 });
        }
    }

    unsafe fn paint_page(&self) {
        let g = &self.graphics;
        let ink = self.ink();
        let lit = |part| if self.hover == Some(part) { 1.0 } else { 0.9 };
        g.text(ink, &format!("←  {}", tr(self.page.title())), Font::Title, LEADING, self.rect(Back), lit(Back));
        for (i, row) in self.rows.iter().enumerate() {
            let Some(r) = self.line(i) else { continue };
            let text = |w: f32| g.text(ink, &row.text, Font::Label, LEADING, Rect { w, ..r }, 1.0);
            match &row.kind {
                Kind::Section(n, about) => {
                    let open = settings::OPEN.load(Relaxed) == *n;
                    let lift = if self.hover == Some(Line(i)) { 0.13 } else { 0.06 };
                    g.canvas.block(r, 14.0, ink, if open { 0.18 } else { lift });
                    let small = Rect { x: r.x + 13.0, y: r.y + 13.0, w: 22.0, h: 22.0 };
                    icon::draw(&g.canvas, settings::SECTIONS[*n].0, small, ink, 0.95, 1.5, 1.0);
                    let name = Rect { x: r.x + 47.0, w: 140.0, ..r };
                    g.text(ink, &row.text, Font::Value, LEADING, name, 1.0);
                    if !open {
                        let value = Rect { x: r.x + 190.0, w: r.w - 190.0 - 34.0, ..r };
                        g.text(ink, about, Font::Small, TRAILING, value, 0.8);
                    }
                    // Уголок смотрит вниз у раскрытого раздела и вправо у свёрнутого.
                    let (x, y) = (r.x + r.w - 18.0, r.y + r.h / 2.0);
                    let mark = if open {
                        [(x - 5.0, y - 2.5), (x, y + 2.5), (x + 5.0, y - 2.5)]
                    } else {
                        [(x - 2.5, y - 5.0), (x + 2.5, y), (x - 2.5, y + 5.0)]
                    };
                    g.canvas.line(&mark, ink, 0.85, 1.6);
                }
                Kind::Slide(_, _, show) => self.track(Line(i), &row.text, &show(&self.cfg)),
                Kind::Head => g.text(ink, &row.text, Font::Value, LEADING, Rect { y: r.y + 3.0, ..r }, 1.0),
                Kind::Note => g.text(ink, &row.text, Font::Small, LEADING, r, 0.85),
                Kind::Value(value) => {
                    text(INNER - 90.0);
                    g.text(ink, value, Font::Value, TRAILING, r, 1.0);
                }
                Kind::Level(level) => {
                    text(120.0);
                    let line = Rect { x: r.x + 130.0, y: r.y + 15.0, w: r.w - 130.0, h: 6.0 };
                    g.canvas.fill(line.x, line.y, line.w, line.h, ink, 0.2);
                    // Ползёт по децибелам от −60 до 0, как у звукорежиссёров: так видна и тихая речь.
                    let part = (level.max(1e-6).log10() / 3.0 + 1.0).clamp(0.0, 1.0);
                    let color = if part > 0.97 { RED } else { ink };
                    g.canvas.fill(line.x, line.y, line.w * part, line.h, color, 0.9);
                }
                Kind::Switch(on, _) => {
                    text(SWITCH - PAD - 14.0);
                    g.canvas.fill(SWITCH, r.y + 2.0, 62.0, 32.0, ink, if *on { 0.8 } else { 0.2 });
                }
                Kind::Pick(values, now) => {
                    text(STEPPER - PAD - 8.0);
                    let cell = Rect { x: STEPPER, w: 150.0, ..r };
                    let arrows = Rect { y: r.y - 2.0, ..cell };
                    g.text(ink, "‹", Font::Button, LEADING, arrows, lit(Line(i)));
                    g.text(ink, &values[*now].0, Font::Value, CENTER, cell, lit(Line(i)));
                    g.text(ink, "›", Font::Button, TRAILING, arrows, lit(Line(i)));
                }
                Kind::Key(place) => {
                    text(STEPPER - PAD - 8.0);
                    let mut keys = place(&mut self.cfg.clone()).clone();
                    if self.listen == Some(i) {
                        keys = "нажмите клавиши".into();
                    } else if keys.is_empty() {
                        keys = "нет".into();
                    }
                    let cell = Rect { x: STEPPER, y: r.y + 2.0, w: 150.0, h: 32.0 };
                    g.canvas.block(cell, 8.0, ink, if self.listen == Some(i) { 0.2 } else { 0.1 });
                    g.text(ink, &keys, Font::Value, CENTER, cell, lit(Line(i)));
                }
                Kind::Open(page, about) => {
                    // Имена устройств длинные, а где справа пусто, места хватит любому названию.
                    let name = match page {
                        _ if about.is_empty() => r.w - 24.0,
                        Page::Tune(..) => 220.0,
                        _ => 140.0,
                    };
                    text(name);
                    let value = Rect { x: r.x + name, w: r.w - name - 18.0, ..r };
                    g.text(ink, about, Font::Value, TRAILING, value, lit(Line(i)));
                    g.text(ink, "›", Font::Button, TRAILING, Rect { y: r.y - 2.0, ..r }, lit(Line(i)));
                }
                Kind::Clip(path, about, _) => {
                    let lift = if self.hover == Some(Line(i)) { 0.12 } else { 0.05 };
                    g.canvas.block(r, 10.0, ink, lift);
                    let small = Rect { x: r.x + 5.0, y: r.y + 5.0, w: 85.0, h: 48.0 };
                    g.canvas.block(small, 7.0, ink, 0.12);
                    if let Some(picture) = view::picture(path, 0.0, 192) {
                        let _ = g.canvas.picture(&picture, small, 7.0);
                    }
                    let line = Rect { x: r.x + 100.0, y: r.y + 7.0, w: r.w - 108.0, h: 22.0 };
                    g.raw(ink, &row.text, line);
                    g.text(ink, about, Font::Small, LEADING, Rect { y: line.y + 22.0, ..line }, 0.85);
                }
                Kind::Picture(path, seconds) => {
                    g.canvas.block(r, 10.0, ink, 0.12);
                    match view::picture(path, *seconds, 688) {
                        Some(picture) => {
                            // Экран бывает и не 16:9: вписываем целиком.
                            let (w, h) = (picture.size.0 as f32, picture.size.1 as f32);
                            let k = (r.w / w).min(r.h / h);
                            let (w, h) = (w * k, h * k);
                            let inside = Rect { x: r.x + (r.w - w) / 2.0, y: r.y + (r.h - h) / 2.0, w, h };
                            let _ = g.canvas.picture(&picture, inside, 10.0);
                        }
                        None => g.text(ink, "Кадра пока нет", Font::Small, CENTER, r, 0.85),
                    }
                }
                Kind::Range => {
                    let edit = clips::EDIT.lock().unwrap();
                    let Some(edit) = &*edit else { continue };
                    let (from, to) = (place_of(edit, edit.start), place_of(edit, edit.end));
                    g.canvas.fill(r.x, r.y + 12.0, r.w, 6.0, ink, 0.2);
                    g.canvas.fill(from, r.y + 12.0, (to - from).max(6.0), 6.0, ink, 0.9);
                    for mark in edit.movie.iter().flat_map(|movie| &movie.marks) {
                        g.canvas.fill(place_of(edit, *mark) - 2.0, r.y + 2.0, 4.0, 7.0, RED, 1.0);
                    }
                    for x in [from, to] {
                        g.canvas.fill((x - 5.0).clamp(r.x, r.x + r.w - 10.0), r.y + 4.0, 10.0, 22.0, ink, 1.0);
                    }
                }
                Kind::Step(value, ..) => {
                    text(STEPPER - PAD - 8.0);
                    let cell = Rect { x: STEPPER, w: 150.0, ..r };
                    let arrows = Rect { y: r.y - 2.0, ..cell };
                    g.text(ink, "‹", Font::Button, LEADING, arrows, lit(Line(i)));
                    g.text(ink, value, Font::Value, CENTER, cell, lit(Line(i)));
                    g.text(ink, "›", Font::Button, TRAILING, arrows, lit(Line(i)));
                }
                Kind::Input(name) => {
                    let cell = Rect { y: r.y + 2.0, h: 32.0, ..r };
                    let typed = self.typing.as_ref().map(|name| {
                        // Длинное имя прокручиваем: видно то, что вписывают.
                        let skip = name.chars().count().saturating_sub(36);
                        name.chars().skip(skip).collect::<String>() + "▏"
                    });
                    g.canvas.block(cell, 8.0, ink, if typed.is_some() { 0.2 } else { 0.1 });
                    let inside = Rect { x: r.x + 12.0, w: r.w - 24.0, ..cell };
                    g.raw(ink, typed.as_ref().unwrap_or(name), inside);
                }
                Kind::Chart(lines) => {
                    g.canvas.block(r, 10.0, ink, 0.08);
                    let top = lines.iter().flatten().fold(1.0f32, |top, v| top.max(*v)) * 1.1;
                    if lines.iter().all(|line| line.len() < 2) {
                        g.text(ink, "У старых замеров графика нет", Font::Small, CENTER, r, 0.85);
                    }
                    let inside = Rect { x: r.x + 10.0, y: r.y + 24.0, w: r.w - 20.0, h: r.h - 34.0 };
                    for (n, line) in lines.iter().enumerate() {
                        let name = ["раньше", "позже"][n];
                        let color = LINES[n];
                        if lines.len() == 2 {
                            let x = r.x + 10.0 + 80.0 * n as f32;
                            g.canvas.fill(x, r.y + 11.0, 12.0, 4.0, color, 1.0);
                            g.text(
                                ink,
                                name,
                                Font::Small,
                                LEADING,
                                Rect { x: x + 17.0, y: r.y + 3.0, w: 60.0, h: 20.0 },
                                0.9,
                            );
                        }
                        let step = inside.w / (line.len().max(2) - 1) as f32;
                        let at =
                            |(i, v): (usize, &f32)| (inside.x + i as f32 * step, inside.y + inside.h * (1.0 - v / top));
                        let points: Vec<_> = line.iter().enumerate().map(at).collect();
                        g.canvas.line(&points, color, 1.0, 2.0);
                    }
                    let mark = Rect { x: r.x, y: r.y + 3.0, w: r.w - 10.0, h: 20.0 };
                    g.text(ink, &format!("до {:.0} FPS", top / 1.1), Font::Small, TRAILING, mark, 0.85);
                }
                Kind::Do(_) => {
                    g.canvas.fill(r.x, r.y, r.w, r.h, ink, if self.hover == Some(Line(i)) { 0.1 } else { 0.06 });
                    g.text(ink, &row.text, Font::Label, CENTER, r, 1.0);
                }
            }
        }
        // Полоска справа показывает, что список длиннее страницы и где мы в нём.
        let count = self.rows.len() as f32;
        let seen = (0..self.rows.len()).filter(|i| self.line(*i).is_some()).count() as f32;
        if seen < count {
            let height = BOTTOM - TOP;
            g.canvas.fill(WIDTH - 12.0, TOP, 4.0, height, ink, 0.15);
            g.canvas.fill(WIDTH - 12.0, TOP + height * self.top as f32 / count, 4.0, height * seen / count, ink, 0.6);
        }
    }

    /// Цвет букв: белый на тёмном стекле, почти чёрный на светлом.
    fn ink(&self) -> [f32; 3] {
        [0.06, 0.06, 0.09].map(|dark| 1.0 + (dark - 1.0) * self.day)
    }

    unsafe fn track(&self, part: Part, name: &str, value: &str) {
        let g = &self.graphics;
        let ink = self.ink();
        let line = Rect { h: 22.0, ..self.rect(part) };
        g.text(ink, name, Font::Label, LEADING, line, 1.0);
        g.text(ink, value, Font::Value, TRAILING, line, 1.0);
        let y = line.y + TRACK - 3.0;
        g.canvas.fill(PAD, y, INNER, 6.0, ink, 0.22);
        let end = self.bead(part).unwrap_or_default().at - PAD - TUCK;
        g.canvas.fill(PAD, y, end.max(0.0), 6.0, ink, 0.6);
    }
}

impl Drop for Panel {
    fn drop(&mut self) {
        self.deafen();
        PLACING.store(false, Relaxed);
        VOLTAGE.store(false, Relaxed);
        PANEL.store(0, Relaxed);
        let _ = unsafe { DestroyWindow(self.window) };
    }
}

/// Где может лежать окно панели вместе с тенью: тень уходит за край. Дальше основного экрана не пускаем:
/// под панелью там нечего преломлять.
unsafe fn field(unit: f32) -> RECT {
    let edge = (MARGIN * unit) as i32;
    let (right, bottom) = (GetSystemMetrics(SM_CXSCREEN) + edge, GetSystemMetrics(SM_CYSCREEN) + edge);
    RECT { left: -edge, top: -edge, right, bottom }
}

/// Строка, которую нельзя ни нажать, ни выбрать.
fn dead(kind: &Kind) -> bool {
    matches!(kind, Kind::Head | Kind::Note | Kind::Value(_) | Kind::Level(_) | Kind::Picture(..) | Kind::Chart(_))
}

/// Где на полосе куска этот момент ролика.
fn place_of(edit: &clips::Edit, seconds: f64) -> f32 {
    let length = edit.movie.as_ref().map_or(1.0, |movie| movie.seconds.max(0.1));
    PAD + INNER * (seconds / length).clamp(0.0, 1.0) as f32
}

/// Линии на графике сравнения: прежний замер и новый. Видны и на тёмном стекле, и на светлом.
const LINES: [[f32; 3]; 2] = [[0.95, 0.6, 0.15], [0.2, 0.6, 1.0]];

/// Место значения на шкале с делениями, 0…1. Значения из otkat.ini могут стоять и между делениями.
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
    let i = (position(marks, value) * last as f32).round() as i32 + by;
    marks[i.clamp(0, last) as usize]
}

fn third(x: f32) -> Option<usize> {
    (x >= SEGMENTS).then(|| (((x - SEGMENTS) / SEGMENT) as usize).min(2))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Без этого ошибка в шейдере всплыла бы только при открытии панели.
    #[test]
    fn shader_compiles() {
        unsafe {
            compile(s!("vs"), s!("vs_5_0")).unwrap();
            for name in PASSES {
                compile(name, s!("ps_5_0")).unwrap();
            }
        }
    }

    #[test]
    fn scale_marks() {
        assert_eq!(position(&SECONDS, 30), 0.0);
        assert_eq!(position(&SECONDS, 1200), 1.0);
        assert_eq!(position(&SECONDS, 5), 0.0);
        assert_eq!(position(&SECONDS, 90), 0.3); // своё значение из otkat.ini — между 1 и 2 минутами
        assert_eq!(shift(&SECONDS, 120, 1), 300);
        assert_eq!(shift(&SECONDS, 30, -1), 30);
        assert_eq!(shift(&FPS, 120, 1), 120);
        for i in 0..SECONDS.len() {
            assert_eq!(position(&SECONDS, SECONDS[i]) * 5.0, i as f32);
        }
        assert_eq!((memory(300), memory(1500)), ("300 МБ".into(), "1,5 ГБ".into()));
    }
}
