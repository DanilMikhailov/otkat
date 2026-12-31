//! Своё уведомление: карточка выезжает из правого верхнего угла экрана с игрой и уезжает обратно.
//! Она из того же стекла, что и панель: выкатывается каплей и растекается. В ролики не попадает, мышь к игре пропускает. Пока показывать нечего, от неё не остаётся ни окна, ни потока.

use crate::{
    CONFIG, NOTE,
    canvas::{LEADING, Rect, stay_on_top},
    game,
    icon::{self, Icon},
    log,
    monitor::GHOST,
    names,
    panel::{DROPS, Frame, Graphics},
    ring::SEC,
    video::{self, BACKDROP, CARD, displays, now},
    view, windows_build,
    words::tr,
};
use std::{
    path::PathBuf,
    process::Command,
    sync::{
        Mutex,
        atomic::{AtomicU32, Ordering::Relaxed},
    },
    thread,
    time::Duration,
};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::{
            DirectWrite::*,
            Dxgi::*,
            Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromWindow},
        },
        System::Com::{COINIT_MULTITHREADED, CoInitializeEx},
        UI::{HiDpi::*, WindowsAndMessaging::*},
    },
    core::{BOOL, Error, HSTRING, Result, w},
};

/// Как сообщать: 0 — никак, 1 — карточкой, 2 — уведомлением Windows.
pub static MODE: AtomicU32 = AtomicU32::new(1);

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    /// Работа идёт, следом придёт карточка с итогом.
    Busy,
    Done,
    Record,
    Bad,
    Info,
}

struct Card {
    kind: Kind,
    title: String,
    text: String,
    /// Ролик, о котором речь: из него картинка, и его открывает щелчок.
    file: Option<PathBuf>,
}

/// Следующие карточки и работает ли поток, который их показывает.
static NEXT: Mutex<(Vec<Card>, bool)> = Mutex::new((Vec::new(), false));

const WIDTH: f32 = 372.0;
const TALLEST: f32 = 240.0;
/// Отступ карточки от края экрана и место вокруг неё под тень. Сверху больше: там кнопки развёрнутых окон.
const GAP: f32 = 22.0;
const TOP: f32 = 52.0;
const PAD: f32 = 24.0;
/// Скругление. Кромка стекла во столько же раз уже, чем у панели, во сколько скругление меньше.
const RADIUS: f32 = 26.0;
const THUMB: (f32, f32) = (96.0, 54.0);
/// Где середина значка и где начинается текст.
const SIGN: f32 = 41.0;
const TEXT: f32 = 74.0;

/// Ставит карточку в очередь.
pub fn show(kind: Kind, title: &str, text: String, file: Option<PathBuf>) {
    let mut next = NEXT.lock().unwrap();
    // «Сохраняю» после итога уже никому не нужно, а больше трёх подряд никто не прочтёт.
    next.0.retain(|card| card.kind != Kind::Busy);
    if next.0.len() > 2 {
        next.0.remove(0);
    }
    next.0.push(Card { kind, title: title.into(), text, file });
    if !std::mem::replace(&mut next.1, true) {
        thread::spawn(|| {
            let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            if let Err(e) = unsafe { run() } {
                log(format!("Уведомление: {e}"));
                let mut next = NEXT.lock().unwrap();
                next.1 = false;
                // Без карточки сообщение не пропадёт: его покажет сама Windows.
                if let Some(card) = next.0.drain(..).rfind(|card| !matches!(card.kind, Kind::Busy | Kind::Record)) {
                    *NOTE.lock().unwrap() = Some((card.title, card.text));
                }
            }
        });
    }
}

impl Card {
    /// Цвет значка. На светлом стекле он темнее, иначе его не разглядеть.
    fn color(&self, day: f32) -> [f32; 3] {
        let color = match self.kind {
            Kind::Done => [0.45, 0.95, 0.68],
            Kind::Record => [1.0, 0.33, 0.28],
            Kind::Bad => [1.0, 0.75, 0.32],
            Kind::Busy | Kind::Info => [0.55, 0.83, 1.0],
        };
        color.map(|v| v * (1.0 - if self.kind == Kind::Record { 0.2 } else { 0.5 } * day))
    }

    /// Сколько секунд показывать. Длинное читают дольше.
    fn life(&self) -> f32 {
        match self.kind {
            Kind::Busy => 60.0,
            Kind::Record => 3.2,
            _ => 4.0 + self.text.chars().count().saturating_sub(40) as f32 * 0.035,
        }
    }
}

struct Window {
    window: HWND,
    unit: f32,
    origin: (i32, i32),
    /// Показатель преломления или, у матового стекла, минус плотность: как у панели.
    index: f32,
    /// Видно ли под стеклом экран.
    glass: bool,
    /// Светлое ли стекло: 0…1, меняется плавно.
    day: f32,
    bright: bool,
    fonts: [IDWriteTextFormat; 2],
    graphics: Graphics,
}

impl Drop for Window {
    fn drop(&mut self) {
        CARD.store(0, Relaxed);
        let _ = unsafe { DestroyWindow(self.window) };
    }
}

unsafe fn run() -> Result<()> {
    let mut window = Window::open()?;
    let mut moving = BOOL(1);
    let _ = SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, Some(&raw mut moving as _), Default::default());
    let seconds = |from: i64| (now() - from) as f32 / SEC as f32;
    let mut opened = now();
    let mut shown: Option<(Card, i64)> = None;
    let mut leaving: Option<i64> = None;
    let mut height = 0.0;
    loop {
        // Новая карточка сменяет прежнюю на том же месте, но дочитать прежнюю даём.
        let ready = shown.as_ref().is_none_or(|(card, since)| card.kind == Kind::Busy || seconds(*since) > 1.4);
        if ready {
            let mut next = NEXT.lock().unwrap();
            if !next.0.is_empty() {
                shown = Some((next.0.remove(0), now()));
                if let Some(from) = leaving.take() {
                    // Уже уезжала: возвращается с того места, где была.
                    opened = now() - ((1.0 - seconds(from) / OUT).clamp(0.0, 1.0) * 0.3 * SEC as f32) as i64;
                }
            } else if leaving.is_some_and(|from| seconds(from) > OUT) {
                next.1 = false;
                return Ok(());
            }
        }
        let Some((card, since)) = &shown else { return Ok(()) };
        if leaving.is_none() && seconds(*since) > card.life() {
            leaving = Some(now());
        }
        let wanted = window.height(card)?;
        height = if height == 0.0 || !moving.as_bool() { wanted } else { height + (wanted - height) * 0.18 };
        let open = if moving.as_bool() { spring(seconds(opened)) } else { 1.0 };
        let gone = leaving.map_or(0.0, |from| (seconds(from) / OUT).clamp(0.0, 1.0));
        window.draw(card, seconds(*since), open, gone * gone, height, moving.as_bool())?;

        let mut msg = MSG::default();
        while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
            if msg.message == WM_LBUTTONUP {
                if let Some(file) = &card.file {
                    let _ = Command::new("explorer").arg("/select,").arg(file).spawn();
                }
                leaving.get_or_insert(now());
            }
            DispatchMessageW(&msg);
        }
        window.touch(height);
        stay_on_top(window.window);
    }
}

/// Сколько секунд карточка уезжает.
const OUT: f32 = 0.32;

/// Пружина с небольшим перелётом: 0 в начале, 1 в покое.
fn spring(t: f32) -> f32 {
    let (speed, damping) = (15.0f32, 0.72f32);
    let wave = speed * (1.0 - damping * damping).sqrt();
    1.0 - (-damping * speed * t).exp() * ((wave * t).cos() + damping * speed / wave * (wave * t).sin())
}

/// Плавный ход от 0 до 1 между двумя моментами.
fn ease(t: f32, from: f32, long: f32) -> f32 {
    let x = ((t - from) / long).clamp(0.0, 1.0);
    1.0 - (1.0 - x).powi(3)
}

impl Window {
    unsafe fn open() -> Result<Self> {
        let screen = MonitorFromWindow(game::window().unwrap_or_default(), MONITOR_DEFAULTTOPRIMARY);
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(screen, &mut info);
        let mut dpi = 96;
        let _ = GetDpiForMonitor(screen, MDT_EFFECTIVE_DPI, &mut dpi, &mut 0);
        let unit = dpi as f32 / 96.0;
        // Правый край окна совпадает с краем экрана: карточка выкатывается из-за него.
        let size = [WIDTH + GAP + PAD, TALLEST + TOP + PAD].map(|v| (v * unit).ceil() as u32);
        let origin = (info.rcMonitor.right - size[0] as i32, info.rcMonitor.top);
        let displays = displays()?;
        let main = names(&displays).1;
        let home = displays.iter().find(|d| d.name == main).ok_or_else(|| Error::from(DXGI_ERROR_NOT_FOUND))?;
        let window = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_NOREDIRECTIONBITMAP | GHOST,
            w!("STATIC"),
            &HSTRING::from(tr("Откат")),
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
        SetWindowLongPtrW(window, GWLP_WNDPROC, procedure as *const () as isize);
        let hidden = SetWindowDisplayAffinity(window, WDA_EXCLUDEFROMCAPTURE).is_ok();
        // Картинка под стеклом есть только у основного экрана. На другом стекло лежит на спокойном фоне.
        let glass = info.rcMonitor.left == 0 && info.rcMonitor.top == 0;
        if glass {
            // Если карточка сама попала бы в снимок экрана, хватит одного кадра до неё, см. Panel::open.
            CARD.store(if hidden && windows_build() >= 19041 { 3 } else { 1 }, Relaxed);
            thread::spawn(|| video::lens(main, &CARD));
        }
        let dress = || {
            SetLayeredWindowAttributes(window, COLORREF(0), 255, LWA_ALPHA)?;
            let graphics = Graphics::new(window, size, unit, 0.0, &home.adapter)?;
            let canvas = &graphics.canvas;
            let fonts =
                [canvas.font(DWRITE_FONT_WEIGHT_SEMI_BOLD, 15.5)?, canvas.font(DWRITE_FONT_WEIGHT_NORMAL, 12.5)?];
            fonts[1].SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP)?;
            fonts[1].SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_NEAR)?;
            Result::Ok((graphics, fonts))
        };
        let (graphics, fonts) = dress().inspect_err(|_| {
            CARD.store(0, Relaxed);
            let _ = DestroyWindow(window);
        })?;
        for _ in 0..15 {
            if !glass || CARD.load(Relaxed) & 1 == 0 && BACKDROP.lock().unwrap().is_some() {
                break;
            }
            thread::sleep(Duration::from_millis(10)); // первый кадр экрана вот-вот придёт
        }
        let _ = ShowWindow(window, SW_SHOWNOACTIVATE);
        let index = {
            let c = CONFIG.lock().unwrap();
            if c.matte { c.frost as f32 / -100.0 } else { c.refraction }
        };
        Ok(Self { window, unit, origin, index, glass, day: 0.0, bright: false, fonts, graphics })
    }

    /// Пропускает мышь к тому, что под окном, пока курсор не на самой карточке. В игре пропускает всегда.
    unsafe fn touch(&self, height: f32) {
        let (mut mouse, mut r) = (POINT::default(), RECT::default());
        let known = GetCursorPos(&mut mouse).is_ok() && GetWindowRect(self.window, &mut r).is_ok();
        let at = ((mouse.x - r.left) as f32 / self.unit, (mouse.y - r.top) as f32 / self.unit);
        let on = known && !game::on() && (Rect { x: PAD, y: TOP, w: WIDTH, h: height }).has(at);
        let style = GetWindowLongW(self.window, GWL_EXSTYLE) as u32;
        let wanted = if on { style & !WS_EX_TRANSPARENT.0 } else { style | WS_EX_TRANSPARENT.0 };
        if wanted != style {
            SetWindowLongW(self.window, GWL_EXSTYLE, wanted as i32);
        }
    }

    /// Сколько места под текст.
    fn wide(card: &Card) -> f32 {
        WIDTH - TEXT - 18.0 - if card.file.is_some() { THUMB.0 + 10.0 } else { 0.0 }
    }

    unsafe fn height(&self, card: &Card) -> Result<f32> {
        let text = self.graphics.canvas.tall(&tr(&card.text), &self.fonts[1], Self::wide(card))?;
        Ok((44.0 + text + 22.0).clamp(84.0, TALLEST))
    }

    /// `t` — сколько секунд показана эта карточка, `open` — насколько выехала, `gone` — насколько уехала.
    unsafe fn draw(&mut self, card: &Card, t: f32, open: f32, gone: f32, height: f32, moving: bool) -> Result<()> {
        // Из-за края выкатывается круглая капля и растекается в карточку. Уходит так же.
        let shown = (open - gone * 1.15).max(0.0);
        let w = (height + (WIDTH - height) * ((shown - 0.3) / 0.7).max(0.0)).min(WIDTH + 10.0);
        let slide = (1.0 - (shown / 0.3).min(1.0)) * (height + GAP + 20.0);
        let body = Rect { x: PAD + WIDTH + slide - w, y: TOP, w, h: height };

        // Порог с запасом, как у панели, чтобы стекло не мигало на пёстрой картинке.
        let brightness = self.graphics.brightness()?;
        self.bright = self.glass && brightness > if self.bright { 0.45 } else { 0.58 };
        let day = self.bright as u8 as f32;
        self.day = if t < 0.3 { day } else { self.day + (day - self.day) * 0.15 };
        let ink = [0.06, 0.06, 0.09].map(|dark| 1.0 + (dark - 1.0) * self.day);
        let color = card.color(self.day);

        let c = &self.graphics.canvas;
        c.target.BeginDraw();
        c.target.Clear(None);
        // Содержимое проступает следом, по очереди: значок, текст, картинка.
        let part = |from: f32| if moving { ease(t, from, 0.42) } else { 1.0 };
        let sign = (body.x + SIGN.min(w / 2.0), body.y + 42.0);
        self.sign(card, t, sign, color, part(0.1), moving);
        c.clip(Rect { w: body.w - 14.0, ..body });
        let wide = Self::wide(card);
        let come = part(0.2);
        let x = body.x + TEXT + (1.0 - come) * 26.0;
        c.text(ink, &tr(&card.title), &self.fonts[0], LEADING, Rect { x, y: body.y + 18.0, w: wide, h: 22.0 }, come);
        let come = part(0.28);
        let x = body.x + TEXT + (1.0 - come) * 26.0;
        let area = Rect { x, y: body.y + 43.0, w: wide, h: TALLEST };
        c.paragraph(ink, &tr(&card.text), &self.fonts[1], area, 0.9 * come);
        if let Some(file) = &card.file {
            let come = part(0.36);
            let (x, y) = (body.x + WIDTH - THUMB.0 - 18.0 + (1.0 - come) * 30.0, body.y + 15.0);
            let r = Rect { x, y, w: THUMB.0, h: THUMB.1 };
            c.block(r, 12.0, ink, 0.1 * come);
            if let Some(picture) = view::picture(file, 0.0, 240) {
                // Кадр медленно приближается, пока карточка на экране.
                let zoom = if moving { 1.0 + 0.12 * (t / card.life()).min(1.0) } else { 1.0 };
                c.picture_in(&picture, r, zoom, 12.0, come)?;
                c.frame(r, 12.0, ink, 0.3 * come, 1.0);
            }
        }
        // Сколько карточке осталось: такая же дорожка, как у ползунков панели.
        if card.kind != Kind::Busy {
            let (line, left) = (w - 2.0 * RADIUS, (1.0 - t / card.life()).clamp(0.0, 1.0));
            if line > 20.0 {
                c.fill(body.x + RADIUS, body.y + height - 11.0, line, 3.0, ink, 0.18 * come);
                c.fill(body.x + RADIUS, body.y + height - 11.0, line * left, 3.0, ink, 0.85 * come);
            }
        }
        c.unclip();
        c.target.EndDraw(None, None)?;

        let u = self.unit;
        let mut drops = [[[0.0; 4]; 3]; DROPS];
        // Значок лежит в своей капле, как кнопки на панели.
        let half = 20.0 * part(0.05);
        drops[0] = [[sign.0 * u, sign.1 * u, half * u, half * u], [0.0, 8.0 * u, 0.04, 0.0], [half * u, 0.0, 0.0, 0.0]];
        // Свет обходит карточку, пока она выкатывается: по кромке пробегает блик.
        let light = -2.2 + if moving { 2.6 * (1.0 - ease(t, 0.0, 1.1)) } else { 0.0 };
        self.graphics.draw(&Frame {
            window: [0.0; 2], // размеры окна и экрана допишет Graphics
            origin: [self.origin.0 as f32, self.origin.1 as f32],
            screen: [0.0; 2],
            unit: u,
            index: self.index,
            panel: [(body.x + w / 2.0) * u, (body.y + height / 2.0) * u, w / 2.0 * u, height / 2.0 * u],
            light: [light.cos(), light.sin()],
            shown: 1.0,
            day: self.day,
            form: [RADIUS, RADIUS / 38.0, 0.0, 0.0],
            drops,
        })?;
        Ok(())
    }

    /// Живой значок: у записи пульсирует точка, у сохранения крутится дуга, остальные прочерчиваются.
    unsafe fn sign(&self, card: &Card, t: f32, (x, y): (f32, f32), color: [f32; 3], part: f32, moving: bool) {
        let c = &self.graphics.canvas;
        let ring = |r: f32, alpha: f32, width: f32| {
            c.frame(Rect { x: x - r, y: y - r, w: 2.0 * r, h: 2.0 * r }, r, color, alpha, width)
        };
        let half = 11.0;
        let r = Rect { x: x - half, y: y - half, w: 2.0 * half, h: 2.0 * half };
        match card.kind {
            Kind::Record => {
                let beat = if moving { (t * std::f32::consts::TAU / 1.2).sin() * 0.7 } else { 0.0 };
                for wave in 0..if moving { 2 } else { 0 } {
                    let k = (t / 1.6 + wave as f32 / 2.0).fract();
                    ring(8.0 + 12.0 * k, (1.0 - k) * 0.7 * part, 1.6);
                }
                let r = (8.0 + beat) * part;
                c.fill(x - r, y - r, 2.0 * r, 2.0 * r, color, 1.0);
            }
            Kind::Busy => {
                let turn = if moving { t * 7.0 } else { 0.0 };
                let arc: Vec<_> = (0..=24)
                    .map(|i| turn + i as f32 * 0.19)
                    .map(|a: f32| (x + 11.0 * a.cos(), y + 11.0 * a.sin()))
                    .collect();
                ring(11.0, 0.25 * part, 2.4);
                c.line(&arc, color, part, 2.4);
            }
            kind => {
                // Галочка прочерчивается, а от неё расходится кольцо.
                let k = if moving { ease(t, 0.35, 0.6) } else { 1.0 };
                ring(17.0 + 9.0 * k, 0.5 * (1.0 - k), 2.0);
                let icon = match kind {
                    Kind::Done => Icon::Check,
                    Kind::Bad => Icon::Warning,
                    _ => Icon::Info,
                };
                // Беда ещё и вздрагивает.
                let shake = if kind == Kind::Bad && moving { (t * 42.0).sin() * 3.0 * (-t * 5.0).exp() } else { 0.0 };
                let r = Rect { x: r.x + shake, ..r };
                icon::draw(c, icon, r, color, 1.0, 2.4, if moving { ease(t, 0.2, 0.5) } else { 1.0 });
            }
        }
    }
}

unsafe extern "system" fn procedure(window: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        _ => DefWindowProcW(window, msg, w, l),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn card_comes_in_and_settles() {
        assert!(spring(0.0).abs() < 1e-6 && (spring(1.2) - 1.0).abs() < 1e-3);
        let most = (0..100).map(|i| spring(i as f32 / 100.0)).fold(0.0, f32::max);
        assert!(most > 1.005 && most < 1.08, "{most}"); // чуть перелетает, но не вылезает за окно
        assert_eq!((ease(0.0, 0.1, 0.4), ease(0.5, 0.1, 0.4)), (0.0, 1.0));
        let card = |text: &str| Card { kind: Kind::Bad, title: String::new(), text: text.into(), file: None };
        assert!(card(&"слово ".repeat(30)).life() > card("коротко").life());
    }
}
