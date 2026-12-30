//! Мониторинг поверх игры: FPS, время кадров и датчики.
//! Это обычное прозрачное окно, которое пропускает мышь насквозь. Внутрь игры ничего не попадает.
// ponytail: поверх игры в настоящем полноэкранном режиме (старые DirectX 9 и 11) обычное окно не видно. Там помог бы
// только код внутри игры, как у RivaTuner, а его не терпят некоторые античиты. Игре нужен режим «без рамки».

use crate::words::{self, tr};
use crate::{
    CONFIG, RECORDING, beep,
    canvas::{Canvas, Hold, LEADING, RED, Rect, TRAILING, composed, stay_on_top},
    clock,
    config::Config,
    current, driver, fail, folder,
    frames::{self, Pace},
    game,
    heat::{self, SENSORS, Trace},
    lhm::{self, Volt},
    log, note, others,
    ring::SEC,
    sensors::{Sensors, Values},
    store,
    video::{SHOWN, displays, now, open_device},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Write,
    mem::size_of,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
    thread,
    time::Duration,
};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::{
            Direct3D11::D3D11_CREATE_DEVICE_FLAG,
            DirectWrite::*,
            Dxgi::{DXGI_ERROR_NOT_FOUND, IDXGISurface, IDXGISwapChain1},
            Gdi::{GetMonitorInfoW, HMONITOR, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromWindow},
        },
        System::{
            Com::{COINIT_MULTITHREADED, CoInitializeEx},
            SystemInformation::GetLocalTime,
        },
        UI::{
            HiDpi::*,
            Input::KeyboardAndMouse::{GetCapture, ReleaseCapture, SetCapture},
            WindowsAndMessaging::*,
        },
    },
    core::{Error, Result, w},
};

/// Показатели по разделам: имя в otkat.ini и название в настройках.
pub const METRICS: [(&str, &[(&str, &str)]); 5] = [
    (
        "Кадры",
        &[
            ("fps", "FPS"),
            ("average", "Средний FPS за минуту"),
            ("low1", "1 % худших кадров"),
            ("low01", "0,1 % худших кадров"),
            ("graph", "Время кадра и график"),
        ],
    ),
    (
        "Видеокарта",
        &[
            ("gpu", "Нагрузка"),
            ("gpu_clock", "Частота"),
            ("gpu_power", "Мощность"),
            ("gpu_volt", "Напряжение"),
            ("vram", "Видеопамять"),
        ],
    ),
    (
        "Процессор",
        &[
            ("cpu", "Нагрузка"),
            ("cpu_clock", "Частота"),
            ("cpu_power", "Мощность"),
            ("cpu_volt", "Напряжение"),
            ("cores", "Ядра"),
        ],
    ),
    (
        "Температура",
        &[
            ("temp_graph", "График температур"),
            ("gpu_temp", "Видеокарта"),
            ("gpu_hot", "Горячая точка"),
            ("gpu_mem", "Память видеокарты"),
            ("cpu_temp", "Процессор"),
            ("ssd_temp", "Накопитель"),
            ("board", "Плата"),
        ],
    ),
    (
        "Остальное",
        &[
            ("ram", "Оперативная память"),
            ("battery", "Заряд батареи"),
            ("battery_power", "Расход батареи"),
            ("ram_volt", "Напряжение памяти"),
            ("v12", "Линия 12 В"),
            ("disk", "Диск"),
            ("net", "Сеть"),
            ("time", "Часы"),
        ],
    ),
];

/// Открыта страница настроек мониторинга, и его можно двигать мышью.
pub static PLACING: AtomicBool = AtomicBool::new(false);
/// Открыта страница напряжений: датчики нужны и без окна поверх игры.
pub static VOLTAGE: AtomicBool = AtomicBool::new(false);
/// Напряжения от LibreHardwareMonitor. None — он не запущен.
static VOLTS: Mutex<Option<Vec<Volt>>> = Mutex::new(None);
/// Поток мониторинга работает.
static AWAKE: AtomicBool = AtomicBool::new(false);
/// Последние показания датчиков и нагрузка каждого ядра, %.
static HARDWARE: Mutex<(Values, Vec<f32>)> = Mutex::new((Values::new(), Vec::new()));
/// Показатели, для которых на этом компьютере не нашлось датчика. В мониторинге им не место.
pub static ABSENT: Mutex<BTreeSet<&'static str>> = Mutex::new(BTreeSet::new());
/// Право считать кадры есть, а Windows не даёт.
const LATE: &str = "Похоже, мешает античит. Перезапустите игру, не закрывая «Откат».";
/// Идущий замер.
static MEASURE: Mutex<Option<Measure>> = Mutex::new(None);

struct Measure {
    began: i64,
    pid: u32,
    name: String,
    /// Суммы показаний датчиков и сколько их было.
    sums: BTreeMap<&'static str, (f32, u32)>,
}

/// Запускает поток мониторинга, если он нужен. Всё остальное время от него не остаётся ничего.
pub fn wake() {
    if wanted() && !AWAKE.swap(true, Relaxed) {
        thread::spawn(|| {
            let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            if let Err(e) = unsafe { watch() } {
                static TOLD: AtomicBool = AtomicBool::new(false);
                if TOLD.swap(true, Relaxed) {
                    log(format!("Мониторинг: {e}"));
                } else {
                    fail("Мониторинг прервался", format!("Через несколько секунд он попробует снова. {e}"));
                }
                thread::sleep(Duration::from_secs(5)); // могли обновлять драйвер видеокарты
            }
            AWAKE.store(false, Relaxed);
        });
    }
}

fn wanted() -> bool {
    counting() || VOLTAGE.load(Relaxed) || heat::wanted(&CONFIG.lock().unwrap())
}

/// Нужны ли кадры игры. Для напряжений и перегрева хватает датчиков.
fn counting() -> bool {
    visible() || MEASURE.lock().unwrap().is_some()
}

fn visible() -> bool {
    let c = current();
    c.monitor && (!c.monitor_games || PLACING.load(Relaxed) || game::on())
}

/// Чьи кадры считать: игры, а без неё — программы на переднем плане.
fn target() -> Option<u32> {
    game::pid().or_else(game::front)
}

/// Включает счёт кадров. Не вышло, хотя право есть, — скорее всего, помешал античит, и об этом стоит сказать.
unsafe fn listen() -> Option<frames::Listener> {
    static TOLD: AtomicBool = AtomicBool::new(false);
    let started = frames::Listener::start();
    if let Err(e) = &started {
        log(format!("Кадры игр не видны: {e}"));
        if frames::allowed() && !TOLD.swap(true, Relaxed) {
            fail("Точного FPS пока нет", LATE.into());
        }
    }
    started.ok()
}

unsafe fn watch() -> Result<()> {
    let owner = Arc::new(());
    let weak = Arc::downgrade(&owner);
    thread::spawn(move || {
        let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if let Err(e) = unsafe { poll(weak) } {
            log(format!("Датчики: {e}"));
        }
    });
    let (mut listener, mut tried) = (None::<frames::Listener>, i64::MIN / 2);
    let mut overlay = None::<Overlay>;
    let (mut drawn, mut counted, mut shown) = (0, now(), SHOWN.load(Relaxed));
    let (mut state, mut rough, mut flushed) = (State::default(), None, 0);
    while wanted() {
        let (cfg, time) = (CONFIG.lock().unwrap().clone(), now());
        if let Some(listener) = &listener
            && time - flushed >= SEC / 10
        {
            listener.flush();
            flushed = time;
        }
        if !counting() {
            (listener, tried) = (None, i64::MIN / 2);
        } else if !listener.as_ref().is_some_and(|l| l.alive()) && time - tried > 5 * SEC {
            drop(listener.take()); // сеанс закрыли, или античит ещё работал, а теперь мог и закончить
            (listener, tried) = (listen(), time);
        }
        let measure = MEASURE.lock().unwrap().as_ref().map(|m| (m.pid, m.began));
        frames::forget(measure);
        // Пока Windows не разрешила считать кадры игры, показываем хотя бы кадры экрана: их видит запись повтора.
        if time - counted >= SEC {
            let total = SHOWN.load(Relaxed);
            let count = total.wrapping_sub(shown) as f32 * SEC as f32 / (time - counted) as f32;
            rough = (listener.is_none() && total != shown).then_some(count.round());
            (counted, shown) = (time, total);
        }

        if visible() {
            let placing = PLACING.load(Relaxed);
            let running = measure.map(|m| m.1).or_else(heat::began);
            let look = Look::new(&cfg, running.is_some());
            if overlay.as_ref().is_none_or(|o| o.look != look) {
                drop(overlay.take()); // сначала убираем прежнее окно
                overlay = Some(Overlay::open(look)?);
                drawn = 0;
            }
            let overlay = overlay.as_mut().unwrap();
            let pid = measure.map(|m| m.0).or_else(target).unwrap_or(0);
            let due = time - drawn > SEC / cfg.monitor_rate as i64 - SEC / 50;
            if due {
                drawn = time;
                (state.values, state.cores) = HARDWARE.lock().unwrap().clone();
                state.values.extend(rough.map(|fps| ("rough", fps)));
                state.measure = running.map(|began| time - began);
                state.heat =
                    if overlay.has(Cell::Heat) { heat::traces(&cfg.temps, heat::span(cfg.temps_span)) } else { vec![] };
                if let Some(p) = frames::pace(&frames::times(pid, time - frames::WINDOW), time) {
                    state.values.extend(p.fps.map(|fps| ("fps", fps)));
                    state.values.extend([("average", p.average), ("low1", p.low1), ("low01", p.low01)]);
                    if let (Some(_), Some(name)) = (p.fps, game::name(i64::MAX)) {
                        log(format!("Точный FPS есть: {name}")); // в журнале эта строка будет одна
                    }
                }
                let last = frames::lengths(&frames::times(pid, time - SEC));
                let last = &last[last.len().saturating_sub(20)..];
                state.usual = (!last.is_empty()).then(|| last.iter().sum::<f32>() / last.len() as f32);
                overlay.settle(cfg.monitor_place, placing);
            }
            if due || overlay.has(Cell::Graph) {
                state.end = time - LATE_BY;
                state.graph = curve(&frames::times(pid, state.end - SPAN - 3 * SEC), state.end);
                state.ease();
                overlay.draw(&state, &cfg, placing)?;
            }
        } else {
            overlay = None;
        }

        let live = overlay.as_ref().is_some_and(|o| o.has(Cell::Graph));
        let pause = if live { 30 } else { 1000 / cfg.monitor_rate.max(2) };
        MsgWaitForMultipleObjectsEx(None, pause, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
        let mut msg = MSG::default();
        while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
            DispatchMessageW(&msg);
        }
    }
    Ok(())
}

/// Датчики, пока жив `owner`. Поток у них свой: драйвер может отвечать долго, а график кадров ждать не должен.
unsafe fn poll(owner: Weak<()>) -> Result<()> {
    *HARDWARE.lock().unwrap() = Default::default();
    let (mut sensors, mut seen, mut reads) = (Sensors::new()?, BTreeSet::new(), 0);
    let (mut volts, mut asked) = (lhm::read(), now());
    let mut own = driver::Reader::default();
    loop {
        thread::sleep(Duration::from_secs(1)); // нагрузка и скорости — это разница между двумя замерами
        if owner.strong_count() == 0 {
            return Ok(());
        }
        let mut values = sensors.read();
        if volts.is_some() || now() - asked > 10 * SEC {
            (volts, asked) = (lhm::read(), now()); // его могли запустить позже нас
        }
        values.extend(lhm::metrics(volts.as_deref().unwrap_or_default()));
        // Температура процессора: свой датчик, а без него — любая программа, у которой она есть.
        let cpu = own.cpu().map(|v| ("свой датчик", v));
        let cpu = cpu.or_else(|| Some(("LibreHardwareMonitor", *values.get("cpu_temp")?))).or_else(others::cpu);
        if let Some((who, degrees)) = cpu {
            values.insert("cpu_temp", degrees);
            log(format!("Температура процессора: {who}"));
        }
        VOLTS.lock().unwrap().clone_from(&volts);
        if let Some(m) = &mut *MEASURE.lock().unwrap() {
            for (name, value) in &values {
                let sum = m.sums.entry(name).or_default();
                *sum = (sum.0 + value, sum.1 + 1);
            }
        }
        heat::record(&values);
        seen.extend(values.keys().copied());
        *HARDWARE.lock().unwrap() = (values, sensors.cores.clone());
        reads += 1;
        if reads >= 3 {
            let known = METRICS[1..].iter().flat_map(|group| group.1).map(|metric| metric.0);
            let absent: BTreeSet<_> =
                known.filter(|id| !seen.contains(id) && !matches!(*id, "cores" | "time" | "temp_graph")).collect();
            if reads == 3 {
                log(format!("Нет датчиков: {absent:?}"));
                if absent.contains("cpu_temp") && driver::on() {
                    log("Служба датчика процессора установлена, но температуры от неё нет".into());
                }
                let warm = heat::SENSORS.iter().filter_map(|s| Some(format!("{} {:.0}", s.id, reading(s.id)?)));
                log(format!("Температуры: {}", warm.collect::<Vec<_>>().join(", ")));
            }
            *ABSENT.lock().unwrap() = absent;
        }
    }
}

/// Последнее показание датчика.
pub fn reading(id: &str) -> Option<f32> {
    HARDWARE.lock().unwrap().0.get(id).copied()
}

/// Все напряжения для страницы настроек: напряжение видеокарты и то, что видит LibreHardwareMonitor.
pub fn volts() -> (Option<f32>, Option<Vec<Volt>>) {
    (HARDWARE.lock().unwrap().0.get("gpu_volt").copied(), VOLTS.lock().unwrap().clone())
}

/// Что сейчас показывать.
#[derive(Default)]
struct State {
    values: Values,
    cores: Vec<f32>,
    /// Линия графика: где по ширине, 0…1, и сколько длится кадр, мс. Там, где кадров не было, она прерывается.
    graph: Vec<Vec<(f32, f32)>>,
    /// Какому моменту соответствует правый край графика.
    end: i64,
    /// Сколько миллисекунд в полной высоте графика и когда её меняли.
    top: f32,
    eased: i64,
    /// Температуры на своём графике.
    heat: Vec<Trace>,
    /// Сколько длятся последние кадры, мс.
    usual: Option<f32>,
    /// Сколько длится замер.
    measure: Option<i64>,
}

impl State {
    /// Подводит масштаб к нужному не рывком, а за доли секунды.
    fn ease(&mut self) {
        let mut heights: Vec<_> = self.graph.iter().flatten().map(|point| point.1).collect();
        if heights.is_empty() {
            return;
        }
        heights.sort_by(f32::total_cmp);
        let wanted = (heights[heights.len() / 2] * 2.5).clamp(12.0, 200.0);
        let passed = (self.end - self.eased) as f32 / SEC as f32;
        self.eased = self.end;
        // Первый раз и после перерыва — сразу.
        let part = if self.top == 0.0 || passed > 1.0 { 1.0 } else { 1.0 - (-4.0 * passed).exp() };
        self.top += (wanted - self.top) * part;
    }
}

// --- раскладка ---------------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Debug)]
enum Cell {
    Label(&'static str),
    Value(&'static str),
    /// Крупное число.
    Big(&'static str),
    Graph,
    /// График температур.
    Heat,
    Cores,
    Measure,
}

const PAD: f32 = 12.0;
/// Ширина подписи слева и колонок видеокарты и процессора: нагрузка, температура, частота, мощность, вольты.
const LABEL: f32 = 42.0;
const COLUMNS: [([&str; 2], f32); 5] = [
    (["gpu", "cpu"], 52.0),
    (["gpu_temp", "cpu_temp"], 42.0),
    (["gpu_clock", "cpu_clock"], 84.0),
    (["gpu_power", "cpu_power"], 54.0),
    (["gpu_volt", "cpu_volt"], 62.0),
];
/// Показатели, у которых своя подпись; столбиком идут по два в ряд.
const SINGLES: [(&str, &str); 13] = [
    ("HOT", "gpu_hot"),
    ("VRAM", "gpu_mem"),
    ("SSD", "ssd_temp"),
    ("VRAM", "vram"),
    ("ОЗУ", "ram"),
    ("БАТ", "battery"),
    ("БАТ", "battery_power"),
    ("ПЛАТА", "board"),
    ("DRAM", "ram_volt"),
    ("12 В", "v12"),
    ("ДИСК", "disk"),
    ("СЕТЬ", "net"),
    ("", "time"),
];

/// Раскладывает выбранные показатели: что где лежит и какого размера всё вместе.
/// Размер мест от чисел не зависит, поэтому на экране ничего не прыгает.
fn layout(metrics: &[String], row: bool, measure: bool, widest: f32) -> (Vec<(Cell, Rect)>, f32, f32) {
    let on = |id: &str| metrics.iter().any(|m| m == id);
    let small = ["average", "low1", "low01"].into_iter().filter(|id| on(id));
    let singles = SINGLES.into_iter().filter(|(_, id)| on(id));
    let mut cells = vec![];
    if row {
        // Показатели держатся группами, и группа, которой не хватило места, переходит на следующую строку.
        let mut groups = vec![];
        if measure {
            groups.push(vec![(Cell::Measure, 90.0)]);
        }
        if on("fps") {
            groups.push(vec![(Cell::Value("fps"), 60.0)]);
        }
        groups.extend(small.map(|id| vec![(Cell::Value(id), 62.0)]));
        if on("graph") {
            groups.push(vec![(Cell::Graph, 160.0)]);
        }
        if on("temp_graph") {
            groups.push(vec![(Cell::Heat, 160.0)]);
        }
        for (side, label) in ["GPU", "CPU"].into_iter().enumerate() {
            let mine = COLUMNS.iter().filter(|(ids, _)| on(ids[side]));
            let mut group: Vec<_> = mine.map(|(ids, w)| (Cell::Value(ids[side]), w - 4.0)).collect();
            if side == 1 && on("cores") {
                group.push((Cell::Cores, 60.0));
            }
            if !group.is_empty() {
                group.insert(0, (Cell::Label(label), 32.0));
                groups.push(group);
            }
        }
        for (label, id) in singles {
            let mut group = vec![(Cell::Value(id), 66.0)];
            if !label.is_empty() {
                group.insert(0, (Cell::Label(label), LABEL));
            }
            groups.push(group);
        }
        if groups.is_empty() {
            groups.push(vec![(Cell::Measure, 160.0)]);
        }
        let (mut x, mut y, mut right) = (PAD, 5.0, 0.0f32);
        for group in groups {
            let need: f32 = group.iter().map(|c| c.1).sum();
            if x > PAD && x + need > widest - PAD {
                (x, y) = (PAD, y + 24.0);
            }
            for (cell, w) in group {
                cells.push((cell, Rect { x, y, w, h: 22.0 }));
                x += w;
            }
            right = right.max(x);
            x += 10.0;
        }
        return (cells, right + PAD, y + 27.0);
    }

    // Столбиком: колонки и строки, в которых ничего не выбрано, исчезают.
    let columns: Vec<_> = COLUMNS.into_iter().filter(|(ids, _)| ids.iter().any(|id| on(id))).collect();
    let (small, singles): (Vec<_>, Vec<_>) = (small.collect(), singles.collect());
    // Ширины хватает самой длинной строке и не больше: один FPS займёт на экране совсем немного.
    let when = |yes: bool, width: f32| if yes { width } else { 0.0 };
    let width = [
        when(on("fps"), 72.0) + small.len() as f32 * 62.0,
        when(on("graph") || on("temp_graph"), 220.0),
        when(on("cores"), 200.0),
        when(!columns.is_empty(), LABEL) + columns.iter().map(|c| c.1).sum::<f32>(),
        singles.len().min(2) as f32 * 112.0,
        when(measure, 90.0),
    ];
    let width = width.into_iter().fold(0.0, f32::max);
    let width = if width > 0.0 { width } else { 160.0 }; // ничего не выбрано
    let mut y = 8.0;
    if on("fps") || !small.is_empty() {
        let mut x = PAD;
        if on("fps") {
            cells.push((Cell::Big("fps"), Rect { x, y, w: 72.0, h: 32.0 }));
            x += 72.0;
        }
        let w = (width + PAD - x) / small.len().max(1) as f32;
        for id in small {
            cells.push((Cell::Value(id), Rect { x, y: y + 6.0, w, h: 22.0 }));
            x += w;
        }
        y += 35.0;
    }
    if on("graph") {
        cells.push((Cell::Graph, Rect { x: PAD, y, w: width, h: 30.0 }));
        y += 36.0;
    }
    if on("temp_graph") {
        cells.push((Cell::Heat, Rect { x: PAD, y, w: width, h: 44.0 }));
        y += 50.0;
    }
    for (side, label) in ["GPU", "CPU"].into_iter().enumerate() {
        let (mut x, before) = (PAD + LABEL, cells.len());
        for (ids, w) in &columns {
            if on(ids[side]) {
                cells.push((Cell::Value(ids[side]), Rect { x, y, w: *w, h: 20.0 }));
            }
            x += w;
        }
        let numbers = cells.len() > before;
        let cores = side == 1 && on("cores");
        if numbers || cores {
            cells.push((Cell::Label(label), Rect { x: PAD, y, w: LABEL, h: 20.0 }));
        }
        if numbers {
            y += 20.0;
        }
        if cores {
            cells.push((Cell::Cores, Rect { x: PAD + LABEL, y: y + 3.0, w: width - LABEL, h: 14.0 }));
            y += 20.0;
        }
    }
    let part = width / singles.len().clamp(1, 2) as f32;
    for pair in singles.chunks(2) {
        for (i, (label, id)) in pair.iter().enumerate() {
            let x = PAD + i as f32 * part;
            let left = if label.is_empty() { 0.0 } else { LABEL };
            if !label.is_empty() {
                cells.push((Cell::Label(label), Rect { x, y, w: left, h: 20.0 }));
            }
            cells.push((Cell::Value(id), Rect { x: x + left, y, w: part - left, h: 20.0 }));
        }
        y += 20.0;
    }
    if measure || cells.is_empty() {
        cells.push((Cell::Measure, Rect { x: PAD, y, w: width, h: 20.0 }));
        y += 20.0;
    }
    (cells, width + 2.0 * PAD, y + 8.0)
}

/// Число с запятой.
pub fn comma(value: f32, digits: usize) -> String {
    format!("{value:.digits$}").replace('.', ",")
}

fn show(id: &str, value: f32) -> String {
    let whole = comma(value, 0);
    if heat::alarm(id).is_some() {
        return format!("{whole}°");
    }
    match id {
        "average" => format!("ср {whole}"),
        "low1" => format!("1% {whole}"),
        "low01" => format!("0,1% {whole}"),
        "gpu" | "cpu" | "battery" => format!("{whole} %"),
        "gpu_clock" | "cpu_clock" => format!("{whole} МГц"),
        "gpu_power" | "cpu_power" if value < 10.0 => format!("{} Вт", comma(value, 1)),
        "gpu_power" | "cpu_power" => format!("{whole} Вт"),
        "battery_power" => format!("{} Вт", comma(value, 1).replace('-', "−")),
        "gpu_volt" | "cpu_volt" | "ram_volt" => format!("{} В", comma(value, 3)),
        "v12" => format!("{} В", comma(value, 2)),
        "vram" | "ram" => format!("{} ГБ", comma(value, 1)),
        "disk" => format!("{} МБ/с", comma(value, if value < 10.0 { 1 } else { 0 })),
        "net" => format!("{} Мбит", comma(value, if value < 10.0 { 1 } else { 0 })),
        _ => whole,
    }
}

// --- окно --------------------------------------------------------------------------------------

const WHITE: [f32; 3] = [1.0; 3];
const AMBER: [f32; 3] = [1.0, 0.78, 0.3];
const SMOKE: [f32; 3] = [0.03, 0.04, 0.08];
/// Сколько последних секунд помещается на графике.
const SPAN: i64 = 5 * SEC;
/// Насколько график отстаёт от игры. Windows отдаёт кадры пачками раз в 0,1 с, и без запаса правый край дёргался бы.
const LATE_BY: i64 = SEC / 4;

/// Всё, из-за чего окно приходится заводить заново.
#[derive(Clone, PartialEq)]
struct Look {
    screen: HMONITOR,
    metrics: Vec<String>,
    row: bool,
    /// Сколько пикселей в одной точке макета и сколько точек помещается по ширине экрана.
    unit: f32,
    widest: f32,
    clip: bool,
    measure: bool,
}

impl Look {
    unsafe fn new(cfg: &Config, measure: bool) -> Self {
        let screen = MonitorFromWindow(game::window().unwrap_or_default(), MONITOR_DEFAULTTOPRIMARY);
        let mut dpi = 96;
        let _ = GetDpiForMonitor(screen, MDT_EFFECTIVE_DPI, &mut dpi, &mut 0);
        let unit = dpi as f32 / 96.0 * cfg.monitor_scale as f32 / 100.0;
        let field = field(screen);
        let widest = (field.right - field.left) as f32 / unit;
        let absent = ABSENT.lock().unwrap().clone();
        Self {
            screen,
            metrics: cfg.metrics.iter().filter(|id| !absent.contains(id.as_str())).cloned().collect(),
            row: cfg.monitor_row,
            unit,
            widest,
            clip: cfg.monitor_clip,
            measure,
        }
    }
}

/// Где на экране может стоять мониторинг: весь экран без узкой полоски по краям.
unsafe fn field(screen: HMONITOR) -> RECT {
    let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    let _ = GetMonitorInfoW(screen, &mut info);
    let r = info.rcMonitor;
    let gap = (r.bottom - r.top) / 120;
    RECT { left: r.left + gap, top: r.top + gap, right: r.right - gap, bottom: r.bottom - gap }
}

struct Overlay {
    window: HWND,
    look: Look,
    cells: Vec<(Cell, Rect)>,
    /// Размер в точках макета и в пикселях.
    area: Rect,
    size: [i32; 2],
    canvas: Canvas,
    /// Крупный, для чисел и для подписей.
    fonts: [IDWriteTextFormat; 3],
    swapchain: IDXGISwapChain1,
    /// Держит картинку в окне, пока жив.
    _hold: Hold,
}

impl Overlay {
    unsafe fn open(look: Look) -> Result<Self> {
        let (cells, w, h) = layout(&look.metrics, look.row, look.measure, look.widest);
        let size = [w, h].map(|v| (v * look.unit).ceil() as u32);
        let display = displays()?.into_iter().next().ok_or_else(|| Error::from(DXGI_ERROR_NOT_FOUND))?;
        let (device, _) = open_device(&display.adapter, D3D11_CREATE_DEVICE_FLAG(0))?;
        let window = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_NOREDIRECTIONBITMAP | GHOST,
            w!("STATIC"),
            w!("Откат: мониторинг"),
            WS_POPUP,
            0,
            0,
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
            if !look.clip
                && let Err(e) = SetWindowDisplayAffinity(window, WDA_EXCLUDEFROMCAPTURE)
            {
                log(format!("Мониторинг попадёт в ролики: {e}"));
            }
            let (swapchain, hold) = composed(window, &device, size)?;
            let canvas = Canvas::new(&swapchain.GetBuffer::<IDXGISurface>(0)?, look.unit, 0.0)?;
            let fonts = [
                canvas.font(DWRITE_FONT_WEIGHT_BOLD, 28.0)?,
                canvas.font(DWRITE_FONT_WEIGHT_SEMI_BOLD, 13.5)?,
                canvas.font(DWRITE_FONT_WEIGHT_SEMI_BOLD, 11.5)?,
            ];
            Result::Ok((swapchain, hold, canvas, fonts))
        };
        let (swapchain, _hold, canvas, fonts) = dress().inspect_err(|_| drop(DestroyWindow(window)))?;
        let (area, size) = (Rect { x: 0.0, y: 0.0, w, h }, size.map(|v| v as i32));
        Ok(Self { window, look, cells, area, size, canvas, fonts, swapchain, _hold })
    }

    fn has(&self, cell: Cell) -> bool {
        self.cells.iter().any(|(c, _)| *c == cell)
    }

    /// Показывает окно на его месте.
    unsafe fn settle(&self, place: (f32, f32), placing: bool) {
        if GetCapture() == self.window {
            return; // его сейчас тащат мышью
        }
        let style = GetWindowLongW(self.window, GWL_EXSTYLE) as u32;
        // Пока открыты настройки, окно можно взять мышью, иначе оно для неё не существует.
        let wanted = if placing { style & !WS_EX_TRANSPARENT.0 } else { style | WS_EX_TRANSPARENT.0 };
        if wanted != style {
            SetWindowLongW(self.window, GWL_EXSTYLE, wanted as i32);
        }
        let (at, mut now) = (seat(field(self.look.screen), self.size, place), RECT::default());
        let _ = GetWindowRect(self.window, &mut now);
        if (now.left, now.top) != at || !IsWindowVisible(self.window).as_bool() {
            let flags = SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_SHOWWINDOW;
            let _ = SetWindowPos(self.window, None, at.0, at.1, 0, 0, flags);
        }
        stay_on_top(self.window);
    }

    unsafe fn draw(&self, state: &State, cfg: &Config, placing: bool) -> Result<()> {
        let c = &self.canvas;
        let accent = [16, 8, 0].map(|shift| (cfg.monitor_color >> shift & 255) as f32 / 255.0);
        c.target.BeginDraw();
        c.target.Clear(None);
        if cfg.monitor_shade > 0 {
            c.block(self.area, 11.0, SMOKE, cfg.monitor_shade as f32 / 100.0);
        }
        if placing {
            let r = Rect { x: 1.0, y: 1.0, w: self.area.w - 2.0, h: self.area.h - 2.0 };
            c.frame(r, 10.0, accent, 0.9, 1.5);
        }
        for (cell, r) in &self.cells {
            match *cell {
                Cell::Label(text) => self.put(text, 2, LEADING, *r, accent),
                Cell::Value("time") => {
                    let t = GetLocalTime();
                    self.put(&format!("{:02}:{:02}", t.wHour, t.wMinute), 1, LEADING, *r, WHITE);
                }
                Cell::Value(id) | Cell::Big(id) => {
                    let value = state.values.get(id).copied();
                    let mut text = value.map_or("—".into(), |v| show(id, v));
                    if let (None, "fps", Some(rough)) = (value, id, state.values.get("rough")) {
                        text = format!("≈{rough}");
                    }
                    if *cell == Cell::Value("fps") {
                        text += " FPS";
                    }
                    // Перегрев видно издалека.
                    let color = match (heat::alarm(id), value) {
                        (Some((_, red)), Some(v)) if v >= red => RED,
                        (Some((amber, _)), Some(v)) if v >= amber => AMBER,
                        _ => WHITE,
                    };
                    self.put(&text, if *cell == Cell::Big(id) { 0 } else { 1 }, LEADING, *r, color);
                }
                Cell::Graph => self.graph(state, *r, accent),
                Cell::Heat => self.heat(&state.heat, *r),
                Cell::Cores => self.cores(&state.cores, *r, accent),
                Cell::Measure => {
                    let time = state.measure.map_or("Выберите показатели".into(), |t| {
                        format!("Замер {}", clock(t / SEC))
                    });
                    self.put(&time, 1, LEADING, *r, if state.measure.is_some() { RED } else { WHITE });
                }
            }
        }
        if RECORDING.load(Relaxed) != 0 {
            c.fill(self.area.w - 11.0, 5.0, 6.0, 6.0, RED, 1.0);
        }
        c.target.EndDraw(None, None)?;
        self.swapchain.Present(0, Default::default()).ok()
    }

    /// Надпись с тёмной обводкой: без неё белое пропало бы на снегу.
    unsafe fn put(&self, text: &str, font: usize, side: DWRITE_TEXT_ALIGNMENT, r: Rect, color: [f32; 3]) {
        let (font, text) = (&self.fonts[font], &tr(text));
        for (dx, dy) in [(-0.8, -0.8), (0.8, -0.8), (-0.8, 0.8), (0.8, 0.8), (0.6, 1.4)] {
            self.canvas.text(SMOKE, text, font, side, Rect { x: r.x + dx, y: r.y + dy, ..r }, 0.6);
        }
        self.canvas.text(color, text, font, side, r, 1.0);
    }

    /// Чем выше линия, тем дольше кадр. Рывок виден как пик.
    unsafe fn graph(&self, state: &State, r: Rect, accent: [f32; 3]) {
        let c = &self.canvas;
        let text = state.usual.map_or("—".into(), |usual| format!("{} мс", comma(usual, 1)));
        self.put(&text, 1, TRAILING, Rect { x: r.x + r.w - 62.0, w: 62.0, ..r }, WHITE);
        let r = Rect { w: r.w - 66.0, ..r };
        c.line(&[(r.x, r.y + r.h), (r.x + r.w, r.y + r.h)], WHITE, 0.25, 1.0);
        for line in &state.graph {
            let at = |(x, ms): &(f32, f32)| (r.x + x * r.w, r.y + r.h - r.h * (ms / state.top).min(1.0));
            let line: Vec<_> = line.iter().map(at).collect();
            c.line(&line, SMOKE, 0.7, 3.0);
            c.line(&line, accent, 1.0, 1.4);
        }
    }

    /// Температуры за последние минуты и числа справа, каждое цветом своей линии.
    unsafe fn heat(&self, traces: &[Trace], r: Rect) {
        let c = &self.canvas;
        let (low, high) = heat::scale(traces);
        let count = ((r.h / 14.0) as usize).max(1); // чисел помещается столько
        let step = r.h / traces.len().clamp(1, count) as f32;
        for (i, t) in traces.iter().take(count).enumerate() {
            let cell = Rect { x: r.x + r.w - 62.0, y: r.y + i as f32 * step, w: 62.0, h: step };
            self.put(&format!("{:.0}°", t.last), 1, TRAILING, cell, SENSORS[t.sensor].color);
        }
        let r = Rect { w: r.w - 66.0, ..r };
        c.line(&[(r.x, r.y + r.h), (r.x + r.w, r.y + r.h)], WHITE, 0.25, 1.0);
        for t in traces {
            for line in &t.lines {
                let at = |(x, v): &(f32, f32)| (r.x + x * r.w, r.y + r.h * (high - v) / (high - low));
                let line: Vec<_> = line.iter().map(at).collect();
                c.line(&line, SMOKE, 0.7, 3.0);
                c.line(&line, SENSORS[t.sensor].color, 1.0, 1.4);
            }
        }
        if traces.is_empty() {
            self.put("Жду датчики", 2, LEADING, r, WHITE);
        }
    }

    unsafe fn cores(&self, loads: &[f32], r: Rect, accent: [f32; 3]) {
        let step = (r.w + 3.0) / loads.len().max(1) as f32;
        let w = (step - 3.0).max(1.0);
        for (i, load) in loads.iter().enumerate() {
            let (x, h) = (r.x + i as f32 * step, (r.h * load / 100.0).clamp(1.5, r.h));
            self.canvas.block(Rect { x, w, ..r }, 1.5, WHITE, 0.18);
            self.canvas.block(Rect { x, y: r.y + r.h - h, w, h }, 1.5, accent, 1.0);
        }
    }
}

impl Drop for Overlay {
    fn drop(&mut self) {
        let _ = unsafe { DestroyWindow(self.window) };
    }
}

/// Вместе эти два свойства пропускают мышь сквозь окно к игре.
pub const GHOST: WINDOW_EX_STYLE = WINDOW_EX_STYLE(WS_EX_LAYERED.0 | WS_EX_TRANSPARENT.0);

/// Линия графика за `SPAN` до момента `end`: отрезки точек, место по ширине и длительность кадра.
/// Время поделено на доли раз и навсегда, а не от правого края: точка живёт одной высотой и просто едет влево.
fn curve(times: &[i64], end: i64) -> Vec<Vec<(f32, f32)>> {
    const STEP: i64 = SPAN / 100;
    let first = (end - SPAN) / STEP - 2; // с запасом на сглаживание у края
    let count = (end / STEP - first + 1) as usize;
    let slot = |time: i64| usize::try_from(time / STEP - first).ok().filter(|i| *i < count);
    // Обычные кадры в доле усредняем, а долгий запоминаем отдельно: иначе рывок растворился бы среди соседей.
    let (mut sums, mut longest) = (vec![(0.0f32, 0u32); count], vec![0.0f32; count]);
    for pair in times.windows(2).filter(|pair| pair[1] - pair[0] < 2 * SEC && pair[1] <= end) {
        let ms = (pair[1] - pair[0]) as f32 * 1000.0 / SEC as f32;
        if let Some(i) = slot(pair[1]) {
            sums[i] = (sums[i].0 + ms, sums[i].1 + 1);
            longest[i] = longest[i].max(ms);
        }
        // Кадр длиннее доли занимает все доли, на которые пришёлся.
        for i in (pair[0] / STEP + 1..=pair[1] / STEP).filter_map(|i| slot(i * STEP)) {
            longest[i] = longest[i].max(ms);
        }
    }
    let mut known: Vec<f32> = sums.iter().filter(|sum| sum.1 > 0).map(|sum| sum.0 / sum.1 as f32).collect();
    known.sort_by(f32::total_cmp);
    let usual = known.get(known.len() / 2).copied().unwrap_or(0.0);
    let height = |i: usize| match (sums[i], longest[i]) {
        (_, long) if long > usual * 1.6 => Some(long),
        ((sum, n), _) if n > 0 => Some(sum / n as f32),
        (_, long) => (long > 0.0).then_some(long),
    };
    let heights: Vec<_> = (0..count).map(height).collect();
    let (mut lines, mut line) = (vec![], vec![]);
    for i in 1..count - 1 {
        let Some(own) = heights[i] else {
            lines.push(std::mem::take(&mut line));
            continue;
        };
        // Мелкую дрожь сглаживаем по соседям, а верхушку рывка не трогаем.
        let near = |j: usize| heights[j].unwrap_or(own);
        let soft = (near(i - 1) + 2.0 * own + near(i + 1)) / 4.0;
        let ms = if own > usual * 1.6 { own } else { soft };
        let middle = (first + i as i64) * STEP + STEP / 2;
        line.push((((middle - end) as f32 / SPAN as f32 + 1.0).clamp(0.0, 1.0), ms));
    }
    lines.push(line);
    lines.retain(|line| line.len() > 1);
    lines
}

/// Где стоит окно, если место задано в процентах свободного хода: 0 0 — левый верхний угол, 100 100 — правый нижний.
pub fn seat(area: RECT, [w, h]: [i32; 2], (x, y): (f32, f32)) -> (i32, i32) {
    let along =
        |from: i32, to: i32, size: i32, part: f32| from + ((to - from - size) as f32 * part / 100.0).round() as i32;
    (along(area.left, area.right, w, x), along(area.top, area.bottom, h, y))
}

/// Обратно: место в процентах по положению окна.
pub fn place(area: RECT, [w, h]: [i32; 2], (x, y): (i32, i32)) -> (f32, f32) {
    let part = |at: i32, from: i32, to: i32, size: i32| {
        ((at - from) as f32 * 1000.0 / (to - from - size).max(1) as f32).round().clamp(0.0, 1000.0) / 10.0
    };
    (part(x, area.left, area.right, w), part(y, area.top, area.bottom, h))
}

/// Окно пропускает мышь, пока не открыта страница его настроек. Тогда его можно перетащить.
/// Двигаем сами: Windows окну, которое не забирает фокус у игры, показала бы новое место, только когда его отпустят.
unsafe extern "system" fn procedure(window: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let held = GetCapture() == window;
    match msg {
        WM_NCHITTEST if !PLACING.load(Relaxed) => return LRESULT(HTTRANSPARENT as isize),
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_LBUTTONDOWN => {
            SetWindowLongPtrW(window, GWLP_USERDATA, l.0); // за какую точку взяли
            SetCapture(window);
        }
        WM_MOUSEMOVE | WM_LBUTTONUP if held => {
            let (grip, mut mouse, mut r) =
                (GetWindowLongPtrW(window, GWLP_USERDATA), POINT::default(), RECT::default());
            if GetCursorPos(&mut mouse).is_ok() && GetWindowRect(window, &mut r).is_ok() {
                let (field, size) =
                    (field(MonitorFromWindow(window, MONITOR_DEFAULTTOPRIMARY)), [r.right - r.left, r.bottom - r.top]);
                let (x, y) = (mouse.x - grip as i16 as i32, mouse.y - (grip >> 16) as i16 as i32);
                let place = place(field, size, (x, y));
                if msg == WM_MOUSEMOVE {
                    let at = seat(field, size, place);
                    let flags = SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE;
                    let _ = SetWindowPos(window, None, at.0, at.1, 0, 0, flags);
                } else {
                    store(|cfg| cfg.monitor_place = place);
                    let _ = ReleaseCapture();
                }
            }
        }
        _ => {}
    }
    DefWindowProcW(window, msg, w, l)
}

// --- замер -------------------------------------------------------------------------------------

/// Что сделает следующее нажатие.
pub fn measure_label() -> &'static str {
    if MEASURE.lock().unwrap().is_some() { "Закончить замер FPS" } else { "Начать замер FPS" }
}

/// Идёт замер, FPS или температур.
pub fn measuring() -> bool {
    MEASURE.lock().unwrap().is_some() || heat::began().is_some()
}

/// Программа закрывается: идущий замер не пропадёт.
pub fn finish() {
    heat::finish();
    if MEASURE.lock().unwrap().is_some() {
        measure();
    }
}

/// Начинает замер или заканчивает его и записывает итог.
pub fn measure() {
    let mut current = MEASURE.lock().unwrap();
    let Some(m) = current.take() else {
        let exact = frames::open().is_ok();
        let pid = target().filter(|_| exact);
        *current = pid.map(|pid| {
            let name = game::name(i64::MAX).or_else(|| Some(game::exe(&game::path(pid)?)));
            Measure { began: now(), pid, name: name.unwrap_or_default(), sums: BTreeMap::new() }
        });
        drop(current);
        beep(pid.is_some());
        return match pid {
            Some(_) => wake(),
            None if exact => fail("Замер не начался", "Нажмите клавишу замера, когда игра впереди.".into()),
            None if frames::allowed() => fail("Замер не начался", LATE.into()),
            None => fail("Замер не начался", "Сначала разрешите точный FPS: Настройки → Мониторинг.".into()),
        };
    };
    // Пока держим замок, поток мониторинга не закроется и не забудет кадры.
    let times = frames::times(m.pid, m.began);
    drop(current);
    let Some(pace) = times.last().and_then(|last| frames::pace(&times, *last)) else {
        beep(false);
        return fail("Замер не удался", format!("{}: не видно ни одного кадра.", m.name));
    };
    beep(true);
    let seconds = (times[times.len() - 1] - times[0]) as f32 / SEC as f32;
    let [average, low1, low01] = [pace.average, pace.low1, pace.low01].map(|v| comma(v, 1));
    let result = format!("{}, {}\nСредний FPS {average}, 1 % — {low1}, 0,1 % — {low01}", m.name, clock(seconds as i64));
    // Температуры той же игры — в свою таблицу: их сравнивают отдельно.
    if let Err(e) = heat::save(m.began, &m.name) {
        log(format!("Температуры замера: {e}"));
    }
    match write(&m, &pace, &times, seconds) {
        Ok(()) => note("Замер готов", result),
        Err(e) => fail("Замер готов, но не записан", format!("{result}\nЗамеры.csv: {e}")),
    }
}

/// Добавляет строку в таблицу, которую открывает Excel.
fn write(m: &Measure, pace: &Pace, times: &[i64], seconds: f32) -> std::io::Result<()> {
    const COLUMNS: [(&str, &str); 7] = [
        ("gpu", "GPU, %"),
        ("gpu_temp", "GPU, °C"),
        ("gpu_clock", "GPU, МГц"),
        ("gpu_power", "GPU, Вт"),
        ("cpu", "CPU, %"),
        ("cpu_clock", "CPU, МГц"),
        ("cpu_power", "CPU, Вт"),
    ];
    let head = "Дата;Игра;Секунд;Кадров;Средний FPS;1 % худших;0,1 % худших;Самый долгий кадр, мс";
    let head = head.split(';').chain(COLUMNS.map(|(_, title)| title)).chain(["FPS по ходу замера"]);
    let mut cells = vec![plain(&m.name), comma(seconds, 0), times.len().to_string()];
    cells.extend([pace.average, pace.low1, pace.low01, pace.longest].map(|v| comma(v, 1)));
    let mean = |(sum, count): &(f32, u32)| comma(sum / *count as f32, 1);
    cells.extend(COLUMNS.map(|(id, _)| m.sums.get(id).map_or(String::new(), mean)));
    cells.push(course(times).iter().map(|fps| comma(*fps, 0)).collect::<Vec<_>>().join(" "));
    append("Замеры.csv", &head.map(tr).collect::<Vec<_>>().join(";"), &cells.join(";"))
}

/// Название даёт чужая программа. Начав его со знака «=», она подсунула бы Excel формулу.
pub fn plain(name: &str) -> String {
    name.replace([';', '"', '\r', '\n'], " ").trim_start_matches([' ', '=', '+', '-', '@']).into()
}

/// Дописывает строку с сегодняшней датой в таблицу рядом с роликами. Новая таблица начинается с заголовка.
pub fn append(file: &str, head: &str, cells: &str) -> std::io::Result<()> {
    let folder = folder();
    fs::create_dir_all(&folder)?;
    let path = words::place(&folder, file);
    // Без метки в начале Excel прочёл бы русские буквы неправильно.
    let head = if path.exists() { String::new() } else { format!("\u{FEFF}{head}\r\n") };
    let t = unsafe { GetLocalTime() };
    let date = format!("{:02}.{:02}.{} {:02}:{:02}", t.wDay, t.wMonth, t.wYear, t.wHour, t.wMinute);
    let mut file = fs::OpenOptions::new().create(true).append(true).open(path)?;
    file.write_all(format!("{head}{date};{cells}\r\n").as_bytes())
}

pub fn table(file: &str) -> String {
    String::from_utf8_lossy(&fs::read(words::place(&folder(), file)).unwrap_or_default()).into()
}

/// Как менялся FPS: не больше ста точек от начала замера до конца.
fn course(times: &[i64]) -> Vec<f32> {
    let (Some(first), Some(last)) = (times.first(), times.last()) else { return vec![] };
    let count = ((last - first) / SEC).clamp(1, 100);
    let step = (last - first) as f64 / count as f64;
    let mark = |i: i64| times.partition_point(|time| ((time - first) as f64) < step * i as f64);
    (0..count).map(|i| (mark(i + 1) - mark(i)) as f32 / (step / SEC as f64) as f32).collect()
}

/// Замер из таблицы.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Run {
    pub date: String,
    pub name: String,
    pub average: f32,
    pub low1: f32,
    pub low01: f32,
    /// Пусто у замеров прежних версий.
    pub course: Vec<f32>,
}

/// Номера выбранных для сравнения замеров, если считать с нового.
pub static COMPARED: Mutex<Vec<usize>> = Mutex::new(Vec::new());

/// Выбирает замер для сравнения или убирает его. Сравниваем два, поэтому третий вытесняет первый.
pub fn compare(list: &Mutex<Vec<usize>>, i: usize) {
    let mut chosen = list.lock().unwrap();
    match chosen.iter().position(|n| *n == i) {
        Some(at) => drop(chosen.remove(at)),
        None => chosen.push(i),
    }
    if chosen.len() > 2 {
        chosen.remove(0);
    }
}

/// Последние замеры, начиная с нового.
pub fn runs() -> Vec<Run> {
    table("Замеры.csv").lines().rev().filter_map(run).take(30).collect()
}

fn run(line: &str) -> Option<Run> {
    let cells: Vec<_> = line.split(';').collect();
    let number = |i: usize| cells.get(i)?.replace(',', ".").parse::<f32>().ok();
    let course = cells.get(15).map_or(vec![], |list| list.split(' ').filter_map(|n| n.parse().ok()).collect());
    let (average, low1, low01) = (number(4)?, number(5)?, number(6)?);
    Some(Run { date: cells[0].into(), name: cells[1].into(), average, low1, low01, course })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_overlaps_and_nothing_sticks_out() {
        let all: Vec<String> = METRICS.iter().flat_map(|g| g.1).map(|m| m.0.to_string()).collect();
        for skip in 0..all.len() + 1 {
            let some: Vec<_> = all.iter().enumerate().filter(|(i, _)| *i != skip).map(|m| m.1.clone()).collect();
            for (row, measure, widest) in [(false, true, 0.0), (true, true, 700.0), (true, false, 9999.0)] {
                let (cells, w, h) = layout(&some, row, measure, widest);
                assert!(!row || w <= widest);
                for (i, (cell, a)) in cells.iter().enumerate() {
                    assert!(a.x >= 0.0 && a.x + a.w <= w && a.y >= 0.0 && a.y + a.h <= h, "{cell:?} {a:?} {w}×{h}");
                    for (other, b) in &cells[i + 1..] {
                        let apart = a.x + a.w <= b.x || b.x + b.w <= a.x || a.y + a.h <= b.y || b.y + b.h <= a.y;
                        assert!(apart, "{cell:?} {a:?} и {other:?} {b:?}");
                    }
                }
            }
        }
        for row in [false, true] {
            // Каждый показатель из настроек действительно где-то показан.
            for metric in &all {
                let cells = layout(std::slice::from_ref(metric), row, false, 700.0).0;
                assert!(cells.iter().any(|(c, _)| !matches!(c, Cell::Label(_) | Cell::Measure)), "{metric}");
            }
            assert!(layout(&[], row, false, 700.0).0[0].0 == Cell::Measure); // пустой объясняет, что делать
        }
    }

    #[test]
    fn graph_glides_and_keeps_hitches() {
        // 100 кадров в секунду с дрожью в пару миллисекунд, и один кадр длится 80 мс.
        let ms = SEC / 1000;
        let mut times = vec![1000 * SEC];
        for n in 1..800 {
            let long = if n == 600 { 80 } else { 9 + n % 3 };
            times.push(times[n as usize - 1] + long * ms);
        }
        let end = times[790];
        let now = curve(&times, end);
        assert_eq!(now.len(), 1); // линия нигде не рвётся
        let height = |line: &[(f32, f32)]| line.iter().map(|p| p.1).fold(0.0, f32::max);
        assert!((height(&now[0]) - 80.0).abs() < 0.1 && now[0].iter().filter(|p| p.1 > 30.0).count() <= 3);
        let calm: Vec<_> = now[0].iter().map(|p| p.1).filter(|v| *v < 25.0).collect(); // выше — пик и его склоны
        assert!(calm.iter().all(|v| (9.0..12.5).contains(v)), "{calm:?}");
        // Через 10 мс всё просто сдвинулось влево: пик той же высоты и ровно на столько же левее.
        let peak = |lines: &[Vec<(f32, f32)>]| *lines[0].iter().max_by(|a, b| a.1.total_cmp(&b.1)).unwrap();
        let (before, after) = (peak(&now), peak(&curve(&times, end + 10 * ms)));
        assert!((before.0 - after.0 - 0.002).abs() < 1e-4 && before.1 == after.1, "{before:?} {after:?}");
        assert!(curve(&[], end).is_empty() && curve(&[end], end).is_empty());
        // Игра висела три секунды: там пусто, а по краям две линии.
        let away: Vec<_> = times.iter().map(|t| if *t > times[500] { t + 3 * SEC } else { *t }).collect();
        assert_eq!(curve(&away, away[620]).len(), 2);
        // Долгие кадры линию не рвут.
        let slow: Vec<_> = (0..30).map(|n| 1000 * SEC + n * 400 * ms).collect();
        let slow = curve(&slow, slow[29]);
        assert!(slow.len() == 1 && slow[0].len() > 95 && slow[0].iter().all(|p| p.1 == 400.0));
    }

    #[test]
    fn runs_come_back_from_the_table() {
        // Три секунды по 50 кадров и три по 100.
        let slow = (0..150).map(|n| n * SEC / 50);
        let times: Vec<_> = slow.chain((0..=300).map(|n| 3 * SEC + n * SEC / 100)).collect();
        assert_eq!(course(&times), [50.0, 50.0, 50.0, 100.0, 100.0, 100.0]);
        assert!(course(&[]).is_empty());
        let old = "28.12.2026 20:47;Indie;10;981;99,4;55,0;23,1;43,3;97,0;61,0;1950,0;17,2;45,3;4639,8;12,3";
        let new = run(&format!("{old};99 101")).unwrap();
        assert_eq!(
            (new.average, new.low01, &new.course[..], new.name.as_str()),
            (99.4, 23.1, &[99.0, 101.0][..], "Indie")
        );
        assert!(run(old).unwrap().course.is_empty());
        assert_eq!((run("Дата;Игра;Секунд;Кадров;Средний FPS;1 %;0,1 %"), run("")), (None, None));
    }

    #[test]
    fn corners_and_back() {
        let screen = RECT { left: 100, top: 0, right: 2100, bottom: 1000 };
        assert_eq!(seat(screen, [200, 100], (0.0, 0.0)), (100, 0));
        assert_eq!(seat(screen, [200, 100], (100.0, 100.0)), (1900, 900));
        for at in [(100, 0), (777, 333), (1900, 900)] {
            let back = seat(screen, [200, 100], place(screen, [200, 100], at));
            assert!((back.0 - at.0).abs() <= 1 && (back.1 - at.1).abs() <= 1);
        }
        assert_eq!(place(screen, [200, 100], (-500, 5000)), (0.0, 100.0)); // утащили за край
        assert_eq!(place(screen, [2000, 1000], (100, 0)), (0.0, 0.0)); // двигать некуда
    }

    #[test]
    fn numbers_as_people_read_them() {
        assert_eq!([show("vram", 5.26), show("battery_power", -38.04)], ["5,3 ГБ", "−38,0 Вт"]);
        assert_eq!([show("low01", 61.4), show("gpu_temp", 61.4), show("disk", 3.14)], ["0,1% 61", "61°", "3,1 МБ/с"]);
    }
}
