//! Напряжения процессора, памяти и блока питания, температура процессора. Их видит только драйвер ядра, а своего
//! у «Отката» нет, поэтому спрашиваем LibreHardwareMonitor, если он запущен: эта бесплатная программа отдаёт показания
//! по адресу http://localhost:8085/data.json, когда в её меню включено Options → Remote Web Server → Run.
// ponytail: порт только обычный, 8085, и без пароля. Понадобится другой — завести ключ в otkat.ini.

use std::{
    io::{Read, Write},
    net::{Ipv4Addr, TcpStream},
    time::Duration,
};

/// Одно показание, вольты или градусы: чьё оно и как называется.
#[derive(Clone, Debug, PartialEq)]
pub struct Volt {
    pub owner: String,
    pub name: String,
    pub volts: f32,
    /// Это температура, а не напряжение.
    pub warmth: bool,
    /// Адрес датчика: /lpc/nct6799d/0/voltage/0.
    id: String,
}

/// None — программа не запущена или её веб-сервер выключен.
pub fn read() -> Option<Vec<Volt>> {
    let mut server =
        TcpStream::connect_timeout(&(Ipv4Addr::LOCALHOST, 8085).into(), Duration::from_millis(200)).ok()?;
    server.set_read_timeout(Some(Duration::from_secs(1))).ok()?;
    server.write_all(b"GET /data.json HTTP/1.1\r\nHost: localhost:8085\r\nConnection: close\r\n\r\n").ok()?;
    let mut answer = vec![];
    server.take(8 << 20).read_to_end(&mut answer).ok()?; // порт мог занять кто угодно, поэтому не больше 8 МБ
    let answer = String::from_utf8_lossy(&answer);
    let (head, body) = answer.split_once("\r\n\r\n")?;
    head.lines().next()?.contains(" 200").then(|| parse(body))
}

/// Дерево разбираем по узлам: каждый начинается с `{"id":`, а его дети идут сразу за ним.
fn parse(json: &str) -> Vec<Volt> {
    let (mut found, mut owner) = (vec![], String::new());
    for node in json.split("{\"id\":").skip(1) {
        let name = field(node, "Text").unwrap_or_default();
        if field(node, "HardwareId").is_some() {
            owner = name;
        } else if let Some(kind @ ("Voltage" | "Temperature")) = field(node, "Type").as_deref()
            && let Some(value) = field(node, "Value")
            && let Some((volts, _)) = value.split_once(' ')
            && let Ok(volts) = volts.replace(',', ".").parse::<f32>()
            && volts.is_finite()
            && volts != 0.0
            && !value.ends_with('F')
        // градусы Фаренгейта: так выбрано в той программе
        {
            let id = field(node, "SensorId").unwrap_or_default();
            found.push(Volt { owner: owner.clone(), name, volts, warmth: kind == "Temperature", id });
        }
    }
    found
}

/// Строка из узла JSON.
fn field(node: &str, name: &str) -> Option<String> {
    let mut rest = node.split_once(&format!("\"{name}\":\""))?.1.chars();
    let mut text = String::new();
    loop {
        match rest.next()? {
            '"' => return Some(text),
            '\\' => match rest.next()? {
                'u' => {
                    let code: String = rest.by_ref().take(4).collect();
                    text.push(u32::from_str_radix(&code, 16).ok().and_then(char::from_u32).unwrap_or(' '));
                }
                other => text.push(other),
            },
            other => text.push(other),
        }
    }
}

/// Показатели мониторинга, которые нашлись среди напряжений.
pub fn metrics(all: &[Volt]) -> Vec<(&'static str, f32)> {
    // Чем раньше правило, тем оно надёжнее. VID — это не напряжение, а просьба процессора о нём.
    let first = |rules: &[fn(&str, &str) -> bool]| {
        let real = |rule: &fn(&str, &str) -> bool| {
            all.iter()
                .find(|v| !v.warmth && !v.name.contains("VID") && rule(&v.id, &v.name.to_lowercase()))
                .map(|v| v.volts)
        };
        rules.iter().find_map(real)
    };
    fn cpu(id: &str) -> bool {
        id.starts_with("/amdcpu") || id.starts_with("/intelcpu")
    }
    let warm = |names: &[&str]| {
        let mine = || all.iter().filter(|v| v.warmth && cpu(&v.id));
        names.iter().find_map(|name| mine().find(|v| v.name.to_lowercase().starts_with(name))).map(|v| v.volts)
    };
    let found = [
        // У Ryzen это Tctl/Tdie, у Intel — весь кристалл или самое горячее ядро.
        ("cpu_temp", warm(&["core (tctl", "cpu package", "core max", "core average", "ccd1", "core #1"])),
        (
            "cpu_volt",
            first(&[
                |id, name| cpu(id) && (name.starts_with("core") || name.starts_with("cpu core")),
                |_, name| name == "vcore" || name == "cpu core",
            ]),
        ),
        ("ram_volt", first(&[|_, name| name.contains("dram") || name.contains("dimm")])),
        ("v12", first(&[|_, name| name.starts_with("+12v")])),
    ];
    found.into_iter().filter_map(|(id, volts)| Some((id, volts?))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn voltages_from_the_tree() {
        let sensor = |id: u32, name: &str, kind: &str, value: &str, path: &str| {
            format!(
                r#"{{"id":{id},"Text":"{name}","Min":"0 V","Value":"{value}","Max":"9 V","SensorId":"{path}","Type":"{kind}","Children":[]}}"#
            )
        };
        let json = [
            r#"{"id":0,"Version":"0.9.5","Text":"Sensor","Value":"Value","Children":[{"id":1,"Text":"PC","Value":"","Children":["#.into(),
            r#"{"id":2,"Text":"Nuvoton NCT6799D","Value":"","HardwareId":"/lpc/nct6799d/0","Children":["#.into(),
            sensor(3, "Vcore", "Voltage", "1,256 V", "/lpc/nct6799d/0/voltage/0"),
            sensor(4, r"\u002B12V", "Voltage", "12.096 V", "/lpc/nct6799d/0/voltage/1"),
            sensor(5, "DIMM", "Voltage", "1.360 V", "/lpc/nct6799d/0/voltage/2"),
            sensor(6, "Voltage #9", "Voltage", "0.000 V", "/lpc/nct6799d/0/voltage/8"),
            sensor(7, "CPU", "Temperature", "61.0 °C", "/lpc/nct6799d/0/temperature/0"),
            r#"]},{"id":8,"Text":"AMD Ryzen 7","Value":"","HardwareId":"/amdcpu/0","Children":["#.into(),
            sensor(9, "Core #1 VID", "Voltage", "1.400 V", "/amdcpu/0/voltage/2"),
            sensor(10, "Core (SVI2 TFN)", "Voltage", "1.225 V", "/amdcpu/0/voltage/0"),
            sensor(11, "Core (Tctl/Tdie)", "Temperature", "58,4 °C", "/amdcpu/0/temperature/2"),
            "]}]}]}".into(),
        ]
        .concat();
        let all = parse(&json);
        let names: Vec<_> = all.iter().map(|v| (v.owner.as_str(), v.name.as_str(), v.volts)).collect();
        assert_eq!(names[1], ("Nuvoton NCT6799D", "+12V", 12.096));
        assert_eq!((names.len(), names[5]), (7, ("AMD Ryzen 7", "Core (SVI2 TFN)", 1.225)));
        assert_eq!(metrics(&all), [("cpu_temp", 58.4), ("cpu_volt", 1.225), ("ram_volt", 1.36), ("v12", 12.096)]);
        assert_eq!(metrics(&all[..3])[0], ("cpu_volt", 1.256)); // процессор молчит — берём датчик платы
        assert!(parse("<html>").is_empty() && parse(r#"{"id":1,"Text":"обрыв"#).is_empty());
    }
}
