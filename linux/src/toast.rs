//! Карточка уведомления из того же стекла, что и панель. Системные уведомления здесь не годятся: KDE прячет их, пока идёт
//! полноэкранная игра или снимается экран, то есть именно тогда, когда мы и нужны.

use crate::{
    LOOK,
    canvas::Rect,
    clips, desk,
    glass::{Drop, Slab},
    icon::{self, Icon},
    log,
    window::{Want, Window},
};
use std::{
    error::Error,
    path::PathBuf,
    sync::Mutex,
    thread,
    time::{Duration, Instant},
};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    Done,
    Record,
    Bad,
    Info,
}

struct Card {
    kind: Kind,
    title: String,
    text: String,
    file: Option<PathBuf>,
}

/// Следующие карточки и работает ли поток, который их показывает.
static NEXT: Mutex<(Vec<Card>, bool)> = Mutex::new((Vec::new(), false));

const WIDTH: f32 = 372.0;
const TALLEST: f32 = 240.0;
const GAP: f32 = 22.0;
const TOP: f32 = 52.0;
const PAD: f32 = 24.0;
const RADIUS: f32 = 26.0;
const THUMB: (f32, f32) = (96.0, 54.0);
const SIGN: f32 = 41.0;
const TEXT: f32 = 74.0;
const TITLE: (f32, bool) = (15.5, true);
const BODY: (f32, bool) = (12.5, false);
/// Сколько секунд карточка уезжает.
const OUT: f32 = 0.32;

/// Ставит карточку в очередь. Слова уже на нужном языке.
pub fn show(kind: Kind, title: String, text: String, file: Option<PathBuf>) {
    let mut next = NEXT.lock().unwrap();
    if next.0.len() > 2 {
        next.0.remove(0); // больше трёх подряд никто не прочтёт
    }
    next.0.push(Card { kind, title, text, file });
    if !std::mem::replace(&mut next.1, true) {
        thread::spawn(|| {
            if let Err(e) = run() {
                log(format!("Карточка: {e}"));
                let mut next = NEXT.lock().unwrap();
                next.1 = false;
                // Без карточки сообщение не пропадёт: его покажет система.
                next.0.drain(..).for_each(|card| desk::note(card.title, card.text, card.kind == Kind::Bad));
            }
        });
    }
}

impl Card {
    fn color(&self, day: f32) -> [f32; 3] {
        let color = match self.kind {
            Kind::Done => [0.45, 0.95, 0.68],
            Kind::Record => [1.0, 0.33, 0.28],
            Kind::Bad => [1.0, 0.75, 0.32],
            Kind::Info => [0.55, 0.83, 1.0],
        };
        color.map(|v| v * (1.0 - if self.kind == Kind::Record { 0.2 } else { 0.5 } * day))
    }

    fn life(&self) -> f32 {
        match self.kind {
            Kind::Record => 3.2,
            _ => 4.0 + self.text.chars().count().saturating_sub(40) as f32 * 0.035,
        }
    }

    fn wide(&self) -> f32 {
        WIDTH - TEXT - 18.0 - if self.file.is_some() { THUMB.0 + 10.0 } else { 0.0 }
    }

    fn height(&self, window: &Window) -> f32 {
        (44.0 + window.canvas.tall(&self.text, BODY, self.wide()) + 22.0).clamp(84.0, TALLEST)
    }
}

fn run() -> Result<(), Box<dyn Error>> {
    let place = |field: (f32, f32), size: (f32, f32)| (field.0 - size.0, 0.0);
    let want = Want { size: (WIDTH + GAP + PAD, TALLEST + TOP + PAD), margin: 0.0, place, live: false };
    let mut window = Window::open(&want)?;
    let (index, moving) = {
        let look = LOOK.lock().unwrap();
        (look.config.index(), desk::moving())
    };
    let body = [PAD + WIDTH / 2.0, TOP + 45.0, WIDTH / 2.0, 45.0].map(|v| v * window.unit);
    let day = (window.backdrop.brightness(body) > 0.5) as u8 as f32;
    let mut opened = Instant::now();
    let mut shown: Option<(Card, Instant)> = None;
    let (mut leaving, mut height, mut visible): (Option<Instant>, f32, bool) = (None, 0.0, false);
    let seconds = |from: Instant| from.elapsed().as_secs_f32();
    loop {
        // Новая карточка сменяет прежнюю на том же месте, но дочитать прежнюю даём.
        if shown.as_ref().is_none_or(|(_, since)| seconds(*since) > 1.4) {
            let mut next = NEXT.lock().unwrap();
            if !next.0.is_empty() {
                shown = Some((next.0.remove(0), Instant::now()));
                if let Some(from) = leaving.take() {
                    let back = (1.0 - seconds(from) / OUT).clamp(0.0, 1.0) * 0.3;
                    opened = Instant::now() - Duration::from_secs_f32(back);
                }
            } else if leaving.is_some_and(|from| seconds(from) > OUT) {
                next.1 = false;
                return Ok(());
            }
        }
        let Some((card, since)) = &shown else { return Ok(()) };
        if leaving.is_none() && seconds(*since) > card.life() {
            leaving = Some(Instant::now());
        }
        let wanted = card.height(&window);
        height = if height == 0.0 || !moving { wanted } else { height + (wanted - height) * 0.18 };
        let open = if moving { spring(seconds(opened)) } else { 1.0 };
        let gone = leaving.map_or(0.0, |from| (seconds(from) / OUT).clamp(0.0, 1.0));
        draw(&mut window, card, seconds(*since), (open - gone * gone * 1.15).max(0.0), height, moving, index, day)?;
        if !std::mem::replace(&mut visible, true) {
            window.show(false)?;
            opened = Instant::now(); // подготовка первого кадра не должна съесть начало
        }
        // Пока карточка просто стоит, частые кадры ни к чему: рядом игра.
        let calm = seconds(*since) > 1.3 && leaving.is_none() && card.kind != Kind::Record;
        thread::sleep(Duration::from_millis(if calm { 66 } else { 14 }));
    }
}

/// Пружина с небольшим перелётом: 0 в начале, 1 в покое.
fn spring(t: f32) -> f32 {
    let (speed, damping) = (15.0f32, 0.72f32);
    let wave = speed * (1.0 - damping * damping).sqrt();
    1.0 - (-damping * speed * t).exp() * ((wave * t).cos() + damping * speed / wave * (wave * t).sin())
}

fn ease(t: f32, from: f32, long: f32) -> f32 {
    1.0 - (1.0 - ((t - from) / long).clamp(0.0, 1.0)).powi(3)
}

#[allow(clippy::too_many_arguments)]
fn draw(
    window: &mut Window,
    card: &Card,
    t: f32,
    shown: f32,
    height: f32,
    moving: bool,
    index: f32,
    day: f32,
) -> Result<(), Box<dyn Error>> {
    // Из-за края выкатывается круглая капля и растекается в карточку. Уходит так же.
    let w = (height + (WIDTH - height) * ((shown - 0.3) / 0.7).max(0.0)).min(WIDTH + 10.0);
    let slide = (1.0 - (shown / 0.3).min(1.0)) * (height + GAP + 20.0);
    let body = Rect { x: PAD + WIDTH + slide - w, y: TOP, w, h: height };
    let ink = [0.06, 0.06, 0.09].map(|dark| 1.0 + (dark - 1.0) * day);
    let color = card.color(day);

    let c = &window.canvas;
    c.clear();
    let part = |from: f32| if moving { ease(t, from, 0.42) } else { 1.0 };
    let sign = (body.x + SIGN.min(w / 2.0), body.y + 42.0);
    mark(c, card, t, sign, color, part(0.1), moving);
    c.clip(Rect { w: body.w - 14.0, ..body });
    let wide = card.wide();
    let come = part(0.2);
    let x = body.x + TEXT + (1.0 - come) * 26.0;
    c.text(ink, &card.title, TITLE, crate::canvas::Side::Left, Rect { x, y: body.y + 18.0, w: wide, h: 22.0 }, come);
    let come = part(0.28);
    let x = body.x + TEXT + (1.0 - come) * 26.0;
    c.paragraph(ink, &card.text, BODY, Rect { x, y: body.y + 43.0, w: wide, h: TALLEST }, 0.9 * come);
    if let Some(file) = &card.file {
        let come = part(0.36);
        let (x, y) = (body.x + WIDTH - THUMB.0 - 18.0 + (1.0 - come) * 30.0, body.y + 15.0);
        let r = Rect { x, y, w: THUMB.0, h: THUMB.1 };
        c.block(r, 12.0, ink, 0.1 * come);
        if let Some(picture) = clips::picture(file, 0.0, 240) {
            let zoom = if moving { 1.0 + 0.12 * (t / card.life()).min(1.0) } else { 1.0 };
            c.picture(&picture, r, zoom, 12.0, come);
            c.frame(r, 12.0, ink, 0.3 * come, 1.0);
        }
    }
    // Сколько карточке осталось.
    let (line, left) = (w - 2.0 * RADIUS, (1.0 - t / card.life()).clamp(0.0, 1.0));
    if line > 20.0 {
        c.fill(body.x + RADIUS, body.y + height - 11.0, line, 3.0, ink, 0.18 * come);
        c.fill(body.x + RADIUS, body.y + height - 11.0, line * left, 3.0, ink, 0.85 * come);
    }
    c.unclip();

    let u = window.unit;
    let half = 20.0 * part(0.05) * u;
    let bead =
        Drop { at: (sign.0 * u, sign.1 * u), half: (half, half), radius: half, press: 0.0, rim: 8.0 * u, lift: 0.04 };
    // Пока карточка выкатывается, по кромке пробегает блик. Шаг крупный: стекло пересчитываем, лишь когда блик сдвинулся.
    let light = -2.2 + if moving { (2.6 * (1.0 - ease(t, 0.0, 1.1)) * 20.0).round() / 20.0 } else { 0.0 };
    let how = Slab {
        unit: u,
        index,
        panel: [(body.x + w / 2.0) * u, (body.y + height / 2.0) * u, w / 2.0 * u, height / 2.0 * u],
        light,
        day,
        form: (RADIUS, RADIUS / 38.0),
    };
    window.draw(&how, &[bead], 1.0)
}

/// Живой значок: у записи пульсирует точка, остальные прочерчиваются.
fn mark(c: &crate::canvas::Canvas, card: &Card, t: f32, (x, y): (f32, f32), color: [f32; 3], part: f32, moving: bool) {
    let ring = |r: f32, alpha: f32, width: f32| {
        c.frame(Rect { x: x - r, y: y - r, w: 2.0 * r, h: 2.0 * r }, r, color, alpha, width)
    };
    if card.kind == Kind::Record {
        let beat = if moving { (t * std::f32::consts::TAU / 1.2).sin() * 0.7 } else { 0.0 };
        for wave in 0..if moving { 2 } else { 0 } {
            let k = (t / 1.6 + wave as f32 / 2.0).fract();
            ring(8.0 + 12.0 * k, (1.0 - k) * 0.7 * part, 1.6);
        }
        let r = (8.0 + beat) * part;
        return c.fill(x - r, y - r, 2.0 * r, 2.0 * r, color, 1.0);
    }
    let k = if moving { ease(t, 0.35, 0.6) } else { 1.0 };
    ring(17.0 + 9.0 * k, 0.5 * (1.0 - k), 2.0);
    let icon = match card.kind {
        Kind::Done => Icon::Check,
        Kind::Bad => Icon::Warning,
        _ => Icon::Info,
    };
    let shake = if card.kind == Kind::Bad && moving { (t * 42.0).sin() * 3.0 * (-t * 5.0).exp() } else { 0.0 };
    let r = Rect { x: x - 11.0 + shake, y: y - 11.0, w: 22.0, h: 22.0 };
    unsafe { icon::draw(c, icon, r, color, 1.0, 2.4, if moving { ease(t, 0.2, 0.5) } else { 1.0 }) };
}
