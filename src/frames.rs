//! Сколько кадров показывает игра и насколько ровно они идут.
//! Windows сама сообщает о каждом показанном кадре (ETW), на этом же построен PresentMon. Внутрь игры ничего не попадает.

use crate::{
    log, note,
    ring::SEC,
    video::{at, from_ticks, now},
};
use std::{
    collections::{BTreeMap, VecDeque},
    mem::{offset_of, size_of},
    sync::Mutex,
    thread,
};
use windows::{
    Win32::{
        Foundation::{CloseHandle, ERROR_CANCELLED, ERROR_MEMBER_IN_ALIAS, HANDLE, HLOCAL, LocalFree, WIN32_ERROR},
        NetworkManagement::NetManagement::{LOCALGROUP_MEMBERS_INFO_0, NetLocalGroupAddMembers},
        Security::{Authorization::*, *},
        System::{Diagnostics::Etw::*, Threading::*},
        UI::Shell::*,
    },
    core::{BOOL, Error, GUID, HSTRING, PCWSTR, PWSTR, Result, w},
};

/// Кто сообщает о кадрах: DirectX 10–12, DirectX 9 и ядро Windows, через которое проходят и Vulkan, и OpenGL.
/// Числа — имена событий о показе кадра.
const SOURCES: [(GUID, u64, &[u16]); 3] = [
    (GUID::from_u128(0xCA11C036_0102_4A2D_A6AD_F03CFED5D3C9), 0x2, &[42, 55]),
    (GUID::from_u128(0x783ACA0A_790E_4D7F_8451_AA850511C6B9), 0x2, &[1]),
    (GUID::from_u128(0x802EC45A_1E99_4B83_9920_87C98277BA9D), 0x800_0000, &[184]),
];
/// За какое время считаются средний FPS и худшие кадры.
pub const WINDOW: i64 = 60 * SEC;
const SESSION: PCWSTR = w!("Otkat");
/// С этим словом программа запускается, чтобы выдать право считать кадры.
pub const ALLOW: &str = "/fps";

/// Программа, источник событий и цепочка кадров внутри программы. Один кадр проходит и через DirectX, и через ядро,
/// поэтому источники не складываем, а берём первый из тех, где кадров примерно поровну.
type Chain = (u32, usize, u64);
static FRAMES: Mutex<BTreeMap<Chain, VecDeque<i64>>> = Mutex::new(BTreeMap::new());

#[repr(C)]
struct Properties {
    head: EVENT_TRACE_PROPERTIES,
    name: [u16; 32],
}

fn properties() -> Properties {
    let mut p = Properties { head: Default::default(), name: [0; 32] };
    p.head.Wnode.BufferSize = size_of::<Properties>() as u32;
    p.head.Wnode.ClientContext = 1; // время — в отсчётах QueryPerformanceCounter
    p.head.Wnode.Flags = WNODE_FLAG_TRACED_GUID;
    p.head.LogFileMode = EVENT_TRACE_REAL_TIME_MODE;
    p.head.LoggerNameOffset = offset_of!(Properties, name) as u32;
    p.head.BufferSize = 16; // КБ
    p.head.MinimumBuffers = 32;
    p
}

/// Сеанс счёта кадров. Он один на всё время работы программы, а события в нём есть, только пока идёт мониторинг.
/// Начинать его вместе с игрой поздно: пока работает античит EA, Windows не даёт начать новый никому.
/// Так же, заранее, его открывает и PresentMon, там это ошибка номер 573.
static OPEN: Mutex<Option<CONTROLTRACE_HANDLE>> = Mutex::new(None);

/// Открывает сеанс, если он ещё не открыт. Ошибка ERROR_ACCESS_DENIED — нет права, см. `ask`, или мешает античит.
pub fn open() -> Result<CONTROLTRACE_HANDLE> {
    let mut open = OPEN.lock().unwrap();
    if let Some(session) = *open {
        return Ok(session);
    }
    let (mut session, mut p) = (CONTROLTRACE_HANDLE::default(), properties());
    if let Err(e) = unsafe { StartTraceW(&mut session, SESSION, &mut p.head) }.ok() {
        // Если программа в прошлый раз упала, её сеанс ещё идёт. Он годится и там, где новый начать не дают.
        p = properties();
        let found = unsafe { ControlTraceW(Default::default(), SESSION, &mut p.head, EVENT_TRACE_CONTROL_QUERY) };
        found.ok().map_err(|_| e)?;
        session.Value = unsafe { p.head.Wnode.Anonymous1.HistoricalContext };
    }
    let mut file = EVENT_TRACE_LOGFILEW { LoggerName: PWSTR(SESSION.0 as _), ..Default::default() };
    file.Anonymous1.ProcessTraceMode =
        PROCESS_TRACE_MODE_REAL_TIME | PROCESS_TRACE_MODE_EVENT_RECORD | PROCESS_TRACE_MODE_RAW_TIMESTAMP;
    file.Anonymous2.EventRecordCallback = Some(event);
    let trace = unsafe { OpenTraceW(&mut file) };
    if trace.Value == u64::MAX {
        let why = Error::from_thread();
        stop();
        return Err(why);
    }
    thread::spawn(move || unsafe {
        let _ = ProcessTrace(&[trace], None, None); // вернётся, когда сеанс закроют: мы сами или кто-то другой
        let _ = CloseTrace(trace);
        *OPEN.lock().unwrap() = None;
    });
    *open = Some(session);
    log("Счёт кадров готов".into());
    Ok(session)
}

/// Идёт ли сеанс. Право есть, а сеанса нет — скорее всего, игру с античитом запустили раньше нас.
pub fn ready() -> bool {
    OPEN.lock().unwrap().is_some()
}

/// Закрывает сеанс. Он живёт в Windows сам по себе и без нас остался бы до перезагрузки.
pub fn stop() {
    let _ = unsafe { ControlTraceW(Default::default(), SESSION, &mut properties().head, EVENT_TRACE_CONTROL_STOP) };
}

/// Пока жив, в сеанс приходят события о кадрах.
pub struct Listener(CONTROLTRACE_HANDLE);

impl Listener {
    pub unsafe fn start() -> Result<Self> {
        let new = Self(open()?);
        for (source, keyword, events) in SOURCES {
            // Лишние события отсекает сама Windows, поэтому стоит это почти ничего.
            let mut filter = vec![1, events.len() as u16]; // включить только эти, их число
            filter.extend(events);
            let mut filter = EVENT_FILTER_DESCRIPTOR {
                Ptr: filter.as_ptr() as u64,
                Size: filter.len() as u32 * 2,
                Type: EVENT_FILTER_TYPE_EVENT_ID,
            };
            let more = ENABLE_TRACE_PARAMETERS {
                Version: ENABLE_TRACE_PARAMETERS_VERSION_2,
                EnableProperty: EVENT_ENABLE_PROPERTY_IGNORE_KEYWORD_0, // события без ключевых слов идут мимо фильтра
                EnableFilterDesc: &mut filter,
                FilterDescCount: 1,
                ..Default::default()
            };
            let (code, level) = (EVENT_CONTROL_CODE_ENABLE_PROVIDER.0, TRACE_LEVEL_INFORMATION as u8);
            let enabled = EnableTraceEx2(new.0, &source, code, level, keyword, 0, 0, Some(&more));
            enabled.ok().map_err(at("Источник кадров"))?;
        }
        Ok(new)
    }

    /// Идёт ли ещё тот же сеанс: закрыть его могла и другая программа.
    pub fn alive(&self) -> bool {
        *OPEN.lock().unwrap() == Some(self.0)
    }

    /// Просит отдать накопленное. Сама Windows отдаёт его раз в секунду, а график так дёргался бы.
    pub unsafe fn flush(&self) {
        let _ = ControlTraceW(self.0, PCWSTR::null(), &mut properties().head, EVENT_TRACE_CONTROL_FLUSH);
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        for (source, ..) in SOURCES {
            let code = EVENT_CONTROL_CODE_DISABLE_PROVIDER.0;
            let _ = unsafe { EnableTraceEx2(self.0, &source, code, 0, 0, 0, 0, None) };
        }
        FRAMES.lock().unwrap().clear();
    }
}

unsafe extern "system" fn event(record: *mut EVENT_RECORD) {
    let (head, record) = (&(*record).EventHeader, &*record);
    let Some(source) = SOURCES.iter().position(|(id, _, events)| {
        *id == head.ProviderId && events.contains(&head.EventDescriptor.Id) // старые Windows фильтр не понимают
    }) else {
        return;
    };
    let data = match record.UserData.is_null() {
        true => &[],
        false => std::slice::from_raw_parts(record.UserData as *const u8, record.UserDataLength as usize),
    };
    let wide = head.Flags as u32 & EVENT_HEADER_FLAG_32_BIT_HEADER == 0;
    if let Some(chain) = chain(source, data, wide) {
        add((head.ProcessId, source, chain), from_ticks(head.TimeStamp));
    }
}

/// К какой цепочке кадров относится событие. None — это не кадр, а проверка, видно ли окно.
/// В начале события DirectX лежат адрес цепочки и флаги показа.
fn chain(source: usize, data: &[u8], wide: bool) -> Option<u64> {
    if source == 2 {
        return Some(0);
    }
    let size = if wide { 8 } else { 4 };
    let mut address = [0; 8];
    address[..size].copy_from_slice(data.get(..size)?);
    let flags = u32::from_le_bytes(data.get(size..size + 4)?.try_into().ok()?);
    (source != 0 || flags & 1 == 0).then_some(u64::from_le_bytes(address)) // 1 — DXGI_PRESENT_TEST
}

fn add(chain: Chain, time: i64) {
    let mut frames = FRAMES.lock().unwrap();
    let times = frames.entry(chain).or_default();
    if times.back().is_none_or(|last| time > *last) {
        times.push_back(time);
    }
}

/// Забывает кадры старше минуты. У программы, которую замеряют, хранит всё с начала замера.
pub fn forget(measured: Option<(u32, i64)>) {
    let old = now() - WINDOW;
    FRAMES.lock().unwrap().retain(|chain, times| {
        let keep = measured.filter(|(pid, _)| *pid == chain.0).map_or(old, |(_, since)| since.min(old));
        times.drain(..times.partition_point(|time| *time < keep));
        !times.is_empty()
    });
}

/// Моменты показа кадров программы начиная с `since`.
pub fn times(pid: u32, since: i64) -> Vec<i64> {
    let frames = FRAMES.lock().unwrap();
    // Окон у игры может быть несколько. Главное — то, где кадров сейчас больше всего. Берём с запасом: события
    // иногда приходят пачкой раз в секунду.
    let fresh = now() - 3 * SEC;
    let recent = |times: &VecDeque<i64>| times.len() - times.partition_point(|time| *time < fresh);
    let mine = || frames.range((pid, 0, 0)..=(pid, usize::MAX, u64::MAX)).map(|(chain, times)| (chain.1, times));
    let most = mine().map(|(_, times)| recent(times)).max().unwrap_or(0);
    let main = mine().filter(|(_, times)| recent(times) * 2 >= most);
    let best = main.min_by_key(|(source, times)| (*source, usize::MAX - recent(times), usize::MAX - times.len()));
    best.map_or(vec![], |(_, times)| times.range(times.partition_point(|time| *time < since)..).copied().collect())
}

/// Длительность каждого кадра, мс. Паузу дольше двух секунд кадром не считаем: игру свернули или она загружалась.
pub fn lengths(times: &[i64]) -> Vec<f32> {
    let between = times.windows(2).map(|t| t[1] - t[0]).filter(|time| *time < 2 * SEC);
    between.map(|time| time as f32 * 1000.0 / SEC as f32).collect()
}

/// Насколько быстро и ровно идут кадры.
#[derive(Debug, PartialEq)]
pub struct Pace {
    /// За последнюю секунду. None — сейчас кадров нет: игра загружается или свёрнута.
    pub fps: Option<f32>,
    pub average: f32,
    /// Средний FPS одного процента и одной десятой процента самых долгих кадров.
    pub low1: f32,
    pub low01: f32,
    /// Самый долгий кадр, мс.
    pub longest: f32,
}

/// None — кадров не было совсем.
pub fn pace(times: &[i64], now: i64) -> Option<Pace> {
    let rate = |lengths: &[f32]| {
        let total: f64 = lengths.iter().map(|ms| *ms as f64).sum(); // миллион слагаемых f32 сложил бы неточно
        (total > 0.0).then(|| (lengths.len() as f64 * 1000.0 / total) as f32)
    };
    let mut all = lengths(times);
    all.sort_by(|a, b| b.total_cmp(a));
    let worst = |part: usize| rate(&all[..(all.len() / part).max(1)]);
    let last = *times.last()?;
    let recent = &times[times.partition_point(|time| *time < last - SEC)..];
    Some(Pace {
        fps: if now - last < 2 * SEC { rate(&lengths(recent)) } else { None },
        average: rate(&all)?,
        low1: worst(100)?,
        low01: worst(1000)?,
        longest: all[0],
    })
}

/// Разрешила ли Windows этому пользователю считать кадры. Новое право появляется после входа в систему.
pub fn allowed() -> bool {
    let member = |kind| unsafe {
        let mut group = [0u8; SECURITY_MAX_SID_SIZE as usize];
        let (group, mut size, mut yes) = (PSID(group.as_mut_ptr() as _), SECURITY_MAX_SID_SIZE, BOOL(0));
        CreateWellKnownSid(kind, None, Some(group), &mut size)?;
        CheckTokenMembership(None, group, &mut yes)?;
        Result::Ok(yes.as_bool())
    };
    [WinBuiltinPerfLoggingUsersSid, WinBuiltinAdministratorsSid].into_iter().any(|kind| member(kind) == Ok(true))
}

/// Просит Windows разрешить этому пользователю считать кадры. Один раз: дальше права администратора не нужны.
pub fn ask() {
    thread::spawn(|| {
        let allowed = || unsafe {
            let exe = HSTRING::from(std::env::current_exe()?.as_path());
            let words = HSTRING::from(format!("{ALLOW} {}", whoami()?));
            let mut run = SHELLEXECUTEINFOW {
                cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
                fMask: SEE_MASK_NOCLOSEPROCESS,
                lpVerb: w!("runas"),
                lpFile: PCWSTR(exe.as_ptr()),
                lpParameters: PCWSTR(words.as_ptr()),
                ..Default::default()
            };
            ShellExecuteExW(&mut run)?;
            WaitForSingleObject(run.hProcess, INFINITE);
            let mut code = 0;
            let done = GetExitCodeProcess(run.hProcess, &mut code);
            let _ = CloseHandle(run.hProcess);
            done.and_then(|_| WIN32_ERROR(code).ok())
        };
        match allowed() {
            Ok(()) => note("Точный FPS разрешён", "Теперь выйдите из Windows и войдите снова.".into()),
            Err(e) if e.code() == ERROR_CANCELLED.to_hresult() => {}
            Err(e) => {
                log(format!("Право на события: {e}"));
                note("Разрешить не получилось", e.to_string());
            }
        }
    });
}

/// Выполняет просьбу `ask` с правами администратора: вносит пользователя в группу «Performance Log Users».
/// Название у группы своё в каждом языке Windows, поэтому ищем её по постоянному номеру.
pub unsafe fn allow(user: &str) -> WIN32_ERROR {
    let add = || {
        let (mut group, mut size) = ([0u8; SECURITY_MAX_SID_SIZE as usize], SECURITY_MAX_SID_SIZE);
        let group = PSID(group.as_mut_ptr() as _);
        CreateWellKnownSid(WinBuiltinPerfLoggingUsersSid, None, Some(group), &mut size)?;
        let (mut name, mut domain, mut kind) = ([0; 256], [0; 256], SID_NAME_USE::default());
        let (mut name_size, mut domain_size) = (256, 256);
        let (to, home) = (PWSTR(name.as_mut_ptr()), PWSTR(domain.as_mut_ptr()));
        LookupAccountSidW(None, group, Some(to), &mut name_size, Some(home), &mut domain_size, &mut kind)?;
        let mut member = PSID::default();
        ConvertStringSidToSidW(&HSTRING::from(user), &mut member)?;
        let who = LOCALGROUP_MEMBERS_INFO_0 { lgrmi0_sid: member };
        let added = NetLocalGroupAddMembers(None, PCWSTR(name.as_ptr()), 0, &raw const who as _, 1);
        LocalFree(Some(HLOCAL(member.0)));
        match WIN32_ERROR(added) {
            ERROR_MEMBER_IN_ALIAS => Ok(()), // он там уже есть
            other => other.ok(),
        }
    };
    add().map_or_else(|e| WIN32_ERROR::from_error(&e).unwrap_or(WIN32_ERROR(1)), |_| WIN32_ERROR(0))
}

/// Номер текущего пользователя. Подтвердить просьбу мог и другой человек — администратор.
unsafe fn whoami() -> Result<String> {
    let mut token = HANDLE::default();
    OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)?;
    let (mut user, mut size) = ([0u64; 32], 0); // TOKEN_USER и сам номер следом за ним
    let got = GetTokenInformation(token, TokenUser, Some(user.as_mut_ptr() as _), size_of_val(&user) as u32, &mut size);
    let _ = CloseHandle(token);
    got?;
    let mut text = PWSTR::null();
    ConvertSidToStringSidW((*(user.as_ptr() as *const TOKEN_USER)).User.Sid, &mut text)?;
    let sid = String::from_utf16_lossy(text.as_wide());
    LocalFree(Some(HLOCAL(text.0 as _)));
    Ok(sid)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: i64 = SEC / 1000;

    #[test]
    fn steady_game_and_its_hitches() {
        // 100 кадров в секунду 20 секунд, и на каждую сотню один кадр длится 60 мс.
        let mut times = vec![0];
        for n in 1..2000 {
            times.push(times[n - 1] + if n % 100 == 50 { 60 * MS } else { 10 * MS });
        }
        let now = *times.last().unwrap();
        let p = pace(&times, now).unwrap();
        assert!((p.fps.unwrap() - 95.2).abs() < 0.2 && (p.average - 95.2).abs() < 0.2, "{p:?}");
        assert!((p.low1 - 1000.0 / 60.0).abs() < 0.01 && p.low01 == p.low1);
        assert!((p.longest - 60.0).abs() < 0.01 && lengths(&times).len() == 1999);
        assert_eq!(pace(&times, now + 2 * SEC).unwrap(), Pace { fps: None, ..p }); // кадры давно не идут
        // Игру свернули на полминуты: худшим кадром это не считается.
        let away: Vec<_> = times.iter().map(|time| time + if *time > now / 2 { 30 * SEC } else { 0 }).collect();
        let back = pace(&away, now + 30 * SEC).unwrap();
        assert!((back.average - 95.2).abs() < 0.2 && back.longest < 61.0, "{back:?}");
        assert_eq!(pace(&[], now), None);
        assert_eq!(pace(&[5], 5), None);
    }

    #[test]
    fn the_right_frames_are_counted() {
        let start = now() - SEC / 2;
        for n in 0..50 {
            let time = start + n * 10 * MS;
            add((7, 2, 0), time + 1); // ядро видит кадры всех окон программы
            add((7, 0, 0xA), time);
            if n % 10 == 0 {
                add((7, 0, 0xB), time);
            }
            add((8, 2, 0), time);
            if n % 10 == 0 {
                add((8, 0, 0xC), time); // игра на Vulkan, а в DirectX — только её небольшое окошко
            }
        }
        add((9, 0, 1), now() - 2 * WINDOW);
        assert_eq!(times(7, start).len(), 50); // DirectX важнее ядра, главное окно важнее побочного
        assert_eq!(times(8, start + 250 * MS).len(), 25);
        let kept = || FRAMES.lock().unwrap().keys().any(|chain| chain.0 == 9);
        forget(Some((9, now() - 3 * WINDOW)));
        assert!(kept() && times(9, 0).len() == 1); // её замеряют, и закрыться она уже могла
        forget(None);
        assert!(!kept() && times(10, 0).is_empty() && times(8, 0).len() == 50);
        // Поля события: адрес цепочки и флаги, в 32-битной игре адрес короче.
        assert_eq!(chain(0, &[1, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0], true), Some(0x201));
        assert_eq!(chain(0, &[1, 2, 0, 0, 0, 0, 0, 0], false), Some(0x201));
        assert_eq!(chain(0, &[1, 2, 0, 0, 1, 0, 0, 0], false), None); // проверка, а не кадр
        assert_eq!((chain(0, &[1, 2], true), chain(2, &[], true)), (None, Some(0)));
    }
}
