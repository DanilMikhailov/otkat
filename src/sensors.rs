//! Датчики компьютера: счётчики Windows, драйвер видеокарты и батарея. Прав администратора и своих драйверов не нужно.
// ponytail: температуры процессора здесь нет: её отдаёт только драйвер ядра, а такие драйверы не любят античиты.
// Если запущен LibreHardwareMonitor, она приходит от него, см. lhm.rs.

use crate::{amd, intel, log};
use std::{
    collections::BTreeMap,
    mem::{offset_of, size_of, zeroed},
};
use windows::{
    Wdk::Graphics::Direct3D::*,
    Win32::{
        Foundation::{CloseHandle, HANDLE, LUID},
        Graphics::Dxgi::{CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, IDXGIFactory1},
        Storage::FileSystem::{
            CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
        },
        System::{
            IO::DeviceIoControl,
            Ioctl::*,
            Performance::*,
            Power::{CallNtPowerInformation, SYSTEM_BATTERY_STATE, SystemBatteryState},
            SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX},
        },
    },
    core::{HSTRING, PCWSTR, Result},
};

/// Имя показателя и значение.
pub type Values = BTreeMap<&'static str, f32>;

/// Счётчики Windows. Звёздочка — все ядра, видеокарты или датчики сразу.
const COUNTERS: [(&str, &str); 10] = [
    ("cores", r"\Processor Information(*)\% Processor Time"),
    ("speed", r"\Processor Information(*)\% Processor Performance"),
    ("base", r"\Processor Information(*)\Processor Frequency"),
    ("watts", r"\Energy Meter(*)\Power"),
    ("zones", r"\Thermal Zone Information(*)\Temperature"),
    ("dedicated", r"\GPU Adapter Memory(*)\Dedicated Usage"),
    ("shared", r"\GPU Adapter Memory(*)\Shared Usage"),
    ("disk", r"\PhysicalDisk(*)\Disk Bytes/sec"),
    ("net", r"\Network Interface(*)\Bytes Total/sec"),
    ENGINES,
];
/// Нагрузка видеокарт по программам. Строк там сотни, поэтому без нужды этот счётчик не заводим.
const ENGINES: (&str, &str) = ("engines", r"\GPU Engine(*)\Utilization Percentage");

pub struct Sensors {
    query: PDH_HQUERY,
    counters: Vec<(&'static str, PDH_HCOUNTER)>,
    cards: Vec<Card>,
    /// Нагрузка каждого ядра по порядку, %.
    pub cores: Vec<f32>,
    drives: Vec<Drive>,
    /// Самый горячий накопитель и сколько раз показания уже снимали.
    drive: (f64, u32),
}

/// Накопитель, который умеет назвать свою температуру.
struct Drive(HANDLE);

impl Drive {
    /// Прав администратора не нужно: диск открывается без права читать и писать.
    unsafe fn all() -> Vec<Self> {
        let open = |i| {
            let path = HSTRING::from(format!(r"\\.\PhysicalDrive{i}"));
            let share = FILE_SHARE_READ | FILE_SHARE_WRITE;
            CreateFileW(&path, 0, share, None, OPEN_EXISTING, FILE_FLAGS_AND_ATTRIBUTES(0), None).ok().map(Self)
        };
        (0..16).filter_map(open).filter(|drive| drive.read().is_some()).collect()
    }

    unsafe fn read(&self) -> Option<f64> {
        let question = STORAGE_PROPERTY_QUERY {
            PropertyId: StorageDeviceTemperatureProperty,
            QueryType: PropertyStandardQuery,
            ..Default::default()
        };
        // Ответ — заголовок и до пятнадцати датчиков за ним.
        let (mut answer, mut got) = ([0u64; 64], 0);
        DeviceIoControl(
            self.0,
            IOCTL_STORAGE_QUERY_PROPERTY,
            Some(&raw const question as _),
            size_of_val(&question) as u32,
            Some(answer.as_mut_ptr() as _),
            size_of_val(&answer) as u32,
            Some(&mut got),
            None,
        )
        .ok()?;
        let about = &*(answer.as_ptr() as *const STORAGE_TEMPERATURE_DATA_DESCRIPTOR);
        let room = (got as usize).checked_sub(offset_of!(STORAGE_TEMPERATURE_DATA_DESCRIPTOR, TemperatureInfo))?;
        let count = (about.InfoCount as usize).min(room / size_of::<STORAGE_TEMPERATURE_INFO>());
        let sensors = std::slice::from_raw_parts(about.TemperatureInfo.as_ptr(), count);
        // Первый датчик — общий. Молчащий сообщает −32768.
        sensors.first().map(|one| one.Temperature as f64).filter(|v| (1.0..120.0).contains(v))
    }
}

impl Drop for Drive {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.0) };
    }
}

struct Card {
    luid: LUID,
    /// Дескриптор видеокарты для вопросов к Windows.
    adapter: u32,
    intel: Option<intel::Sensors>,
    amd: Option<amd::Sensors>,
}

/// Предел FPS в драйвере видеокарты: 0 — без предела, None — драйвер так не умеет.
pub fn limit() -> Option<u32> {
    intel::limit().or_else(amd::limit)
}

pub fn set_limit(fps: u32) -> bool {
    intel::set_limit(fps) || amd::set_limit(fps)
}

impl Sensors {
    pub unsafe fn new() -> Result<Self> {
        let mut new = Self {
            query: Default::default(),
            counters: vec![],
            cards: cards()?,
            cores: vec![],
            drives: Drive::all(),
            drive: (f64::NAN, 0),
        };
        ok(PdhOpenQueryW(None, 0, &mut new.query))?;
        // Единственной видеокарте нагрузку подсчитает её драйвер, если умеет: это намного дешевле.
        let simple = matches!(&new.cards[..], [Card { intel: Some(_), .. } | Card { amd: Some(_), .. }]);
        for (name, path) in COUNTERS.into_iter().filter(|c| c.0 != ENGINES.0 || !simple) {
            let mut counter = PDH_HCOUNTER::default();
            // Английские имена понимает Windows на любом языке.
            match ok(PdhAddEnglishCounterW(new.query, &HSTRING::from(path), 0, &mut counter)) {
                Ok(()) => new.counters.push((name, counter)),
                Err(e) => log(format!("Счётчика {path} нет: {e}")),
            }
        }
        PdhCollectQueryData(new.query);
        Ok(new)
    }

    /// Снимает показания. Звать примерно раз в секунду.
    pub unsafe fn read(&mut self) -> Values {
        let mut values = Values::new();
        PdhCollectQueryData(self.query);
        let get = |name: &str| self.counters.iter().find(|c| c.0 == name).map_or(vec![], |c| array(c.1));
        let mut put = |name, value: f64| {
            if value.is_finite() {
                values.insert(name, value as f32);
            }
        };

        // «0,3» — третье ядро нулевого процессора, «0,_Total» и «_Total» — итоги.
        let cores = get("cores");
        put("cpu", total(&cores));
        self.cores = cores.iter().filter(|v| !v.0.contains('T')).map(|v| v.1 as f32).collect();
        // Частоту показываем у самого быстрого ядра: в играх упираются в него.
        let base: BTreeMap<_, _> = get("base").into_iter().collect();
        let speed = get("speed").into_iter().filter(|v| !v.0.contains('T'));
        put("cpu_clock", speed.filter_map(|v| Some(v.1 / 100.0 * base.get(&v.0)?)).fold(f64::NAN, f64::max));
        // Счётчик в милливаттах: «RAPL_Package0_PKG» — весь процессор вместе со встроенной видеокартой.
        let package = |v: &&(String, f64)| v.0.to_uppercase().ends_with("PKG") && (100.0..1e6).contains(&v.1);
        put("cpu_power", get("watts").iter().filter(package).map(|v| v.1 / 1000.0).fold(f64::NAN, f64::max));
        let zones: Vec<_> = get("zones").into_iter().map(|v| (v.0, v.1 - 273.15)).collect();
        let sane = |v: &&(String, f64)| (15.0..125.0).contains(&v.1);
        put("board", zones.iter().filter(sane).map(|v| v.1).fold(f64::NAN, f64::max));
        // Накопители греются медленно, а вопрос будит их, поэтому спрашиваем раз в десять секунд.
        if self.drive.1.is_multiple_of(10) {
            self.drive.0 = self.drives.iter().filter_map(|drive| drive.read()).fold(f64::NAN, f64::max);
        }
        self.drive.1 += 1;
        put("ssd_temp", self.drive.0);
        put("disk", total(&get("disk")) / 1e6);
        // Трафик через VPN проходит два соединения сразу, поэтому берём одно, самое занятое.
        put("net", get("net").iter().map(|v| v.1).fold(f64::NAN, f64::max) * 8.0 / 1e6);

        let mut memory = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
        if GlobalMemoryStatusEx(&mut memory).is_ok() {
            put("ram", (memory.ullTotalPhys - memory.ullAvailPhys) as f64 / (1u64 << 30) as f64);
        }
        let mut battery: SYSTEM_BATTERY_STATE = zeroed();
        let size = size_of::<SYSTEM_BATTERY_STATE>() as u32;
        let asked = CallNtPowerInformation(SystemBatteryState, None, 0, Some(&raw mut battery as _), size);
        if asked.is_ok() && battery.BatteryPresent != 0 && battery.MaxCapacity > 0 {
            put("battery", battery.RemainingCapacity as f64 * 100.0 / battery.MaxCapacity as f64);
            // Скорость разряда в милливаттах со знаком; старший бит в одиночку значит «неизвестно».
            if battery.Rate != 0 && battery.Rate != 1 << 31 {
                put("battery_power", battery.Rate as i32 as f64 / 1000.0);
            }
        }

        // Если видеокарт несколько, показываем ту, что сейчас занята больше. При равенстве — первую: к ней подключён
        // экран, а вторую в ноутбуке вопросы о температуре только будили бы.
        let loads = loads(&get(ENGINES.0));
        let load = |luid: LUID| loads.get(&number(luid)).copied().unwrap_or(0.0);
        let Some(card) = self.cards.iter_mut().rev().max_by(|a, b| load(a.luid).total_cmp(&load(b.luid))) else {
            return values;
        };
        if let Some(load) = loads.get(&number(card.luid)) {
            put("gpu", load.min(100.0));
        }
        let mine = |list: &[(String, f64)]| -> f64 {
            list.iter().filter(|v| luid(&v.0) == Some(number(card.luid))).map(|v| v.1).sum()
        };
        // У встроенной видеокарты своей памяти почти нет, она занимает общую.
        put("vram", mine(&get("dedicated")).max(mine(&get("shared"))) / (1u64 << 30) as f64);
        for (name, value) in card.read() {
            put(name, value as f64);
        }
        values
    }
}

impl Drop for Sensors {
    fn drop(&mut self) {
        unsafe {
            PdhCloseQuery(self.query);
            for card in &self.cards {
                let _ = D3DKMTCloseAdapter(&D3DKMT_CLOSEADAPTER { hAdapter: card.adapter });
            }
        }
    }
}

impl Card {
    /// Температура, частота и мощность: от драйвера Intel или AMD, а чего он не сказал — то, что знает о карте Windows.
    unsafe fn read(&mut self) -> Vec<(&'static str, f32)> {
        let mut all = self.intel.as_mut().map_or(vec![], |intel| intel.read());
        all.extend(self.amd.as_ref().map_or(vec![], |amd| amd.read()));
        let mut add = |name, value: f32| {
            if value > 0.0 && !all.iter().any(|(known, _)| *known == name) {
                all.push((name, value));
            }
        };
        if let Some(card) = ask::<D3DKMT_ADAPTER_PERFDATA>(self.adapter, KMTQAITYPE_ADAPTERPERFDATA) {
            add("gpu_temp", card.Temperature as f32 / 10.0);
        }
        if let Some(engine) = ask::<D3DKMT_NODE_PERFDATA>(self.adapter, KMTQAITYPE_NODEPERFDATA) {
            add("gpu_clock", engine.Frequency as f32 / 1e6);
            add("gpu_volt", engine.Voltage as f32 / 1e3);
        }
        all
    }
}

unsafe fn ask<T: Default>(adapter: u32, what: KMTQUERYADAPTERINFOTYPE) -> Option<T> {
    let mut answer = T::default();
    let mut question = D3DKMT_QUERYADAPTERINFO {
        hAdapter: adapter,
        Type: what,
        pPrivateDriverData: &raw mut answer as _,
        PrivateDriverDataSize: size_of::<T>() as u32,
    };
    D3DKMTQueryAdapterInfo(&mut question).ok().ok()?;
    Some(answer)
}

unsafe fn cards() -> Result<Vec<Card>> {
    let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
    let mut found = vec![];
    for adapter in (0..).map_while(|i| factory.EnumAdapters1(i).ok()) {
        let about = adapter.GetDesc1()?;
        if about.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 == 0 {
            let luid = about.AdapterLuid;
            let mut open = D3DKMT_OPENADAPTERFROMLUID { AdapterLuid: luid, ..Default::default() };
            let _ = D3DKMTOpenAdapterFromLuid(&mut open);
            let (intel, amd) = (intel::Sensors::find(luid), amd::Sensors::find(luid));
            found.push(Card { luid, adapter: open.hAdapter, intel, amd });
        }
    }
    Ok(found)
}

fn number(luid: LUID) -> u64 {
    (luid.HighPart as u32 as u64) << 32 | luid.LowPart as u64
}

/// Номер видеокарты из имени строки: «pid_9_luid_0x00000000_0x0000C5B5_phys_0_eng_3_engtype_3D».
fn luid(name: &str) -> Option<u64> {
    let mut parts = name.split_once("luid_0x")?.1.splitn(3, '_');
    let high = u64::from_str_radix(parts.next()?, 16).ok()?;
    let low = u64::from_str_radix(parts.next()?.trim_start_matches("0x"), 16).ok()?;
    Some(high << 32 | low)
}

/// Нагрузка каждой видеокарты: складываем все программы на каждом блоке и берём самый занятый, как Диспетчер задач.
fn loads(engines: &[(String, f64)]) -> BTreeMap<u64, f64> {
    let mut blocks: BTreeMap<(u64, &str), f64> = BTreeMap::new();
    for (name, value) in engines {
        if let (Some(card), Some((_, block))) = (luid(name), name.split_once("_eng_")) {
            *blocks.entry((card, block)).or_default() += value;
        }
    }
    let mut cards: BTreeMap<u64, f64> = BTreeMap::new();
    for ((card, _), load) in blocks {
        let busiest = cards.entry(card).or_default();
        *busiest = busiest.max(load);
    }
    cards
}

fn total(list: &[(String, f64)]) -> f64 {
    list.iter().find(|v| v.0 == "_Total").map_or(f64::NAN, |v| v.1)
}

fn ok(status: u32) -> Result<()> {
    windows::core::HRESULT(status as i32).ok()
}

/// Все строки счётчика: имя и значение.
unsafe fn array(counter: PDH_HCOUNTER) -> Vec<(String, f64)> {
    const NO_CAP: u32 = 0x8000; // PDH_FMT_NOCAP100: без него разгон процессора обрезался бы на 100 %
    let format = PDH_FMT(PDH_FMT_DOUBLE.0 | NO_CAP);
    let (mut size, mut count) = (0, 0);
    PdhGetFormattedCounterArrayW(counter, format, &mut size, &mut count, None);
    // За записями в том же куске памяти лежат сами имена, на которые они указывают.
    let mut items =
        vec![PDH_FMT_COUNTERVALUE_ITEM_W::default(); size as usize / size_of::<PDH_FMT_COUNTERVALUE_ITEM_W>() + 1];
    if size == 0 || PdhGetFormattedCounterArrayW(counter, format, &mut size, &mut count, Some(items.as_mut_ptr())) != 0
    {
        return vec![];
    }
    let good = |item: &&PDH_FMT_COUNTERVALUE_ITEM_W| {
        matches!(item.FmtValue.CStatus, PDH_CSTATUS_VALID_DATA | PDH_CSTATUS_NEW_DATA)
    };
    let read = |item: &PDH_FMT_COUNTERVALUE_ITEM_W| {
        let name = String::from_utf16_lossy(PCWSTR(item.szName.0).as_wide());
        (name, item.FmtValue.Anonymous.doubleValue)
    };
    items[..count as usize].iter().filter(good).map(read).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_busiest_block_of_each_card() {
        let row = |pid, card: &str, block: &str, load| {
            (format!("pid_{pid}_luid_0x00000000_0x{card}_phys_0_eng_{block}"), load)
        };
        let rows = [
            row(1, "0000C5B5", "0_engtype_3D", 40.0),
            row(2, "0000C5B5", "0_engtype_3D", 35.0),
            row(2, "0000C5B5", "5_engtype_VideoDecode", 50.0),
            row(3, "000100AB", "0_engtype_3D", 3.0),
            ("мусор".into(), 99.0),
        ];
        assert_eq!(loads(&rows), BTreeMap::from([(0xC5B5, 75.0), (0x100AB, 3.0)]));
        assert_eq!(luid("luid_0x00000001_0x0000C5B5_phys_0"), Some(0x1_0000_C5B5));
        assert_eq!((luid("pid_4"), luid("luid_0xZZ_0x1")), (None, None));
    }
}
