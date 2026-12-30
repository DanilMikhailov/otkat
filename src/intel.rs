//! Видеокарты Intel: датчики и ограничитель FPS. И то и другое умеет библиотека, которая ставится вместе с драйвером:
//! Intel Graphics Control Library. Описания взяты из её igcl_api.h.
// ponytail: мощность и предел FPS есть у Intel и AMD, см. amd.rs. У NVIDIA это NVML и NVAPI (настройка FRL_FPS).

use std::{
    ffi::c_void,
    mem::{size_of, transmute},
    ptr::{null, null_mut},
    sync::LazyLock,
};
use windows::{
    Win32::{
        Foundation::LUID,
        System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW},
    },
    core::{s, w},
};

type Handle = *mut c_void;
type Call<T> = unsafe extern "C" fn(Handle, *mut T) -> u32;

#[repr(C)]
struct Init {
    size: u32,
    version: u8,
    app: u32,
    flags: u32,
    supported: u32,
    id: [u32; 4],
}

#[repr(C)]
struct About {
    size: u32,
    version: u8,
    luid: *mut LUID,
    luid_size: u32,
    kind: i32,
    functions: u32,
    driver: u64,
    firmware: [u64; 3],
    numbers: [u32; 6],
    name: [u8; 100],
    flags: u32,
    frequency: u32,
    subsystem: [u16; 2],
    place: [u8; 3],
    cores: u32,
    reserved: [u8; 108],
}

/// Показание датчика.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Item {
    supported: bool,
    units: i32,
    kind: i32,
    value: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Supply {
    supported: bool,
    kind: i32,
    items: [Item; 2],
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Telemetry {
    size: u32,
    version: u8,
    time: Item,
    energy: Item,
    voltage: Item,
    clock: Item,
    temperature: Item,
    busy: Item,
    render_media: [Item; 2],
    limited: [bool; 5],
    memory: [Item; 7],
    memory_limited: [bool; 5],
    card_energy: Item,
    supplies: [Supply; 5],
    fans: [Item; 5],
    more: [Item; 9],
}

/// Настройка трёхмерной графики. Нужна одна — предел кадров в секунду.
#[repr(C)]
struct Feature {
    size: u32,
    version: u8,
    kind: i32,
    app: *const u8,
    app_length: i8,
    set: bool,
    value_kind: i32,
    on: bool,
    value: i32,
    custom_size: i32,
    custom: *mut c_void,
}

struct Driver {
    cards: Vec<(LUID, Handle)>,
    telemetry: Call<Telemetry>,
    feature: Call<Feature>,
}
// Дескрипторы не привязаны к потоку, а библиотека остаётся загруженной до выхода.
unsafe impl Send for Driver {}
unsafe impl Sync for Driver {}

/// None — видеокарты Intel нет или драйвер старый.
static DRIVER: LazyLock<Option<Driver>> = LazyLock::new(|| unsafe { load() });

unsafe fn load() -> Option<Driver> {
    let library = LoadLibraryExW(w!("ControlLib.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32).ok()?;
    let start: Call<Handle> = transmute(GetProcAddress(library, s!("ctlInit"))?);
    type List = unsafe extern "C" fn(Handle, *mut u32, *mut Handle) -> u32;
    let list: List = transmute(GetProcAddress(library, s!("ctlEnumerateDevices"))?);
    let about: Call<About> = transmute(GetProcAddress(library, s!("ctlGetDeviceProperties"))?);
    let telemetry: Call<Telemetry> = transmute(GetProcAddress(library, s!("ctlPowerTelemetryGet"))?);
    let feature: Call<Feature> = transmute(GetProcAddress(library, s!("ctlGetSet3DFeature"))?);

    // Версия 1.1; единица во флагах включает датчики.
    let size = size_of::<Init>() as u32;
    let mut init = Init { size, version: 0, app: 0x1_0001, flags: 1, supported: 0, id: [0; 4] };
    let mut api = null_mut();
    ok(start(&raw mut init as _, &mut api))?;
    let mut count = 0;
    ok(list(api, &mut count, null_mut()))?;
    let mut handles = vec![null_mut(); count as usize];
    ok(list(api, &mut count, handles.as_mut_ptr()))?;
    let known = handles.into_iter().filter_map(|card| {
        let mut luid = LUID::default();
        let mut p: About = std::mem::zeroed();
        (p.size, p.luid, p.luid_size) = (size_of::<About>() as u32, &mut luid, size_of::<LUID>() as u32);
        ok(about(card, &mut p))?;
        Some((luid, card))
    });
    Some(Driver { cards: known.collect(), telemetry, feature })
}

fn ok(code: u32) -> Option<()> {
    (code == 0).then_some(())
}

impl Item {
    fn get(self) -> Option<f64> {
        let v = self.value;
        self.supported.then_some(match self.kind {
            0 => v as i8 as f64,
            1 => v as u8 as f64,
            2 => v as i16 as f64,
            3 => v as u16 as f64,
            4 => v as i32 as f64,
            5 => v as u32 as f64,
            6 => v as i64 as f64,
            7 => v as f64,
            8 => f32::from_bits(v as u32) as f64,
            9 => f64::from_bits(v),
            _ => return None,
        })
    }
}

/// Датчики одной видеокарты.
pub struct Sensors {
    card: Handle,
    last: Option<Telemetry>,
}

impl Sensors {
    pub fn find(luid: LUID) -> Option<Self> {
        let card = DRIVER.as_ref()?.cards.iter().find(|(id, _)| *id == luid)?.1;
        Some(Self { card, last: None })
    }

    /// Показания: имя показателя монитора и значение.
    pub fn read(&mut self) -> Vec<(&'static str, f32)> {
        let Some(driver) = &*DRIVER else { return vec![] };
        let mut t = Telemetry { size: size_of::<Telemetry>() as u32, version: 1, ..Default::default() };
        if unsafe { (driver.telemetry)(self.card, &mut t) } != 0 {
            return vec![];
        }
        // Мощность и нагрузка — это насколько выросли счётчики с прошлого раза.
        let last = self.last.replace(t);
        let speed = |item: fn(&Telemetry) -> Item| {
            let last = last.as_ref()?;
            let passed = t.time.get()? - last.time.get()?;
            (passed > 0.0).then_some((item(&t).get()? - item(last).get()?) / passed)
        };
        let all = [
            ("gpu", speed(|t| t.busy).map(|v| (v * 100.0).clamp(0.0, 100.0))),
            ("gpu_power", speed(|t| t.energy).filter(|v| (0.0..2000.0).contains(v))),
            ("gpu_clock", t.clock.get()),
            ("gpu_temp", t.temperature.get().filter(|v| *v > 0.0)),
            ("gpu_volt", t.voltage.get().filter(|v| *v > 0.0)),
        ];
        all.into_iter().filter_map(|(id, value)| Some((id, value? as f32))).collect()
    }
}

/// Все карты по очереди: `Some(fps)` — поставить предел (0 — снять), `None` — узнать нынешний.
fn limiter(set: Option<u32>) -> Option<u32> {
    let driver = DRIVER.as_ref()?;
    let mut found = None;
    for (_, card) in &driver.cards {
        let mut f = Feature {
            size: size_of::<Feature>() as u32,
            version: 0,
            kind: 2,     // CTL_3D_FEATURE_FRAME_LIMIT
            app: null(), // для всех игр
            app_length: 0,
            set: set.is_some(),
            value_kind: 2, // целое число
            on: set.is_some_and(|fps| fps > 0),
            value: set.unwrap_or(0) as i32,
            custom_size: 0,
            custom: null_mut(),
        };
        if unsafe { (driver.feature)(*card, &mut f) } == 0 {
            found = found.or(Some(if f.on { f.value.max(0) as u32 } else { 0 }));
        }
    }
    found
}

/// Предел FPS в драйвере: 0 — без предела, None — драйвер так не умеет.
pub fn limit() -> Option<u32> {
    limiter(None)
}

/// Драйвер помнит предел и после выхода из программы. Успех проверяем, спросив его заново.
pub fn set_limit(fps: u32) -> bool {
    limiter(Some(fps)).is_some() && limit() == Some(fps)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::offset_of;

    /// Числа посчитаны компилятором C по igcl_api.h.
    #[test]
    fn layout_matches_the_driver() {
        assert_eq!((size_of::<Init>(), size_of::<Item>(), size_of::<Supply>()), (36, 24, 56));
        assert_eq!((size_of::<Telemetry>(), size_of::<Feature>(), size_of::<About>()), (1024, 56, 320));
        assert_eq!((offset_of!(Telemetry, clock), offset_of!(Telemetry, busy)), (80, 128));
        assert_eq!((offset_of!(Telemetry, memory), offset_of!(Telemetry, card_energy)), (208, 384));
        assert_eq!((offset_of!(Telemetry, supplies), offset_of!(Telemetry, more)), (408, 808));
        assert_eq!((offset_of!(Feature, on), offset_of!(Feature, custom)), (32, 48));
        assert_eq!((offset_of!(About, driver), offset_of!(About, name), offset_of!(About, cores)), (32, 88, 204));
    }

    #[test]
    fn reads_any_number_type() {
        let item = |kind, value| Item { supported: true, units: 0, kind, value }.get();
        assert_eq!((item(9, 71.5f64.to_bits()), item(8, 2.5f32.to_bits() as u64)), (Some(71.5), Some(2.5)));
        assert_eq!((item(4, -3i32 as u32 as u64), item(5, 7), item(12, 7)), (Some(-3.0), Some(7.0), None));
        assert_eq!(Item::default().get(), None);
    }
}
