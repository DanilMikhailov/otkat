//! Значок и сведения о файле: их видно в Проводнике, в Диспетчере задач и в меню «Пуск».
//! Значок рисуется здесь же, чтобы в хранилище не держать двоичных файлов.

use std::{env, fs, path::Path, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let out = env::var("OUT_DIR").unwrap();
    let res = Path::new(&out).join("otkat.res");
    fs::write(&res, resources()).unwrap();
    if env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        println!("cargo:rustc-link-arg-bins={}", res.display());
    } else {
        // Компоновщик GNU понимает только объектный файл.
        let object = Path::new(&out).join("otkat.res.o");
        let done = Command::new("x86_64-w64-mingw32-windres")
            .args(["-J", "res", "-O", "coff", "-i"])
            .arg(&res)
            .arg("-o")
            .arg(&object)
            .status();
        if done.is_ok_and(|s| s.success()) {
            println!("cargo:rustc-link-arg-bins={}", object.display());
        } else {
            println!("cargo:warning=windres не нашёлся, у файла не будет значка");
        }
    }
}

const SIZES: [usize; 7] = [16, 20, 24, 32, 48, 64, 128];

fn resources() -> Vec<u8> {
    let mut all = entry(0, 0, 0, &[]); // так начинается каждый файл .res
    let mut group = [0u16, 1, SIZES.len() as u16].map(u16::to_le_bytes).concat();
    for (i, size) in SIZES.iter().enumerate() {
        let picture = icon(*size);
        group.extend([*size as u8, *size as u8, 0, 0]);
        group.extend([1u16, 32].map(u16::to_le_bytes).concat());
        group.extend((picture.len() as u32).to_le_bytes());
        group.extend((i as u16 + 1).to_le_bytes());
        all.extend(entry(3, i as u16 + 1, 0x1010, &picture));
    }
    all.extend(entry(14, 1, 0x1030, &group));
    all.extend(entry(16, 1, 0x30, &version()));
    all
}

/// Запись файла .res: тип и имя — числа, данные выровнены по четыре байта.
fn entry(kind: u16, name: u16, flags: u16, data: &[u8]) -> Vec<u8> {
    let mut all = [data.len() as u32, 32].map(u32::to_le_bytes).concat();
    all.extend([0xFFFF, kind, 0xFFFF, name].map(u16::to_le_bytes).concat());
    all.extend(0u32.to_le_bytes());
    all.extend([flags, if kind == 0 { 0 } else { 0x409 }].map(u16::to_le_bytes).concat());
    all.extend([0u8; 8]);
    all.extend(data);
    all.resize(all.len().next_multiple_of(4), 0);
    all
}

/// Узел VERSIONINFO: длина, размер значения, вид, имя, значение и вложенные узлы.
fn node(name: &str, text: bool, value: &[u8], inner: &[Vec<u8>]) -> Vec<u8> {
    let size = if text { value.len() / 2 } else { value.len() };
    let mut all = [0, size as u16, text as u16].map(u16::to_le_bytes).concat();
    all.extend(wide(name));
    all.resize(all.len().next_multiple_of(4), 0);
    all.extend(value);
    for part in inner {
        all.resize(all.len().next_multiple_of(4), 0);
        all.extend(part);
    }
    let length = (all.len() as u16).to_le_bytes();
    all[..2].copy_from_slice(&length);
    all
}

fn wide(text: &str) -> Vec<u8> {
    text.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect()
}

fn version() -> Vec<u8> {
    let own = env::var("CARGO_PKG_VERSION").unwrap();
    let n: Vec<u32> = own.split('.').map(|n| n.parse().unwrap()).collect();
    let (high, low) = (n[0] << 16 | n[1], n[2] << 16);
    let fixed =
        [0xFEEF04BD, 0x10000, high, low, high, low, 0x3F, 0, 0x40004, 1, 0, 0, 0].map(u32::to_le_bytes).concat();
    // Описание Диспетчер задач показывает вместо имени файла, а микшер громкости — рядом с ползунком.
    let lines = [
        ("CompanyName", "Otkat"),
        ("FileDescription", "Otkat"),
        ("FileVersion", &own),
        ("InternalName", "otkat"),
        ("OriginalFilename", "otkat.exe"),
        ("ProductName", "Otkat"),
        ("ProductVersion", &own),
    ];
    let lines: Vec<_> = lines.iter().map(|(name, value)| node(name, true, &wide(value), &[])).collect();
    let strings = node("StringFileInfo", true, &[], &[node("040904B0", true, &[], &lines)]);
    let language = [0x0409u16, 0x04B0].map(u16::to_le_bytes).concat();
    let names = node("VarFileInfo", true, &[], &[node("Translation", false, &language, &[])]);
    node("VS_VERSION_INFO", false, &fixed, &[strings, names])
}

/// Закат из стекла, на нём стрелка назад вокруг красной точки записи. Каждый пиксель — среднее шестнадцати проб.
fn icon(size: usize) -> Vec<u8> {
    let mut all = [40u32, size as u32, size as u32 * 2].map(u32::to_le_bytes).concat();
    all.extend([1u16, 32].map(u16::to_le_bytes).concat());
    all.extend([0u8; 24]);
    // На мелком значке линии толще, иначе их не разглядеть.
    let thick = if size < 32 { 0.085 } else { 0.062 };
    for y in (0..size).rev() {
        for x in 0..size {
            let mut sum = [0.0f32; 4];
            for i in 0..16 {
                let at = |v: usize, k: usize| (v as f32 + (k as f32 + 0.5) / 4.0) / size as f32;
                let [r, g, b, a] = color(at(x, i % 4), at(y, i / 4), thick);
                sum = [sum[0] + r * a, sum[1] + g * a, sum[2] + b * a, sum[3] + a];
            }
            let part = |v: f32| (v / sum[3].max(1e-6) * 255.0).round() as u8;
            all.extend([part(sum[2]), part(sum[1]), part(sum[0]), (sum[3] / 16.0 * 255.0).round() as u8]);
        }
    }
    all.extend(vec![0u8; size.div_ceil(32) * 4 * size]); // маска: прозрачность уже в самих точках
    all
}

fn color(x: f32, y: f32, thick: f32) -> [f32; 4] {
    // Скруглённый квадрат.
    let corner = |v: f32| ((v - 0.5).abs() - 0.24).max(0.0);
    if corner(x).hypot(corner(y)) > 0.23 {
        return [0.0; 4];
    }
    let (dx, dy) = (x - 0.5, y - 0.5);
    let (r, angle) = (dx.hypot(dy), dy.atan2(dx));
    if r < 0.105 {
        return [1.0, 0.29, 0.25, 1.0];
    }
    // Разрыв кольца слева вверху, там остриё стрелки.
    let ring = (r - 0.27).abs() < thick / 2.0 && !(-2.75..-1.95).contains(&angle);
    let (tx, ty) = (0.5 + 0.27 * (-1.95f32).cos(), 0.5 + 0.27 * (-1.95f32).sin());
    let (u, v) = ((x - tx) * 0.93 - (y - ty) * 0.37, (x - tx) * 0.37 + (y - ty) * 0.93);
    let head = u <= 0.02 && u > -0.17 && v.abs() < (u + 0.17) * 0.72;
    if ring || head {
        return [1.0, 1.0, 1.0, 1.0];
    }
    let mix = |a: [f32; 3], b: [f32; 3], k: f32| [0, 1, 2].map(|i| a[i] + (b[i] - a[i]) * k);
    let (night, dusk, sun) = ([0.13, 0.11, 0.31], [0.44, 0.22, 0.51], [1.0, 0.45, 0.38]);
    let c = if y < 0.5 { mix(night, dusk, y * 2.0) } else { mix(dusk, sun, y * 2.0 - 1.0) };
    [c[0], c[1], c[2], 1.0]
}
