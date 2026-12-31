//! Загрузка и отправка по https. Делает это curl или wget: какая-нибудь из них есть в каждой системе.

use crate::engine::on_path;
use std::{
    io::Write,
    path::Path,
    process::{Command, Stdio},
};

type Done = Result<Vec<u8>, String>;

fn run(mut c: Command, body: Option<&str>) -> Done {
    let input = if body.is_some() { Stdio::piped() } else { Stdio::null() };
    let mut child = c.stdin(input).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(|e| e.to_string())?;
    if let (Some(body), Some(mut to)) = (body, child.stdin.take()) {
        to.write_all(body.as_bytes()).map_err(|e| e.to_string())?;
    }
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    if out.status.success() {
        return Ok(out.stdout);
    }
    Err(String::from_utf8_lossy(&out.stderr).lines().last().unwrap_or("нет связи").trim().into())
}

/// Скачивает в память или, если назван файл, в него.
pub fn get(url: &str, to: Option<&Path>) -> Done {
    let curl = on_path("curl");
    let mut c = Command::new(if curl { "curl" } else { "wget" });
    match curl {
        true => c.args(["-fsSL", "--proto", "=https", "--connect-timeout", "15", "--max-time", "300", "-o"]),
        false => c.args(["-q", "--https-only", "--timeout=30", "--tries=2", "-O"]),
    };
    match to {
        Some(to) => c.arg(to),
        None => c.arg("-"),
    };
    c.arg(url);
    run(c, None)
}

pub fn post(url: &str, header: &str, body: &str) -> Done {
    let mut c;
    if on_path("curl") {
        c = Command::new("curl");
        c.args(["-fsS", "--max-time", "30", "-H", header, "-H", "Content-Type: application/x-sentry-envelope"]);
        c.args(["--data-binary", "@-", url]);
        return run(c, Some(body));
    }
    c = Command::new("wget");
    c.args(["-q", "--timeout=30", "--tries=1", "-O", "-", "--header", header]).arg(format!("--post-data={body}"));
    c.arg(url);
    run(c, None)
}
