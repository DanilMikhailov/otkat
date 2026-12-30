//! Температуры: что с ними было за последние два часа, график и предупреждения о перегреве.

use crate::{
    CONFIG, beep,
    config::Config,
    fail, game,
    monitor::{self, comma},
    note,
    ring::SEC,
    sensors::Values,
    video::now,
    words::tr,
};
use std::{
    collections::VecDeque,
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
};

pub struct Sensor {
    /// Имя в otkat.ini и среди показаний.
    pub id: &'static str,
    pub name: &'static str,
    pub color: [f32; 3],
}

pub const COUNT: usize = 6;
/// Цвета различимы и на тёмном стекле, и на светлом.
pub const SENSORS: [Sensor; COUNT] = [
    Sensor { id: "gpu_temp", name: "Видеокарта", color: [1.0, 0.6, 0.15] },
    Sensor { id: "gpu_hot", name: "Горячая точка", color: [1.0, 0.4, 0.42] },
    Sensor { id: "gpu_mem", name: "Память видеокарты", color: [0.78, 0.45, 1.0] },
    Sensor { id: "cpu_temp", name: "Процессор", color: [0.25, 0.65, 1.0] },
    Sensor { id: "ssd_temp", name: "Накопитель", color: [0.25, 0.8, 0.5] },
    Sensor { id: "board", name: "Плата", color: [0.85, 0.8, 0.3] },
];

/// Показания одной секунды, по порядку SENSORS. NaN — датчик молчал.
type Moment = (i64, [f32; COUNT]);
static HISTORY: Mutex<VecDeque<Moment>> = Mutex::new(VecDeque::new());
const LONGEST: i64 = 2 * 60 * 60 * SEC;

/// Открыта страница температур: показания нужны и вне игры.
pub static WATCHING: AtomicBool = AtomicBool::new(false);

/// Нужны ли сейчас датчики ради температур.
pub fn wanted(c: &Config) -> bool {
    let game = c.temps_log == 1 || c.heat + c.heat_cpu + c.heat_ssd > 0;
    WATCHING.load(Relaxed) || began().is_some() || c.temps_log == 2 || game && game::on()
}

/// Свежие показания, раз в секунду.
pub fn record(values: &Values) {
    let time = now();
    let one = SENSORS.map(|s| values.get(s.id).copied().unwrap_or(f32::NAN));
    if one.iter().any(|v| v.is_finite()) {
        let mut history = HISTORY.lock().unwrap();
        history.push_back((time, one));
        while history.front().is_some_and(|(old, _)| time - old > LONGEST) {
            history.pop_front();
        }
    }
    warn(values);
}

/// Предупреждает о перегреве: сколько секунд подряд горячо каждому.
fn warn(values: &Values) {
    static BURNING: Mutex<[u32; 3]> = Mutex::new([0; 3]);
    let limits = {
        let c = CONFIG.lock().unwrap();
        [("gpu_temp", c.heat), ("cpu_temp", c.heat_cpu), ("ssd_temp", c.heat_ssd)]
    };
    let mut hot = vec![];
    for ((id, limit), burning) in limits.into_iter().zip(BURNING.lock().unwrap().iter_mut()) {
        let (limit, degrees) = (limit as f32, values.get(id).copied().unwrap_or(0.0));
        // Три секунды подряд: один скачок ничего не значит. А повторяем, только если успела остыть.
        let before = *burning;
        *burning = if limit > 0.0 && degrees >= limit {
            *burning + 1
        } else if degrees < limit - 7.0 {
            0
        } else {
            *burning
        };
        if *burning == 3 && before == 2 {
            hot.push((id, degrees));
        }
    }
    for (id, degrees) in hot {
        let (title, hint) = match id {
            "gpu_temp" => ("Видеокарта нагрелась до", "Проверьте вентиляторы и пыль или снизьте настройки графики."),
            "cpu_temp" => ("Процессор нагрелся до", "Проверьте кулер и пыль."),
            _ => ("Накопитель нагрелся до", "Горячий накопитель замедляется. Проверьте, продувается ли он."),
        };
        beep(false);
        fail(&format!("{title} {degrees:.0}°"), hint.into());
    }
}

/// Что было с одним датчиком за промежуток.
#[derive(Clone, Debug, PartialEq)]
pub struct Trace {
    /// Номер в SENSORS.
    pub sensor: usize,
    /// Отрезки линии: где по ширине, 0…1, и сколько градусов. Там, где не следили, линия прерывается.
    pub lines: Vec<Vec<(f32, f32)>>,
    pub last: f32,
    pub low: f32,
    pub high: f32,
    pub average: f32,
}

/// Сколько минут показать на графике: столько, сколько выбрано, но не больше, чем успели накопить.
pub fn span(minutes: u32) -> u32 {
    let oldest = HISTORY.lock().unwrap().front().map_or(0, |(time, _)| now() - time);
    ((oldest / (60 * SEC)) as u32 + 1).min(minutes)
}

/// Линии выбранных датчиков за последние `minutes` минут.
pub fn traces(ids: &[String], minutes: u32) -> Vec<Trace> {
    let (end, long) = (now(), minutes as i64 * 60 * SEC);
    let history = HISTORY.lock().unwrap();
    let chosen = (0..COUNT).filter(|i| ids.iter().any(|id| id == SENSORS[*i].id));
    chosen.filter_map(|i| trace(history.iter(), i, end - long, end)).collect()
}

fn trace<'a>(history: impl Iterator<Item = &'a Moment>, sensor: usize, from: i64, to: i64) -> Option<Trace> {
    const STEPS: i64 = 160;
    let step = ((to - from) / STEPS).max(SEC);
    let values = history.filter(|(time, _)| (from..=to).contains(time)).map(|(time, all)| (*time, all[sensor]));
    let (mut lines, mut line) = (vec![], vec![]);
    let (mut low, mut high, mut sum, mut count) = (f32::MAX, f32::MIN, 0.0, 0u32);
    let (mut last, mut part) = (None::<(i64, f32)>, None::<(i64, f32, u32)>);
    let point = |(slot, sum, n): (i64, f32, u32)| {
        let middle = (slot * step + step / 2).clamp(from, to);
        ((middle - from) as f32 / (to - from) as f32, sum / n as f32)
    };
    for (time, value) in values.filter(|v| v.1.is_finite()) {
        (low, high, sum, count) = (low.min(value), high.max(value), sum + value, count + 1);
        let slot = time.div_euclid(step);
        part = match part {
            Some((old, sum, n)) if old == slot => Some((old, sum + value, n + 1)),
            old => {
                line.extend(old.map(point));
                Some((slot, value, 1))
            }
        };
        if last.is_some_and(|(old, _)| time - old > step.max(5 * SEC)) {
            lines.push(std::mem::take(&mut line)); // тут не следили
        }
        last = Some((time, value));
    }
    line.extend(part.map(point));
    lines.push(line);
    lines.retain(|line| !line.is_empty());
    last.map(|(_, last)| Trace { sensor, lines, last, low, high, average: sum / count as f32 })
}

// --- замер -------------------------------------------------------------------------------------

/// Идущий замер: когда начался и в какой игре.
static MEASURE: Mutex<Option<(i64, String)>> = Mutex::new(None);
const TABLE: &str = "Температуры.csv";

pub fn began() -> Option<i64> {
    MEASURE.lock().unwrap().as_ref().map(|m| m.0)
}

pub fn measure_label() -> &'static str {
    if began().is_some() {
        "Закончить замер температур"
    } else {
        "Начать замер температур"
    }
}

/// Начинает замер температур или заканчивает его и записывает итог. Игра для него не нужна.
pub fn measure() {
    let mut current = MEASURE.lock().unwrap();
    let game = || game::name(i64::MAX).unwrap_or_default();
    let Some((began, name)) = current.take() else {
        *current = Some((now(), game()));
        drop(current);
        beep(true);
        return monitor::wake();
    };
    drop(current);
    match save(began, &if name.is_empty() { game() } else { name }) {
        Ok(Some(result)) => {
            beep(true);
            note("Замер температур готов", result);
        }
        Ok(None) => {
            beep(false);
            fail("Замер не удался", "Ни один датчик температуры не ответил.".into());
        }
        Err(e) => {
            beep(false);
            fail("Замер не записан", format!("{TABLE}: {e}"));
        }
    }
}

/// Программа закрывается: идущий замер не пропадёт.
pub fn finish() {
    if began().is_some() {
        measure();
    }
}

/// Дописывает в таблицу, что было с этого момента. None — датчики молчали.
// ponytail: история хранит два часа, поэтому от замера длиннее останутся последние два.
pub fn save(since: i64, name: &str) -> std::io::Result<Option<String>> {
    let runs: Vec<Vec<f32>> = {
        let history = HISTORY.lock().unwrap();
        let mine: Vec<_> = history.iter().filter(|(time, _)| *time >= since).map(|(_, all)| *all).collect();
        (0..COUNT).map(|i| mine.iter().map(|all| all[i]).filter(|v| v.is_finite()).collect()).collect()
    };
    if runs.iter().all(|run| run.is_empty()) {
        return Ok(None);
    }
    let mean = |part: &[f32]| part.iter().sum::<f32>() / part.len() as f32;
    let high = |run: &[f32]| run.iter().copied().fold(f32::MIN, f32::max);
    let mut head: Vec<String> = ["Дата", "Игра", "Секунд"].map(tr).into();
    let mut cells = vec![monitor::plain(name), ((now() - since) / SEC).to_string()];
    for (s, run) in SENSORS.iter().zip(&runs) {
        head.extend([format!("{}, °C", tr(s.name)), format!("{}, {} °C", tr(s.name), tr("максимум"))]);
        cells.extend(match &run[..] {
            [] => [String::new(), String::new()],
            run => [mean(run), high(run)].map(|v| comma(v, 1)),
        });
    }
    // Ход замера: не больше ста точек.
    for (s, run) in SENSORS.iter().zip(&runs) {
        head.push(format!("{}: {}", tr(s.name), tr("по ходу замера")));
        let course = run.chunks(run.len().div_ceil(100).max(1)).map(|part| comma(mean(part), 0));
        cells.push(course.collect::<Vec<_>>().join(" "));
    }
    monitor::append(TABLE, &head.join(";"), &cells.join(";"))?;
    let known = SENSORS.iter().zip(&runs).filter(|(_, run)| !run.is_empty());
    let line = |(s, run): (&Sensor, &Vec<f32>)| {
        format!("{}: {} {:.0}°, {} {:.0}°", tr(s.name), tr("в среднем"), mean(run), tr("максимум"), high(run))
    };
    Ok(Some(known.take(3).map(line).collect::<Vec<_>>().join("\n")))
}

/// Замер из таблицы.
#[derive(Debug, PartialEq)]
pub struct Run {
    pub date: String,
    pub name: String,
    /// Среднее, наибольшее и ход замера у каждого датчика, который отвечал.
    pub sensors: [Option<(f32, f32, Vec<f32>)>; COUNT],
}

/// Номера выбранных для сравнения замеров, если считать с нового.
pub static COMPARED: Mutex<Vec<usize>> = Mutex::new(Vec::new());

/// Последние замеры, начиная с нового.
pub fn runs() -> Vec<Run> {
    monitor::table(TABLE).lines().rev().filter_map(run).take(30).collect()
}

fn run(line: &str) -> Option<Run> {
    let cells: Vec<_> = line.split(';').collect();
    cells.get(2)?.parse::<u32>().ok()?; // заголовок таблицы
    let number = |i: usize| cells.get(i)?.replace(',', ".").parse::<f32>().ok();
    let one = |i: usize| {
        let course = cells.get(3 + 2 * COUNT + i)?.split(' ').filter_map(|n| n.parse().ok()).collect();
        Some((number(3 + 2 * i)?, number(4 + 2 * i)?, course))
    };
    Some(Run { date: cells[0].into(), name: cells[1].into(), sensors: std::array::from_fn(one) })
}

/// С какой температуры цвет числа меняется на жёлтый и на красный. Накопителям жарко раньше.
pub fn alarm(id: &str) -> Option<(f32, f32)> {
    SENSORS.iter().any(|s| s.id == id).then_some(match id {
        "ssd_temp" => (65.0, 75.0),
        "gpu_hot" | "gpu_mem" => (95.0, 105.0),
        _ => (80.0, 90.0),
    })
}

/// Границы графика: с запасом, кратно десяти, и не уже двадцати градусов.
pub fn scale(traces: &[Trace]) -> (f32, f32) {
    let low = traces.iter().map(|t| t.low).fold(f32::MAX, f32::min);
    let high = traces.iter().map(|t| t.high).fold(f32::MIN, f32::max);
    if low > high {
        return (30.0, 90.0);
    }
    let (low, high) = (((low - 2.0) / 10.0).floor() * 10.0, ((high + 2.0) / 10.0).ceil() * 10.0);
    (low, high.max(low + 20.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_follow_the_readings() {
        let one = |v: f32| {
            let mut all = [f32::NAN; COUNT];
            all[0] = v;
            all
        };
        // Минуту греется с 40 до 70, полминуты никто не следил, ещё минуту держится 70.
        let history: Vec<Moment> = (0..60)
            .map(|s| (s * SEC, one(40.0 + s as f32 * 0.5)))
            .chain((90..150).map(|s| (s * SEC, one(70.0))))
            .collect();
        let t = trace(history.iter(), 0, 0, 150 * SEC).unwrap();
        assert_eq!((t.lines.len(), t.last, t.low, t.high), (2, 70.0, 40.0, 70.0));
        assert!((t.average - 62.4).abs() < 0.1, "{}", t.average);
        assert!(t.lines.iter().flatten().all(|(x, v)| (0.0..=1.0).contains(x) && (40.0..=70.0).contains(v)));
        assert!(t.lines[0].windows(2).all(|p| p[1].0 > p[0].0 && p[1].1 >= p[0].1));
        assert!(trace(history.iter(), 3, 0, 150 * SEC).is_none()); // этот датчик молчал
        assert_eq!((scale(&[t]), scale(&[])), ((30.0, 80.0), (30.0, 90.0)));
        let line = "30.12.2026 20:47;Indie;90;61,5;70,0;;;;;55,0;58,5;;;;;60 63;;;54 56;;";
        let back = run(line).unwrap();
        assert_eq!((back.name.as_str(), &back.sensors[0]), ("Indie", &Some((61.5, 70.0, vec![60.0, 63.0]))));
        assert_eq!((&back.sensors[1], &back.sensors[3]), (&None, &Some((55.0, 58.5, vec![54.0, 56.0]))));
        assert_eq!((run("Дата;Игра;Секунд"), run("")), (None, None));
        assert_eq!((alarm("ssd_temp"), alarm("fps")), (Some((65.0, 75.0)), None));
    }
}
