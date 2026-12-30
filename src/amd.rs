//! Видеокарты AMD: датчики и предел FPS. И то и другое отдаёт библиотека ADLX, которая ставится вместе с драйвером.
//! Номера методов взяты из её заголовков на C, папка SDK/Include. От версии 1.3 до 2.0 они не менялись.

use crate::log;
use std::{
    ffi::c_void,
    mem::transmute,
    ptr::null_mut,
    sync::{LazyLock, Mutex},
};
use windows::{
    Win32::{
        Foundation::LUID,
        System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW},
    },
    core::{PCWSTR, s, w},
};

/// Объект ADLX начинается с указателя на таблицу своих методов, и первым аргументом метод получает сам объект.
type Object = *mut *const *const c_void;

/// Владеет объектом и освобождает его.
struct Item(Object);

impl Item {
    unsafe fn method(&self, number: usize) -> *const c_void {
        *(*self.0).add(number)
    }

    /// Метод, который кладёт ответ по указателю.
    unsafe fn get<T: Default>(&self, number: usize) -> Option<T> {
        let method: unsafe extern "system" fn(Object, *mut T) -> i32 = transmute(self.method(number));
        let mut answer = T::default();
        ok(method(self.0, &mut answer))?;
        Some(answer)
    }

    /// Метод, который отдаёт другой объект: сам по себе или для видеокарты.
    unsafe fn object(&self, number: usize, card: Option<&Item>) -> Option<Item> {
        let mut answer: Object = null_mut();
        let code = match card {
            None => {
                let method: unsafe extern "system" fn(Object, *mut Object) -> i32 = transmute(self.method(number));
                method(self.0, &mut answer)
            }
            Some(card) => {
                let method: unsafe extern "system" fn(Object, Object, *mut Object) -> i32 =
                    transmute(self.method(number));
                method(self.0, card.0, &mut answer)
            }
        };
        ok(code)?;
        (!answer.is_null()).then_some(Item(answer))
    }

    unsafe fn set(&self, number: usize, value: i32) -> Option<()> {
        let method: unsafe extern "system" fn(Object, i32) -> i32 = transmute(self.method(number));
        ok(method(self.0, value))
    }
}

impl Drop for Item {
    fn drop(&mut self) {
        unsafe {
            let release: unsafe extern "system" fn(Object) -> i32 = transmute(self.method(1));
            release(self.0);
        }
    }
}

struct Driver {
    /// LUID известен только новым драйверам.
    cards: Vec<(Option<LUID>, Item)>,
    monitoring: Item,
    settings: Item,
}
// Библиотека остаётся загруженной до выхода, а обращаемся мы к ней по очереди.
unsafe impl Send for Driver {}

/// None — видеокарты AMD нет или драйвер старый.
static DRIVER: LazyLock<Option<Mutex<Driver>>> = LazyLock::new(|| unsafe { load() }.map(Mutex::new));

unsafe fn load() -> Option<Driver> {
    let library = LoadLibraryExW(w!("amdadlx64.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32).ok()?;
    let version: unsafe extern "C" fn(*mut u64) -> i32 =
        transmute(GetProcAddress(library, s!("ADLXQueryFullVersion"))?);
    let start: unsafe extern "C" fn(u64, *mut Object) -> i32 =
        transmute(GetProcAddress(library, s!("ADLXInitialize"))?);
    let (mut installed, mut system) = (0, null_mut());
    ok(version(&mut installed))?;
    ok(start(installed, &mut system))?;
    // У самой системы нет ни Acquire, ни Release: она живёт, пока загружена библиотека.
    let system = std::mem::ManuallyDrop::new(Item((!system.is_null()).then_some(system)?));

    let list = system.object(1, None)?; // GetGPUs
    let size: unsafe extern "system" fn(Object) -> u32 = transmute(list.method(3));
    let at: unsafe extern "system" fn(Object, u32, *mut Object) -> i32 = transmute(list.method(11)); // At_GPUList
    let mut cards = vec![];
    for i in 0..size(list.0) {
        let mut card = null_mut();
        if ok(at(list.0, i, &mut card)).is_some() && !card.is_null() {
            let card = Item(card);
            cards.push((luid(&card), card));
        }
    }
    log(format!("Библиотека AMD {installed:x}, видеокарт: {}", cards.len()));
    // Get3DSettingsServices и GetPerformanceMonitoringServices.
    Some(Driver { cards, settings: system.object(7, None)?, monitoring: system.object(9, None)? })
}

unsafe fn luid(card: &Item) -> Option<LUID> {
    let query: unsafe extern "system" fn(Object, PCWSTR, *mut Object) -> i32 = transmute(card.method(2));
    let mut newer = null_mut();
    ok(query(card.0, w!("IADLXGPU2"), &mut newer))?;
    Item((!newer.is_null()).then_some(newer)?).get(34)
}

/// Коды 1 и 2 — «уже включено» и «уже запущено», это тоже успех.
fn ok(code: i32) -> Option<()> {
    (0..=2).contains(&code).then_some(())
}

/// Датчики одной видеокарты: её номер в списке.
pub struct Sensors(usize);

impl Sensors {
    pub fn find(luid: LUID) -> Option<Self> {
        let driver = DRIVER.as_ref()?.lock().unwrap();
        let mine = |(id, _): &(Option<LUID>, Item)| id.map_or(driver.cards.len() == 1, |id| id == luid);
        let found = Self(driver.cards.iter().position(mine)?);
        drop(driver);
        (!found.read().is_empty()).then_some(found)
    }

    /// Показания: имя показателя мониторинга и значение.
    pub fn read(&self) -> Vec<(&'static str, f32)> {
        let Some(driver) = &*DRIVER else { return vec![] };
        let driver = driver.lock().unwrap();
        let now = unsafe { driver.monitoring.object(18, Some(&driver.cards[self.0].1)) }; // GetCurrentGPUMetrics
        let Some(now) = now else { return vec![] };
        let real = |number| unsafe { now.get::<f64>(number) }.filter(|v| *v > 0.0);
        let whole = |number| unsafe { now.get::<i32>(number) }.map(f64::from).filter(|v| *v > 0.0);
        // Температура памяти есть в более новой версии тех же показаний.
        let newer = || unsafe {
            let query: unsafe extern "system" fn(Object, PCWSTR, *mut Object) -> i32 = transmute(now.method(2));
            let mut newer = null_mut();
            ok(query(now.0, w!("IADLXGPUMetrics1"), &mut newer))?;
            Item((!newer.is_null()).then_some(newer)?).get::<f64>(15).filter(|v| *v > 0.0)
        };
        let all = [
            ("gpu", unsafe { now.get(4) }),
            ("gpu_clock", whole(5)),
            ("gpu_temp", real(7)),
            ("gpu_hot", real(8)),
            ("gpu_mem", newer()),
            ("gpu_volt", whole(13).map(|mv| mv / 1000.0)),
            ("gpu_power", real(10).or_else(|| real(9))), // вся плата, а если карта её не меряет — только кристалл
        ];
        all.into_iter().filter_map(|(id, value)| Some((id, value? as f32))).collect()
    }
}

/// Предел FPS в драйвере, Frame Rate Target Control: 0 — без предела, None — драйвер так не умеет.
pub fn limit() -> Option<u32> {
    let limits = limiters(|control| unsafe {
        let on = control.get::<u8>(4)? != 0; // IsEnabled
        Some(if on { control.get::<i32>(6)?.max(0) as u32 } else { 0 })
    });
    limits.into_iter().max()
}

/// Драйвер помнит предел и после выхода из программы. Успех проверяем, спросив его заново.
pub fn set_limit(fps: u32) -> bool {
    let done = limiters(|control| unsafe {
        control.set(7, (fps > 0) as i32)?; // SetEnabled
        if fps > 0 { control.set(8, fps as i32) } else { Some(()) } // SetFPS
    });
    !done.is_empty() && limit() == Some(fps)
}

/// Обходит видеокарты, которые умеют держать предел: игра может идти и на встроенной, и на отдельной.
fn limiters<T>(ask: impl Fn(&Item) -> Option<T>) -> Vec<T> {
    let Some(driver) = &*DRIVER else { return vec![] };
    let driver = driver.lock().unwrap();
    let cards = driver.cards.iter().filter_map(|(_, card)| {
        let control = unsafe { driver.settings.object(9, Some(card)) }?; // GetFrameRateTargetControl
        (unsafe { control.get::<u8>(3) }? != 0).then(|| ask(&control))? // IsSupported
    });
    cards.collect()
}
