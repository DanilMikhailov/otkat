//! Значок у часов и его меню: здесь все настройки.

use crate::{
    Event,
    config::{CODECS, Config},
    desk,
    words::{LANGS, tr},
};
use ksni::{
    MenuItem,
    menu::{CheckmarkItem, RadioGroup, RadioItem, StandardItem, Submenu},
};
use std::sync::mpsc::Sender;

type Named = Vec<(String, String)>;

pub struct Tray {
    pub config: Config,
    /// Работает ли съёмка и идёт ли обычная запись.
    pub live: bool,
    pub recording: bool,
    /// Найден ли GPU Screen Recorder.
    pub ready: bool,
    pub screens: Named,
    pub sounds: Named,
    pub tell: Sender<Event>,
}

type Item = MenuItem<Tray>;

fn button(text: String, on: bool, event: Event) -> Item {
    let activate = Box::new(move |t: &mut Tray, _| drop(t.tell.send(event.clone())));
    StandardItem { label: text.replace('_', "__"), enabled: on, activate, ..Default::default() }.into()
}

impl Tray {
    fn set(&self, edit: impl FnOnce(&mut Config)) {
        let mut config = self.config.clone();
        edit(&mut config);
        let _ = self.tell.send(Event::Set(config.into()));
    }

    fn flag(&self, text: &str, on: bool, edit: fn(&mut Config)) -> Item {
        let activate = Box::new(move |t: &mut Self, _| t.set(edit));
        CheckmarkItem { label: tr(text), checked: on, activate, ..Default::default() }.into()
    }

    /// Подменю с выбором одного из нескольких. Своё значение из otkat.ini, которого в списке нет, тоже показываем.
    fn choice<T>(&self, text: &str, mut all: Vec<(T, String)>, now: T, set: fn(&mut Config, T)) -> Item
    where
        T: Clone + PartialEq + ToString + Send + 'static,
    {
        if !all.iter().any(|(v, _)| *v == now) {
            all.push((now.clone(), now.to_string()));
        }
        let selected = all.iter().position(|(v, _)| *v == now).unwrap_or(0);
        let options = all.iter().map(|(_, name)| RadioItem { label: name.replace('_', "__"), ..Default::default() });
        let options = options.collect();
        let values: Vec<T> = all.into_iter().map(|(v, _)| v).collect();
        let select = Box::new(move |t: &mut Self, i: usize, _| t.set(|c| set(c, values[i].clone())));
        let submenu = vec![RadioGroup { selected, select, options }.into()];
        Submenu { label: tr(text), submenu, ..Default::default() }.into()
    }
}

impl ksni::Tray for Tray {
    const MENU_ON_ACTIVATE: bool = true;

    fn id(&self) -> String {
        "otkat".into()
    }

    fn title(&self) -> String {
        tr("Откат")
    }

    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        vec![icon(if self.live || self.recording { [0xE5, 0x39, 0x35] } else { [0x9E; 3] }, self.recording)]
    }

    fn tool_tip(&self) -> ksni::ToolTip {
        let state = match (self.ready, self.recording, self.live) {
            (false, ..) => "нужен GPU Screen Recorder",
            (_, true, _) => "Идёт запись",
            (_, _, true) => "повтор наготове",
            _ => "съёмка выключена",
        };
        ksni::ToolTip { title: tr("Откат"), description: tr(state), ..Default::default() }
    }

    fn menu(&self) -> Vec<Item> {
        let c = &self.config;
        let keyed = |text: &str, key: &str| format!("{}  {key}", tr(text)).trim_end().to_string();
        let mut all = vec![];
        if !self.ready {
            all.push(button(tr("Установить GPU Screen Recorder"), true, Event::Install));
            all.push(MenuItem::Separator);
        }
        let record = if self.recording { "Остановить запись" } else { "Начать запись" };
        all.extend([
            button(keyed("Сохранить повтор", &c.hotkey), self.live && c.seconds > 0, Event::Save),
            button(keyed(record, &c.record), self.ready, Event::Record),
            button(tr("Открыть папку"), true, Event::Folder),
            MenuItem::Separator,
        ]);

        let length = |s: u32| match s {
            0 => tr("выключен"),
            s if s % 60 == 0 => tr(&format!("{} мин", s / 60)),
            s => tr(&format!("{s} с")),
        };
        let lengths = [0, 15, 30, 60, 120, 300, 600].map(|s| (s, length(s)));
        all.push(self.choice("Длина повтора", lengths.into(), c.seconds, |c, v| c.seconds = v));
        let rates = [30, 60, 90, 120, 144].map(|v| (v, v.to_string()));
        all.push(self.choice("Кадров в секунду", rates.into(), c.fps, |c, v| c.fps = v));
        let quality = [8, 12, 20, 35, 50, 80].map(|v| (v, tr(&format!("{v} Мбит/с"))));
        all.push(self.choice("Качество", quality.into(), c.mbps, |c, v| c.mbps = v));
        let codecs = CODECS.map(|v| (v.to_string(), v.to_uppercase()));
        all.push(self.choice("Видеокодек", codecs.into(), c.codec.clone(), |c, v| c.codec = v));
        let mut screens = vec![("auto".into(), tr("сам")), ("portal".into(), tr("выбрать в окне системы"))];
        screens.extend(self.screens.iter().map(|(name, size)| (name.clone(), format!("{name}, {size}"))));
        all.push(self.choice("Экран", screens, c.screen.clone(), |c, v| c.screen = v));

        let mut devices = vec![(String::new(), tr("нет")), ("default".into(), tr("как в системе"))];
        devices.extend(self.sounds.iter().cloned());
        // Звук колонок система отдаёт под именем вывода с хвостом .monitor, остальное — микрофоны.
        let split = |out: bool| {
            let fits = |(name, _): &&(String, String)| {
                name.is_empty() || name == "default" || name.ends_with(".monitor") == out
            };
            devices.iter().filter(fits).cloned().collect::<Vec<_>>()
        };
        all.push(self.choice("Звук", split(true), c.sound.clone(), |c, v| c.sound = v));
        all.push(self.choice("Микрофон", split(false), c.mic.clone(), |c, v| c.mic = v));
        all.push(self.flag("Отдельные дорожки", c.split, |c| c.split ^= true));
        all.push(MenuItem::Separator);
        all.push(self.flag("Уведомления", c.notify, |c| c.notify ^= true));
        all.push(self.flag("Звуки программы", c.chime > 0, |c| c.chime = if c.chime > 0 { 0 } else { 60 }));
        let startup = CheckmarkItem {
            label: tr("Запускать вместе с системой"),
            checked: desk::starts(),
            activate: Box::new(|t: &mut Self, _| drop(t.tell.send(Event::Startup(!desk::starts())))),
            ..Default::default()
        };
        all.push(startup.into());
        let langs =
            LANGS.iter().enumerate().map(|(i, l)| (i as u32, if i == 0 { tr("как в системе") } else { l.1.into() }));
        all.push(self.choice("Язык", langs.collect(), c.language, |c, v| c.language = v));
        all.push(button(tr("Файл настроек"), true, Event::Settings));
        all.push(button(tr("Отчёт о работе"), true, Event::Report));
        all.push(MenuItem::Separator);
        all.push(button(tr("Выход"), true, Event::Quit));
        all
    }
}

/// Кружок, а при записи — ещё и кольцо вокруг. Точки в порядке ARGB.
fn icon(color: [u8; 3], ring: bool) -> ksni::Icon {
    const SIZE: i32 = 48;
    let mut data = vec![];
    for i in 0..SIZE * SIZE {
        let at = |v: i32| v as f32 + 0.5 - SIZE as f32 / 2.0;
        let far = at(i % SIZE).hypot(at(i / SIZE));
        let disc = |r: f32| (r - far + 0.5).clamp(0.0, 1.0);
        let alpha = if ring { disc(11.0) + disc(21.0) - disc(16.0) } else { disc(17.0) };
        data.extend([(alpha.clamp(0.0, 1.0) * 255.0) as u8, color[0], color[1], color[2]]);
    }
    ksni::Icon { width: SIZE, height: SIZE, data }
}
