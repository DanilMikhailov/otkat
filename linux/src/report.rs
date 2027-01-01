//! Отчёты об ошибках. Уходят в Sentry и только если пользователь согласился.

use crate::{LOOK, log, net};
use std::{
    fmt::Write,
    sync::Mutex,
    thread::{self, JoinHandle},
    time::SystemTime,
};

/// Адрес приёмника отчётов вида https://ключ@узел/номер. Он не секретный: по нему можно только присылать.
/// Пока адреса нет, отчёты никуда не уходят и программа о них не спрашивает.
const TO: &str = "https://9d5a4f8580a0b682d135673f1e4890ec@o4512697081331712.ingest.de.sentry.io/4512701339205712";

/// О чём разработчику сообщать незачем: программа исправна, ей просто чего-то не дали. Заголовки и тексты сообщений.
const USUAL: [&str; 9] = [
    "Осталось одно",
    "Установить не получилось",
    "Обновление не скачалось",
    "Клавиши не достались",
    "Нужна программа ffmpeg.",
    "Пока нет ни одного ролика.",
    "Повторы выключены: выберите длину повтора в меню значка.",
    "Съёмку не разрешили. Чтобы выбрать экран снова, сохраните повтор.",
    "Экран не снимался. Пробую включить съёмку снова.",
];

pub fn ready() -> bool {
    place(TO).is_some()
}

/// Ключ и адрес для отправки.
fn place(to: &str) -> Option<(&str, String)> {
    let (key, rest) = to.strip_prefix("https://")?.split_once('@')?;
    let (host, project) = rest.split_once('/')?;
    let plain = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || "-.".contains(c));
    (plain(key) && plain(host) && project.parse::<u64>().is_ok())
        .then(|| (key, format!("https://{host}/api/{project}/envelope/")))
}

/// Отправляет отчёт. Об одном и том же за запуск — один раз, всего не больше десяти.
pub fn problem(title: &str, text: &str) -> Option<JoinHandle<()>> {
    static SENT: Mutex<Vec<String>> = Mutex::new(vec![]);
    let (key, url) = place(TO).filter(|_| !USUAL.contains(&title) && !USUAL.contains(&text))?;
    // Не ждём: сбой мог случиться как раз там, где это занято.
    if !LOOK.try_lock().is_ok_and(|look| look.config.reports == 1) {
        return None;
    }
    {
        let mut sent = SENT.lock().unwrap();
        if sent.len() >= 10 || sent.iter().any(|t| t == title) {
            return None;
        }
        sent.push(title.into());
    }
    let (title, text) = (title.to_string(), crate::nameless(text));
    Some(thread::spawn(move || {
        let body = envelope(&title, &text, &crate::summary());
        let header = format!("X-Sentry-Auth: Sentry sentry_version=7, sentry_key={key}, sentry_client=otkat/1");
        match net::post(&url, &header, &body) {
            Ok(_) => log("Отчёт об ошибке отправлен".into()),
            Err(e) => log(format!("Отчёт не ушёл: {e}")),
        }
    }))
}

fn envelope(title: &str, text: &str, about: &str) -> String {
    // Длинное поле Sentry обрежет с конца, а в журнале важен как раз конец.
    let (about, journal) = about.split_once("--- журнал").unwrap_or((about, ""));
    let skip = journal.chars().count().saturating_sub(12_000);
    let journal: String = journal.chars().skip(skip).collect();
    let since = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default();
    let id = format!("{:032x}", since.as_nanos() ^ (std::process::id() as u128) << 96);
    let head = format!("{{\"event_id\":\"{id}\"}}\n{{\"type\":\"event\"}}\n");
    let field = |name: &str, value: &str| format!("\"{name}\":{}", quoted(value));
    let all = [
        field("event_id", &id),
        format!("\"timestamp\":{}", since.as_secs()),
        field("platform", "native"),
        field("level", "error"),
        field("release", concat!("otkat-linux@", env!("CARGO_PKG_VERSION"))),
        field("message", &format!("{title}: {text}")),
        format!("\"fingerprint\":[{}]", quoted(title)),
        format!("\"extra\":{{{},{}}}", field("report", about), field("log", &journal)),
    ];
    format!("{head}{{{}}}\n", all.join(","))
}

/// Строка по правилам JSON.
fn quoted(text: &str) -> String {
    let mut all = String::from("\"");
    for c in text.chars() {
        match c {
            '"' | '\\' => all.extend(['\\', c]),
            '\n' => all.push_str("\\n"),
            c if (c as u32) < 32 => drop(write!(all, "\\u{:04x}", c as u32)),
            c => all.push(c),
        }
    }
    all + "\""
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_is_well_formed() {
        assert_eq!(
            place("https://abc1@o1.ingest.sentry.io/42"),
            Some(("abc1", "https://o1.ingest.sentry.io/api/42/envelope/".into()))
        );
        for bad in ["", "http://a@b/1", "https://a@b/x", "https://b/1"] {
            assert_eq!(place(bad), None);
        }
        let all = envelope("Экран \"DP-1\"", "a\\b", "строка 1\nстрока\t2\n--- журнал\nконец");
        let lines: Vec<_> = all.lines().collect();
        assert_eq!(lines.len(), 3); // переводы строк внутри обязаны быть спрятаны
        assert!(
            lines[2].contains(r#""message":"Экран \"DP-1\": a\\b""#) && lines[2].contains(r"строка 1\nстрока\u00092\n")
        );
    }
}
