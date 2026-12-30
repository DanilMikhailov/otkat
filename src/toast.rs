//! Своё уведомление: карточка выезжает из правого верхнего угла экрана с игрой и уезжает обратно.
//! В ролики она не попадает, мышь к игре пропускает. Пока показывать нечего, от неё не остаётся ни окна, ни потока.

use crate::{
    NOTE,
    canvas::{Canvas, Hold, LEADING, RED, Rect, composed, stay_on_top},
    game,
    icon::{self, Icon},
    log,
    monitor::GHOST,
    ring::SEC,
    video::{displays, now, open_device},
    view,
    words::tr,
};
use std::{
    path::PathBuf,
    process::Command,
    sync::{Mutex, atomic::AtomicU32},
    thread,
};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::{
            Direct3D11::D3D11_CREATE_DEVICE_FLAG,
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
const PAD: f32 = 16.0;
const BAR: f32 = 5.0;
const THUMB: (f32, f32) = (92.0, 52.0);
const WHITE: [f32; 3] = [1.0; 3];
const SMOKE: [f32; 3] = [0.055, 0.05, 0.085];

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
    fn color(&self) -> [f32; 3] {
        match self.kind {
            Kind::Done => [0.36, 0.89, 0.62],
            Kind::Record => RED,
            Kind::Bad => [1.0, 0.7, 0.25],
            Kind::Busy | Kind::Info => [0.45, 0.78, 1.0],
        }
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
    canvas: Canvas,
    fonts: [IDWriteTextFormat; 2],
    swapchain: IDXGISwapChain1,
    _hold: Hold,
}

impl Drop for Window {
    fn drop(&mut self) {
        let _ = unsafe { DestroyWindow(self.window) };
    }
}

unsafe fn run() -> Result<()> {
    let window = Window::open()?;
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
        // Правый край окна совпадает с краем экрана: карточка выезжает из-за него.
        let size = [WIDTH + GAP + PAD, TALLEST + TOP + PAD].map(|v| (v * unit).ceil() as u32);
        let window = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_NOREDIRECTIONBITMAP | GHOST,
            w!("STATIC"),
            &HSTRING::from(tr("Откат")),
            WS_POPUP,
            info.rcMonitor.right - size[0] as i32,
            info.rcMonitor.top,
            size[0] as i32,
            size[1] as i32,
            None,
            None,
            None,
            None,
        )?;
        let dress = || {
            SetWindowLongPtrW(window, GWLP_WNDPROC, procedure as *const () as isize);
            SetLayeredWindowAttributes(window, COLORREF(0), 255, LWA_ALPHA)?;
            let _ = SetWindowDisplayAffinity(window, WDA_EXCLUDEFROMCAPTURE);
            let display = displays()?.into_iter().next().ok_or_else(|| Error::from(DXGI_ERROR_NOT_FOUND))?;
            let (device, _) = open_device(&display.adapter, D3D11_CREATE_DEVICE_FLAG(0))?;
            let (swapchain, hold) = composed(window, &device, size)?;
            let canvas = Canvas::new(&swapchain.GetBuffer::<IDXGISurface>(0)?, unit, 0.0)?;
            let fonts =
                [canvas.font(DWRITE_FONT_WEIGHT_SEMI_BOLD, 15.0)?, canvas.font(DWRITE_FONT_WEIGHT_NORMAL, 12.5)?];
            fonts[1].SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP)?;
            fonts[1].SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_NEAR)?;
            Result::Ok((swapchain, hold, canvas, fonts))
        };
        let (swapchain, _hold, canvas, fonts) = dress().inspect_err(|_| drop(DestroyWindow(window)))?;
        let _ = ShowWindow(window, SW_SHOWNOACTIVATE);
        Ok(Self { window, unit, canvas, fonts, swapchain, _hold })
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

    /// Где лежит текст, если карточка стоит на месте.
    fn column(card: &Card) -> (f32, f32) {
        let picture = if card.file.is_some() { THUMB.0 + 12.0 } else { 0.0 };
        (BAR + 60.0, WIDTH - BAR - 60.0 - 14.0 - picture)
    }

    unsafe fn height(&self, card: &Card) -> Result<f32> {
        let text = self.canvas.tall(&tr(&card.text), &self.fonts[1], Self::column(card).1)?;
        Ok((42.0 + text + 14.0).clamp(78.0, TALLEST))
    }

    /// `t` — сколько секунд показана эта карточка, `open` — насколько выехала, `gone` — насколько уехала.
    unsafe fn draw(&self, card: &Card, t: f32, open: f32, gone: f32, height: f32, moving: bool) -> Result<()> {
        let (c, color) = (&self.canvas, card.color());
        c.target.BeginDraw();
        c.target.Clear(None);
        // Сначала из-за края выходит цветная полоса, потом из неё раскрывается сама карточка. Уходит так же.
        let shown = (open - gone * 1.15).max(0.0);
        let w = BAR + (WIDTH - BAR) * ((shown - 0.12) / 0.88).max(0.0);
        let slide = (1.0 - (shown / 0.12).min(1.0)) * (GAP + BAR);
        let right = PAD + WIDTH + slide;
        let body = Rect { x: right - w, y: TOP, w, h: height };
        for (grow, alpha) in [(7.0, 0.05), (4.0, 0.08), (2.0, 0.1)] {
            let r = Rect { x: body.x - grow, y: body.y - grow + 3.0, w: body.w + 2.0 * grow, h: body.h + 2.0 * grow };
            c.block(r, 14.0 + grow, [0.0; 3], alpha);
        }
        c.block(body, 13.0, SMOKE, 0.94);
        c.frame(body, 13.0, WHITE, 0.1, 1.0);
        c.clip(body);
        // Отсвет цвета карточки, который тает от края.
        for i in 0..12 {
            c.block(Rect { x: body.x + i as f32 * 9.0, w: 9.0, ..body }, 0.0, color, 0.11 * (1.0 - i as f32 / 12.0));
        }
        // Цветной край повторяет скругление карточки: это она же, только видна узкой полоской.
        let edge = |r: Rect, alpha: f32| {
            c.clip(r);
            c.block(body, 13.0, color, alpha);
            c.unclip();
        };
        edge(Rect { w: BAR, ..body }, 1.0);

        // Содержимое въезжает следом, по очереди: значок, текст, картинка.
        let part = |from: f32| if moving { ease(t, from, 0.42) } else { 1.0 };
        self.sign(card, t, (body.x + BAR + 30.0, body.y + 39.0), part(0.12), moving);
        let (left, wide) = Self::column(card);
        let (come, x) = (part(0.14), body.x + left + (1.0 - part(0.14)) * 26.0);
        let first = Rect { x, y: body.y + 14.0, w: wide, h: 22.0 };
        c.text(WHITE, &tr(&card.title), &self.fonts[0], LEADING, first, come);
        let come = part(0.22);
        let x = body.x + left + (1.0 - come) * 26.0;
        c.paragraph(
            WHITE,
            &tr(&card.text),
            &self.fonts[1],
            Rect { x, y: body.y + 39.0, w: wide, h: TALLEST },
            0.74 * come,
        );
        if let Some(file) = &card.file {
            let come = part(0.3);
            let (x, y) = (body.x + WIDTH - THUMB.0 - 14.0 + (1.0 - come) * 30.0, body.y + 13.0);
            let r = Rect { x, y, w: THUMB.0, h: THUMB.1 };
            c.block(r, 8.0, WHITE, 0.08 * come);
            if let Some(picture) = view::picture(file, 0.0, 240) {
                // Кадр медленно приближается, пока карточка на экране.
                let zoom = if moving { 1.0 + 0.12 * (t / card.life()).min(1.0) } else { 1.0 };
                c.picture_in(&picture, r, zoom, 8.0, come)?;
            }
        }
        // Сколько карточке осталось.
        if card.kind != Kind::Busy {
            let left = (1.0 - t / card.life()).clamp(0.0, 1.0);
            edge(Rect { x: body.x + BAR, y: body.y + height - 2.5, w: (w - BAR) * left, h: 2.5 }, 0.85);
        }
        c.unclip();
        c.target.EndDraw(None, None)?;
        self.swapchain.Present(1, Default::default()).ok()
    }

    /// Живой значок: у записи пульсирует точка, у сохранения крутится дуга, остальные прочерчиваются.
    unsafe fn sign(&self, card: &Card, t: f32, (x, y): (f32, f32), part: f32, moving: bool) {
        let (c, color) = (&self.canvas, card.color());
        let ring = |r: f32, alpha: f32, width: f32| {
            c.frame(Rect { x: x - r, y: y - r, w: 2.0 * r, h: 2.0 * r }, r, color, alpha, width)
        };
        let disk = |r: f32, alpha: f32| c.fill(x - r, y - r, 2.0 * r, 2.0 * r, color, alpha);
        let at = |half: f32| Rect { x: x - half, y: y - half, w: 2.0 * half, h: 2.0 * half };
        match card.kind {
            Kind::Record => {
                let beat = if moving { (t * std::f32::consts::TAU / 1.2).sin() * 0.7 } else { 0.0 };
                for wave in 0..if moving { 2 } else { 0 } {
                    let k = (t / 1.6 + wave as f32 / 2.0).fract();
                    ring(8.0 + 14.0 * k, (1.0 - k) * 0.7 * part, 1.6);
                }
                disk((8.0 + beat) * part, 1.0);
            }
            Kind::Busy => {
                let turn = if moving { t * 7.0 } else { 0.0 };
                let arc: Vec<_> = (0..=24)
                    .map(|i| turn + i as f32 * 0.19)
                    .map(|a: f32| (x + 13.0 * a.cos(), y + 13.0 * a.sin()))
                    .collect();
                ring(13.0, 0.2 * part, 2.4);
                c.line(&arc, color, part, 2.4);
            }
            kind => {
                disk(17.0 * part, 0.16);
                // Галочка прочерчивается, а от неё расходится кольцо.
                let k = if moving { ease(t, 0.35, 0.6) } else { 1.0 };
                ring(17.0 + 9.0 * k, 0.5 * (1.0 - k), 2.0);
                let (icon, half) = match kind {
                    Kind::Done => (Icon::Check, 11.0),
                    Kind::Bad => (Icon::Warning, 11.0),
                    _ => (Icon::Info, 11.0),
                };
                // Беда ещё и вздрагивает.
                let shake = if kind == Kind::Bad && moving { (t * 42.0).sin() * 3.0 * (-t * 5.0).exp() } else { 0.0 };
                let r = Rect { x: at(half).x + shake, ..at(half) };
                icon::draw(c, icon, r, color, 1.0, 2.3, if moving { ease(t, 0.2, 0.5) } else { 1.0 });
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
