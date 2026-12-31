//! Обновление с GitHub. В выпуске «linux» всегда лежит свежая программа и рядом version.txt: номер и SHA-256.
// ponytail: подписи нет, верим сертификату GitHub, как и в версии для Windows. Сумма ловит лишь недокачанное.

use crate::{Event, desk::me, log, net};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::Path,
    process::Command,
    sync::{
        atomic::{AtomicBool, Ordering::Relaxed},
        mpsc::Sender,
    },
    thread,
    time::Duration,
};

const FROM: &str = "https://github.com/DanilMikhailov/otkat/releases/download/linux";
pub const EVERY: Duration = Duration::from_secs(6 * 60 * 60);

type Version = [u32; 3];

fn version(text: &str) -> Option<Version> {
    let all: Option<Vec<u32>> = text.trim().split('.').map(|p| p.parse().ok()).collect();
    all?.try_into().ok()
}

/// Номер и сумма из version.txt.
fn listed(text: &str) -> Option<(Version, String)> {
    let mut words = text.split_whitespace();
    let version = version(words.next()?)?;
    let sum = words.next().filter(|s| s.len() == 64 && s.chars().all(|c| c.is_ascii_hexdigit()))?;
    Some((version, sum.to_lowercase()))
}

/// `asked` — попросил пользователь: тогда говорим и о том, что ничего нового нет.
pub fn check(tell: Sender<Event>, asked: bool) {
    static BUSY: AtomicBool = AtomicBool::new(false);
    if BUSY.swap(true, Relaxed) {
        return;
    }
    thread::spawn(move || {
        let done = look();
        BUSY.store(false, Relaxed);
        let event = match done {
            Ok(Some(version)) => Event::Updated(version),
            Ok(None) if asked => Event::Told("Обновление", "Новее пока ничего нет."),
            Err(why) if asked => Event::Failed("Обновление не скачалось", why),
            Err(why) => return log(format!("Обновление: {why}")),
            _ => return,
        };
        let _ = tell.send(event);
    });
}

fn look() -> Result<Option<String>, String> {
    let text = net::get(&format!("{FROM}/version.txt"), None)?;
    let (new, sum) = listed(&String::from_utf8_lossy(&text)).ok_or("непонятный version.txt")?;
    if Some(new) <= version(env!("CARGO_PKG_VERSION")) {
        return Ok(None);
    }
    let name = new.map(|v| v.to_string()).join(".");
    let to = me().with_extension("new");
    let done = net::get(&format!("{FROM}/otkat"), Some(&to)).and_then(|_| settle(&to, &sum, &name));
    if done.is_err() {
        let _ = fs::remove_file(&to);
    }
    done.map(|()| Some(name))
}

/// Проверяет скачанное и ставит на место прежней программы. Работающая этого не замечает до перезапуска.
fn settle(new: &Path, sum: &str, name: &str) -> Result<(), String> {
    let say = |e: std::io::Error| e.to_string();
    let out = Command::new("sha256sum").arg(new).output().map_err(say)?;
    if !String::from_utf8_lossy(&out.stdout).trim_start_matches('\\').starts_with(sum) {
        return Err("файл скачался не полностью".into());
    }
    fs::set_permissions(new, fs::Permissions::from_mode(0o755)).map_err(say)?;
    // Новая программа должна здесь хотя бы запуститься.
    let out = Command::new(new).arg("--version").output().map_err(say)?;
    if String::from_utf8_lossy(&out.stdout).trim() != format!("otkat {name}") {
        return Err("новая версия здесь не запускается".into());
    }
    fs::rename(new, me()).map_err(say)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_version_file() {
        let sum = "ab".repeat(32);
        assert_eq!(listed(&format!("0.10.2 {sum}\n")), Some(([0, 10, 2], sum.clone())));
        assert!(version("0.10.0") > version("0.9.9"));
        for bad in ["", "0.2 x", "0.2.0", "<html> 404", &format!("0.2.0 {}", &sum[1..])] {
            assert_eq!(listed(bad), None, "{bad}");
        }
    }
}
