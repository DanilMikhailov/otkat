//! Температура процессора от чужих программ, если они уже запущены: MSI Afterburner и Core Temp держат свои показания
//! в общей памяти. LibreHardwareMonitor отвечает иначе, см. lhm.rs.
// ponytail: HWiNFO отдаёт показания, только если включить это в его настройках, а бесплатный — лишь 12 часов подряд.
// Попросят — добавить разбор «Global\HWiNFO_SENS_SM2» сюда же.

use windows::{
    Win32::{
        Foundation::CloseHandle,
        System::Memory::{
            FILE_MAP_READ, MEMORY_BASIC_INFORMATION, MapViewOfFile, OpenFileMappingW, UnmapViewOfFile, VirtualQuery,
        },
    },
    core::HSTRING,
};

/// Копия общей памяти с таким именем. None — её никто не завёл.
pub fn shared(name: &str) -> Option<Vec<u8>> {
    unsafe {
        let map = OpenFileMappingW(FILE_MAP_READ.0, false, &HSTRING::from(name)).ok()?;
        let view = MapViewOfFile(map, FILE_MAP_READ, 0, 0, 0);
        let mut about = MEMORY_BASIC_INFORMATION::default();
        let known = !view.Value.is_null() && VirtualQuery(Some(view.Value), &mut about, size_of_val(&about)) != 0;
        let size = about.RegionSize.min(4 << 20);
        let copy = known.then(|| std::slice::from_raw_parts(view.Value as *const u8, size).to_vec());
        let _ = UnmapViewOfFile(view);
        let _ = CloseHandle(map);
        copy
    }
}

/// Кто первым ответил и сколько градусов.
pub fn cpu() -> Option<(&'static str, f32)> {
    let ask = |name, read: fn(&[u8]) -> Option<f32>| shared(name).and_then(|bytes| read(&bytes));
    let found = [
        ("MSI Afterburner", ask("MAHMSharedMemory", afterburner)),
        ("Core Temp", ask("CoreTempMappingObjectEx", core_temp)),
    ];
    found.into_iter().find_map(|(who, value)| Some((who, value.filter(|v| (1.0..130.0).contains(v))?)))
}

fn word(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(bytes.get(at..at.checked_add(4)?)?.try_into().ok()?))
}

fn real(bytes: &[u8], at: usize) -> Option<f32> {
    word(bytes, at).map(f32::from_bits).filter(|v| v.is_finite())
}

/// Заголовок, а за ним записи одного размера: пять строк по 260 байт, потом значение и номер источника.
fn afterburner(bytes: &[u8]) -> Option<f32> {
    const CPU: u32 = 0x80;
    if word(bytes, 0)? != u32::from_be_bytes(*b"MAHM") {
        return None; // программа закрывается: тогда здесь 0xDEAD
    }
    let (head, count, size) = (word(bytes, 8)? as usize, word(bytes, 12)?.min(1000), word(bytes, 16)? as usize);
    let entries = (0..count as usize).map(|i| head + i * size);
    // Их бывает несколько, по одной на ядро: берём самую горячую.
    let mine = entries.filter(|at| word(bytes, at + 1320) == Some(CPU));
    mine.filter_map(|at| real(bytes, at + 1300)).filter(|v| *v < 200.0).reduce(f32::max)
}

fn core_temp(bytes: &[u8]) -> Option<f32> {
    let count = (word(bytes, 1536)?.saturating_mul(word(bytes, 1540)?)).min(256) as usize;
    let (fahrenheit, distance) = (*bytes.get(2684)? != 0, *bytes.get(2685)? != 0);
    let one = |i: usize| {
        let value = real(bytes, 1544 + i * 4)?;
        // Может сообщать, сколько осталось до предела.
        let value = if distance { word(bytes, 1024)? as f32 - value } else { value };
        Some(if fahrenheit { (value - 32.0) / 1.8 } else { value })
    };
    (0..count).filter_map(one).reduce(f32::max)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn readings_of_other_programs() {
        let put = |to: &mut Vec<u8>, at: usize, value: u32| to[at..at + 4].copy_from_slice(&value.to_le_bytes());
        let mut a = vec![0; 32 + 3 * 1324];
        for (at, v) in [(0, 0x4D41484D), (8, 32), (12, 3), (16, 1324)] {
            put(&mut a, at, v);
        }
        for (i, (id, v)) in [(0u32, 61.0f32), (0x80, 72.5), (0x80, 70.0)].into_iter().enumerate() {
            put(&mut a, 32 + i * 1324 + 1300, v.to_bits());
            put(&mut a, 32 + i * 1324 + 1320, id);
        }
        assert_eq!(afterburner(&a), Some(72.5));
        assert_eq!((afterburner(&a[..40]), afterburner(&[0; 64])), (None, None)); // обрезано, чужое
        let mut c = vec![0; 4096];
        put(&mut c, 1024, 100);
        put(&mut c, 1536, 2);
        put(&mut c, 1540, 1);
        put(&mut c, 1544, 55.0f32.to_bits());
        put(&mut c, 1548, 58.0f32.to_bits());
        assert_eq!(core_temp(&c), Some(58.0));
        c[2685] = 1;
        assert_eq!(core_temp(&c), Some(45.0)); // это было расстояние до ста градусов
        assert_eq!(core_temp(&c[..1000]), None);
    }
}
