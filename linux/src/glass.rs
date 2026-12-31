//! Жидкое и матовое стекло: то же, что считает glass.hlsl в версии для Windows, только процессором.
//! Снимок экрана под стеклом делаем один раз, при появлении окна.

use crate::canvas::Canvas;
use std::thread;

type Rgb = [f32; 3];

/// Снимок экрана под окном, размером с окно. Точки RGB подряд.
pub struct Backdrop {
    size: (usize, usize),
    sharp: Vec<Rgb>,
    /// Размытый, вчетверо меньше.
    soft: Vec<Rgb>,
    small: (usize, usize),
}

impl Backdrop {
    /// Без снимка — спокойный запасной фон.
    pub fn new(size: (usize, usize), sharp: Option<Vec<Rgb>>, unit: f32) -> Self {
        let (w, h) = size;
        let sharp = sharp.filter(|s| s.len() == w * h).unwrap_or_else(|| {
            let one = |i: usize| {
                let k = (i % w) as f32 / w as f32 * 0.4 + (i / w) as f32 / h as f32 * 0.6;
                mix([0.16, 0.20, 0.27], [0.30, 0.25, 0.33], k)
            };
            (0..w * h).map(one).collect()
        });
        let small = (w.div_ceil(4), h.div_ceil(4));
        let shrink = |i: usize| {
            let (x, y) = (i % small.0 * 4, i / small.0 * 4);
            let mut sum = [0.0; 3];
            let near = (0..16).map(|k| (x + k % 4).min(w - 1) + (y + k / 4).min(h - 1) * w);
            near.for_each(|at| add(&mut sum, sharp[at], 1.0 / 16.0));
            sum
        };
        let first: Vec<_> = (0..small.0 * small.1).map(shrink).collect();
        let blur = |from: &[Rgb], along: (f32, f32)| -> Vec<Rgb> {
            let one = |i: usize| {
                let (x, y) = ((i % small.0) as f32, (i / small.0) as f32);
                let (mut sum, mut total) = ([0.0; 3], 0.0);
                for k in -9..=9 {
                    let (weight, far) = ((-(k * k) as f32 / 26.0).exp(), k as f32 * unit * 0.45);
                    add(&mut sum, sample(from, small, x + along.0 * far, y + along.1 * far), weight);
                    total += weight;
                }
                sum.map(|v| v / total)
            };
            (0..small.0 * small.1).map(one).collect()
        };
        let soft = blur(&blur(&first, (1.0, 0.0)), (0.0, 1.0));
        Self { size, sharp, soft, small }
    }

    fn clear(&self, x: f32, y: f32) -> Rgb {
        sample(&self.sharp, self.size, x - 0.5, y - 0.5)
    }

    fn milky(&self, x: f32, y: f32) -> Rgb {
        sample(&self.soft, self.small, x / 4.0 - 0.5, y / 4.0 - 0.5)
    }

    /// Средняя яркость под прямоугольником: середина и полуразмеры.
    pub fn brightness(&self, [cx, cy, hw, hh]: [f32; 4]) -> f32 {
        let one = |i: usize| {
            let at = |k: usize| (k as f32 + 0.5) / 4.0 - 1.0;
            let c = self.milky(cx + at(i % 8) * hw, cy + at(i / 8) * hh);
            c[0] * 0.2126 + c[1] * 0.7152 + c[2] * 0.0722
        };
        (0..64).map(one).sum::<f32>() / 64.0
    }
}

fn sample(from: &[Rgb], (w, h): (usize, usize), x: f32, y: f32) -> Rgb {
    let (x, y) = (x.clamp(0.0, w as f32 - 1.0), y.clamp(0.0, h as f32 - 1.0));
    let (x0, y0) = (x as usize, y as usize);
    let (x1, y1) = ((x0 + 1).min(w - 1), (y0 + 1).min(h - 1));
    let (fx, fy) = (x.fract(), y.fract());
    let (a, b, c, d) = (from[y0 * w + x0], from[y0 * w + x1], from[y1 * w + x0], from[y1 * w + x1]);
    std::array::from_fn(|i| (a[i] * (1.0 - fx) + b[i] * fx) * (1.0 - fy) + (c[i] * (1.0 - fx) + d[i] * fx) * fy)
}

fn add(sum: &mut Rgb, c: Rgb, k: f32) {
    (0..3).for_each(|i| sum[i] += c[i] * k);
}

fn mix(a: Rgb, b: Rgb, k: f32) -> Rgb {
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * k)
}

fn smooth(from: f32, to: f32, x: f32) -> f32 {
    let t = ((x - from) / (to - from)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Капля: середина и полуразмеры, скругление, нажатие, ширина кромки, осветление. Всё в пикселях.
#[derive(Clone, Copy)]
pub struct Drop {
    pub at: (f32, f32),
    pub half: (f32, f32),
    pub radius: f32,
    pub press: f32,
    pub rim: f32,
    pub lift: f32,
}

/// Пластина стекла: что и где рисовать.
#[derive(Clone, Copy, PartialEq)]
pub struct Slab {
    pub unit: f32,
    /// Показатель преломления, а у матового стекла минус плотность.
    pub index: f32,
    /// Середина и полуразмеры, пиксели.
    pub panel: [f32; 4],
    /// Угол, под которым падает свет.
    pub light: f32,
    /// Светлое ли стекло, 0…1.
    pub day: f32,
    /// Скругление в точках макета и во сколько раз кромка уже обычной.
    pub form: (f32, f32),
}

fn edge(px: f32, py: f32, (hw, hh): (f32, f32), radius: f32, power: f32) -> f32 {
    let (qx, qy) = (px.abs() - hw + radius, py.abs() - hh + radius);
    let (mx, my) = (qx.max(0.0), qy.max(0.0));
    let far = if mx == 0.0 || my == 0.0 { mx.max(my) } else { (mx.powf(power) + my.powf(power)).powf(1.0 / power) };
    far + qx.max(qy).min(0.0) - radius
}

fn outward(px: f32, py: f32, half: (f32, f32), radius: f32, power: f32) -> (f32, f32) {
    let d = |x: f32, y: f32| edge(px + x, py + y, half, radius, power);
    let (gx, gy) = (d(0.5, 0.0) - d(-0.5, 0.0), d(0.0, 0.5) - d(0.0, -0.5));
    let long = gx.hypot(gy).max(1e-4);
    (gx / long, gy / long)
}

/// На сколько пикселей внутрь уводит луч стекло на расстоянии `t` от края, по закону Снеллиуса.
fn bend(t: f32, width: f32, thickness: f32, n: f32) -> f32 {
    let u = 1.0 - (t / width).clamp(0.0, 1.0);
    if u == 0.0 {
        return 0.0;
    }
    let h = (1.0 - u * u * u * u).max(1e-4).sqrt().sqrt();
    let slope = u * u * u / (h * h * h) * thickness / width;
    let sine = slope / (1.0 + slope * slope).sqrt();
    (sine.asin() - (sine / n).asin()).tan() * thickness * (0.3 + 0.7 * h)
}

/// Показатели для красного, зелёного и синего: преломляются они чуть по-разному.
fn spread(n: f32) -> Rgb {
    [-0.07, 0.0, 0.07].map(|k| n + (n - 1.0) * k)
}

fn light_of(c: Rgb) -> f32 {
    c[0] * c[0] * 0.2126 + c[1] * c[1] * 0.7152 + c[2] * c[2] * 0.0722
}

/// Приглушает яркое ровно настолько, чтобы белые буквы читались на любом фоне.
fn calm(c: Rgb, limit: f32) -> Rgb {
    let l = light_of(c).max(1e-4);
    let c = c.map(|v| v * (limit * (1.0 - (-l / limit).exp()) / l).sqrt());
    let grey = (c[0] + c[1] + c[2]) / 3.0;
    mix([grey; 3], c, 1.35).map(|v| v.max(0.0))
}

/// Добавляет белого ровно столько, чтобы читались тёмные буквы.
fn milk(c: Rgb, least: f32, base: f32) -> Rgb {
    let l = light_of(c);
    let (now, wanted) = (l.sqrt(), (l * l * l + least * least * least).cbrt().sqrt());
    mix(c, [1.0; 3], ((wanted - now) / (1.0 - now).max(0.05)).max(base))
}

fn gleam(t: f32, out: (f32, f32), light: f32, unit: f32) -> f32 {
    let facing = out.0 * light.cos() + out.1 * light.sin();
    let glow = facing.max(0.0).powi(3) + 0.55 * (-facing).max(0.0).powi(3);
    let thin = 1.0 - smooth(0.4 * unit, 2.2 * unit, t);
    thin * (0.16 + 0.95 * glow) + (-t / (7.0 * unit)).exp() * 0.16 * glow
}

impl Slab {
    /// Цвет одной точки, уже умноженный на непрозрачность; снаружи — тень.
    fn dot(&self, b: &Backdrop, x: f32, y: f32) -> [f32; 4] {
        const POWER: f32 = 2.5;
        let (px, py) = (x - self.panel[0], y - self.panel[1]);
        let half = (self.panel[2], self.panel[3]);
        let (radius, k) = (self.form.0 * self.unit, self.form.1 * self.unit);
        let d = edge(px, py, half, radius, POWER);
        let cover = (0.5 - d).clamp(0.0, 1.0);
        let low = edge(px, py - 9.0 * k, (half.0 - 5.0 * k, half.1 - 5.0 * k), radius, POWER).max(0.0) / (17.0 * k);
        let shade = 0.34 * (-low * low).exp();
        if cover == 0.0 {
            return [0.0, 0.0, 0.0, shade];
        }
        let t = (-d).max(0.0);
        let c = if self.index < 1.0 { self.frosted(b, x, y, t) } else { self.liquid(b, x, y, t, radius, k, half) };
        [c[0] * cover, c[1] * cover, c[2] * cover, cover + (1.0 - cover) * shade]
    }

    #[allow(clippy::too_many_arguments)]
    fn liquid(&self, b: &Backdrop, x: f32, y: f32, t: f32, radius: f32, k: f32, half: (f32, f32)) -> Rgb {
        let (px, py, unit) = (x - self.panel[0], y - self.panel[1], self.unit);
        let out = outward(px, py, half, radius, 2.5);
        let n = spread(self.index);
        let frost = 0.1 + 0.9 * smooth(6.0 * k, 32.0 * k, t);
        let dome = 0.14 * (n[1] - 1.0);
        let c: Rgb = std::array::from_fn(|i| {
            let far = bend(t, 50.0 * k, 105.0 * k, n[i]);
            let (qx, qy) = (x - px * dome - out.0 * far, y - py * dome - out.1 * far);
            b.clear(qx, qy)[i] * (1.0 - frost) + b.milky(qx, qy)[i] * frost
        });
        let inside = smooth(0.0, 30.0 * k, t);
        let dark = calm(c, 0.42 + (0.10 - 0.42) * inside).map(|v| v + 0.03);
        let bright = milk(c, 0.32 * inside, 0.2 * inside).map(|v| v * (1.0 - 0.3 * (-t / (4.0 * unit)).exp()));
        let c = mix(dark, bright, self.day);
        let facing = px / half.0 * self.light.cos() + py / half.1 * self.light.sin();
        let c = c.map(|v| v + 0.035 * (0.5 + 0.5 * facing).clamp(0.0, 1.0));
        let shine = gleam(t, out, self.light, unit);
        c.map(|v| v + shine * (0.55 + 0.45 * v))
    }

    /// Матовое стекло плоское: не преломляет и не бликует, а только рассеивает.
    fn frosted(&self, b: &Backdrop, x: f32, y: f32, t: f32) -> Rgb {
        let (dense, unit) = (-self.index, self.unit);
        let mut c = [0.0; 3];
        for i in 0..16 {
            let (turn, far) = (i as f32 * 2.4, ((i as f32 + 0.5) / 16.0).sqrt() * (4.0 + 44.0 * dense) * unit);
            add(&mut c, b.milky(x + far * turn.cos(), y + far * turn.sin()), 1.0 / 16.0);
        }
        let k = 0.25 + 0.5 * dense;
        let dark = mix(calm(c, 0.10), [0.10, 0.10, 0.13], k);
        let bright = mix(milk(c, 0.42, 0.3), [0.95, 0.95, 0.97], k);
        let grain = ((x.floor() * 12.9898 + y.floor() * 78.233).sin() * 43758.547).rem_euclid(1.0) - 0.5;
        mix(dark, bright, self.day).map(|v| v + grain * 0.018 + 0.10 * (1.0 - smooth(0.6 * unit, 1.6 * unit, t)))
    }

    /// Вся пластина, в несколько потоков.
    pub fn draw(&self, b: &Backdrop) -> Vec<[f32; 4]> {
        let (w, h) = b.size;
        let mut all = vec![[0.0; 4]; w * h];
        parallel(&mut all, w, |x, y| self.dot(b, x as f32 + 0.5, y as f32 + 0.5));
        all
    }
}

fn parallel(all: &mut [[f32; 4]], w: usize, one: impl Fn(usize, usize) -> [f32; 4] + Sync) {
    // Половина ядер: рядом работает игра.
    let count = thread::available_parallelism().map_or(2, |n| n.get() / 2).clamp(1, 8);
    let rows = (all.len() / w).div_ceil(count);
    let one = &one;
    thread::scope(|scope| {
        for (n, part) in all.chunks_mut(rows * w).enumerate() {
            scope.spawn(move || {
                part.iter_mut().enumerate().for_each(|(i, dot)| *dot = one(i % w, n * rows + i / w));
            });
        }
    });
}

/// Стекло, на нём надписи, а поверх капли, которые преломляют и то и другое. На выходе BGRA для окна.
pub fn compose(slab: &[[f32; 4]], ink: &Canvas, drops: &[Drop], how: &Slab, shown: f32) -> Vec<u8> {
    let (w, h) = ink.size;
    let letters = ink.dots.borrow();
    let mut under: Vec<[f32; 4]> = slab.to_vec();
    for (dot, ink) in under.iter_mut().zip(letters.iter()) {
        if ink[3] > 0.0 && dot[3] > 0.0 {
            (0..3).for_each(|i| dot[i] = dot[i] * (1.0 - ink[3]) + ink[i] * dot[3].min(1.0));
        }
    }
    for drop in drops.iter().filter(|d| d.half.0 > 0.5 && d.half.1 > 0.5) {
        splash(&mut under, (w, h), drop, how);
    }
    let byte = |v: f32| (v * shown * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
    under.iter().flat_map(|c| [byte(c[2].min(c[3])), byte(c[1].min(c[3])), byte(c[0].min(c[3])), byte(c[3])]).collect()
}

fn splash(under: &mut [[f32; 4]], (w, h): (usize, usize), drop: &Drop, how: &Slab) {
    let (unit, n) = (how.unit, spread(how.index.max(1.0)));
    let radius = drop.radius.min(drop.half.0).min(drop.half.1);
    let pad = 14.0 * unit;
    let span = |at: f32, half: f32, most: usize| {
        ((at - half - pad).max(0.0) as usize, ((at + half + pad).max(0.0) as usize).min(most))
    };
    let (x0, x1) = span(drop.at.0, drop.half.0, w);
    let (y0, y1) = span(drop.at.1, drop.half.1, h);
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let size = (x1 - x0, y1 - y0);
    let before: Vec<Rgb> =
        (y0..y1).flat_map(|y| under[y * w + x0..y * w + x1].iter().map(|c| [c[0], c[1], c[2]])).collect();
    for y in y0..y1 {
        for x in x0..x1 {
            let (px, py) = (x as f32 + 0.5 - drop.at.0, y as f32 + 0.5 - drop.at.1);
            let d = edge(px, py, drop.half, radius, 2.0);
            let cover = (0.5 - d).clamp(0.0, 1.0);
            let dot = &mut under[y * w + x];
            let low = edge(px, py - 2.5 * unit, drop.half, radius, 2.0).max(0.0) / (5.0 * unit);
            let shade = 1.0 - 0.28 * (-low * low).exp() * (1.0 - cover);
            (0..3).for_each(|i| dot[i] *= shade);
            if cover == 0.0 {
                continue;
            }
            let t = (-d).max(0.0);
            let out = outward(px, py, drop.half, radius, 2.0);
            let shine = gleam(t, out, how.light, unit);
            for i in 0..3 {
                let far = bend(t, drop.rim, drop.rim * 1.2, n[i]);
                let at = (x as f32 - x0 as f32 - out.0 * far, y as f32 - y0 as f32 - out.1 * far);
                let mut b = sample(&before, size, at.0, at.1)[i] * (1.0 + 0.12 * drop.press) + drop.lift;
                if how.index < 1.0 {
                    let k = if drop.lift > 0.05 { 0.92 } else { 0.10 };
                    b = b + (0.96 - b) * k + 0.10 * (1.0 - smooth(0.6 * unit, 1.6 * unit, t));
                } else {
                    b += shine * (0.7 + 0.3 * b);
                }
                dot[i] += (b * dot[3] - dot[i]) * cover;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glass_bends_only_at_the_rim() {
        assert_eq!(bend(60.0, 50.0, 105.0, 1.5), 0.0);
        assert!(bend(5.0, 50.0, 105.0, 1.5) > bend(25.0, 50.0, 105.0, 1.5));
        assert!(bend(5.0, 50.0, 105.0, 1.0).abs() < 1e-3);
        // Ровный фон остаётся ровным, белое под тёмным стеклом темнеет, снаружи только тень.
        let b = Backdrop::new((200, 160), Some(vec![[0.9; 3]; 200 * 160]), 1.0);
        let slab =
            Slab { unit: 1.0, index: 1.5, panel: [100.0, 80.0, 70.0, 50.0], light: 0.0, day: 0.0, form: (26.0, 0.6) };
        assert!((b.brightness(slab.panel) - 0.9).abs() < 0.01);
        let all = slab.draw(&b);
        let middle = all[80 * 200 + 100];
        assert!(middle[3] == 1.0 && middle[0] < 0.45, "{middle:?}");
        assert!(all[0][3] < 0.1 && all[0][0] == 0.0);
    }
}
