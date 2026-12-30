//! Значки из линий на сетке 24×24. Линии, а не картинки: их можно прорисовывать постепенно и красить в любой цвет.

use crate::canvas::{Canvas, Rect};
use std::f32::consts::{PI, TAU};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Icon {
    Gear,
    Film,
    Exit,
    Camera,
    Speaker,
    Bell,
    Gamepad,
    Gauge,
    Heat,
    Keyboard,
    Folder,
    Glass,
    Windows,
    Check,
    Warning,
    Info,
}

type Line = Vec<(f32, f32)>;

/// Дуга вокруг точки, углы в радианах, ноль — вправо, дальше по часовой стрелке.
fn arc((x, y): (f32, f32), r: f32, from: f32, to: f32) -> Line {
    let count = ((to - from).abs() * r).ceil().max(6.0) as usize;
    let at = |i: usize| from + (to - from) * i as f32 / count as f32;
    (0..=count).map(|i| (x + r * at(i).cos(), y + r * at(i).sin())).collect()
}

fn bar(x: f32, y: f32, w: f32, h: f32) -> Line {
    vec![(x, y), (x + w, y), (x + w, y + h), (x, y + h), (x, y)]
}

fn lines(icon: Icon) -> Vec<Line> {
    let center = (12.0, 12.0);
    match icon {
        Icon::Gear => {
            // Зубец — четверть шага на вершину и по стольку же на склоны и впадину.
            let tooth = |i: usize| {
                let r = if i % 4 < 2 { 9.5 } else { 7.0 };
                let a = (i as f32 - 0.5) * TAU / 32.0;
                (12.0 + r * a.cos(), 12.0 + r * a.sin())
            };
            vec![(0..=32).map(tooth).collect(), arc(center, 3.2, 0.0, TAU)]
        }
        Icon::Film => vec![bar(3.0, 5.0, 18.0, 14.0), vec![(10.0, 9.0), (15.0, 12.0), (10.0, 15.0), (10.0, 9.0)]],
        Icon::Exit => vec![arc(center, 8.5, -PI / 2.0 + 0.75, 1.5 * PI - 0.75), vec![(12.0, 2.5), (12.0, 11.5)]],
        Icon::Camera => vec![bar(2.5, 6.5, 13.0, 11.0), vec![(15.5, 10.5), (21.5, 7.5), (21.5, 16.5), (15.5, 13.5)]],
        Icon::Speaker => vec![
            vec![(3.0, 9.5), (6.5, 9.5), (11.5, 5.0), (11.5, 19.0), (6.5, 14.5), (3.0, 14.5), (3.0, 9.5)],
            arc((11.5, 12.0), 4.5, -0.8, 0.8),
            arc((11.5, 12.0), 8.5, -0.8, 0.8),
        ],
        Icon::Bell => {
            let mut dome = vec![(4.0, 17.0), (6.0, 14.5)];
            dome.extend(arc((12.0, 10.0), 6.0, PI, TAU));
            dome.extend([(18.0, 14.5), (20.0, 17.0), (4.0, 17.0)]);
            vec![dome, arc((12.0, 18.0), 2.6, 0.5, PI - 0.5)]
        }
        Icon::Gamepad => {
            let mut body = arc((7.5, 12.5), 5.0, PI / 2.0, 1.5 * PI);
            body.extend(arc((16.5, 12.5), 5.0, -PI / 2.0, PI / 2.0));
            body.push((7.5, 17.5));
            vec![body, vec![(5.5, 12.5), (9.5, 12.5)], vec![(7.5, 10.5), (7.5, 14.5)], arc((16.5, 12.5), 1.2, 0.0, TAU)]
        }
        Icon::Gauge => vec![arc((12.0, 14.0), 9.0, PI - 0.4, TAU + 0.4), vec![(12.0, 14.0), (16.5, 8.5)]],
        Icon::Heat => {
            // Градусник: трубка переходит в шарик, внутри — столбик.
            let mut tube = arc((10.0, 5.5), 2.5, PI, TAU);
            tube.extend(arc((10.0, 17.0), 4.5, -0.98, PI + 0.98));
            tube.push((7.5, 5.5));
            let marks = [6.0, 9.5, 13.0].map(|y| vec![(16.0, y), (19.0, y)]);
            [tube, vec![(10.0, 8.0), (10.0, 15.0)], arc((10.0, 17.0), 1.6, 0.0, TAU)].into_iter().chain(marks).collect()
        }
        Icon::Keyboard => vec![
            bar(2.5, 6.0, 19.0, 12.0),
            vec![(6.0, 10.0), (7.0, 10.0)],
            vec![(10.0, 10.0), (11.0, 10.0)],
            vec![(14.0, 10.0), (15.0, 10.0)],
            vec![(17.5, 10.0), (18.5, 10.0)],
            vec![(7.0, 14.5), (17.0, 14.5)],
        ],
        Icon::Folder => {
            vec![vec![(3.0, 19.0), (3.0, 5.5), (9.0, 5.5), (11.5, 8.0), (21.0, 8.0), (21.0, 19.0), (3.0, 19.0)]]
        }
        Icon::Glass => {
            vec![bar(4.0, 3.5, 16.0, 17.0), vec![(8.0, 13.0), (14.0, 7.0)], vec![(11.0, 15.5), (16.0, 10.5)]]
        }
        Icon::Windows => {
            vec![bar(3.5, 3.5, 7.5, 7.5), bar(13.0, 3.5, 7.5, 7.5), bar(3.5, 13.0, 7.5, 7.5), bar(13.0, 13.0, 7.5, 7.5)]
        }
        Icon::Check => vec![vec![(5.0, 12.5), (10.0, 17.5), (19.5, 7.0)]],
        Icon::Warning => vec![
            vec![(12.0, 3.5), (21.5, 20.0), (2.5, 20.0), (12.0, 3.5)],
            vec![(12.0, 9.5), (12.0, 14.0)],
            vec![(12.0, 16.4), (12.0, 17.4)],
        ],
        Icon::Info => {
            vec![arc(center, 9.0, 0.0, TAU), vec![(12.0, 11.0), (12.0, 16.5)], vec![(12.0, 7.2), (12.0, 8.2)]]
        }
    }
}

/// Рисует значок в квадрате. `part` — какая часть каждой линии уже проведена, 0…1.
pub unsafe fn draw(canvas: &Canvas, icon: Icon, r: Rect, ink: [f32; 3], alpha: f32, width: f32, part: f32) {
    let k = r.w / 24.0;
    for line in lines(icon) {
        let line: Line = line.into_iter().map(|(x, y)| (r.x + x * k, r.y + y * k)).collect();
        canvas.line(&start_of(&line, part), ink, alpha, width);
    }
}

/// Начало ломаной: такая доля её длины.
fn start_of(line: &[(f32, f32)], part: f32) -> Line {
    if part >= 1.0 {
        return line.to_vec();
    }
    let length = |a: (f32, f32), b: (f32, f32)| (b.0 - a.0).hypot(b.1 - a.1);
    let mut left = line.windows(2).map(|p| length(p[0], p[1])).sum::<f32>() * part.max(0.0);
    let mut done = vec![line[0]];
    for pair in line.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        let step = length(a, b);
        if step >= left {
            let k = left / step.max(1e-6);
            done.push((a.0 + (b.0 - a.0) * k, a.1 + (b.1 - a.1) * k));
            break;
        }
        left -= step;
        done.push(b);
    }
    done
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icons_fit_and_grow() {
        use Icon::*;
        for icon in [
            Gear, Film, Exit, Camera, Speaker, Bell, Gamepad, Gauge, Heat, Keyboard, Folder, Glass, Windows, Check,
            Warning, Info,
        ] {
            for line in lines(icon) {
                assert!(
                    line.len() > 1 && line.iter().all(|(x, y)| (0.0..=24.0).contains(x) && (0.0..=24.0).contains(y))
                );
            }
        }
        let line = [(0.0, 0.0), (10.0, 0.0), (10.0, 10.0)];
        assert_eq!(start_of(&line, 0.75), [(0.0, 0.0), (10.0, 0.0), (10.0, 5.0)]);
        assert_eq!(start_of(&line, 0.0), [(0.0, 0.0), (0.0, 0.0)]);
    }
}
