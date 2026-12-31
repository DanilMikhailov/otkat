//! Языки. Программа внутри говорит по-русски, а перевод делается там, где текст выходит на экран.
//! В words.txt строка — одна фраза: по-русски, потом на языках из LANGS в том же порядке. `{}` — любая вставка.
//! Новый язык — это ещё одна колонка в words.txt и строка в LANGS.
// ponytail: журнал и пояснения в otkat.ini остаются русскими: журнал читает разработчик, а настройки есть в панели.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering::Relaxed},
    },
};

/// Имя в otkat.ini, название и основной номер языка в Windows. Первый — «как в Windows», второй — русский.
pub const LANGS: [(&str, &str, u16); 7] = [
    ("auto", "как в Windows", 0),
    ("ru", "Русский", 0x19),
    ("en", "English", 0x09),
    ("de", "Deutsch", 0x07),
    ("es", "Español", 0x0A),
    ("fr", "Français", 0x0C),
    ("zh", "中文", 0x04),
];
const RUSSIAN: usize = 1;
const ENGLISH: usize = 2;
const CHINESE: usize = 6;

static NOW: AtomicUsize = AtomicUsize::new(RUSSIAN);
/// Уже переведённое: панель и мониторинг рисуют одни и те же надписи много раз в секунду.
static KNOWN: Mutex<Option<(usize, HashMap<String, String>)>> = Mutex::new(None);

/// Фразы со вставками, разрезанные по ним: русская и перевод. Сначала самые длинные: они точнее.
type Shapes = Vec<(Vec<&'static str>, Vec<&'static str>)>;

struct Table {
    lang: usize,
    exact: HashMap<&'static str, &'static str>,
    shapes: Shapes,
}

fn lines() -> impl Iterator<Item = Vec<&'static str>> {
    // Файла два только ради размера: в GitHub их отправляют кусками до 64 КБ.
    let all = [
        include_str!("words.txt"),
        include_str!("words_heat.txt"),
        #[cfg(not(windows))]
        include_str!("../linux/src/words.txt"),
    ];
    all.into_iter().flat_map(str::lines).map(|line| line.split('|').collect())
}

/// Включает язык из настроек.
pub fn choose(lang: u32) {
    let lang = match lang as usize {
        0 => system().unwrap_or(ENGLISH),
        own => own,
    };
    NOW.store(lang, Relaxed);
}

#[cfg(windows)]
fn system() -> Option<usize> {
    let windows = unsafe { windows::Win32::Globalization::GetUserDefaultUILanguage() } & 0x3FF;
    LANGS.iter().skip(1).position(|l| l.2 == windows).map(|i| i + 1)
}

#[cfg(not(windows))]
fn system() -> Option<usize> {
    let lang =
        ["LC_ALL", "LC_MESSAGES", "LANG"].iter().filter_map(|v| std::env::var(v).ok()).find(|v| !v.is_empty())?;
    LANGS.iter().position(|l| lang.starts_with(l.0))
}

/// Язык букв для шрифта: от него зависит начертание иероглифов.
pub fn locale() -> &'static str {
    ["ru-RU", "ru-RU", "en-US", "de-DE", "es-ES", "fr-FR", "zh-CN"][NOW.load(Relaxed)]
}

/// Перевод на язык программы. Чего нет в словаре, остаётся как есть.
pub fn tr(text: &str) -> String {
    let lang = NOW.load(Relaxed);
    if lang == RUSSIAN {
        return text.into();
    }
    let mut known = KNOWN.lock().unwrap();
    // Время и показания всё время новые, поэтому запас не бесконечный.
    if known.as_ref().is_none_or(|(old, all)| *old != lang || all.len() > 2000) {
        *known = Some((lang, HashMap::new()));
    }
    let all = &mut known.as_mut().unwrap().1;
    if let Some(done) = all.get(text) {
        return done.clone();
    }
    static TABLE: Mutex<Option<Table>> = Mutex::new(None);
    let mut table = TABLE.lock().unwrap();
    if table.as_ref().is_none_or(|t| t.lang != lang) {
        *table = Some(Table::new(lang));
    }
    let done = table.as_ref().unwrap().translate(text);
    all.insert(text.into(), done.clone());
    done
}

/// Файл или папка, которые программа называет сама. Если такие уже есть на другом языке, берёт их:
/// смена языка не должна прятать ролики и замеры.
pub fn place(folder: &Path, name: &str) -> PathBuf {
    let used = everywhere(name).into_iter().map(|name| folder.join(name)).find(|path| path.exists());
    used.unwrap_or_else(|| folder.join(tr(name)))
}

/// Слово на всех языках.
pub fn everywhere(word: &str) -> Vec<&'static str> {
    lines().find(|line| line[0] == word).unwrap_or_default()
}

impl Table {
    fn new(lang: usize) -> Self {
        let (mut exact, mut shapes) = (HashMap::new(), Shapes::new());
        for line in lines() {
            let (from, to) = (line[0], line[lang - 1]);
            if from.contains("{}") {
                shapes.push((from.split("{}").collect(), to.split("{}").collect()));
            } else {
                exact.insert(from, to);
            }
        }
        shapes.sort_by_key(|(from, _)| std::cmp::Reverse(from.iter().map(|part| part.len()).sum::<usize>()));
        Self { lang, exact, shapes }
    }

    fn translate(&self, text: &str) -> String {
        if !text.chars().any(|c| matches!(c, 'А'..='я' | 'Ё' | 'ё')) {
            return self.number(text);
        }
        if let Some(done) = self.exact.get(text) {
            return done.to_string();
        }
        for by in ['\n', '\t'] {
            if text.contains(by) {
                return text.split(by).map(|part| self.translate(part)).collect::<Vec<_>>().join(&by.to_string());
            }
        }
        for (from, to) in &self.shapes {
            if let Some(found) = fit(from, text) {
                let mut done = to[0].to_string();
                for (part, next) in found.iter().zip(&to[1..]) {
                    done += &self.translate(part);
                    done += next;
                }
                return done;
            }
        }
        // «Шаг: причина» и перечисления через запятую переводим по частям.
        for by in [": ", ", "] {
            if let Some((left, right)) = text.split_once(by) {
                return self.translate(left) + by + &self.translate(right);
            }
        }
        text.into()
    }

    /// «1,8» по-английски и по-китайски — «1.8», а «96 %» — «96%».
    fn number(&self, text: &str) -> String {
        let plain = text.chars().all(|c| c.is_ascii_digit() || " ,.:%°+-−→()×".contains(c));
        if !plain || !matches!(self.lang, ENGLISH | CHINESE) {
            return text.into();
        }
        let near = |at: usize| text.as_bytes().get(at).is_some_and(|c| c.is_ascii_digit());
        let point = |(i, c): (usize, char)| if c == ',' && i > 0 && near(i - 1) && near(i + 1) { '.' } else { c };
        text.char_indices().map(point).collect::<String>().replace(" %", "%")
    }
}

/// Что стоит в тексте на местах вставок. None — это другая фраза.
fn fit<'a>(shape: &[&str], text: &'a str) -> Option<Vec<&'a str>> {
    let (first, rest) = shape.split_first()?;
    let (last, middle) = rest.split_last()?;
    let mut text = text.strip_prefix(first)?.strip_suffix(last)?;
    let mut found = vec![];
    for part in middle {
        let (before, after) = text.split_once(part)?;
        found.push(before);
        text = after;
    }
    found.push(text);
    // Перед единицей измерения бывает только число: «5 с» — секунды, а «Вход с» — нет.
    let unit = first.is_empty() && middle.is_empty() && last.chars().count() <= 16 && last.starts_with(' ');
    let digits = |s: &str| s.chars().all(|c| c.is_ascii_digit() || ",.−".contains(c));
    let named = [" (не", " не ", " — "].iter().any(|word| last.starts_with(word));
    (found.iter().all(|s| !s.is_empty()) && (!unit || named || digits(found[0]))).then_some(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_phrase_has_every_language() {
        let mut seen = std::collections::HashSet::new();
        for line in lines() {
            assert_eq!(line.len(), LANGS.len() - 1, "{line:?}");
            assert!(seen.insert(line[0]), "дважды: {}", line[0]);
            let count = |s: &str| s.matches("{}").count();
            assert!(line.iter().all(|s| !s.is_empty() && count(s) == count(line[0])), "{line:?}");
        }
    }

    #[test]
    fn phrases_are_put_together() {
        let en = Table::new(ENGLISH);
        for (from, to) in [
            ("Сохранить последние 2 мин\tAlt+F10", "Save the last 2 min\tAlt+F10"),
            ("2 мин, до 1,5 ГБ", "2 min, up to 1.5 GB"),
            ("26 МБ, 2 мин назад", "26 MB, 2 min ago"),
            (
                "Откат: идёт запись\nВедьмак\n1920×1080, 60 к/с\nAMF, программный",
                "Otkat: recording\nВедьмак\n1920×1080, 60 fps\nAMF, software",
            ),
            ("Видеокарта: Экран отключён", "Graphics card: The screen is disconnected"),
            ("Напряжение: нет датчика", "Voltage: no sensor"),
            ("game.exe (не запущена)", "game.exe (not running)"),
            ("0,1% 17", "0.1% 17"),
            ("96 %", "96%"),
            ("Процессор нагрелся до 96°", "Processor is at 96°"),
            ("Alt+F9 — остановить", "Alt+F9 to stop"),
            ("−5,3 Вт", "−5.3 W"),
            ("0:05,3", "0:05.3"),
            ("Вырезать 0:05,3", "Cut 0:05.3"),
            ("Динамики (USB, Audio)", "Динамики (USB, Audio)"),
            ("отчёт 1,2.mp4", "отчёт 1,2.mp4"),
        ] {
            assert_eq!(en.translate(from), to);
        }
        assert_eq!(Table::new(3).translate("1,8 ГБ"), "1,8 GB"); // по-немецки запятая остаётся
    }

    /// Каждая русская строка программы, кроме журнала, есть в словаре.
    #[cfg(windows)]
    #[test]
    fn nothing_is_left_in_russian() {
        let en = Table::new(ENGLISH);
        let settings = crate::config::Config::default();
        let mut parts: Vec<_> = (0..crate::settings::SECTIONS.len())
            .map(|i| (Page::More, crate::settings::section(i, &settings)))
            .collect();
        parts.extend(
            [Page::More, Page::Look, Page::Metrics, Page::Quit, Page::Setup, Page::Temps, Page::Heats]
                .map(|page| (page, crate::settings::rows(page, &settings))),
        );
        for (page, rows) in parts {
            for row in rows {
                let mut all = vec![page.title().to_string(), row.text];
                if let Kind::Pick(values, _) = row.kind {
                    all.extend(values.into_iter().map(|v| v.0));
                }
                for text in all {
                    let done = en.translate(&text);
                    let own = LANGS.iter().any(|l| l.1 == done) || text.contains('\\');
                    assert!(own || !done.chars().any(|c| matches!(c, 'А'..='я')), "{text} → {done}");
                }
            }
        }
    }
    #[cfg(windows)]
    use crate::settings::{Kind, Page};
}
