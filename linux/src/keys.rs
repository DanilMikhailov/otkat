//! Общие сочетания клавиш. Под Wayland их раздаёт сама система через портал, под X11 берём их сами.
//! Если не вышло ни так, ни так, остаются команды `otkat save` и `otkat record`: их можно назначить в настройках системы.

use crate::{Event, desk, log};
use futures_util::StreamExt;
use std::{collections::HashMap, env, error::Error, sync::mpsc::Sender, thread};
use x11rb::{
    connection::Connection as _,
    protocol::{
        Event as X,
        xproto::{ConnectionExt, GrabMode, ModMask},
    },
};
use zbus::{Connection, MatchRule, MessageStream, ObjectPath, OwnedObjectPath, OwnedVariant, Variant, message::Type};

type Any<T> = Result<T, Box<dyn Error>>;
const PORTAL: &str = "org.freedesktop.portal.Desktop";
const PLACE: &str = "/org/freedesktop/portal/desktop";

/// Слушает сочетания, пока программа работает. `keys` — что сделать и чем это вызвать.
pub fn watch(keys: [(Event, String); 3], tell: Sender<Event>) {
    thread::spawn(move || {
        let wayland = env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty());
        let done = if wayland { desk::wait(portal(&keys, &tell)) } else { x11(&keys, &tell) };
        if let Err(e) = done {
            log(format!("Клавиши: {e}"));
            let _ = tell.send(Event::NoKeys(wayland));
        }
    });
}

/// Модификаторы X11 и номер клавиши из «Ctrl+Shift+F10».
fn parse(text: &str) -> Option<(u16, u32, String)> {
    let (mut mods, mut key) = (0u16, None);
    let (mut names, mut last) = (vec![], String::new());
    for part in text.split('+').map(str::trim) {
        let (bit, name) = match part.to_lowercase().as_str() {
            "shift" => (1, "SHIFT"),
            "ctrl" | "control" => (4, "CTRL"),
            "alt" => (8, "ALT"),
            "super" | "win" | "meta" => (64, "LOGO"),
            other => {
                if key.is_some() {
                    return None;
                }
                let number = |from: &str| other.strip_prefix(from)?.parse::<u32>().ok();
                let (code, name) = match other {
                    "insert" => (0xFF63, "Insert"),
                    "home" => (0xFF50, "Home"),
                    "end" => (0xFF57, "End"),
                    "pageup" => (0xFF55, "Page_Up"),
                    "pagedown" => (0xFF56, "Page_Down"),
                    "pause" => (0xFF13, "Pause"),
                    "scrolllock" => (0xFF14, "Scroll_Lock"),
                    "print" | "printscreen" => (0xFF61, "Print"),
                    _ if number("f").is_some_and(|n| (1..=24).contains(&n)) => (0xFFBD + number("f")?, ""),
                    _ if other.len() == 1 && other.as_bytes()[0].is_ascii_alphanumeric() => {
                        (other.as_bytes()[0] as u32, "")
                    }
                    _ => return None,
                };
                key = Some(code);
                last = match name {
                    "" if other.len() > 1 => other.to_uppercase(),
                    "" => other.into(),
                    name => name.into(),
                };
                continue;
            }
        };
        mods |= bit;
        names.push(name);
    }
    names.push(&last);
    let portal = names.join("+");
    key.map(|key| (mods, key, portal))
}

fn x11(keys: &[(Event, String)], tell: &Sender<Event>) -> Any<()> {
    let (x, screen) = x11rb::connect(None)?;
    let root = x.setup().roots[screen].root;
    let (from, to) = (x.setup().min_keycode, x.setup().max_keycode);
    let map = x.get_keyboard_mapping(from, to - from + 1)?.reply()?;
    let wide = map.keysyms_per_keycode as usize;
    let mut taken = vec![];
    for (event, text) in keys.iter().filter(|(_, text)| !text.is_empty()) {
        let (mods, key, _) = parse(text).ok_or_else(|| format!("непонятное сочетание «{text}»"))?;
        let code = map.keysyms.chunks(wide).position(|syms| syms.contains(&key)).ok_or("нет такой клавиши")?;
        let code = from + code as u8;
        // NumLock и CapsLock для X11 тоже модификаторы: берём сочетание с ними и без них.
        for lock in [0, 2, 16, 18] {
            let mods = ModMask::from(mods | lock);
            x.grab_key(false, root, mods, code, GrabMode::ASYNC, GrabMode::ASYNC)?
                .check()
                .map_err(|_| format!("«{text}» занято другой программой"))?;
        }
        taken.push((code, mods, event.clone()));
    }
    log("Клавиши: X11".into());
    loop {
        if let X::KeyPress(press) = x.wait_for_event()? {
            let mods = u16::from(press.state) & (1 | 4 | 8 | 64);
            for (_, _, event) in taken.iter().filter(|(code, m, _)| *code == press.detail && *m == mods) {
                tell.send(event.clone())?;
            }
        }
    }
}

async fn portal(keys: &[(Event, String)], tell: &Sender<Event>) -> Any<()> {
    let bus = Connection::session().await?;
    // По имени приложения система запоминает, что сочетания уже разрешили. Старые порталы этого не умеют.
    let nothing: HashMap<&str, Variant> = HashMap::new();
    let named = bus
        .call_method(
            Some(PORTAL),
            PLACE,
            Some("org.freedesktop.host.portal.Registry"),
            "Register",
            &(desk::APP, nothing),
        )
        .await;
    if let Err(e) = named {
        log(format!("Портал не запомнил имя программы: {e}"));
    }
    let rule = MatchRule::builder().msg_type(Type::Signal).sender(PORTAL).build()?;
    let mut signals = MessageStream::for_match_rule(rule, &bus, None).await?;
    let shortcuts = Some("org.freedesktop.portal.GlobalShortcuts");

    let options = HashMap::from([("handle_token", Variant::from("otkat1")), ("session_handle_token", "otkat".into())]);
    bus.call_method(Some(PORTAL), PLACE, shortcuts, "CreateSession", &(options,)).await?;
    let mut answer = response(&mut signals).await?;
    let session = String::try_from(answer.remove("session_handle").ok_or("портал не дал сеанс")?)?;
    let session = OwnedObjectPath::try_from(session)?;

    let mut wanted = vec![];
    for (event, text) in keys.iter().filter(|(_, text)| !text.is_empty()) {
        let (_, _, trigger) = parse(text).ok_or_else(|| format!("непонятное сочетание «{text}»"))?;
        let (id, about) = match event {
            Event::Save => ("save", "Сохранить повтор"),
            Event::Record => ("record", "Начать или остановить запись"),
            _ => ("panel", "Открыть панель"),
        };
        let about = Variant::from(crate::words::tr(about));
        wanted.push((id, HashMap::from([("description", about), ("preferred_trigger", trigger.into())])));
    }
    let options = HashMap::from([("handle_token", Variant::from("otkat2"))]);
    let session = ObjectPath::from(session);
    bus.call_method(Some(PORTAL), PLACE, shortcuts, "BindShortcuts", &(&session, wanted, "", options)).await?;
    response(&mut signals).await?;
    log("Клавиши: портал".into());

    while let Some(message) = signals.next().await {
        let message = message?;
        if message.header().member().is_some_and(|m| m.as_str() == "Activated") {
            let body = message.body();
            let (_, id, _, _): (OwnedObjectPath, String, u64, HashMap<String, OwnedVariant>) = body.deserialize()?;
            tell.send(match id.as_str() {
                "save" => Event::Save,
                "record" => Event::Record,
                _ => Event::Panel,
            })?;
        }
    }
    Err("портал закрылся".into())
}

/// Ответ портала на последнюю просьбу. Просим по одной, поэтому путать не с чем.
async fn response(signals: &mut MessageStream) -> Any<HashMap<String, OwnedVariant>> {
    while let Some(message) = signals.next().await {
        let message = message?;
        if message.header().member().is_some_and(|m| m.as_str() == "Response") {
            let (code, results): (u32, HashMap<String, OwnedVariant>) = message.body().deserialize()?;
            return if code == 0 {
                Ok(results)
            } else {
                Err("система не разрешила сочетания".into())
            };
        }
    }
    Err("портал не ответил".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn combinations() {
        assert_eq!(parse("Alt+F10"), Some((8, 0xFFC7, "ALT+F10".into())));
        assert_eq!(parse("ctrl + Shift + S"), Some((5, 's' as u32, "CTRL+SHIFT+s".into())));
        assert_eq!(parse("Super+PageUp"), Some((64, 0xFF55, "LOGO+Page_Up".into())));
        for bad in ["", "Alt+", "Alt+F25", "Ctrl+Ы", "A+B", "Alt+Foo"] {
            assert_eq!(parse(bad), None, "{bad}");
        }
    }
}
