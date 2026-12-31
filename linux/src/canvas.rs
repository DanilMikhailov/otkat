//! Рисование процессором: прямоугольники, линии и буквы поверх прозрачной картинки. Функции те же, что у Canvas в версии
//! для Windows, поэтому значки и раскладка у них общие.

use ab_glyph::{Font, FontVec, GlyphId, PxScale, ScaleFont, VariableFont};
use std::{
    cell::{Cell, RefCell},
    process::Command,
    sync::{Arc, Mutex},
};

pub const RED: [f32; 3] = [1.0, 0.29, 0.25];

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn has(self, (x, y): (f32, f32)) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Side {
    Left,
    Center,
    Right,
}

/// Кегль и жирный ли.
pub type Style = (f32, bool);
pub const TITLE: Style = (19.0, true);
pub const BUTTON: Style = (15.5, true);
pub const LABEL: Style = (14.0, false);
pub const VALUE: Style = (14.0, true);
pub const SMALL: Style = (12.5, false);

/// Точки RGBA подряд, непрозрачные.
pub struct Picture {
    pub size: (u32, u32),
    pub data: Vec<u8>,
}

pub struct Canvas {
    /// Размер в пикселях и сами точки: цвет, уже умноженный на непрозрачность.
    pub size: (usize, usize),
    pub dots: RefCell<Vec<[f32; 4]>>,
    unit: f32,
    margin: f32,
    pub fade: Cell<f32>,
    clip: Cell<Option<Rect>>,
}

impl Canvas {
    /// `unit` — пикселей в одной точке макета, `margin` — отступ начала координат от края картинки.
    pub fn new(size: (usize, usize), unit: f32, margin: f32) -> Self {
        let dots = RefCell::new(vec![[0.0; 4]; size.0 * size.1]);
        Self { size, dots, unit, margin, fade: Cell::new(1.0), clip: Cell::new(None) }
    }

    pub fn clear(&self) {
        self.dots.borrow_mut().fill([0.0; 4]);
    }

    pub fn clip(&self, r: Rect) {
        self.clip.set(Some(self.area(r)));
    }

    pub fn unclip(&self) {
        self.clip.set(None);
    }

    fn area(&self, r: Rect) -> Rect {
        let u = self.unit;
        Rect { x: (r.x + self.margin) * u, y: (r.y + self.margin) * u, w: r.w * u, h: r.h * u }
    }

    /// Закрашивает точки внутри `around` (в пикселях): `cover` говорит, насколько точка закрыта и каким цветом.
    fn paint(&self, around: Rect, cover: impl Fn(f32, f32) -> ([f32; 3], f32)) {
        let (w, h) = self.size;
        let all = Rect { x: 0.0, y: 0.0, w: w as f32, h: h as f32 };
        let limit = self.clip.get().unwrap_or(all);
        let from = |a: f32, b: f32| a.max(b).max(0.0) as usize;
        let to = |a: f32, b: f32, most: usize| (a.min(b).ceil().max(0.0) as usize).min(most);
        let (x0, x1) = (from(around.x, limit.x), to(around.x + around.w, limit.x + limit.w, w));
        let (y0, y1) = (from(around.y, limit.y), to(around.y + around.h, limit.y + limit.h, h));
        let mut dots = self.dots.borrow_mut();
        for y in y0..y1 {
            for x in x0..x1 {
                let (rgb, a) = cover(x as f32 + 0.5, y as f32 + 0.5);
                let a = a * self.fade.get();
                if a > 0.0 {
                    let dot = &mut dots[y * w + x];
                    for i in 0..3 {
                        dot[i] = dot[i] * (1.0 - a) + rgb[i] * a;
                    }
                    dot[3] = dot[3] * (1.0 - a) + a;
                }
            }
        }
    }

    /// Прямоугольник с полностью скруглёнными торцами.
    pub fn fill(&self, x: f32, y: f32, w: f32, h: f32, rgb: [f32; 3], alpha: f32) {
        self.block(Rect { x, y, w, h }, f32::MAX, rgb, alpha);
    }

    pub fn block(&self, r: Rect, radius: f32, rgb: [f32; 3], alpha: f32) {
        if r.w > 0.0 && r.h > 0.0 {
            let (a, radius) = (self.area(r), radius.min(r.w / 2.0).min(r.h / 2.0) * self.unit);
            self.paint(grown(a, 1.0), |x, y| (rgb, alpha * (0.5 - round(a, radius, x, y)).clamp(0.0, 1.0)));
        }
    }

    pub fn frame(&self, r: Rect, radius: f32, rgb: [f32; 3], alpha: f32, width: f32) {
        let (a, radius) = (self.area(r), radius.min(r.w / 2.0).min(r.h / 2.0) * self.unit);
        let half = width * self.unit / 2.0;
        self.paint(grown(a, half + 1.0), |x, y| {
            (rgb, alpha * (half + 0.5 - round(a, radius, x, y).abs()).clamp(0.0, 1.0))
        });
    }

    /// Ломаная целиком, чтобы полупрозрачные звенья не темнели на стыках.
    pub fn line(&self, points: &[(f32, f32)], rgb: [f32; 3], alpha: f32, width: f32) {
        let u = self.unit;
        let points: Vec<_> = points.iter().map(|(x, y)| ((x + self.margin) * u, (y + self.margin) * u)).collect();
        let half = width * u / 2.0;
        let edge =
            |pick: fn(&(f32, f32)) -> f32, best: fn(f32, f32) -> f32, from| points.iter().map(pick).fold(from, best);
        let (x0, y0) = (edge(|p| p.0, f32::min, f32::MAX), edge(|p| p.1, f32::min, f32::MAX));
        let (x1, y1) = (edge(|p| p.0, f32::max, f32::MIN), edge(|p| p.1, f32::max, f32::MIN));
        self.paint(grown(Rect { x: x0, y: y0, w: x1 - x0, h: y1 - y0 }, half + 1.0), |x, y| {
            let far = points.windows(2).map(|p| apart((x, y), p[0], p[1])).fold(f32::MAX, f32::min);
            (rgb, alpha * (half + 0.5 - far).clamp(0.0, 1.0))
        });
    }

    /// Картинка со скруглёнными углами. `zoom` приближает её от середины.
    pub fn picture(&self, picture: &Arc<Picture>, r: Rect, zoom: f32, radius: f32, alpha: f32) {
        let (a, radius) = (self.area(r), radius * self.unit);
        let (w, h) = picture.size;
        self.paint(grown(a, 1.0), |x, y| {
            let at = |v: f32, from: f32, long: f32, size: u32| {
                ((((v - from) / long - 0.5) / zoom + 0.5) * size as f32 - 0.5).clamp(0.0, size as f32 - 1.0)
            };
            let (px, py) = (at(x, a.x, a.w, w), at(y, a.y, a.h, h));
            let (fx, fy) = (px.fract(), py.fract());
            let dot = |x: u32, y: u32, i: usize| {
                picture.data[((y.min(h - 1) * w + x.min(w - 1)) * 4) as usize + i] as f32 / 255.0
            };
            let (x0, y0) = (px as u32, py as u32);
            let mix = |i| {
                let top = dot(x0, y0, i) * (1.0 - fx) + dot(x0 + 1, y0, i) * fx;
                let low = dot(x0, y0 + 1, i) * (1.0 - fx) + dot(x0 + 1, y0 + 1, i) * fx;
                top * (1.0 - fy) + low * fy
            };
            ([mix(0), mix(1), mix(2)], alpha * (0.5 - round(a, radius, x, y)).clamp(0.0, 1.0))
        });
    }

    // --- буквы ---------------------------------------------------------------------------------

    /// Строка посередине прямоугольника по высоте. Не помещается — становится мельче, до 80 %, потом теряет конец.
    pub fn text(&self, ink: [f32; 3], text: &str, (size, bold): Style, side: Side, r: Rect, alpha: f32) {
        let whole = self.wide(text, (size, bold));
        let size = if whole > r.w { size * (r.w / whole * 0.99).max(0.8) } else { size };
        let mut text = text.to_string();
        if self.wide(&text, (size, bold)) > r.w {
            while !text.is_empty() && self.wide(&format!("{text}…"), (size, bold)) > r.w {
                text.pop();
            }
            text.push('…');
        }
        let free = r.w - self.wide(&text, (size, bold));
        let x = r.x + free * [0.0, 0.5, 1.0][side as usize];
        self.letters(ink, &text, (size, bold), x, r.y + r.h / 2.0 + size * 0.36, alpha);
    }

    /// Несколько строк с переносом по словам.
    pub fn paragraph(&self, ink: [f32; 3], text: &str, style: Style, r: Rect, alpha: f32) {
        for (i, line) in self.wrap(text, style, r.w).iter().enumerate() {
            let y = r.y + style.0 * (1.05 + 1.33 * i as f32);
            self.letters(ink, line, style, r.x, y, alpha);
        }
    }

    pub fn tall(&self, text: &str, style: Style, w: f32) -> f32 {
        self.wrap(text, style, w).len() as f32 * style.0 * 1.33
    }

    pub fn wide(&self, text: &str, style: Style) -> f32 {
        let mut fonts = FONTS.lock().unwrap();
        let px = style.0 * self.unit;
        text.chars().map(|c| fonts.glyph(c, style.1, px).2).sum::<f32>() / self.unit
    }

    fn wrap(&self, text: &str, style: Style, w: f32) -> Vec<String> {
        let mut all = vec![];
        for part in text.lines() {
            let mut line = String::new();
            for word in part.split_inclusive([' ', '，', '。']) {
                if !line.is_empty() && self.wide(&format!("{line}{}", word.trim_end()), style) > w {
                    all.push(std::mem::take(&mut line));
                }
                line.push_str(word);
                // Слово длиннее строки, например имя файла, режем по буквам.
                while self.wide(line.trim_end(), style) > w && line.chars().count() > 1 {
                    let fits = (1..line.chars().count())
                        .rev()
                        .find(|n| self.wide(&line.chars().take(*n).collect::<String>(), style) <= w)
                        .unwrap_or(1);
                    all.push(line.chars().take(fits).collect());
                    line = line.chars().skip(fits).collect();
                }
            }
            all.push(line);
        }
        all
    }

    fn letters(&self, ink: [f32; 3], text: &str, (size, bold): Style, x: f32, y: f32, alpha: f32) {
        let mut fonts = FONTS.lock().unwrap();
        let px = size * self.unit;
        let (mut x, y) = ((x + self.margin) * self.unit, ((y + self.margin) * self.unit).round());
        for c in text.chars() {
            let (font, id, step) = fonts.glyph(c, bold, px);
            let glyph = id.with_scale_and_position(PxScale::from(fonts.scale(font, px)), ab_glyph::point(x, y));
            if let Some(outline) = fonts.all[font].1.outline_glyph(glyph) {
                let b = outline.px_bounds();
                let (w, h) = (b.width() as usize + 1, b.height() as usize + 1);
                let mut mask = vec![0.0; w * h];
                outline.draw(|x, y, v| {
                    if let Some(dot) = mask.get_mut(y as usize * w + x as usize) {
                        *dot = v;
                    }
                });
                let place = Rect { x: b.min.x, y: b.min.y, w: w as f32, h: h as f32 };
                self.paint(place, |x, y| {
                    let (x, y) = ((x - b.min.x) as usize, (y - b.min.y) as usize);
                    (ink, alpha * mask.get(y * w + x).copied().unwrap_or(0.0).min(1.0))
                });
            }
            x += step;
        }
    }
}

fn grown(r: Rect, by: f32) -> Rect {
    Rect { x: r.x - by, y: r.y - by, w: r.w + 2.0 * by, h: r.h + 2.0 * by }
}

/// Расстояние до края скруглённого прямоугольника, внутри отрицательное.
fn round(r: Rect, radius: f32, x: f32, y: f32) -> f32 {
    let qx = (x - r.x - r.w / 2.0).abs() - r.w / 2.0 + radius;
    let qy = (y - r.y - r.h / 2.0).abs() - r.h / 2.0 + radius;
    qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - radius
}

/// Расстояние от точки до отрезка.
fn apart(p: (f32, f32), a: (f32, f32), b: (f32, f32)) -> f32 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let k = (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / (dx * dx + dy * dy).max(1e-6)).clamp(0.0, 1.0);
    (p.0 - a.0 - k * dx).hypot(p.1 - a.1 - k * dy)
}

/// Шрифты системы. Чего нет в основном, ищем в остальных: на китайском это другой файл.
struct Fonts {
    all: Vec<(bool, FontVec)>,
    /// Буквы, для которых шрифт уже искали.
    asked: Vec<(char, bool)>,
}

static FONTS: Mutex<Fonts> = Mutex::new(Fonts { all: vec![], asked: vec![] });

impl Fonts {
    /// Какой шрифт, какая в нём буква и сколько пикселей до следующей.
    fn glyph(&mut self, c: char, bold: bool, px: f32) -> (usize, GlyphId, f32) {
        let known = |all: &[(bool, FontVec)], same: bool| {
            all.iter().position(|(b, f)| (*b == bold || !same) && f.glyph_id(c).0 != 0)
        };
        let mut found = known(&self.all, true);
        if found.is_none() && !self.asked.contains(&(c, bold)) {
            self.asked.push((c, bold));
            if let Some(font) = find(c, bold) {
                self.all.push((bold, font));
            }
            found = known(&self.all, true);
        }
        let font = found.or_else(|| known(&self.all, false)).unwrap_or(0);
        if self.all.is_empty() {
            return (0, GlyphId(0), 0.0);
        }
        let id = self.all[font].1.glyph_id(c);
        let step = self.all[font].1.as_scaled(self.scale(font, px)).h_advance(id);
        (font, id, step)
    }

    /// Высоту букв библиотека считает от верха до низа шрифта, а нам нужен кегль.
    fn scale(&self, font: usize, px: f32) -> f32 {
        self.all.get(font).map_or(px, |(_, f)| f.height_unscaled() / f.units_per_em().unwrap_or(1000.0) * px)
    }
}

fn find(c: char, bold: bool) -> Option<FontVec> {
    let want = format!("sans-serif:weight={}:charset={:x}", if bold { 180 } else { 80 }, c as u32);
    let out = Command::new("fc-match").args(["-f", "%{file}\n%{index}", &want]).output().ok()?;
    let text = String::from_utf8(out.stdout).ok()?;
    let (file, index) = text.split_once('\n')?;
    // Старшие биты номера — готовая толщина изменяемого шрифта; её задаём сами.
    let index = index.trim().parse::<u32>().unwrap_or(0) & 0xFFFF;
    let mut font = FontVec::try_from_vec_and_index(std::fs::read(file).ok()?, index).ok()?;
    font.set_variation(b"wght", if bold { 600.0 } else { 400.0 });
    Some(font)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shapes_and_letters_land_where_asked() {
        let c = Canvas::new((200, 80), 2.0, 5.0);
        let dot = |x: usize, y: usize| c.dots.borrow()[y * 200 + x];
        c.block(Rect { x: 0.0, y: 0.0, w: 20.0, h: 10.0 }, 0.0, [1.0, 0.0, 0.0], 0.5);
        assert_eq!((dot(20, 20), dot(9, 20), dot(50, 20)), ([0.5, 0.0, 0.0, 0.5], [0.0; 4], [0.0; 4]));
        c.clear();
        c.text([1.0; 3], "Откат 回放", LABEL, Side::Right, Rect { x: 0.0, y: 0.0, w: 90.0, h: 30.0 }, 1.0);
        let inked: Vec<_> = (0..200 * 80).filter(|i| c.dots.borrow()[*i][3] > 0.5).map(|i| i % 200).collect();
        assert!(inked.len() > 100 && *inked.iter().max().unwrap() <= 190, "{}", inked.len());
        assert!(c.wrap("одно два три четыре пять", LABEL, 60.0).len() > 2);
        assert!(c.wrap("Replay_2026-12-31_19-08-00.mp4", LABEL, 60.0).iter().all(|l| c.wide(l, LABEL) <= 60.0));
    }
}
