//! Описание всех настроек. По нему рисуются страницы панели и строится меню значка у часов.

use crate::words::LANGS;
use crate::{
    FPS, MBPS, SECONDS, amd, audio, autostart,
    clips::{self, Act},
    clock,
    codec::CODECS,
    config::{Config, Profile, flip},
    folder, frames, game, human, memory,
    monitor::{ABSENT, COMPARED, METRICS, Run, measure_label, runs, volts},
    names, sensors, update, video,
};
use std::path::PathBuf;
use windows::Win32::Media::Audio::{EDataFlow, eCapture, eRender};

const SHORT: [u32; 7] = [10, 15, 20, 30, 45, 60, 90];
const HEIGHTS: [u32; 6] = [0, 2160, 1440, 1080, 720, 480];
/// Мегабайты. Discord без подписки принимает 20, с подпиской Basic — 50, с Nitro — 500 и больше.
const LIMITS: [u32; 5] = [10, 20, 50, 100, 500];
/// Кадров в секунду, ноль — без предела.
const CAPS: [u32; 9] = [0, 30, 40, 48, 60, 75, 90, 120, 144];
const CORNERS: [(&str, (f32, f32)); 6] = [
    ("слева вверху", (0.0, 0.0)),
    ("вверху", (50.0, 0.0)),
    ("справа вверху", (100.0, 0.0)),
    ("справа внизу", (100.0, 100.0)),
    ("внизу", (50.0, 100.0)),
    ("слева внизу", (0.0, 100.0)),
];
const COLORS: [(&str, u32); 6] = [
    ("голубой", 0x94DEFF),
    ("зелёный", 0x8CF5A5),
    ("жёлтый", 0xFFE066),
    ("оранжевый", 0xFFB066),
    ("розовый", 0xFFA3D0),
    ("белый", 0xFFFFFF),
];

#[derive(Clone, Copy, PartialEq)]
pub enum Page {
    /// В панели эта страница нарисована отдельно, а отсюда её берёт только меню.
    Main,
    Screens,
    Sound,
    Mic,
    More,
    Panel,
    Monitor,
    Metrics,
    Volts,
    Games,
    Keys,
    Files,
    Share,
    /// Сохранённые ролики и один из них по номеру в списке.
    Clips,
    Clip(usize),
    /// Свои настройки одной игры, номер по порядку.
    Game(usize),
    /// Сравнение замеров FPS.
    Runs,
    /// Настройка одного источника: микрофон ли это и который он среди выбранных.
    Tune(bool, usize),
    Update,
}

/// О чём просят программу.
#[derive(Clone)]
pub enum Action {
    Save,
    Short,
    Record,
    Shrink,
    Folder,
    PickFolder,
    /// Откуда обновляться: выбрать папку, взять ссылку из буфера обмена.
    UpdateFolder,
    UpdateLink,
    Update,
    Restart,
    Autostart(bool),
    /// Начать или закончить замер FPS.
    Measure,
    /// Попросить у Windows право считать кадры.
    Allow,
    /// Поставить метку в записи.
    Mark,
    /// Сделать что-то с открытым роликом.
    Clip(Act),
    /// Выбрать замер для сравнения.
    Compare(usize),
    /// Предел FPS в драйвере, 0 — снять.
    Limit(u32),
    /// Открыть панель на этой странице.
    Open(Page),
    Apply(Box<Config>),
    Close,
    Exit,
}

pub struct Row {
    pub text: String,
    pub kind: Kind,
}

pub enum Kind {
    Head,
    Note,
    /// Показание справа от названия.
    Value(String),
    /// Громкость прямо сейчас: 0…1.
    Level(f32),
    Switch(bool, Action),
    /// Значения на выбор и номер действующего.
    Pick(Vec<(String, Action)>, usize),
    /// Сочетание клавиш: где оно лежит в настройках.
    Key(fn(&mut Config) -> &mut String),
    /// Другая страница и коротко о том, что на ней выбрано.
    Open(Page, String),
    Do(Action),
    /// Ролик в списке: файл, подпись под именем и страница, которую он открывает.
    Clip(PathBuf, String, Page),
    /// Кадр ролика на этой секунде.
    Picture(PathBuf, f64),
    /// Полоса с выбранным куском открытого ролика.
    Range,
    /// Значение, которое двигают стрелки: назад и вперёд.
    Step(String, Action, Action),
    /// Имя, которое можно вписать.
    Input(String),
    /// Линии на одном графике.
    Chart(Vec<Vec<f32>>),
}
use Kind::*;

impl Page {
    pub fn title(self) -> &'static str {
        match self {
            Page::Main => "Откат",
            Page::Screens => "Экраны",
            Page::Sound => "Звук",
            Page::Mic => "Микрофон",
            Page::More => "Другие настройки",
            Page::Panel => "Панель",
            Page::Monitor => "Мониторинг",
            Page::Metrics => "Что показывать",
            Page::Volts => "Напряжения",
            Page::Games => "Игры",
            Page::Keys => "Клавиши",
            Page::Files => "Файлы",
            Page::Share => "Сжатие для чатов",
            Page::Tune(true, _) => "Микрофон",
            Page::Tune(false, _) => "Источник звука",
            Page::Update => "Обновление",
            Page::Clips => "Ролики",
            Page::Clip(_) => "Ролик",
            Page::Game(_) => "Настройки игры",
            Page::Runs => "Замеры FPS",
        }
    }

    /// Куда ведёт возврат.
    pub fn parent(self) -> Self {
        match self {
            Page::Main | Page::Screens | Page::Sound | Page::Mic | Page::More | Page::Clips => Page::Main,
            Page::Clip(_) => Page::Clips,
            Page::Game(_) => Page::Games,
            Page::Runs => Page::Monitor,
            Page::Tune(true, _) => Page::Mic,
            Page::Tune(false, _) => Page::Sound,
            Page::Metrics | Page::Volts => Page::Monitor,
            _ => Page::More,
        }
    }
}

fn row(text: impl Into<String>, kind: Kind) -> Row {
    Row { text: text.into(), kind }
}

fn open(page: Page, about: impl Into<String>) -> Row {
    row(page.title(), Open(page, about.into()))
}

fn with(c: &Config, edit: impl FnOnce(&mut Config)) -> Action {
    let mut c = Box::new(c.clone());
    edit(&mut c);
    Action::Apply(c)
}

fn switch(c: &Config, text: impl Into<String>, on: bool, edit: impl FnOnce(&mut Config)) -> Row {
    row(text, Switch(on, with(c, edit)))
}

fn pick(
    c: &Config,
    text: &str,
    values: &[u32],
    now: u32,
    label: impl Fn(u32) -> String,
    set: impl Fn(&mut Config, u32),
) -> Row {
    let mut values = values.to_vec();
    if !values.contains(&now) {
        values.push(now); // своё значение из otkat.ini
    }
    let i = values.iter().position(|v| *v == now).unwrap();
    row(text, Pick(values.into_iter().map(|v| (label(v), with(c, |c| set(c, v)))).collect(), i))
}

/// Включить мониторинг или выключить.
pub fn monitor(c: &Config) -> Action {
    with(c, |c| c.monitor = !c.monitor)
}

pub fn rows(page: Page, c: &Config) -> Vec<Row> {
    match page {
        Page::Main => {
            let (screens, main) = names(&unsafe { video::displays() }.unwrap_or_default());
            let count = c.chosen(&screens, &main).len() as u32;
            let length = |s| format!("{}\t≈ {} памяти", human(s), memory(s * c.mbps / 8 * count));
            vec![
                pick(c, "Длина повтора", &SECONDS, c.seconds, length, |c, v| c.seconds = v),
                pick(c, "Качество", &MBPS, c.mbps, |v| format!("{v} Мбит/с"), |c, v| c.mbps = v),
                pick(c, "Кадров в секунду", &FPS, c.fps, |v| v.to_string(), |c, v| c.fps = v),
                open(Page::Screens, ""),
                open(Page::Sound, ""),
                open(Page::Mic, ""),
                open(Page::More, ""),
            ]
        }
        Page::Screens => {
            let displays = unsafe { video::displays() }.unwrap_or_default();
            let (screens, main) = names(&displays);
            let chosen = c.chosen(&screens, &main);
            let screen = |(i, name): (usize, &String)| {
                let (w, h) = displays[i].size();
                let flip = |c: &mut Config| c.flip_screen(name, &screens, &main);
                switch(c, format!("Экран {}, {w}×{h}", i + 1), chosen.contains(name), flip)
            };
            screens.iter().enumerate().map(screen).collect()
        }
        Page::Sound => sound(c),
        Page::Mic => {
            let mut all = devices(c, eCapture);
            all.push(row("Можно включить несколько сразу.", Note));
            all.extend(tunings(c, true));
            all
        }
        Page::More => {
            let on = autostart::on();
            let height = |v: u32| if v == 0 { "как у экрана".into() } else { v.to_string() };
            let folder = folder().file_name().map_or(String::new(), |n| n.to_string_lossy().into());
            vec![
                row("Запускать вместе с Windows", Switch(on, Action::Autostart(!on))),
                pick(
                    c,
                    "Язык",
                    &[0, 1, 2, 3, 4, 5, 6],
                    c.language,
                    |v| LANGS[v as usize].1.into(),
                    |c, v| c.language = v,
                ),
                pick(c, "Короткий повтор", &SHORT, c.short, human, |c, v| c.short = v),
                pick(c, "Высота видео", &HEIGHTS, c.height, height, |c, v| c.height = v),
                open(Page::Panel, if c.pinned { "закреплена" } else { &c.panel_key }),
                open(Page::Monitor, if c.monitor { "включён" } else { "выключен" }),
                open(Page::Games, if c.only_games { "съёмка только в игре" } else { "съёмка всегда" }),
                open(Page::Keys, &c.hotkey),
                open(Page::Files, folder),
                open(Page::Share, format!("до {} МБ", c.limit)),
                open(Page::Update, if update::staged() { "готово" } else { env!("CARGO_PKG_VERSION") }),
            ]
        }
        Page::Panel => {
            let glass = |v: u32| ["жидкое", "матовое"][v as usize].into();
            let mut all = vec![
                switch(c, "Закрепить на экране", c.pinned, |c| c.pinned = !c.pinned),
                row("Не закроется, когда вы вернётесь в игру.", Note),
                row("Открыть и закрыть", Key(|c| &mut c.panel_key)),
                pick(c, "Стекло", &[0, 1], c.matte as u32, glass, |c, v| c.matte = v == 1),
                pick(c, "Размер", &[75, 100, 125, 150], c.panel_scale, percent, |c, v| c.panel_scale = v),
                row("Двигайте панель мышью за пустое место,", Note),
                row("она запомнит, где стояла.", Note),
            ];
            if c.panel_place.is_some() {
                all.push(row("Вернуть на обычное место", Do(with(c, |c| c.panel_place = None))));
            }
            all
        }
        Page::Monitor => overlay(c),
        Page::Metrics => {
            let (mut all, absent) = (vec![], ABSENT.lock().unwrap().clone());
            for (title, metrics) in METRICS {
                all.push(row(title, Head));
                all.extend(metrics.iter().map(|(id, text)| {
                    let text =
                        if absent.contains(id) { format!("{text}: нет датчика") } else { text.to_string() };
                    switch(c, text, c.metrics.iter().any(|m| m == id), |c| flip(&mut c.metrics, id))
                }));
            }
            all
        }
        Page::Volts => voltages(),
        Page::Clips => library(),
        Page::Clip(_) => clip(),
        Page::Game(i) => profile(c, i),
        Page::Runs => compared(),
        Page::Tune(mic, i) => source(c, mic, i),
        Page::Update => {
            let mut all = vec![row("Эта версия", Value(env!("CARGO_PKG_VERSION").into()))];
            let state = update::state();
            if !state.is_empty() {
                all.push(row(state, Note));
            }
            if update::staged() {
                all.push(row("Перезапустить сейчас", Do(Action::Restart)));
            }
            let from = update::source(&c.update);
            all.push(row("Откуда брать", Head));
            if !from.is_empty() {
                all.push(row(from, Note));
            } else if update::HOME.is_none() {
                all.push(row("Одно место на все ваши компьютеры: общая", Note));
                all.push(row("папка или ссылка, где лежит otkat.exe.", Note));
            }
            // Собранная на GitHub знает своё место сама, выбирать нечего.
            if update::HOME.is_some() {
                all.push(switch(c, "Обновляться с GitHub", !from.is_empty(), |c| {
                    c.update = if update::source(&c.update).is_empty() { "" } else { "0" }.into()
                }));
            } else {
                all.push(row("Выбрать общую папку", Do(Action::UpdateFolder)));
                all.push(row("Вставить скопированную ссылку", Do(Action::UpdateLink)));
                if !from.is_empty() {
                    all.push(row("Не обновлять", Do(with(c, |c| c.update.clear()))));
                }
            }
            if !from.is_empty() {
                all.push(switch(c, "Ставить без вопросов", c.update_auto, |c| {
                    c.update_auto = !c.update_auto
                }));
                all.push(row("Заработает при следующем запуске, поэтому", Note));
                all.push(row("ни игру, ни запись не прервёт.", Note));
                all.push(row("Проверить и поставить", Do(Action::Update)));
            }
            all
        }
        Page::Games => {
            let now = game::name(i64::MAX);
            let mut all = vec![
                switch(c, "Снимать только в игре", c.only_games, |c| c.only_games = !c.only_games),
                row("Вне игры не тратит ни батарею, ни память.", Note),
                row(now.map_or("Сейчас игры не видно.".into(), |name| format!("Сейчас идёт: {name}")), Note),
                row("Свои настройки у игры", Head),
            ];
            let set = c.profiles.iter().enumerate().map(|(i, own)| {
                let about = if own.count() == 0 {
                    "как обычно".into()
                } else {
                    format!("изменено: {}", own.count())
                };
                row(&own.exe, Open(Page::Game(i), about))
            });
            all.extend(set);
            let known = |exe: &String| c.profiles.iter().any(|p| p.exe.eq_ignore_ascii_case(exe));
            match game::latest().filter(|exe| !known(exe)) {
                Some(exe) => {
                    let own = Profile { exe: exe.clone(), ..Profile::default() };
                    all.push(row(format!("Добавить {exe}"), Do(with(c, |c| c.profiles.push(own)))));
                }
                None if c.profiles.is_empty() => {
                    all.push(row("Качество, звук и мониторинг только для неё.", Note));
                    all.push(row("Запустите игру, и её можно будет добавить.", Note));
                }
                None => {}
            }
            all.extend([
                row("Что считать игрой", Head),
                row("Любая программа во весь экран, кроме", Note),
                row("браузеров и плееров. Ошибку поправьте здесь.", Note),
            ]);
            all.extend(game::programs(c).into_iter().map(|(exe, on)| {
                switch(c, &exe, on, |c| {
                    let same = |n: &String| n.to_lowercase() == exe.to_lowercase();
                    c.games.retain(|n| !same(n));
                    c.skip.retain(|n| !same(n));
                    if on { &mut c.skip } else { &mut c.games }.push(exe.clone());
                })
            }));
            all
        }
        Page::Keys => vec![
            row("Полный повтор", Key(|c| &mut c.hotkey)),
            row("Короткий повтор", Key(|c| &mut c.short_key)),
            row("Запись: старт и стоп", Key(|c| &mut c.record)),
            row("Метка", Key(|c| &mut c.mark_key)),
            row("Панель", Key(|c| &mut c.panel_key)),
            row("Мониторинг", Key(|c| &mut c.monitor_key)),
            row("Замер FPS", Key(|c| &mut c.measure_key)),
            row("Щёлкните по строке и нажмите новые клавиши.", Note),
            row("Esc — отмена, Backspace — убрать клавишу.", Note),
        ],
        Page::Files => {
            let space = |v: u32| if v == 0 { "сколько есть".into() } else { format!("{v} ГБ") };
            let codec = |v: u32| CODECS[v as usize].name().into();
            let mut all = vec![
                pick(c, "Сжатие видео", &[0, 1, 2], c.codec as u32, codec, |c, v| {
                    c.codec = CODECS[v as usize]
                }),
                row("HEVC и AV1 чётче при том же размере файла,", Note),
                row("но открывают их не все плееры и чаты.", Note),
                pick(c, "Место на диске", &[0, 10, 25, 50, 100, 200, 500], c.space, space, |c, v| {
                    c.space = v
                }),
                row("Старые повторы сверх этого удалятся насовсем.", Note),
                row("Записи, фрагменты и всё, что вы переименовали,", Note),
                row("останутся.", Note),
                switch(c, "Название игры в имени файла", c.title, |c| c.title = !c.title),
                switch(c, "Своя папка для каждой игры", c.folders, |c| c.folders = !c.folders),
                row("Куда сохранять", Head),
                row(folder().to_string_lossy(), Note),
                row("Выбрать другую папку", Do(Action::PickFolder)),
            ];
            if !c.folder.is_empty() {
                all.push(row("Вернуть папку «Откаты»", Do(with(c, |c| c.folder.clear()))));
            }
            all.push(row("Открыть папку", Do(Action::Folder)));
            all
        }
        Page::Share => vec![
            pick(c, "Размер ролика", &LIMITS, c.limit, |v| format!("до {v} МБ"), |c, v| c.limit = v),
            row("Discord без подписки принимает до 20 МБ.", Note),
            switch(c, "Сразу сжимать каждый повтор", c.shrink, |c| c.shrink = !c.shrink),
            row("Полный ролик тоже остаётся.", Note),
            row("Сжать последний ролик", Do(Action::Shrink)),
            row("Потом его можно вставить в чат: Ctrl+V.", Note),
        ],
    }
}

fn percent(v: u32) -> String {
    format!("{v} %")
}

fn overlay(c: &Config) -> Vec<Row> {
    let heat = |v: u32| if v == 0 { "молчать".into() } else { format!("от {v}°") };
    let all: usize = METRICS.iter().map(|group| group.1.len()).sum();
    let mut rows = vec![
        row("Показывать поверх игры", Switch(c.monitor, monitor(c))),
        row("Клавиша", Key(|c| &mut c.monitor_key)),
        open(Page::Metrics, format!("{} из {all}", c.metrics.len())),
        open(Page::Volts, ""),
        pick(c, "О перегреве", &[0, 80, 85, 90, 95, 100], c.heat, heat, |c, v| c.heat = v),
        row("Предупредит в игре, если видеокарта горячее.", Note),
    ];
    if !frames::allowed() {
        rows.push(row("FPS пока приблизительный: это кадры экрана.", Note));
        rows.push(row("Разрешить точный FPS", Do(Action::Allow)));
    } else if frames::open().is_err() {
        rows.push(row("Точного FPS нет: похоже, мешает античит игры.", Note));
        rows.push(row("Перезапустите её, не закрывая «Откат».", Note));
    }
    let style = |v: u32| ["столбиком", "в строку"][v as usize].into();
    let shade = |v: u32| if v == 0 { "нет".into() } else { percent(v) };
    let color = |v: u32| COLORS.iter().find(|(_, rgb)| *rgb == v).map_or("свой", |c| c.0).into();
    let mut corners = CORNERS.to_vec();
    if !corners.iter().any(|(_, at)| *at == c.monitor_place) {
        corners.push(("своё", c.monitor_place)); // перетащили мышью
    }
    let now = corners.iter().position(|(_, at)| *at == c.monitor_place).unwrap();
    let corners = corners.into_iter().map(|(name, at)| (name.into(), with(c, |c| c.monitor_place = at)));
    rows.extend([
        row("Вид", Head),
        pick(c, "Показатели", &[0, 1], c.monitor_row as u32, style, |c, v| c.monitor_row = v == 1),
        row("Место", Pick(corners.collect(), now)),
        row("Пока открыта эта страница, его можно", Note),
        row("перетащить мышью.", Note),
        pick(c, "Размер", &[75, 100, 125, 150, 200], c.monitor_scale, percent, |c, v| c.monitor_scale = v),
        pick(c, "Фон", &[0, 25, 50, 75, 100], c.monitor_shade, shade, |c, v| c.monitor_shade = v),
        pick(c, "Цвет", &COLORS.map(|c| c.1), c.monitor_color, color, |c, v| c.monitor_color = v),
        pick(c, "Обновлять", &[1, 2, 4, 10], c.monitor_rate, |v| format!("{v} раз/с"), |c, v| c.monitor_rate = v),
        switch(c, "Только пока идёт игра", c.monitor_games, |c| c.monitor_games = !c.monitor_games),
        switch(c, "Виден в роликах", c.monitor_clip, |c| c.monitor_clip = !c.monitor_clip),
    ]);
    if let Some(limit) = sensors::limit() {
        let cap = |v: u32| if v == 0 { "нет".into() } else { format!("{v} FPS") };
        let mut caps = CAPS.to_vec();
        if !caps.contains(&limit) {
            caps.push(limit);
        }
        let now = caps.iter().position(|v| *v == limit).unwrap();
        rows.push(row("Предел FPS в играх", Head));
        rows.push(row("Предел", Pick(caps.into_iter().map(|v| (cap(v), Action::Limit(v))).collect(), now)));
        rows.push(row("Его держит драйвер, даже без этой программы.", Note));
        if amd::limit().is_some() {
            rows.push(row("У Radeon он действует в полноэкранном режиме.", Note));
        }
    }
    rows.extend([
        row("Замер", Head),
        row("Начать и закончить", Key(|c| &mut c.measure_key)),
        row(measure_label(), Do(Action::Measure)),
        row("Средний FPS и худшие кадры запишет в файл", Note),
        row("Замеры.csv рядом с роликами.", Note),
        open(Page::Runs, "сравнить"),
    ]);
    rows
}

fn megabytes(bytes: u64) -> String {
    match bytes / 1_000_000 {
        n if n < 1000 => format!("{n} МБ"),
        n => format!("{:.1} ГБ", n as f64 / 1000.0).replace('.', ","),
    }
}

fn library() -> Vec<Row> {
    let list = clips::LIST.lock().unwrap();
    let ago = |item: &clips::Item| match item.time.elapsed().map_or(0, |t| t.as_secs()) / 60 {
        0 => "только что".into(),
        n if n < 60 => format!("{n} мин назад"),
        n if n < 48 * 60 => format!("{} ч назад", n / 60),
        n => format!("{} дн. назад", n / 60 / 24),
    };
    let one = |(i, item): (usize, &clips::Item)| {
        let name = item.path.file_stem().unwrap_or_default().to_string_lossy();
        row(name, Clip(item.path.clone(), format!("{}, {}", megabytes(item.bytes), ago(item)), Page::Clip(i)))
    };
    let mut all = vec![row("Открыть папку", Do(Action::Folder))];
    if list.is_empty() {
        all.push(row("Здесь появятся сохранённые повторы и записи.", Note));
    }
    all.extend(list.iter().enumerate().map(one));
    all
}

/// Время в ролике с точностью до десятых.
fn moment(seconds: f64) -> String {
    format!("{},{}", clock(seconds as i64), (seconds * 10.0) as i64 % 10)
}

fn clip() -> Vec<Row> {
    let Some(edit) = clips::EDIT.lock().unwrap().clone() else {
        return vec![row("Этого ролика больше нет.", Note)];
    };
    let act = |act| Do(Action::Clip(act));
    let name = edit.path.file_stem().unwrap_or_default().to_string_lossy();
    let mut all = vec![row("", Picture(edit.path.clone(), edit.look))];
    if let Some(movie) = &edit.movie {
        let step = |to: Act| Action::Clip(to);
        all.extend([
            row("", Range),
            row(
                "Начало",
                Step(
                    moment(edit.start),
                    step(Act::Start(movie.beside(edit.start, -1))),
                    step(Act::Start(movie.beside(edit.start, 1))),
                ),
            ),
            row("Конец", Step(moment(edit.end), step(Act::End(edit.end - 1.0)), step(Act::End(edit.end + 1.0)))),
            row(format!("Вырезать {}", moment(edit.end - edit.start)), act(Act::Cut)),
        ]);
        if !movie.marks.is_empty() {
            all.push(row("Метки", Head));
            let mark =
                |(i, at): (usize, &f64)| row(format!("Метка {}: {}", i + 1, clock(*at as i64)), act(Act::Mark(*at)));
            all.extend(movie.marks.iter().enumerate().map(mark));
            all.push(row("Метка выбирает кусок вокруг себя.", Note));
        }
    } else {
        all.push(row("Этот файл записан не до конца или не «Откатом»,", Note));
        all.push(row("вырезать из него нельзя.", Note));
    }
    all.extend([
        row("Имя", Head),
        row("", Input(name.into())),
        row("Смотреть", act(Act::Play)),
        row("Показать в папке", act(Act::Show)),
    ]);
    if edit.movie.is_some() {
        all.push(row("Сжать для чата", act(Act::Shrink)));
    }
    all.push(row("Удалить в корзину", act(Act::Delete)));
    all
}

/// Свои настройки игры: у каждой строки есть значение «как обычно».
fn profile(c: &Config, i: usize) -> Vec<Row> {
    let Some(own) = c.profiles.get(i) else {
        return vec![row("Настройки этой игры убраны.", Note)];
    };
    type Place = fn(&mut Profile) -> &mut Option<u32>;
    let choice = |text: &str, values: &[u32], place: Place, label: &dyn Fn(u32) -> String| {
        let now = *place(&mut own.clone());
        let mut values: Vec<_> = [None].into_iter().chain(values.iter().copied().map(Some)).collect();
        if !values.contains(&now) {
            values.push(now);
        }
        let at = values.iter().position(|v| *v == now).unwrap();
        let one = |v: Option<u32>| {
            let set = with(c, |c| *place(&mut c.profiles[i]) = v);
            (v.map_or("как обычно".into(), label), set)
        };
        row(text, Pick(values.into_iter().map(one).collect(), at))
    };
    let height = |v: u32| if v == 0 { "как у экрана".into() } else { v.to_string() };
    let switch = |v: u32| ["выключен", "включён"][v as usize].into();
    vec![
        row(&own.exe, Head),
        choice("Качество", &MBPS, |p| &mut p.mbps, &|v| format!("{v} Мбит/с")),
        choice("Кадров", &FPS, |p| &mut p.fps, &|v| format!("{v} в секунду")),
        choice("Высота видео", &HEIGHTS, |p| &mut p.height, &height),
        choice("Звук", &[0, 1, 2], |p| &mut p.sound, &|v| ["без звука", "весь", "только игра"][v as usize].into()),
        choice("Микрофон", &[0, 1], |p| &mut p.mic, &switch),
        choice("Мониторинг", &[0, 1], |p| &mut p.monitor, &switch),
        row("Включатся вместе с игрой. Если меняется", Note),
        row("видео, накопленный повтор начнётся заново.", Note),
        row("Убрать настройки этой игры", Do(with(c, |c| drop(c.profiles.remove(i))))),
    ]
}

fn compared() -> Vec<Row> {
    let runs = runs();
    if runs.is_empty() {
        return vec![row("Замеров пока нет.", Note), row("Начните замер клавишей в игре, закончите ею же.", Note)];
    }
    let mut chosen = COMPARED.lock().unwrap().clone();
    chosen.retain(|i| *i < runs.len());
    chosen.sort_by_key(|i| std::cmp::Reverse(*i)); // прежний слева, новый справа
    let mut all = vec![];
    if !chosen.is_empty() {
        all.push(row("", Chart(chosen.iter().map(|i| runs[*i].course.clone()).collect())));
        for (name, value) in [
            ("Средний FPS", (|r: &Run| r.average) as fn(&Run) -> f32),
            ("1 % худших", |r| r.low1),
            ("0,1 % худших", |r| r.low01),
        ] {
            let text = match &chosen[..] {
                [a, b] => {
                    let (a, b) = (value(&runs[*a]), value(&runs[*b]));
                    format!("{a:.0} → {b:.0} ({:+.0} %)", (b / a.max(0.1) - 1.0) * 100.0)
                }
                _ => format!("{:.0}", value(&runs[chosen[0]])),
            };
            all.push(row(name, Value(text.replace('-', "−"))));
        }
    }
    all.push(row("Выберите два замера", Head));
    let one = |(i, run): (usize, &Run)| {
        let on = chosen.contains(&i);
        row(
            format!("{:.0} FPS, {}, {}", run.average, run.date.get(..5).unwrap_or(""), run.name),
            Switch(on, Action::Compare(i)),
        )
    };
    all.extend(runs.iter().enumerate().map(one));
    all
}

fn voltages() -> Vec<Row> {
    let volt = |name: &str, v: f32| row(name, Value(format!("{v:.3} В").replace('.', ",")));
    let (card, others) = volts();
    let mut all = vec![row("Видеокарта", Head)];
    all.push(card.map_or_else(|| row("Драйвер напряжение не сообщает.", Note), |v| volt("Ядро", v)));
    let Some(others) = others else {
        all.push(row("Процессор, память, блок питания", Head));
        // Каждая строка помещается в панель целиком: переносить их она не умеет.
        for text in [
            "Эти напряжения видит только драйвер ядра.",
            "Их покажет бесплатный LibreHardwareMonitor:",
            "запустите его и включите в меню Options →",
            "Remote Web Server → Run. Значения появятся",
            "здесь через несколько секунд.",
        ] {
            all.push(row(text, Note));
        }
        return all;
    };
    let mut owner = "";
    for v in &others {
        if v.owner != owner {
            all.push(row(&v.owner, Head));
            owner = &v.owner;
        }
        all.push(volt(&v.name, v.volts));
    }
    if others.is_empty() {
        all.push(row("LibreHardwareMonitor напряжений не видит.", Note));
    }
    all
}

/// Строки, за которыми настройка каждого выбранного источника.
fn tunings(c: &Config, mic: bool) -> Vec<Row> {
    let list = if mic { &c.mic } else { &c.sound };
    let one = |(i, key): (usize, &String)| {
        let t = c.tune(mic, key);
        let about = match (t.volume, t.input, t.gate) {
            (100, 0, 0) => "как есть".into(),
            (volume, ..) => percent(volume),
        };
        row(title(key, mic), Open(Page::Tune(mic, i), about))
    };
    let head = (!list.is_empty()).then(|| row("Настроить", Head));
    head.into_iter().chain(list.iter().enumerate().map(one)).collect()
}

fn title(key: &str, mic: bool) -> String {
    match key {
        "1" if mic => "Микрофон из Windows".into(),
        "1" => "Звук из Windows".into(),
        audio::GAME => "Игра".into(),
        name => name.into(),
    }
}

fn source(c: &Config, mic: bool, i: usize) -> Vec<Row> {
    let Some(key) = if mic { &c.mic } else { &c.sound }.get(i) else {
        return vec![row("Этот источник уже выключен.", Note)];
    };
    let now = c.tune(mic, key);
    let mut all = vec![row(title(key, mic), Head)];
    let heard = audio::heard(mic, key);
    match heard {
        Some((_, level)) => all.push(row("Уровень", Level(level))),
        None => all.push(row("Сейчас не пишется: не подключён или ждёт.", Note)),
    }
    let set =
        |edit: fn(&mut crate::config::Tune, u32)| move |c: &mut Config, v: u32| c.set_tune(mic, key, |t| edit(t, v));
    let volumes = [25, 50, 75, 100, 125, 150, 200, 300, 400];
    all.push(pick(c, "Громкость", &volumes, now.volume, percent, set(|t, v| t.volume = v)));
    if !mic {
        return all;
    }
    let count = heard.map_or(2, |(channels, _)| channels);
    let input = |v: u32| match v {
        0 => "как есть".into(),
        1 => "все в оба уха".into(),
        n => format!("вход {}", n - 1),
    };
    let inputs: Vec<u32> = (0..if count > 1 { count + 2 } else { 1 }).collect();
    all.push(pick(c, "Вход", &inputs, now.input, input, set(|t, v| t.input = v)));
    all.push(row("Голос слышен в одном ухе? Выберите тот вход,", Note));
    all.push(row("куда включён микрофон: он зазвучит в обоих.", Note));
    let gate = |v: u32| ["нет", "слабое", "среднее", "сильное"][v as usize].into();
    all.push(pick(c, "Глушить шум", &[0, 1, 2, 3], now.gate, gate, set(|t, v| t.gate = v)));
    all.push(row("Приглушает микрофон, пока вы молчите.", Note));
    all
}

fn sound(c: &Config) -> Vec<Row> {
    let channels = |v: u32| ["все", "без тыловых", "передние"][v as usize].into();
    let width = |v: u32| match v {
        0 => "моно".into(),
        100 => "как есть".into(),
        _ => percent(v),
    };
    let mut all = vec![
        switch(c, "Отдельные дорожки", c.split, |c| c.split = !c.split),
        row("Компьютер и каждый микрофон — ещё и порознь.", Note),
        row("Весь звук", Head),
    ];
    all.extend(devices(c, eRender));
    all.extend([
        row("Каналы звуковой карты", Head),
        row(audio::layout(), Note),
        pick(c, "Каналы", &[0, 1, 2], c.channels, channels, |c, v| c.channels = v),
        pick(c, "Ширина стерео", &[0, 50, 100, 150, 200], c.width, width, |c, v| c.width = v),
        row("Действует сразу, на уже накопленное — нет.", Note),
    ]);
    if !audio::knows_programs() {
        all.extend(tunings(c, false));
        return all;
    }
    all.push(row("Только выбранные программы", Head));
    let mut running: Vec<_> = audio::programs().into_iter().map(|(exe, _)| exe).collect();
    running.dedup();
    let lost = c.sound.iter().filter(|s| audio::is_program(s) && *s != audio::GAME && !running.contains(s));
    let lost: Vec<_> = lost.map(|s| (s.clone(), format!("{s} (не запущена)"))).collect();
    let mut programs = vec![(audio::GAME.to_string(), "Игра".to_string())];
    programs.extend(running.into_iter().map(|exe| (exe.clone(), exe)));
    programs.extend(lost);
    // Весь звук и звук программы вместе записали бы программу дважды, поэтому одно выключает другое.
    all.extend(programs.into_iter().map(|(key, text)| {
        switch(c, text, c.sound.contains(&key), |c| {
            c.sound.retain(|s| audio::is_program(s));
            flip(&mut c.sound, &key);
        })
    }));
    all.push(row("Пока игры нет, вместо неё пишется весь звук.", Note));
    all.extend(tunings(c, false));
    all
}

fn devices(c: &Config, flow: EDataFlow) -> Vec<Row> {
    let selected = if flow == eCapture { &c.mic } else { &c.sound };
    audio::choices(flow, selected)
        .into_iter()
        .map(|(key, text)| {
            switch(c, text, selected.contains(&key), |c| {
                if flow == eCapture {
                    return flip(&mut c.mic, &key);
                }
                c.sound.retain(|s| !audio::is_program(s));
                flip(&mut c.sound, &key);
            })
        })
        .collect()
}
