//! Настройки: текстовый файл `otkat.ini` рядом с программой.

use crate::codec::{CODECS, Codec};
use crate::words::LANGS;
use std::fmt;

/// Наибольший показатель преломления — как у алмаза.
pub const DIAMOND: f32 = 2.42;

/// Настройка одного микрофона, звуковой карты или программы.
#[derive(Clone, Debug, PartialEq)]
pub struct Tune {
    pub name: String,
    /// Громкость, %.
    pub volume: u32,
    /// Какой вход писать: 0 — как есть, 1 — все входы в оба уха, дальше — вход номер `input - 1`.
    pub input: u32,
    /// Шумоподавление: 0 — нет, 1–3 — слабое, среднее, сильное.
    pub gate: u32,
}

/// Свои настройки одной игры. None — как обычно.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Profile {
    /// Программа: game.exe.
    pub exe: String,
    pub mbps: Option<u32>,
    pub fps: Option<u32>,
    pub height: Option<u32>,
    /// 0 — без звука, 1 — весь, 2 — только игра.
    pub sound: Option<u32>,
    pub mic: Option<u32>,
    pub monitor: Option<u32>,
}

impl Profile {
    /// Имена настроек в otkat.ini, их пределы и сами значения.
    fn fields(&mut self) -> [(&'static str, u32, u32, &mut Option<u32>); 6] {
        [
            ("mbps", 1, 200, &mut self.mbps),
            ("fps", 10, 240, &mut self.fps),
            ("height", 0, 4320, &mut self.height),
            ("sound", 0, 2, &mut self.sound),
            ("mic", 0, 1, &mut self.mic),
            ("monitor", 0, 1, &mut self.monitor),
        ]
    }

    /// «Моя игра.exe mbps=50 sound=2». Имя кончается там, где начинаются настройки.
    fn parse(text: &str) -> Option<Self> {
        let mut new = Self::default();
        for word in text.split_whitespace() {
            let value = word.split_once('=').and_then(|(key, value)| Some((key, value.parse::<u32>().ok()?)));
            match value {
                Some((key, value)) => {
                    let mut fields = new.fields();
                    if let Some((_, min, max, place)) = fields.iter_mut().find(|field| field.0 == key) {
                        **place = Some(value.clamp(*min, *max));
                    }
                }
                None => new.exe = format!("{} {word}", new.exe).trim().into(),
            }
        }
        (!new.exe.is_empty() && new.exe != "0").then_some(new)
    }

    fn text(&self) -> String {
        let mut own = self.clone();
        let set = own.fields().into_iter().filter_map(|(key, _, _, value)| Some(format!(" {key}={}", (*value)?)));
        let set: String = set.collect();
        format!("{}{set}", self.exe)
    }

    /// Сколько настроек изменено.
    pub fn count(&self) -> usize {
        self.clone().fields().iter().filter(|field| field.3.is_some()).count()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    pub seconds: u32,
    pub fps: u32,
    pub mbps: u32,
    pub height: u32,
    /// Чем сжимать видео.
    pub codec: Codec,
    /// Имена экранов в Windows: DISPLAY1. Пусто — основной.
    pub screens: Vec<String>,
    /// Имена динамиков и наушников, звук которых пишем. «1» — то, что выбрано в Windows.
    pub sound: Vec<String>,
    /// То же для микрофонов.
    pub mic: Vec<String>,
    /// Громкость и прочее у отдельных источников. Кого здесь нет, тот пишется как есть.
    pub sound_tune: Vec<Tune>,
    pub mic_tune: Vec<Tune>,
    /// Сохранить повтор.
    pub hotkey: String,
    /// Короткий повтор: сколько последних секунд и какой клавишей.
    pub short: u32,
    pub short_key: String,
    /// Начать и закончить обычную запись.
    pub record: String,
    /// Поставить метку.
    pub mark_key: String,
    /// Снимать, только пока идёт игра.
    pub only_games: bool,
    /// Программы, которые всегда считать играми и которые не считать никогда: game.exe.
    pub games: Vec<String>,
    pub skip: Vec<String>,
    /// Игры со своими настройками.
    pub profiles: Vec<Profile>,
    pub folder: String,
    /// Сколько гигабайт отвести под повторы: старые сверх этого удаляются. Ноль — не удалять.
    pub space: u32,
    /// Название игры в имени файла и своя папка для каждой игры.
    pub title: bool,
    pub folders: bool,
    /// Компьютер и микрофон — ещё и на отдельных дорожках.
    pub split: bool,
    /// Какие каналы звуковой карты писать: 0 — все, 1 — передние и центр, 2 — только передние.
    pub channels: u32,
    /// Насколько левый и правый канал отличаются, %: 0 — моно, 100 — как есть.
    pub width: u32,
    /// Сколько мегабайт может весить ролик для отправки и сжимать ли так сразу каждый повтор.
    pub limit: u32,
    pub shrink: bool,
    /// Показатель преломления стекла панели: 1 — воздух, 1.33 — вода, 1.52 — стекло.
    pub refraction: f32,
    /// Матовое стекло вместо жидкого и насколько оно плотное, %.
    pub matte: bool,
    pub frost: u32,
    /// Панель закреплена: не закрывается сама и появляется при запуске.
    pub pinned: bool,
    pub panel_key: String,
    /// Размер в процентах.
    pub panel_scale: u32,
    /// Место в процентах свободного хода по экрану. None — обычное, у часов.
    pub panel_place: Option<(f32, f32)>,
    /// Мониторинг поверх игры: показывать ли, что и как.
    pub monitor: bool,
    pub monitor_key: String,
    pub metrics: Vec<String>,
    pub monitor_row: bool,
    pub monitor_place: (f32, f32),
    pub monitor_scale: u32,
    /// Плотность фона, %.
    pub monitor_shade: u32,
    pub monitor_color: u32,
    /// Сколько раз в секунду менять числа.
    pub monitor_rate: u32,
    pub monitor_games: bool,
    pub monitor_clip: bool,
    /// Язык программы, номер в words::LANGS.
    pub language: u32,
    /// Уведомления: 0 — никаких, 1 — свои карточки, 2 — как у Windows. Громкость своих звуков в процентах.
    pub notices: u32,
    pub chime: u32,
    /// Переспрашивать перед выходом.
    pub ask_exit: bool,
    /// Предлагать установку, если программу запустили не из её папки.
    pub ask_install: bool,
    /// При скольких градусах видеокарты, процессора и накопителя предупреждать. Ноль — никогда.
    pub heat: u32,
    pub heat_cpu: u32,
    pub heat_ssd: u32,
    /// Датчики на графиках температур, см. heat::SENSORS.
    pub temps: Vec<String>,
    /// Когда следить за температурами: 0 — никогда, 1 — в игре, 2 — всегда. И сколько минут на графике.
    pub temps_log: u32,
    pub temps_span: u32,
    /// Начать и закончить замер температур.
    pub temps_key: String,
    /// Откуда брать обновления: папка или ссылка. Пусто — с GitHub, где собрана программа, «0» — ниоткуда. И ставить ли их, не спрашивая.
    pub update: String,
    pub update_auto: bool,
    /// Начать и закончить замер.
    pub measure_key: String,
}

/// Что показывать, пока не выбрали своё. Полный список — в monitor.rs.
const METRICS: &str =
    "fps average low1 graph gpu gpu_temp gpu_clock gpu_power vram cpu cpu_temp cpu_clock cpu_power ram";

impl Default for Config {
    fn default() -> Self {
        Self {
            seconds: 120,
            fps: 60,
            mbps: 20,
            height: 0,
            codec: Codec::H264,
            screens: vec![],
            sound: vec!["1".into()],
            mic: vec![],
            sound_tune: vec![],
            mic_tune: vec![],
            hotkey: "Alt+F10".into(),
            short: 30,
            short_key: "Alt+F11".into(),
            record: "Alt+F9".into(),
            mark_key: "Alt+F5".into(),
            only_games: false,
            games: vec![],
            skip: vec![],
            profiles: vec![],
            folder: String::new(),
            space: 0,
            title: true,
            folders: true,
            split: false,
            channels: 0,
            width: 100,
            limit: 20,
            shrink: false,
            refraction: 1.52,
            matte: false,
            frost: 60,
            pinned: false,
            panel_key: "Alt+F8".into(),
            panel_scale: 100,
            panel_place: None,
            monitor: false,
            monitor_key: "Alt+F6".into(),
            metrics: METRICS.split(' ').map(String::from).collect(),
            monitor_row: false,
            monitor_place: (0.0, 0.0),
            monitor_scale: 100,
            monitor_shade: 50,
            monitor_color: 0x94DEFF,
            monitor_rate: 2,
            monitor_games: false,
            monitor_clip: false,
            language: 0,
            notices: 1,
            chime: 60,
            ask_exit: true,
            ask_install: true,
            heat: 90,
            heat_cpu: 95,
            heat_ssd: 0,
            temps: ["gpu_temp", "gpu_hot", "cpu_temp"].map(String::from).into(),
            temps_log: 1,
            temps_span: 15,
            temps_key: String::new(),
            update: String::new(),
            update_auto: true,
            measure_key: "Alt+F7".into(),
        }
    }
}

impl Config {
    /// Незнакомые ключи и нечитаемые числа пропускаются — остаётся значение по умолчанию.
    pub fn parse(text: &str) -> Self {
        let mut c = Self::default();
        for (key, value) in text.lines().filter_map(|line| line.split_once('=')) {
            let value = value.trim();
            let num = |old: u32, min, max| value.parse().map_or(old, |n: u32| n.clamp(min, max));
            let flag = |old: bool| match value {
                "0" => false,
                "1" => true,
                _ => old,
            };
            let names =
                || value.split('|').map(str::trim).filter(|v| !matches!(*v, "" | "0")).map(String::from).collect();
            match key.trim() {
                "seconds" => c.seconds = num(c.seconds, 5, 3600),
                "fps" => c.fps = num(c.fps, 10, 240),
                "mbps" => c.mbps = num(c.mbps, 1, 200),
                "height" => c.height = num(c.height, 0, 4320),
                "codec" => c.codec = CODECS[num(c.codec as u32, 0, 2) as usize],
                "mark_key" => c.mark_key = value.into(),
                "profiles" => c.profiles = value.split('|').filter_map(Profile::parse).collect(),
                "space" => c.space = num(c.space, 0, 100_000),
                "language" => c.language = LANGS.iter().position(|l| l.0 == value).map_or(c.language, |i| i as u32),
                "notices" => c.notices = num(c.notices, 0, 2),
                "chime" => c.chime = num(c.chime, 0, 100),
                "ask_exit" => c.ask_exit = flag(c.ask_exit),
                "ask_install" => c.ask_install = flag(c.ask_install),
                "heat" => c.heat = num(c.heat, 0, 120),
                "heat_cpu" => c.heat_cpu = num(c.heat_cpu, 0, 120),
                "heat_ssd" => c.heat_ssd = num(c.heat_ssd, 0, 120),
                "temps" => c.temps = names(),
                "temps_log" => c.temps_log = num(c.temps_log, 0, 2),
                "temps_span" => c.temps_span = num(c.temps_span, 1, 120),
                "temps_key" => c.temps_key = value.into(),
                "screens" => c.screens = names(),
                "sound" => c.sound = names(),
                "mic" => c.mic = names(),
                "sound_tune" => c.sound_tune = value.split('|').filter_map(tune).collect(),
                "mic_tune" => c.mic_tune = value.split('|').filter_map(tune).collect(),
                "update" => c.update = value.into(),
                "update_auto" => c.update_auto = flag(c.update_auto),
                "hotkey" => c.hotkey = value.into(),
                "short" => c.short = num(c.short, 5, 3600),
                "short_key" => c.short_key = value.into(),
                "record" => c.record = value.into(),
                "only_games" => c.only_games = flag(c.only_games),
                "games" => c.games = names(),
                "skip" => c.skip = names(),
                "folder" => c.folder = value.into(),
                "title" => c.title = flag(c.title),
                "folders" => c.folders = flag(c.folders),
                "split" => c.split = flag(c.split),
                "channels" => c.channels = num(c.channels, 0, 2),
                "width" => c.width = num(c.width, 0, 200),
                "limit" => c.limit = num(c.limit, 5, 4000),
                "shrink" => c.shrink = flag(c.shrink),
                "refraction" => {
                    let n = value.replace(',', ".").parse::<f32>().ok().filter(|n| n.is_finite());
                    c.refraction = n.map_or(c.refraction, |n| n.clamp(1.0, DIAMOND));
                }
                "matte" => c.matte = flag(c.matte),
                "frost" => c.frost = num(c.frost, 0, 100),
                "pinned" => c.pinned = flag(c.pinned),
                "panel_key" => c.panel_key = value.into(),
                "panel_scale" => c.panel_scale = num(c.panel_scale, 50, 200),
                "panel_place" => c.panel_place = place(value),
                "monitor" => c.monitor = flag(c.monitor),
                "monitor_key" => c.monitor_key = value.into(),
                "metrics" => c.metrics = names(),
                "monitor_row" => c.monitor_row = flag(c.monitor_row),
                "monitor_place" => c.monitor_place = place(value).unwrap_or(c.monitor_place),
                "monitor_scale" => c.monitor_scale = num(c.monitor_scale, 50, 400),
                "monitor_shade" => c.monitor_shade = num(c.monitor_shade, 0, 100),
                "monitor_color" => {
                    let color = u32::from_str_radix(value.trim_start_matches('#'), 16).ok();
                    c.monitor_color = color.filter(|rgb| *rgb <= 0xFFFFFF).unwrap_or(c.monitor_color);
                }
                "monitor_rate" => c.monitor_rate = num(c.monitor_rate, 1, 10),
                "monitor_games" => c.monitor_games = flag(c.monitor_games),
                "monitor_clip" => c.monitor_clip = flag(c.monitor_clip),
                "measure_key" => c.measure_key = value.into(),
                _ => {}
            }
        }
        c
    }

    fn tunes(&mut self, mic: bool) -> &mut Vec<Tune> {
        if mic { &mut self.mic_tune } else { &mut self.sound_tune }
    }

    /// Настройка источника. `mic` — микрофон это или звук компьютера.
    pub fn tune(&self, mic: bool, name: &str) -> Tune {
        let list = if mic { &self.mic_tune } else { &self.sound_tune };
        let found = list.iter().find(|t| t.name.eq_ignore_ascii_case(name));
        found.cloned().unwrap_or_else(|| Tune { name: name.into(), volume: 100, input: 0, gate: 0 })
    }

    pub fn set_tune(&mut self, mic: bool, name: &str, edit: impl FnOnce(&mut Tune)) {
        let mut tune = self.tune(mic, name);
        edit(&mut tune);
        self.tunes(mic).retain(|t| !t.name.eq_ignore_ascii_case(name));
        self.tunes(mic).push(tune);
    }

    /// То, ради чего кодер приходится запускать заново.
    pub fn video(&self) -> (u32, u32, u32, Codec) {
        (self.fps, self.mbps, self.height, self.codec)
    }

    /// Настройки, которые действуют, пока идёт эта игра.
    pub fn for_game(mut self, exe: &str) -> Self {
        let Some(own) = self.profiles.iter().find(|p| p.exe.eq_ignore_ascii_case(exe)).cloned() else {
            return self;
        };
        self.mbps = own.mbps.unwrap_or(self.mbps);
        self.fps = own.fps.unwrap_or(self.fps);
        self.height = own.height.unwrap_or(self.height);
        self.monitor = own.monitor.map_or(self.monitor, |on| on == 1);
        match own.sound {
            Some(0) => self.sound.clear(),
            Some(1) => self.sound = vec!["1".into()],
            Some(_) => self.sound = vec!["game".into()],
            None => {}
        }
        match own.mic {
            Some(0) => self.mic.clear(),
            Some(_) if self.mic.is_empty() => self.mic = vec!["1".into()],
            _ => {}
        }
        self
    }

    /// Какие из подключённых экранов писать. Ничего не выбрано или выбранные отключены — основной.
    pub fn chosen(&self, connected: &[String], main: &str) -> Vec<String> {
        let found: Vec<_> = connected.iter().filter(|name| self.screens.contains(name)).cloned().collect();
        if found.is_empty() { vec![main.into()] } else { found }
    }

    /// Включает или выключает экран. Последний не выключается: писать стало бы нечего.
    pub fn flip_screen(&mut self, name: &str, connected: &[String], main: &str) {
        let mut chosen = self.chosen(connected, main);
        flip(&mut chosen, name);
        if !chosen.is_empty() {
            self.screens = if chosen == [main] { vec![] } else { chosen };
        }
    }

    /// Размер видео: не выше `height`, не шире 4096 (предел H.264 у видеокарт), стороны чётные.
    pub fn video_size(&self, w: u32, h: u32) -> (u32, u32) {
        let limit = if self.height == 0 { h } else { self.height };
        let k = (limit as f64 / h as f64).min(4096.0 / w as f64).min(1.0);
        let even = |x: u32| (x as f64 * k).round() as u32 & !1;
        (even(w), even(h))
    }
}

/// «Микрофон (USB) 150 2 1»: имя, громкость, вход, шумоподавление.
fn tune(text: &str) -> Option<Tune> {
    let mut parts = text.trim().rsplitn(4, ' ');
    let mut number = |max: u32| parts.next()?.parse::<u32>().ok().map(|n| n.min(max));
    let (gate, input, volume) = (number(3)?, number(65)?, number(1000)?);
    Some(Tune { name: parts.next()?.trim().into(), volume, input, gate })
}

/// Место на экране: два числа от 0 до 100.
fn place(text: &str) -> Option<(f32, f32)> {
    let number = |n: &str| n.replace(',', ".").parse::<f32>().ok().filter(|n| (0.0..=100.0).contains(n));
    let (x, y) = text.split_once(' ')?;
    Some((number(x)?, number(y.trim())?))
}

/// Добавляет имя в список или убирает его оттуда.
pub fn flip(list: &mut Vec<String>, name: &str) {
    match list.iter().position(|n| n == name) {
        Some(i) => drop(list.remove(i)),
        None => list.push(name.into()),
    }
}

impl fmt::Display for Config {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let names = |list: &[String]| if list.is_empty() { "0".into() } else { list.join(" | ") };
        let tunes = |list: &[Tune]| {
            let line = |t: &Tune| format!("{} {} {} {}", t.name, t.volume, t.input, t.gate);
            names(&list.iter().map(line).collect::<Vec<_>>())
        };
        write!(
            f,
            "; Сохраните файл, и настройки вступят в силу.\r\n\
             ; Язык: auto - как в Windows, ru, en, de, es, fr, zh.\r\n\
             language = {}\r\n\
             ; Уведомления: 0 - никаких, 1 - свои, 2 - как у Windows. Громкость звуков программы в процентах, 0 - молчать.\r\n\
             notices = {}\r\n\
             chime = {}\r\n\
             ; 1 - переспрашивать перед выходом.\r\n\
             ask_exit = {}\r\n\
             ; Предлагать установку на компьютер при запуске: 1 - да, 0 - нет.\r\n\
             ask_install = {}\r\n\
             ; Сколько последних секунд сохранять. Память: seconds * mbps / 8 мегабайт.\r\n\
             seconds = {}\r\n\
             fps = {}\r\n\
             ; Битрейт видео, Мбит/с.\r\n\
             mbps = {}\r\n\
             ; Высота видео, например 1080. 0 - как у экрана.\r\n\
             height = {}\r\n\
             ; Чем сжимать видео: 0 - H.264, 1 - HEVC, 2 - AV1. Чего видеокарта не умеет, пишется в H.264.\r\n\
             codec = {}\r\n\
             ; Какие экраны писать, например DISPLAY1 | DISPLAY2. Каждый - в свой файл. 0 - основной.\r\n\
             screens = {}\r\n\
             ; Звук каких устройств писать. 0 - никаких, 1 - того, что выбрано в Windows,\r\n\
             ; или имена через |, например: 1 | Динамики (USB Audio)\r\n\
             ; Только звук игры и выбранных программ: game | Discord.exe\r\n\
             sound = {}\r\n\
             ; То же для микрофонов.\r\n\
             mic = {}\r\n\
             ; Настройка отдельных источников: имя, громкость в процентах, вход (0 - как есть, 1 - все в оба уха,\r\n\
             ; 2 - первый, 3 - второй...), шумоподавление от 0 до 3. Например: Микрофон (USB) 150 2 1 | 1 80 0 0\r\n\
             sound_tune = {}\r\n\
             mic_tune = {}\r\n\
             ; 1 - записать компьютер и микрофоны ещё и на отдельные дорожки.\r\n\
             split = {}\r\n\
             ; Каналы звуковой карты: 0 - все, 1 - передние и центр, 2 - только передние.\r\n\
             ; Ширина стерео в процентах: 0 - моно, 100 - как есть, до 200.\r\n\
             channels = {}\r\n\
             width = {}\r\n\
             ; Ctrl, Alt, Shift, Win + F1-F24, буква, цифра,\r\n\
             ; Insert, Delete, Home, End, PageUp, PageDown, Pause.\r\n\
             ; Сохранить повтор:\r\n\
             hotkey = {}\r\n\
             ; Короткий повтор: клавиша и сколько последних секунд.\r\n\
             short_key = {}\r\n\
             short = {}\r\n\
             ; Начать и закончить обычную запись. Пусто - без клавиши.\r\n\
             record = {}\r\n\
             ; Поставить метку: её видно в списке роликов и в плеерах, как главу.\r\n\
             mark_key = {}\r\n\
             ; 1 - снимать, только пока идёт игра.\r\n\
             only_games = {}\r\n\
             ; Что всегда считать игрой и что никогда, например: game.exe | other.exe\r\n\
             games = {}\r\n\
             skip = {}\r\n\
             ; Свои настройки игр: game.exe mbps=50 fps=120 height=1080 sound=2 mic=1 monitor=1 | other.exe fps=30\r\n\
             ; sound: 0 - без звука, 1 - весь, 2 - только игра. Чего нет в строке, то как обычно.\r\n\
             profiles = {}\r\n\
             ; Куда сохранять. Пусто - папка \"Откаты\" в ваших видео.\r\n\
             folder = {}\r\n\
             ; Сколько гигабайт отвести под повторы. Самые старые сверх этого удаляются. 0 - не удалять.\r\n\
             space = {}\r\n\
             ; 1 - название игры в имени файла, 1 - своя папка для каждой игры.\r\n\
             title = {}\r\n\
             folders = {}\r\n\
             ; Сколько мегабайт может весить ролик для отправки. 1 - сразу сжимать так каждый повтор.\r\n\
             limit = {}\r\n\
             shrink = {}\r\n\
             ; Преломление стекла: 1 - воздух, 1.33 - вода, 1.52 - стекло, 2.42 - алмаз.\r\n\
             refraction = {}\r\n\
             ; 1 - матовое стекло вместо жидкого; его плотность, от 0 до 100.\r\n\
             matte = {}\r\n\
             frost = {}\r\n\
             ; Панель: клавиша, 1 - закрепить на экране, размер в процентах\r\n\
             ; и место: 0 0 - слева вверху, 100 100 - справа внизу. Пусто - у часов.\r\n\
             panel_key = {}\r\n\
             pinned = {}\r\n\
             panel_scale = {}\r\n\
             panel_place = {}\r\n\
             ; Мониторинг: 1 - показывать, клавиша и что показывать:\r\n\
             ; fps average low1 low01 graph, gpu gpu_temp gpu_clock gpu_power vram,\r\n\
             ; cpu cpu_clock cpu_power cores, ram battery battery_power disk net time,\r\n\
             ; напряжения: gpu_volt cpu_volt ram_volt v12,\r\n\
             ; температуры: gpu_temp gpu_hot gpu_mem cpu_temp ssd_temp board temp_graph.\r\n\
             monitor = {}\r\n\
             monitor_key = {}\r\n\
             metrics = {}\r\n\
             ; 1 - в одну строку, место, размер в процентах, плотность фона, цвет, раз в секунду.\r\n\
             monitor_row = {}\r\n\
             monitor_place = {}\r\n\
             monitor_scale = {}\r\n\
             monitor_shade = {}\r\n\
             monitor_color = {:06X}\r\n\
             monitor_rate = {}\r\n\
             ; 1 - только пока идёт игра, 1 - виден и в роликах.\r\n\
             monitor_games = {}\r\n\
             monitor_clip = {}\r\n\
             ; При скольких градусах видеокарты, процессора и накопителя предупреждать. 0 - никогда.\r\n\
             heat = {}\r\n\
             heat_cpu = {}\r\n\
             heat_ssd = {}\r\n\
             ; Графики температур: какие датчики (gpu_temp gpu_hot gpu_mem cpu_temp ssd_temp board),\r\n\
             ; когда следить (0 - никогда, 1 - в игре, 2 - всегда), сколько минут видно и клавиша замера.\r\n\
             temps = {}\r\n\
             temps_log = {}\r\n\
             temps_span = {}\r\n\
             temps_key = {}\r\n\
             ; Откуда брать обновления: папка с otkat.exe, ссылка https на него или хранилище GitHub: автор/название.\r\n\
             ; Пусто - оттуда, где собрана программа, 0 - не обновляться. Ниже: 1 - ставить их, не спрашивая.\r\n\
             update = {}\r\n\
             update_auto = {}\r\n\
             ; Начать и закончить замер FPS. Итоги - в файле Замеры.csv в папке роликов.\r\n\
             measure_key = {}\r\n",
            LANGS[self.language as usize].0,
            self.notices,
            self.chime,
            self.ask_exit as u8,
            self.ask_install as u8,
            self.seconds,
            self.fps,
            self.mbps,
            self.height,
            self.codec as u8,
            names(&self.screens),
            names(&self.sound),
            names(&self.mic),
            tunes(&self.sound_tune),
            tunes(&self.mic_tune),
            self.split as u8,
            self.channels,
            self.width,
            self.hotkey,
            self.short_key,
            self.short,
            self.record,
            self.mark_key,
            self.only_games as u8,
            names(&self.games),
            names(&self.skip),
            names(&self.profiles.iter().map(Profile::text).collect::<Vec<_>>()),
            self.folder,
            self.space,
            self.title as u8,
            self.folders as u8,
            self.limit,
            self.shrink as u8,
            self.refraction,
            self.matte as u8,
            self.frost,
            self.panel_key,
            self.pinned as u8,
            self.panel_scale,
            self.panel_place.map_or(String::new(), |(x, y)| format!("{x} {y}")),
            self.monitor as u8,
            self.monitor_key,
            names(&self.metrics),
            self.monitor_row as u8,
            format_args!("{} {}", self.monitor_place.0, self.monitor_place.1),
            self.monitor_scale,
            self.monitor_shade,
            self.monitor_color,
            self.monitor_rate,
            self.monitor_games as u8,
            self.monitor_clip as u8,
            self.heat,
            self.heat_cpu,
            self.heat_ssd,
            names(&self.temps),
            self.temps_log,
            self.temps_span,
            self.temps_key,
            self.update,
            self.update_auto as u8,
            self.measure_key
        )
    }
}

const MODS: [(&str, u32); 4] = [("Ctrl", 2), ("Alt", 1), ("Shift", 4), ("Win", 8)];
const KEYS: [(&str, u32); 7] = [
    ("Pause", 0x13),
    ("PageUp", 0x21),
    ("PageDown", 0x22),
    ("End", 0x23),
    ("Home", 0x24),
    ("Insert", 0x2D),
    ("Delete", 0x2E),
];

/// «Ctrl+Shift+F9» → (модификаторы для RegisterHotKey, код клавиши).
pub fn parse_hotkey(text: &str) -> Option<(u32, u32)> {
    let (mut mods, mut key) = (0, None);
    for part in text.split('+').map(str::trim) {
        let find = |table: &[(&str, u32)]| table.iter().find(|(n, _)| n.eq_ignore_ascii_case(part)).map(|(_, v)| *v);
        if let Some(m) = find(&MODS) {
            mods |= m;
        } else if key.is_some() {
            return None;
        } else {
            let digit = |from: &str, count: u32| {
                let (head, tail) = part.split_at_checked(from.len())?;
                let n = head.eq_ignore_ascii_case(from).then(|| tail.parse::<u32>().ok())??;
                (n < count).then_some(n)
            };
            let single = || part.as_bytes()[0].to_ascii_uppercase() as u32;
            key = match part {
                _ if part.len() == 1 && part.as_bytes()[0].is_ascii_alphanumeric() => Some(single()),
                _ => find(&KEYS)
                    .or_else(|| digit("Num", 10).map(|n| 0x60 + n))
                    .or_else(|| digit("F", 25).filter(|n| *n > 0).map(|n| 0x6F + n)),
            };
            key?;
        }
    }
    Some((mods, key?))
}

/// Обратно: из нажатых клавиш — запись для настроек. None — такое сочетание назначать нельзя.
pub fn hotkey_text(mods: u32, key: u32) -> Option<String> {
    let name = match key {
        // Иначе буква или цифра перестала бы печататься во всех программах.
        0x30..=0x39 | 0x41..=0x5A if mods & !4 == 0 => return None,
        0x30..=0x39 | 0x41..=0x5A => (key as u8 as char).to_string(),
        0x60..=0x69 => format!("Num{}", key - 0x60),
        0x70..=0x87 => format!("F{}", key - 0x6F),
        _ => KEYS.iter().find(|(_, v)| *v == key)?.0.into(),
    };
    let mods = MODS.iter().filter(|(_, m)| mods & m != 0).map(|(name, _)| format!("{name}+"));
    Some(mods.collect::<String>() + &name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ini_round_trip_and_garbage() {
        let c = Config {
            seconds: 300,
            screens: vec!["DISPLAY1".into(), "DISPLAY3".into()],
            sound: vec![],
            mic: vec!["1".into(), "Микрофон (2- USB, Audio = Hi)".into()],
            sound_tune: vec![Tune { name: "game".into(), volume: 80, input: 0, gate: 0 }],
            mic_tune: vec![Tune {
                name: "Микрофон (2- USB, Audio = Hi)".into(), volume: 150, input: 2, gate: 3
            }],
            update: r"\\сервер\Общая папка\откат".into(),
            update_auto: false,
            record: String::new(),
            short: 15,
            short_key: "Num0".into(),
            only_games: true,
            games: vec!["Моя игра.exe".into()],
            skip: vec!["a.exe".into(), "b.exe".into()],
            title: false,
            folders: false,
            codec: Codec::Av1,
            mark_key: "Alt+F4".into(),
            profiles: vec![
                Profile { exe: "Моя игра.exe".into(), mbps: Some(50), sound: Some(2), ..Profile::default() },
                Profile { exe: "b.exe".into(), ..Profile::default() },
            ],
            space: 50,
            language: 3,
            notices: 2,
            chime: 35,
            ask_exit: false,
            ask_install: false,
            heat: 85,
            split: true,
            channels: 2,
            width: 150,
            limit: 50,
            shrink: true,
            folder: r"D:\Мои откаты".into(),
            refraction: 1.77,
            matte: true,
            frost: 35,
            pinned: true,
            panel_key: String::new(),
            panel_scale: 75,
            panel_place: Some((12.5, 100.0)),
            monitor: true,
            metrics: vec!["fps".into(), "gpu".into()],
            monitor_row: true,
            monitor_place: (0.1, 33.3),
            monitor_color: 0xFF,
            monitor_rate: 10,
            monitor_games: true,
            monitor_clip: true,
            ..Config::default()
        };
        assert_eq!(Config::parse(&c.to_string()), c);
        assert_eq!(Config::parse(&Config::default().to_string()), Config::default());
        // Файл от прежней версии: микрофон был просто включён или выключен.
        assert_eq!(Config::parse("mic = 1").mic, ["1"]);
        assert!(Config::parse("mic = 0").mic.is_empty());
        let game = c.clone().for_game("моя игра.EXE");
        assert_eq!((game.mbps, game.fps, &game.sound[..]), (20, c.fps, &[][..])); // не ASCII сравниваем как есть
        let game = c.clone().for_game("Моя игра.exe");
        assert_eq!((game.mbps, game.fps, &game.sound[..], c.profiles[0].count()), (50, c.fps, &["game".into()][..], 2));
        assert!(Config::parse("profiles = 0").profiles.is_empty());
        let mut c = Config::parse("mic_tune = Микрофон 9999 7 | криво | 1 50 x 0\nsound_tune = 0");
        assert!(c.sound_tune.is_empty() && c.mic_tune.is_empty(), "{:?}", c.mic_tune);
        c.set_tune(true, "1", |t| t.volume = 200);
        c.set_tune(true, "1", |t| t.gate = 1);
        assert_eq!((c.mic_tune.len(), c.tune(true, "1").volume, c.tune(false, "1").volume), (1, 200, 100));
        assert_eq!(Config::parse("seconds = много\nfps=\nчушь"), Config::default());
        assert_eq!(Config::parse("fps = 99999").fps, 240);
        assert_eq!(Config::parse("refraction = 1,33").refraction, 1.33);
        assert_eq!(Config::parse("refraction = NaN").refraction, Config::default().refraction);
        assert_eq!(Config::parse("panel_place = 7,5  50").panel_place, Some((7.5, 50.0)));
        for wrong in ["", "7", "x 5", "-1 5", "5 101", "NaN 5"] {
            let c = Config::parse(&format!("panel_place = {wrong}\nmonitor_place = {wrong}\nmonitor_color = {wrong}"));
            assert_eq!((c.panel_place, c.monitor_place), (None, (0.0, 0.0)), "{wrong}");
        }
        assert_eq!(Config::parse("monitor_color = #ff8000").monitor_color, 0xFF8000);
        assert_eq!(Config::parse("monitor_color = 1FFFFFF").monitor_color, Config::default().monitor_color);
    }

    #[test]
    fn screens_fall_back_to_the_main_one() {
        let connected = ["DISPLAY1", "DISPLAY2", "DISPLAY5"].map(String::from);
        let mut c = Config::default();
        let chosen = |c: &Config| c.chosen(&connected, "DISPLAY2").join(" ");
        assert_eq!(chosen(&c), "DISPLAY2");
        c.flip_screen("DISPLAY2", &connected, "DISPLAY2"); // единственный не выключается
        assert_eq!(chosen(&c), "DISPLAY2");
        c.flip_screen("DISPLAY5", &connected, "DISPLAY2");
        assert_eq!(chosen(&c), "DISPLAY2 DISPLAY5");
        c.flip_screen("DISPLAY2", &connected, "DISPLAY2");
        assert_eq!(c.screens, ["DISPLAY5"]);
        assert_eq!(c.chosen(&connected[..2], "DISPLAY2"), ["DISPLAY2"]); // выбранный отключили
        c.flip_screen("DISPLAY2", &connected, "DISPLAY2");
        c.flip_screen("DISPLAY5", &connected, "DISPLAY2");
        assert!(c.screens.is_empty()); // остался только основной — снова следуем за Windows
    }

    #[test]
    fn hotkeys() {
        assert_eq!(parse_hotkey("Alt+F10"), Some((1, 0x79)));
        assert_eq!(parse_hotkey("ctrl + shift + s"), Some((6, 0x53)));
        assert_eq!(parse_hotkey("Insert"), Some((0, 0x2D)));
        for bad in ["", "Alt", "Alt+F25", "Alt+F0", "Alt+Ы", "A+B", "Num10", "Ы"] {
            assert_eq!(parse_hotkey(bad), None, "{bad}");
        }
        for good in ["Alt+F10", "Ctrl+Alt+Shift+Win+Z", "Num7", "F24", "Pause", "Ctrl+0", "Shift+PageDown"] {
            let (mods, key) = parse_hotkey(good).unwrap();
            assert_eq!(hotkey_text(mods, key).as_deref(), Some(good));
        }
        for (mods, key) in [(0, 0x41), (4, 0x31), (0, 0x20), (1, 0x12)] {
            assert_eq!(hotkey_text(mods, key), None); // буква без Ctrl или Alt, пробел, один Alt
        }
    }

    #[test]
    fn video_sizes() {
        let c = |height| Config { height, ..Config::default() };
        assert_eq!(c(0).video_size(1920, 1080), (1920, 1080));
        assert_eq!(c(1080).video_size(2560, 1440), (1920, 1080));
        assert_eq!(c(1080).video_size(1366, 768), (1366, 768)); // вверх не растягиваем
        assert_eq!(c(0).video_size(5120, 1440), (4096, 1152));
    }
}
