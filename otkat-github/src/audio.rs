//! Звук выбранных устройств и программ на общей шкале времени. В буфере четыре линии: компьютер и три микрофона.

use crate::{
    AUDIO,
    config::Config,
    current, game, idle, log, note,
    ring::{RATE, SEC, sample_at},
    windows_build,
};
use std::{
    collections::BTreeMap,
    convert::Infallible,
    mem::{ManuallyDrop, size_of},
    ptr::null_mut,
    slice,
    sync::{
        Mutex,
        atomic::{AtomicU32, Ordering::Relaxed},
        mpsc::{Sender, channel},
    },
    thread::sleep,
    time::Duration,
};
use windows::{
    Win32::{
        Devices::FunctionDiscovery::PKEY_Device_FriendlyName,
        Foundation::{CloseHandle, E_FAIL, HANDLE},
        Media::{Audio::*, KernelStreaming::*, Multimedia::KSDATAFORMAT_SUBTYPE_IEEE_FLOAT},
        System::{Com::StructuredStorage::*, Com::*, Threading::CreateEventW, Variant::VT_BLOB},
    },
    core::{Error, Interface, Ref, Result, implement},
};

/// Так в настройках записан звук игры, какой бы она ни была.
pub const GAME: &str = "game";

/// Так звук хранится: 16-битное стерео, 48 кГц. Частоту и разрядность Windows приводит к нему сама, а каналы карты
/// 5.1 или 7.1 сводим мы: что из них попадёт в запись, выбирают в настройках.
pub const FORMAT: WAVEFORMATEX = WAVEFORMATEX {
    wFormatTag: WAVE_FORMAT_PCM as u16,
    nChannels: 2,
    nSamplesPerSec: RATE as u32,
    nAvgBytesPerSec: RATE as u32 * 4,
    nBlockAlign: 4,
    wBitsPerSample: 16,
    cbSize: 0,
};

/// Сколько каналов у звуковой карты, которую сейчас пишем. Ноль — ещё неизвестно.
static CHANNELS: AtomicU32 = AtomicU32::new(0);

/// Источники, которые сейчас пишутся: микрофон ли это, имя из настроек, число каналов и самый громкий отсчёт
/// с тех пор, как его спрашивали.
static HEARD: Mutex<BTreeMap<(bool, String), (u32, f32)>> = Mutex::new(BTreeMap::new());

struct Source {
    id: String,
    /// Имя, под которым источник записан в настройках.
    key: String,
    mic: bool,
    /// 0 — компьютер, 1–3 — микрофоны по порядку. Четвёртый и дальше делят линию с третьим.
    line: usize,
    /// Где стоит каждый канал: маски SPEAKER_*. Пусто — Windows отдаёт готовое стерео.
    seats: Vec<u32>,
    /// С какой громкостью каждый канал идёт влево и вправо и какой ширины стерео, %, — всё из настроек.
    gains: Vec<[f32; 2]>,
    width: u32,
    /// Усиленное или сложенное может не поместиться, и громкое надо прижать.
    crowded: bool,
    gate: Gate,
    client: IAudioClient,
    capture: IAudioCaptureClient,
    /// Событие, которого требует Windows для звука отдельной программы. Сами мы его не ждём.
    event: HANDLE,
    next: i64,
}

/// Откуда брать звук: динамики и микрофон целиком или одна программа.
enum From {
    Device(IMMDevice, bool),
    Program(u32),
}

pub unsafe fn record() -> Result<Infallible> {
    let windows = enumerator()?;
    let mut sources: Vec<Source> = vec![];
    let mut refused = None; // при каких настройках и какой игре Windows не отдала звук отдельной программы
    loop {
        if idle() {
            sources.clear(); // съёмка стоит, и звук вместе с ней
            HEARD.lock().unwrap().clear();
            sleep(Duration::from_millis(200));
            continue;
        }
        // Раз в секунду сверяемся: выбрали другое устройство, сменили его в Windows, запустили игру.
        let cfg = current();
        let state = (cfg.sound.clone(), game::pid());
        let (programs, devices): (Vec<_>, Vec<_>) = cfg.sound.iter().cloned().partition(|s| is_program(s));
        let mut wanted = find(&windows, eRender, &devices);
        wanted.extend(find_programs(&windows, &programs, state.1, refused.as_ref() != Some(&state)));
        let speakers = wanted.len();
        wanted.extend(find(&windows, eCapture, &cfg.mic));
        sources.retain(|s| wanted.iter().any(|(id, key, _)| (id, key) == (&s.id, &s.key)));
        for (i, (id, key, from)) in wanted.into_iter().enumerate() {
            // Одно устройство могли выбрать дважды: по имени и как выбранное в Windows.
            if !sources.iter().any(|s| s.id == id) {
                let program = matches!(from, From::Program(_));
                match Source::open(from, id.clone(), key, i >= speakers) {
                    Ok(source) => sources.push(source),
                    Err(e) if program => {
                        refused = Some(state.clone());
                        note("Отдельно звук программы не пишется", format!("Записываю весь звук. {e}"));
                    }
                    Err(e) => log(format!("Звук, {id}: {e}")),
                }
            }
        }
        sources.iter_mut().for_each(|s| s.tune(&cfg));
        HEARD.lock().unwrap().retain(|(mic, key), _| sources.iter().any(|s| (s.mic, &s.key) == (*mic, key)));
        for _ in 0..100 {
            sleep(Duration::from_millis(10));
            sources.retain_mut(|s| s.drain().is_ok()); // отключённое устройство уходит, вернётся — откроем
        }
    }
}

/// Программа это или устройство.
pub fn is_program(name: &str) -> bool {
    name == GAME || name.to_lowercase().ends_with(".exe")
}

/// Умеет ли Windows отдавать звук одной программы: с версии 10 2004.
pub fn knows_programs() -> bool {
    windows_build() >= 19041
}

/// Программы, которые сейчас открыли звук: имя файла и номер процесса.
pub fn programs() -> Vec<(String, u32)> {
    unsafe { enumerator().and_then(|windows| sessions(&windows)).unwrap_or_default() }
}

unsafe fn sessions(windows: &IMMDeviceEnumerator) -> Result<Vec<(String, u32)>> {
    let mut found = vec![];
    for (_, device) in devices(windows, eRender)? {
        let list = device.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None)?.GetSessionEnumerator()?;
        for i in 0..list.GetCount()? {
            let session: IAudioSessionControl2 = list.GetSession(i)?.cast()?;
            // Нулевой процесс — это системные звуки, а сами мы только слушаем.
            let pid = session.GetProcessId().unwrap_or(0);
            if pid != 0
                && pid != std::process::id()
                && let Some(path) = game::path(pid)
            {
                found.push((game::exe(&path), pid));
            }
        }
    }
    found.sort();
    found.dedup();
    Ok(found)
}

/// Выбранные программы, которые сейчас запущены. Пока игры нет или Windows отказывается отдавать звук программ,
/// пишем весь: повтор без звука хуже, чем повтор с лишним звуком.
unsafe fn find_programs(
    windows: &IMMDeviceEnumerator,
    selected: &[String],
    game: Option<u32>,
    works: bool,
) -> Vec<(String, String, From)> {
    if selected.is_empty() {
        return vec![];
    }
    if !works || !knows_programs() || game.is_none() && selected.iter().any(|s| s == GAME) {
        return find(windows, eRender, &["1".into()]);
    }
    let named = |exe: &String| selected.iter().any(|s| s.eq_ignore_ascii_case(exe));
    let game = game.filter(|_| selected.iter().any(|s| s == GAME)).map(|pid| (GAME.to_string(), pid));
    let others = sessions(windows).unwrap_or_default().into_iter().filter(|(exe, _)| named(exe));
    let mut found: Vec<_> = others.filter(|(_, pid)| game.as_ref().is_none_or(|g| g.1 != *pid)).collect();
    found.extend(game);
    found.sort_by_key(|(_, pid)| *pid);
    found.dedup_by_key(|(_, pid)| *pid);
    found.into_iter().map(|(key, pid)| (format!("программа {pid}"), key, From::Program(pid))).collect()
}

/// Число каналов источника и его громкость с прошлого вопроса, 0…1. None — сейчас он не пишется.
pub fn heard(mic: bool, key: &str) -> Option<(u32, f32)> {
    let mut all = HEARD.lock().unwrap();
    let (_, found) = all.iter_mut().find(|((kind, name), _)| *kind == mic && name.eq_ignore_ascii_case(key))?;
    Some((found.0, std::mem::take(&mut found.1)))
}

/// Строки для выбора источников: что записать в настройки и что показать.
/// Выбранные, но отключённые устройства остаются в списке, чтобы их можно было убрать.
pub fn choices(flow: EDataFlow, selected: &[String]) -> Vec<(String, String)> {
    let (now, mut names) = unsafe {
        let Ok(windows) = enumerator() else {
            return vec![];
        };
        let now = windows.GetDefaultAudioEndpoint(flow, eConsole).and_then(|d| name(&d));
        (now, devices(&windows, flow).unwrap_or_default().into_iter().map(|d| d.0).collect::<Vec<_>>())
    };
    names.sort();
    names.dedup(); // тёзки включаются вместе, хватит одной строки
    let now = now.map_or("Как в Windows".into(), |n| format!("Как в Windows: {n}"));
    let lost = selected.iter().filter(|s| *s != "1" && !names.contains(s) && !is_program(s));
    let lost: Vec<_> = lost.map(|s| (s.clone(), format!("{s} (не подключено)"))).collect();
    let mut rows = vec![("1".to_string(), now)];
    rows.extend(names.into_iter().map(|n| (n.clone(), n)));
    rows.extend(lost);
    rows
}

unsafe fn enumerator() -> Result<IMMDeviceEnumerator> {
    CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
}

/// Выбранные устройства, которые сейчас подключены.
unsafe fn find(windows: &IMMDeviceEnumerator, flow: EDataFlow, selected: &[String]) -> Vec<(String, String, From)> {
    let mut found = vec![];
    if selected.iter().any(|s| s == "1") {
        found.extend(windows.GetDefaultAudioEndpoint(flow, eConsole).map(|device| ("1".to_string(), device)));
    }
    if selected.iter().any(|s| s != "1") {
        // ponytail: ищем по имени. Два одинаковых микрофона включатся оба; различать — по GetId.
        let all = devices(windows, flow).unwrap_or_default();
        found.extend(all.into_iter().filter(|(name, _)| selected.contains(name)));
    }
    let source = |(key, device)| Some((id(&device).ok()?, key, From::Device(device, flow == eRender)));
    found.into_iter().filter_map(source).collect()
}

unsafe fn devices(windows: &IMMDeviceEnumerator, flow: EDataFlow) -> Result<Vec<(String, IMMDevice)>> {
    let list = windows.EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE)?;
    Ok((0..list.GetCount()?)
        .filter_map(|i| {
            let device = list.Item(i).ok()?;
            Some((name(&device).ok()?, device))
        })
        .collect())
}

/// Имя, как в настройках звука Windows: «Динамики (Realtek Audio)».
unsafe fn name(device: &IMMDevice) -> Result<String> {
    let name = device.OpenPropertyStore(STGM_READ)?.GetValue(&PKEY_Device_FriendlyName)?.to_string();
    Ok(name.replace('|', "/").trim().into()) // чертой в otkat.ini разделяются имена
}

unsafe fn id(device: &IMMDevice) -> Result<String> {
    let id = device.GetId()?;
    let text = String::from_utf16_lossy(id.as_wide());
    CoTaskMemFree(Some(id.0 as _));
    Ok(text)
}

/// Windows отдаёт звук программы не сразу, а через вызов этого объекта.
#[implement(IActivateAudioInterfaceCompletionHandler)]
struct Ready(Sender<()>);

impl IActivateAudioInterfaceCompletionHandler_Impl for Ready_Impl {
    fn ActivateCompleted(&self, _: Ref<IActivateAudioInterfaceAsyncOperation>) -> Result<()> {
        let _ = self.0.send(());
        Ok(())
    }
}

/// Звук одной программы и всех, кого она запустила.
unsafe fn program(pid: u32) -> Result<IAudioClient> {
    let mut what = AUDIOCLIENT_ACTIVATION_PARAMS {
        ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
        Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
            ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                TargetProcessId: pid,
                ProcessLoopbackMode: PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE,
            },
        },
    };
    // Без ManuallyDrop деструктор попытался бы освободить `what`, а она на стеке.
    let blob = BLOB { cbSize: size_of::<AUDIOCLIENT_ACTIVATION_PARAMS>() as u32, pBlobData: &raw mut what as _ };
    let what = ManuallyDrop::new(PROPVARIANT {
        Anonymous: PROPVARIANT_0 {
            Anonymous: ManuallyDrop::new(PROPVARIANT_0_0 {
                vt: VT_BLOB,
                Anonymous: PROPVARIANT_0_0_0 { blob },
                ..Default::default()
            }),
        },
    });
    let (done, wait) = channel();
    let handler: IActivateAudioInterfaceCompletionHandler = Ready(done).into();
    let path = VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK;
    let order = ActivateAudioInterfaceAsync(path, &IAudioClient::IID, Some(&*what), &handler)?;
    wait.recv_timeout(Duration::from_secs(3)).map_err(|_| Error::new(E_FAIL, "Windows не ответила"))?;
    let (mut result, mut client) = (E_FAIL, None);
    order.GetActivateResult(&mut result, &mut client)?;
    result.ok()?;
    client.ok_or_else(|| Error::from(E_FAIL))?.cast()
}

/// Формат, в котором звуковая карта играет: число каналов и где они стоят.
unsafe fn native(client: &IAudioClient, key: &str) -> Option<(u16, u32)> {
    let format = client.GetMixFormat().ok()?;
    let extended = (*format).wFormatTag == WAVE_FORMAT_EXTENSIBLE as u16;
    let mask = if extended { (*(format as *const WAVEFORMATEXTENSIBLE)).dwChannelMask } else { 0 };
    let (count, rate, bits) = ((*format).nChannels, (*format).nSamplesPerSec, (*format).wBitsPerSample);
    CoTaskMemFree(Some(format as _));
    log(format!("Звук «{key}»: каналов {count}, расположение {mask:#x}, {rate} Гц, {bits} бит"));
    Some((count, mask))
}

/// Тот же звук, что в `FORMAT`, но все каналы по отдельности и дробными числами.
fn separate(count: u16, mask: u32) -> WAVEFORMATEXTENSIBLE {
    WAVEFORMATEXTENSIBLE {
        Format: WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_EXTENSIBLE as u16,
            nChannels: count,
            nSamplesPerSec: FORMAT.nSamplesPerSec,
            nAvgBytesPerSec: FORMAT.nSamplesPerSec * count as u32 * 4,
            nBlockAlign: count * 4,
            wBitsPerSample: 32,
            cbSize: (size_of::<WAVEFORMATEXTENSIBLE>() - size_of::<WAVEFORMATEX>()) as u16,
        },
        Samples: WAVEFORMATEXTENSIBLE_0 { wValidBitsPerSample: 32 },
        dwChannelMask: mask,
        SubFormat: KSDATAFORMAT_SUBTYPE_IEEE_FLOAT,
    }
}

const SIDE: f32 = std::f32::consts::FRAC_1_SQRT_2;

/// С какой громкостью канал идёт влево и вправо. `channels` — как в настройках: 0 — все, 1 — передние и центр,
/// 2 — только передние. Сабвуфер не берём никогда: бас есть и в остальных каналах, а с ним звук бубнит.
fn gains(speaker: u32, channels: u32) -> [f32; 2] {
    match speaker {
        SPEAKER_FRONT_LEFT => [1.0, 0.0],
        SPEAKER_FRONT_RIGHT => [0.0, 1.0],
        SPEAKER_FRONT_CENTER if channels < 2 => [SIDE, SIDE],
        SPEAKER_BACK_LEFT | SPEAKER_SIDE_LEFT if channels == 0 => [SIDE, 0.0],
        SPEAKER_BACK_RIGHT | SPEAKER_SIDE_RIGHT if channels == 0 => [0.0, SIDE],
        SPEAKER_BACK_CENTER if channels == 0 => [0.5, 0.5],
        _ => [0.0, 0.0],
    }
}

/// То же для входов микрофона. `input` — как в настройках: 0 — как есть, 1 — все в оба уха, дальше — один вход.
fn inputs(count: usize, input: u32) -> Vec<[f32; 2]> {
    let one = |i: usize| match input {
        0 if i > 1 => [SIDE, SIDE],
        0 => [(i == 0) as u8 as f32, (i == 1) as u8 as f32],
        // У пары каналов часто один и тот же голос, и вместе они были бы вдвое громче. У карты с многими входами
        // остальные обычно молчат.
        1 => [if count == 2 { 0.5 } else { 1.0 }; 2],
        n => [(i + 2 == n as usize) as u8 as f32; 2],
    };
    (0..count).map(one).collect()
}

/// Приглушает микрофон, пока в него не говорят.
#[derive(Default)]
struct Gate {
    /// Что громче, то речь. Ноль — не глушить.
    threshold: f32,
    /// Насколько открыт сейчас, 0…1, и сколько отсчётов ещё не закрываться.
    open: f32,
    hold: i64,
}

impl Gate {
    fn pass(&mut self, sound: &mut [[f32; 2]]) {
        if self.threshold == 0.0 || sound.is_empty() {
            return;
        }
        let power: f32 = sound.iter().map(|[l, r]| l * l + r * r).sum();
        if (power / 2.0 / sound.len() as f32).sqrt() > self.threshold {
            self.hold = RATE * 3 / 10; // паузы между словами не режем
        }
        // Открываем за пять миллисекунд, чтобы не съесть начало слова, закрываем за сто пятьдесят, без щелчка.
        let step = if self.hold > 0 { 1.0 / 240.0 } else { -1.0 / 7200.0 };
        self.hold -= sound.len() as i64;
        for frame in sound {
            self.open = (self.open + step).clamp(0.0, 1.0);
            *frame = frame.map(|v| v * self.open);
        }
    }
}

/// Ширина стерео: разницу между левым и правым усиливает или убирает, общее не трогает.
fn widen([l, r]: [f32; 2], width: u32) -> [f32; 2] {
    let (middle, side) = ((l + r) / 2.0, (l - r) / 2.0 * width as f32 / 100.0);
    [middle + side, middle - side]
}

/// Громкое слегка прижимает: сложенные каналы могут не поместиться, а обрезанный верх хрипит.
fn fit(v: f32) -> i16 {
    const KNEE: f32 = 0.8;
    let loud = v.abs();
    let loud = if loud > KNEE { KNEE + (1.0 - KNEE) * ((loud - KNEE) / (1.0 - KNEE)).tanh() } else { loud };
    (loud.copysign(v) * i16::MAX as f32) as i16
}

/// Что за звуковая карта сейчас пишется, словами для настроек.
pub fn layout() -> String {
    match CHANNELS.load(Relaxed) {
        0 => "Карту узнаем, когда начнётся съёмка.".into(),
        1 => "Сейчас 1 канал, моно.".into(),
        2 => "Сейчас 2 канала: тыловых и центра нет.".into(),
        6 => "Сейчас 6 каналов, 5.1.".into(),
        8 => "Сейчас 8 каналов, 7.1.".into(),
        n => format!("Сейчас каналов: {n}."),
    }
}

impl Source {
    unsafe fn open(from: From, id: String, key: String, mic: bool) -> Result<Self> {
        let convert = AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
        let activate = || -> Result<(IAudioClient, u32)> {
            Ok(match &from {
                From::Device(device, speakers) => {
                    (device.Activate(CLSCTX_ALL, None)?, if *speakers { AUDCLNT_STREAMFLAGS_LOOPBACK } else { 0 })
                }
                From::Program(pid) => {
                    (program(*pid)?, AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_EVENTCALLBACK)
                }
            })
        };
        let (mut client, flags) = activate()?;
        // Программа играет столько же каналов, сколько у карты, но сама Windows об этом не скажет.
        let card = match &from {
            From::Device(..) => native(&client, &key),
            From::Program(_) => enumerator()
                .and_then(|windows| windows.GetDefaultAudioEndpoint(eRender, eConsole))
                .and_then(|device| device.Activate(CLSCTX_ALL, None))
                .ok()
                .and_then(|client| native(&client, &key)),
        };
        if let (false, Some((count, _))) = (mic, card) {
            CHANNELS.store(count as u32, Relaxed);
        }
        let mut seats = vec![];
        if let Some((count, mask)) = card
            && count > 2
            && (mic || mask.count_ones() == count as u32)
        {
            let format = separate(count, mask);
            match client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags | convert, SEC, 0, &format.Format, None) {
                Ok(()) if mic => seats = vec![0; count as usize], // у входов мест нет, у них номера
                Ok(()) => seats = (0..32).map(|bit| 1 << bit).filter(|speaker| mask & speaker != 0).collect(),
                Err(e) => {
                    log(format!("Каналы по отдельности не пишутся, сводит Windows: {e}"));
                    client = activate()?.0; // после отказа нужен новый
                }
            }
        }
        if seats.is_empty() {
            client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags | convert, SEC, 0, &FORMAT, None)?;
        }
        let capture = client.GetService()?;
        let channels = card.map_or(2, |(count, _)| count as u32);
        HEARD.lock().unwrap().insert((mic, key.clone()), (channels, 0.0));
        let mut source = Self {
            id,
            key,
            mic,
            line: 0,
            seats,
            gains: vec![], // это и дальше заполнит tune
            width: 100,
            crowded: false,
            gate: Gate::default(),
            client,
            capture,
            event: HANDLE::default(),
            next: 0,
        };
        if flags & AUDCLNT_STREAMFLAGS_EVENTCALLBACK != 0 {
            source.event = CreateEventW(None, false, false, None)?;
            source.client.SetEventHandle(source.event)?;
        }
        source.client.Start()?;
        Ok(source)
    }

    /// Берёт из настроек всё, что относится к этому источнику.
    fn tune(&mut self, cfg: &Config) {
        let own = cfg.tune(self.mic, &self.key);
        let count = self.seats.len().max(2);
        self.gains = match self.mic {
            true => inputs(count, own.input),
            false if self.seats.is_empty() => inputs(2, 0),
            false => self.seats.iter().map(|seat| gains(*seat, cfg.channels)).collect(),
        };
        let volume = own.volume as f32 / 100.0;
        self.gains.iter_mut().for_each(|gain| *gain = gain.map(|v| v * volume));
        self.width = if self.mic { 100 } else { cfg.width };
        let most = |side: usize| self.gains.iter().map(|gain| gain[side]).sum::<f32>();
        self.crowded = most(0).max(most(1)) > 1.0 || self.width > 100;
        // Порог сравниваем уже с усиленным звуком, поэтому и сам усиливаем: от громкости он не зависит.
        self.gate.threshold = [0.0, 0.0018, 0.0056, 0.018][own.gate as usize] * volume; // −55, −45 и −35 дБ
        let place = cfg.mic.iter().position(|name| *name == self.key).unwrap_or(0);
        self.line = if self.mic { 1 + place.min(2) } else { 0 };
    }

    /// Сводит пакет в стерео по настройкам.
    unsafe fn stereo(&mut self, data: *const u8, frames: usize) -> Vec<[i16; 2]> {
        let mix = |frame: &[f32]| {
            let sum = |side: usize| frame.iter().zip(&self.gains).map(|(v, gain)| v * gain[side]).sum::<f32>();
            widen([sum(0), sum(1)], self.width)
        };
        let mut sound: Vec<_> = if self.seats.is_empty() {
            let pcm = slice::from_raw_parts(data as *const [i16; 2], frames);
            pcm.iter().map(|frame| mix(&frame.map(|v| v as f32 / i16::MAX as f32))).collect()
        } else {
            let pcm = slice::from_raw_parts(data as *const f32, frames * self.seats.len());
            pcm.chunks_exact(self.seats.len()).map(mix).collect()
        };
        // Громкость меряем до шумоподавления: по ней его и подбирают.
        let loudest = sound.iter().flatten().fold(0.0f32, |most, v| most.max(v.abs()));
        if let Some(heard) = HEARD.lock().unwrap().get_mut(&(self.mic, self.key.clone())) {
            heard.1 = heard.1.max(loudest);
        }
        self.gate.pass(&mut sound);
        let whole = |v: f32| (v * i16::MAX as f32).round() as i16;
        sound.into_iter().map(|frame| frame.map(if self.crowded { fit } else { whole })).collect()
    }

    unsafe fn drain(&mut self) -> Result<()> {
        while self.capture.GetNextPacketSize()? > 0 {
            let (mut data, mut frames, mut flags, mut time) = (null_mut(), 0, 0, 0);
            self.capture.GetBuffer(&mut data, &mut frames, &mut flags, None, Some(&mut time))?;
            // Пакеты кладём встык. Часы звуковой карты и компьютера чуть расходятся, поэтому
            // сверяемся с меткой времени, но сдвигаем, только если набежало больше 50 мс.
            let at = sample_at(time as i64);
            if flags & AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR.0 as u32 == 0 && (at - self.next).abs() > RATE / 20 {
                self.next = at;
            }
            if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 == 0 {
                let pcm = self.stereo(data, frames as usize);
                AUDIO.lock().unwrap()[self.line].mix(self.next, &pcm);
            }
            self.next += frames as i64;
            self.capture.ReleaseBuffer(frames)?;
        }
        Ok(())
    }
}

impl Drop for Source {
    fn drop(&mut self) {
        unsafe {
            let _ = self.client.Stop();
            if !self.event.is_invalid() {
                let _ = CloseHandle(self.event);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channels_and_width() {
        // 7.1: звук слева спереди, в сабвуфере и слева сбоку.
        let seats = [SPEAKER_FRONT_LEFT, SPEAKER_LOW_FREQUENCY, SPEAKER_SIDE_LEFT, SPEAKER_FRONT_CENTER];
        let left = |channels| seats.map(|seat| gains(seat, channels)[0]);
        assert_eq!((left(0)[0], left(0)[1]), (1.0, 0.0));
        assert!(left(0)[2] > 0.7 && left(1)[2] == 0.0 && left(1)[3] > 0.7);
        assert_eq!(left(2), [1.0, 0.0, 0.0, 0.0]);
        assert_eq!(gains(SPEAKER_SIDE_LEFT, 0)[1], 0.0); // левое не попадает вправо
        let wide = |width| widen([0.5, 0.25], width);
        assert_eq!((wide(100), wide(0), wide(200)), ([0.5, 0.25], [0.375; 2], [0.625, 0.125]));
        assert_eq!((fit(0.0), fit(0.5), fit(-0.5)), (0, 16383, -16383));
        // Карта с двумя входами, микрофон во втором.
        assert_eq!((inputs(2, 0), inputs(2, 3)), (vec![[1.0, 0.0], [0.0, 1.0]], vec![[0.0; 2], [1.0; 2]]));
        assert_eq!((inputs(2, 1), inputs(4, 5)[3], inputs(4, 9)), (vec![[0.5; 2]; 2], [1.0; 2], vec![[0.0; 2]; 4]));
        assert!(fit(3.0) > 32700 && fit(-3.0) < -32700 && fit(0.9) > fit(0.85)); // громкое не обрезано
    }

    #[test]
    fn gate_closes_in_silence_and_keeps_words() {
        let mut gate = Gate { threshold: 0.01, ..Default::default() };
        let mut packet = |level: f32| {
            let mut sound = [[level; 2]; 480];
            gate.pass(&mut sound);
            sound[479][0]
        };
        assert_eq!(packet(0.005), 0.0); // шум
        assert_eq!(packet(0.1), 0.1); // речь: к концу первых десяти миллисекунд уже слышна вся
        assert!((0..29).all(|_| packet(0.005) == 0.005)); // пауза между словами
        assert_eq!((0..40).map(|_| packet(0.005)).last(), Some(0.0));
        let mut off = [[0.001; 2]; 10];
        Gate::default().pass(&mut off);
        assert_eq!(off, [[0.001; 2]; 10]);
    }
}
