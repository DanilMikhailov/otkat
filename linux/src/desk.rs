//! Рабочий стол: уведомления, папка с роликом, ярлык и автозапуск.

use crate::{config::base, log, words::tr};
use futures_util::StreamExt;
use std::{
    collections::HashMap,
    env, fs, io,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{Mutex, OnceLock},
    thread,
};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use zbus::{Connection, MatchRule, MessageStream, Variant, message::Type};

const NOTIFICATIONS: &str = "org.freedesktop.Notifications";
/// Имя, под которым программу знает система.
pub const APP: &str = "io.github.DanilMikhailov.otkat";

/// Ждёт работу с D-Bus в обычном потоке.
pub fn wait<T>(work: impl Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread().enable_all().build().expect("tokio").block_on(work)
}

struct Note {
    title: String,
    text: String,
    bad: bool,
}

/// Последний сохранённый ролик: его показывает щелчок по уведомлению.
pub static LAST: Mutex<Option<PathBuf>> = Mutex::new(None);

/// Системное уведомление: запасной путь, когда карточку показать негде. Слова уже переведены.
pub fn note(title: String, text: String, bad: bool) {
    static NOTES: OnceLock<UnboundedSender<Note>> = OnceLock::new();
    let notes = NOTES.get_or_init(|| {
        let (tell, notes) = unbounded_channel();
        thread::spawn(|| wait(post(notes)).unwrap_or_else(|e| log(format!("Уведомления: {e}"))));
        tell
    });
    let _ = notes.send(Note { title, text, bad });
}

async fn post(mut notes: UnboundedReceiver<Note>) -> zbus::Result<()> {
    let bus = Connection::session().await?;
    let clicked =
        MatchRule::builder().msg_type(Type::Signal).interface(NOTIFICATIONS).member("ActionInvoked").build()?;
    let mut clicks = MessageStream::for_match_rule(clicked, &bus, None).await?;
    let mut shown = 0;
    loop {
        tokio::select! {
            Some(note) = notes.recv() => match show(&bus, &note, shown).await {
                Ok(id) => shown = id,
                Err(e) => log(format!("Уведомления: {e}")),
            },
            Some(click) = clicks.next() => {
                let click = click?;
                let ours = click.body().deserialize::<(u32, String)>().is_ok_and(|(id, _)| id == shown);
                if let Some(path) = LAST.lock().unwrap().clone().filter(|_| ours) {
                    thread::spawn(move || reveal(&path)); // там свой цикл ожидания
                }
            }
            else => return Ok(()),
        }
    }
}

async fn show(bus: &Connection, note: &Note, old: u32) -> zbus::Result<u32> {
    let hints = HashMap::from([
        ("desktop-entry", Variant::from(APP)),
        ("urgency", Variant::from(if note.bad { 2u8 } else { 1 })),
        ("suppress-sound", Variant::from(true)), // звуки у программы свои
    ]);
    let icon = if note.bad { "dialog-warning" } else { APP };
    let open = tr("Показать в папке");
    let actions = vec!["default", open.as_str()];
    let body = ("Откат", old, icon, &note.title, &note.text, actions, hints, 6000i32);
    let place = "/org/freedesktop/Notifications";
    let answer = bus.call_method(Some(NOTIFICATIONS), place, Some(NOTIFICATIONS), "Notify", &body).await?;
    answer.body().deserialize()
}

/// Показывает ролик в папке, а если программа для папок так не умеет — саму папку.
pub fn reveal(path: &Path) {
    let uri = format!("file://{}", escape(&path.to_string_lossy()));
    let shown = wait(async {
        let bus = Connection::session().await?;
        let service = "org.freedesktop.FileManager1";
        let body = (vec![uri], "");
        bus.call_method(Some(service), "/org/freedesktop/FileManager1", Some(service), "ShowItems", &body).await
    });
    if shown.is_err() {
        open(path.parent().unwrap_or(path));
    }
}

fn escape(path: &str) -> String {
    let plain = |b: u8| b.is_ascii_alphanumeric() || b"/-_.~".contains(&b);
    path.bytes().map(|b| if plain(b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

pub fn open(path: &Path) {
    let child = Command::new("xdg-open").arg(path).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
    match child {
        Ok(mut child) => drop(thread::spawn(move || child.wait())),
        Err(e) => log(format!("xdg-open: {e}")),
    }
}

/// Где лежит эта программа. Запоминаем при запуске: после обновления система назвала бы её удалённой.
pub fn me() -> &'static Path {
    static ME: OnceLock<PathBuf> = OnceLock::new();
    ME.get_or_init(|| env::current_exe().unwrap_or_else(|_| "otkat".into()))
}

/// Не просили ли в системе обойтись без движения.
pub fn moving() -> bool {
    let ask = |program: &str, args: &[&str]| {
        let out = Command::new(program).args(args).stderr(Stdio::null()).output().ok()?;
        String::from_utf8(out.stdout).ok().map(|t| t.trim().to_string()).filter(|t| !t.is_empty())
    };
    static MOVING: OnceLock<bool> = OnceLock::new();
    *MOVING.get_or_init(|| {
        if env::var("XDG_CURRENT_DESKTOP").is_ok_and(|d| d.contains("KDE")) {
            let speed = ["--group", "KDE", "--key", "AnimationDurationFactor", "--default", "1"];
            let speed = ask("kreadconfig6", &speed).or_else(|| ask("kreadconfig5", &speed));
            return speed.and_then(|v| v.parse::<f32>().ok()) != Some(0.0);
        }
        ask("gsettings", &["get", "org.gnome.desktop.interface", "enable-animations"]).as_deref() != Some("false")
    })
}

fn shortcut() -> PathBuf {
    base("XDG_DATA_HOME", ".local/share").join(format!("applications/{APP}.desktop"))
}
fn icon() -> PathBuf {
    base("XDG_DATA_HOME", ".local/share").join(format!("icons/hicolor/scalable/apps/{APP}.svg"))
}
fn startup() -> PathBuf {
    base("XDG_CONFIG_HOME", ".config").join(format!("autostart/{APP}.desktop"))
}

fn entry(program: &Path) -> String {
    // В Exec путь берут в кавычки, а эти знаки внутри них экранируют. Простой путь пишем без кавычек: старые KDE сверяют
    // его с программой буквально, когда решают, дать ли ей снимок экрана для стекла.
    let path = program.to_string_lossy();
    let simple = path.chars().all(|c| c.is_alphanumeric() || "/-_.".contains(c));
    let path: String = path
        .chars()
        .flat_map(|c| match c {
            '\\' => vec!['\\'; 4],
            '"' | '`' | '$' => vec!['\\', '\\', c],
            '%' => vec!['%', '%'],
            _ => vec![c],
        })
        .collect();
    let path = if simple { path } else { format!("\"{path}\"") };
    let action = |id: &str, text: &str| format!("\n[Desktop Action {id}]\nName={}\nExec={path} {id}\n", tr(text));
    format!(
        "[Desktop Entry]\nType=Application\nName={}\nComment={}\nExec={path}\nIcon={APP}\nTerminal=false\n\
         Categories=AudioVideo;Recorder;\nX-KDE-DBUS-Restricted-Interfaces=org.kde.KWin.ScreenShot2\n\
         Actions=save;record;panel;settings;quit;\n{}{}{}{}{}",
        tr("Откат"),
        tr("Мгновенные повторы и запись экрана"),
        action("save", "Сохранить повтор"),
        action("record", "Начать или остановить запись"),
        action("panel", "Открыть панель"),
        action("settings", "Файл настроек"),
        action("quit", "Выход"),
    )
}

/// Ярлык в меню программ. Без него система не запомнит разрешения на клавиши, а там, где нет значков у часов,
/// его правая кнопка заменяет меню.
// ponytail: программа остаётся там, откуда её запустили; пакет для магазина приложений — когда о нём попросят.
pub fn register() -> io::Result<()> {
    for (path, text) in [(shortcut(), entry(me())), (icon(), include_str!("otkat.svg").into())] {
        if fs::read_to_string(&path).is_ok_and(|old| old == text) {
            continue;
        }
        fs::create_dir_all(path.parent().unwrap())?;
        fs::write(path, text)?;
    }
    if starts() {
        autostart(true)?; // программу могли перенести
    }
    Ok(())
}

pub fn starts() -> bool {
    startup().exists()
}

pub fn autostart(on: bool) -> io::Result<()> {
    if !on {
        return fs::remove_file(startup());
    }
    fs::create_dir_all(startup().parent().unwrap())?;
    fs::write(startup(), entry(me()))
}

/// Убирает всё, что программа о себе записала. Ролики остаются.
pub fn remove() {
    let config = crate::config::path();
    let state = crate::journal();
    let all = [shortcut(), icon(), startup(), config, state];
    all.iter().filter(|p| fs::remove_file(p).is_ok()).for_each(|p| println!("{}", p.display()));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strange_paths_are_escaped() {
        assert_eq!(escape("/v/Мой 1%.mp4"), "/v/%D0%9C%D0%BE%D0%B9%201%25.mp4");
        assert!(entry(Path::new("/a $b/100%/otkat")).contains("Exec=\"/a \\\\$b/100%%/otkat\"\n"));
        assert!(entry(Path::new("/home/a/otkat")).contains("Exec=/home/a/otkat\n"));
    }
}
