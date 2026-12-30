//! Графики на страницах настроек.

use super::glass::*;
use crate::{
    canvas::{CENTER, LEADING, Rect, TRAILING},
    heat,
};

/// Линии на графике сравнения: прежний замер и новый. Видны и на тёмном стекле, и на светлом.
const LINES: [[f32; 3]; 2] = [[0.95, 0.6, 0.15], [0.2, 0.6, 1.0]];

/// Температуры за последние минуты.
pub unsafe fn heat(g: &Graphics, ink: [f32; 3], r: Rect, traces: &[heat::Trace], minutes: u32) {
    g.canvas.block(r, 10.0, ink, 0.08);
    let inside = Rect { x: r.x + 40.0, y: r.y + 12.0, w: r.w - 52.0, h: r.h - 40.0 };
    let (low, high) = heat::scale(traces);
    let height = |v: f32| inside.y + inside.h * (high - v) / (high - low);
    // Подписи через десять градусов, а если их много — через двадцать.
    let step = if high - low > 50.0 { 20.0 } else { 10.0 };
    let mut mark = low;
    while mark <= high {
        let y = height(mark);
        g.canvas.line(&[(inside.x, y), (inside.x + inside.w, y)], ink, 0.14, 1.0);
        let text = Rect { x: r.x, y: y - 10.0, w: 33.0, h: 20.0 };
        g.text(ink, &format!("{mark:.0}°"), Font::Small, TRAILING, text, 0.85);
        mark += step;
    }
    let below = Rect { y: r.y + r.h - 24.0, h: 20.0, ..inside };
    g.text(ink, &format!("{minutes} мин назад"), Font::Small, LEADING, below, 0.85);
    g.text(ink, "сейчас", Font::Small, TRAILING, below, 0.85);
    for t in traces {
        for line in &t.lines {
            let line: Vec<_> = line.iter().map(|(x, v)| (inside.x + x * inside.w, height(*v))).collect();
            g.canvas.line(&line, heat::SENSORS[t.sensor].color, 1.0, 2.0);
        }
    }
    if traces.is_empty() {
        g.text(ink, "Жду датчики", Font::Small, CENTER, inside, 0.85);
    }
}

/// Сравнение замеров: FPS или, если `warm`, градусов.
pub unsafe fn runs(g: &Graphics, ink: [f32; 3], r: Rect, lines: &[Vec<f32>], warm: bool) {
    g.canvas.block(r, 10.0, ink, 0.08);
    let high = lines.iter().flatten().fold(1.0f32, |top, v| top.max(*v));
    // FPS считаем от нуля, а температуру — от десятка ниже наименьшей: иначе линии легли бы плашмя.
    let low = lines.iter().flatten().fold(f32::MAX, |low, v| low.min(*v)).min(high);
    let low = if warm { ((low - 5.0) / 10.0).floor() * 10.0 } else { 0.0 };
    let top = low + (high - low) * 1.1;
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
            g.text(ink, name, Font::Small, LEADING, Rect { x: x + 17.0, y: r.y + 3.0, w: 60.0, h: 20.0 }, 0.9);
        }
        let step = inside.w / (line.len().max(2) - 1) as f32;
        let at = |(i, v): (usize, &f32)| (inside.x + i as f32 * step, inside.y + inside.h * (top - v) / (top - low));
        let points: Vec<_> = line.iter().enumerate().map(at).collect();
        g.canvas.line(&points, color, 1.0, 2.0);
    }
    let mark = Rect { x: r.x, y: r.y + 3.0, w: r.w - 10.0, h: 20.0 };
    let range = if warm { format!("{low:.0}–{high:.0}°") } else { format!("до {high:.0} FPS") };
    g.text(ink, &range, Font::Small, TRAILING, mark, 0.85);
}
