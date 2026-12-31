//! Экран → NV12 → H.264, HEVC или AV1 → кольцевой буфер. На каждый выбранный экран — свой поток.
//! Кадры не покидают видеокарту: в обычную память попадает только сжатый поток.

use crate::{
    TRACKS,
    codec::Codec,
    config::Config,
    current, idle, log, note,
    ring::{SEC, Video},
};
use std::{
    collections::VecDeque,
    mem::{ManuallyDrop, replace, size_of, size_of_val, transmute_copy},
    ptr::null_mut,
    slice,
    sync::{
        Arc, LazyLock, Mutex,
        atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicUsize, Ordering::Relaxed},
    },
    thread::sleep,
    time::Duration,
};
use windows::{
    Win32::{
        Foundation::{E_FAIL, HMODULE, RECT},
        Graphics::{Direct3D::D3D_DRIVER_TYPE_UNKNOWN, Direct3D11::*, Dxgi::Common::*, Dxgi::*, Gdi::DeleteObject},
        Media::MediaFoundation::*,
        System::{
            Com::{COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree},
            Performance::*,
            Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_HIGHEST},
            Variant::VARIANT,
        },
        UI::WindowsAndMessaging::*,
    },
    core::{Error, GUID, IUnknown_Vtbl, Interface, Result},
};

/// Чего ждёт панель: 1 — один кадр прямо сейчас, 2 — все новые кадры, 4 — пока ничего. Закрыта — ноль.
pub static PANEL: AtomicU8 = AtomicU8::new(0);
/// То же для карточки уведомления: она из такого же стекла.
pub static CARD: AtomicU8 = AtomicU8::new(0);
/// Сколько кадров показал основной экран. Растёт, только пока его снимаем.
pub static SHOWN: AtomicU32 = AtomicU32::new(0);
/// Основной экран для панели: общий дескриптор текстуры, ширина, высота. None — экран сейчас не снимается.
pub static BACKDROP: Mutex<Option<(isize, u32, u32)>> = Mutex::new(None);

/// Экран, который снимается: свой поток, свой кодер, свой буфер.
pub struct Track {
    /// Имя в Windows: DISPLAY1.
    pub screen: String,
    /// Порядковый номер, если считать экраны слева направо.
    pub number: AtomicUsize,
    pub video: Mutex<Video>,
    /// Ok — что и чем снимаем, Err — почему не снимаем. Пустая причина — ещё запускаемся.
    pub status: Mutex<std::result::Result<String, String>>,
    /// Просьба сделать следующий кадр ключевым: с него начнётся файл обычной записи.
    pub cut: AtomicBool,
    /// Размер видео для действующей настройки `height`. Выбирается один раз: если игра сменит разрешение,
    /// картинка растянется под него, зато поток не прервётся и буфер не придётся выбрасывать.
    size: Mutex<Option<(u32, (u32, u32))>>,
}

impl Track {
    pub fn new(screen: &str, keep: i64) -> Self {
        let mut video = Video::new();
        video.keep = keep;
        Self {
            screen: screen.into(),
            number: AtomicUsize::new(1),
            video: Mutex::new(video),
            status: Mutex::new(Err(String::new())),
            cut: AtomicBool::new(false),
            size: Mutex::new(None),
        }
    }

    /// Экран снимается, пока он есть в TRACKS.
    pub fn alive(&self) -> bool {
        TRACKS.lock().unwrap().iter().any(|t| std::ptr::eq(&**t, self))
    }
}

/// Поток одного экрана.
pub fn run(track: Arc<Track>) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST); // игра не должна нас вытеснять
        // Экран снимает только кто-то один. Если это были мы же для панели, даём себе время его отпустить.
        sleep(Duration::from_millis(100));
        let (mut way, mut paused) = (0, false);
        while track.alive() {
            if idle() {
                // Игры нет. Кодер и захват экрана уже закрыты, а буфер ещё пригодится: вдруг повтор попросят сейчас.
                *track.status.lock().unwrap() = Err(String::new());
                paused = true;
                sleep(Duration::from_millis(200));
                continue;
            }
            if replace(&mut paused, false) {
                track.video.lock().unwrap().clear(); // между прежними кадрами и новыми была пауза
                sleep(Duration::from_millis(100));
            }
            let before = way;
            let Err(e) = record(&track, &mut way) else {
                way = 0; // с новыми настройками может заработать и то, что раньше подвело
                continue;
            };
            log(format!("{}: {e}", track.screen));
            let mut status = track.status.lock().unwrap();
            if way <= before {
                *status = Err(e.to_string());
            } else if status.is_ok() {
                *status = Err(String::new()); // остались другие способы сжатия, жаловаться рано
            }
            drop(status);
            sleep(Duration::from_millis(500));
        }
    }
}

/// Дописывает к ошибке, на каком шаге она случилась: одного кода Windows для этого мало.
pub fn at(step: &str) -> impl Fn(Error) -> Error {
    move |e| Error::new(e.code(), format!("{step}: {}", e.message()))
}

/// QueryPerformanceCounter в единицах по 100 нс — та же шкала, что у меток времени WASAPI.
pub fn now() -> i64 {
    let mut ticks = 0;
    let _ = unsafe { QueryPerformanceCounter(&mut ticks) };
    from_ticks(ticks)
}

/// Отсчёты точных часов Windows — в наши единицы времени.
pub fn from_ticks(ticks: i64) -> i64 {
    static PER_SECOND: LazyLock<i64> = LazyLock::new(|| {
        let mut per_second = 1;
        let _ = unsafe { QueryPerformanceFrequency(&mut per_second) };
        per_second
    });
    (ticks as i128 * SEC as i128 / *PER_SECOND as i128) as i64
}

pub unsafe fn video_type(subtype: &GUID, (w, h): (u32, u32), fps: u32) -> Result<IMFMediaType> {
    let pair = |a: u32, b: u32| (a as u64) << 32 | b as u64;
    let t = MFCreateMediaType()?;
    t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
    t.SetGUID(&MF_MT_SUBTYPE, subtype)?;
    t.SetUINT64(&MF_MT_FRAME_SIZE, pair(w, h))?;
    t.SetUINT64(&MF_MT_FRAME_RATE, pair(fps, 1))?;
    t.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pair(1, 1))?;
    t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
    if *subtype != MFVideoFormat_NV12 {
        // Те же цвета, что задаёт Blit::new: BT.709, 16–235.
        t.SetUINT32(&MF_MT_VIDEO_PRIMARIES, MFVideoPrimaries_BT709.0 as u32)?;
        t.SetUINT32(&MF_MT_TRANSFER_FUNCTION, MFVideoTransFunc_709.0 as u32)?;
        t.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0 as u32)?;
        t.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0 as u32)?;
    }
    Ok(t)
}

/// Снимает экран в буфер. Ok — экран больше не нужен или изменились настройки видео, Err — что-то
/// случилось: сменился режим экрана, компьютер заблокирован, перезапустился драйвер. Вызывающий
/// начинает заново, а уже накопленное в буфере остаётся.
/// `way` — с какого способа сжатия начинать. Если он не даст видео, здесь окажется номер следующего.
unsafe fn record(track: &Track, way: &mut usize) -> Result<()> {
    let cfg = &current();
    let display = displays()?.into_iter().find(|d| d.name == track.screen);
    let display = display.ok_or_else(|| Error::new(E_FAIL, "Экран отключён"))?;
    log(display.about());
    let (device, context) =
        open_device(&display.adapter, D3D11_CREATE_DEVICE_VIDEO_SUPPORT).map_err(at("Видеокарта"))?;
    // Кодер обращается к той же видеокарте из своих потоков.
    let _ = device.cast::<ID3D11Multithread>()?.SetMultithreadProtected(true);
    // Без приоритета наши копирования ждут в очереди за кадрами тяжёлой игры.
    let _ = device.cast::<IDXGIDevice>()?.SetGPUThreadPriority(7);

    let mut screen = Screen::new(&device, &context, &display).map_err(at("Захват экрана"))?;
    let size = {
        let mut size = track.size.lock().unwrap();
        if size.is_none_or(|(height, _)| height != cfg.height) {
            let (w, h) = display.size();
            *size = Some((cfg.height, cfg.video_size(w, h)));
        }
        size.unwrap().1
    };
    let (number, encoder) = open_encoder(&display.adapter, &device, size, cfg, *way).inspect_err(|_| *way = 0)?;
    let nv12 = Blit::new(&device, &context, &screen.image, encoder.size, DXGI_MODE_ROTATION_IDENTITY, true)
        .map_err(at("Видеообработка"))?;
    // Пока способ не дал видео, считаем его негодным: после ошибки кодера возьмёмся за следующий.
    let mut good = replace(way, number + 1);
    let name = &encoder.name;
    let blame = |step| move |e| at(name)(at(step)(e));

    let fps = cfg.fps as i64;
    let start = now();
    let (mut frame, mut alive, mut asked, mut running) = (0, start, 0, false);
    let mut waiting = 0; // сколько кадров кодер взял с тех пор, как в буфере последний раз копилось видео
    let mut shown = 0;
    let (mut first, mut shift) = (None, None); // время первого кадра и насколько часы кодера отстоят от наших
    let mut pictures = VecDeque::new();
    loop {
        // Аппаратный кодер сам говорит, когда ему нужен кадр и когда готов результат.
        // Программный событий не шлёт: кормим его в своём темпе.
        let event = match &encoder.events {
            None => METransformNeedInput.0 as u32,
            Some(queue) => match queue.GetEvent(MF_EVENT_FLAG_NO_WAIT) {
                Err(e) if e.code() == MF_E_NO_EVENTS_AVAILABLE => {
                    if now() - alive > 3 * SEC {
                        return Err(at(name)(Error::new(e.code(), "молчит")));
                    }
                    sleep(Duration::from_millis(1));
                    continue;
                }
                event => {
                    let event = event?;
                    event.GetStatus()?.ok().map_err(blame("событие"))?;
                    event.GetType()?
                }
            },
        };
        if event == METransformNeedInput.0 as u32 {
            if current().video() != cfg.video() || !track.alive() || idle() {
                return Ok(());
            }
            if waiting > 3 * fps + 60 {
                return Err(at(name)(Error::new(E_FAIL, "берёт кадры, но видео из них не выходит")));
            }
            // Кадр №n снимаем в момент start + n/fps. Отстали — пропускаем, а не копим задержку.
            // Кодеру время даём от начала съёмки, а не от включения компьютера: большие числа переварит не каждый.
            frame = (frame + 1).max((now() - start) * fps / SEC);
            let time = frame * SEC / fps;
            sleep(Duration::from_nanos((start + time - now()).max(0) as u64 * 100));
            screen.refresh().map_err(at("Кадр экрана")).inspect_err(|_| *way = good)?;
            let picture = next_picture(&device, &mut pictures, &encoder)?;
            nv12.run(&picture).map_err(at("Видеообработка"))?;
            context.Flush(); // иначе кодер может взять текстуру раньше, чем в ней появится картинка
            let input = encoder.input(&picture, time, SEC / fps)?;

            // Ключевые кадры кодер ставит сам каждые две секунды. Если не ставит — просим:
            // без них буфер не подрезать.
            let late = time - asked > 3 * SEC && track.video.lock().unwrap().stale();
            if (track.cut.swap(false, Relaxed) || late)
                && let Ok(api) = encoder.mft.cast::<ICodecAPI>()
            {
                asked = time;
                let _ = api.SetValue(&CODECAPI_AVEncVideoForceKeyFrame, &VARIANT::from(1u32));
            }
            encoder.mft.ProcessInput(0, &input, 0).map_err(blame("ProcessInput"))?;
            first.get_or_insert(time);
            waiting += 1;
        }
        if event == METransformHaveOutput.0 as u32 || encoder.events.is_none() {
            while let Some((time, data)) = pull(&encoder.mft).map_err(blame("ProcessOutput"))? {
                let time = time.map_err(blame("время кадра"))?;
                // Первым выходит первый кадр. Если время у него чужое, кодер считает его по-своему, и сдвиг у всех один.
                let own = time - first.unwrap_or(0);
                let time = time - *shift.get_or_insert(if own.abs() > SEC { own } else { 0 });
                if shown < 2 {
                    shown += 1; // начало потока у каждой видеокарты своё, а чужую на стол не поставишь
                    let head = &data[..data.len().min(96)];
                    log(format!("Кадр {shown}: время {time}, {} байт, {head:02x?}", data.len()));
                }
                // Одного кадра мало: видео есть, только когда в буфере копится хотя бы полсекунды.
                if track.video.lock().unwrap().push(start + time, (encoder.codec, encoder.size), data) as i64 > fps / 2
                {
                    waiting = 0;
                    if !running {
                        (running, good, *way) = (true, number, number);
                        let (w, h) = encoder.size;
                        let what = format!("{w}×{h}, {fps} к/с\n{name}");
                        log(format!("{}: снимается, {what}", track.screen));
                        *track.status.lock().unwrap() = Ok(what);
                    }
                }
                if encoder.events.is_some() {
                    break; // одно событие — один кадр
                }
            }
        }
        alive = now();
    }
}

/// Текстура для следующего кадра: самая давняя из прежних, если кодер её уже отпустил, иначе новая.
/// Больше шестнадцати не заводим: столько кадров сразу кодеры не держат.
unsafe fn next_picture(
    device: &ID3D11Device,
    ring: &mut VecDeque<ID3D11Texture2D>,
    encoder: &Encoder,
) -> Result<ID3D11Texture2D> {
    // Держит ли текстуру кто-то ещё, знает только её счётчик ссылок. Его возвращают AddRef и Release.
    let held = |t: &ID3D11Texture2D| {
        let table = &**(t.as_raw() as *const *const IUnknown_Vtbl);
        (table.AddRef)(t.as_raw());
        (table.Release)(t.as_raw()) > 1
    };
    if ring.len() < 16 && ring.front().is_none_or(held) {
        // Текстуру для видеокодера помечаем сразу, как Chrome и GStreamer: по жалобам, без этого кодер Intel Arc
        // берёт кадры и молчит. Для остальных способов пометка не нужна, а умеют её не все видеокарты.
        let reader = if encoder.manager.is_some() { D3D11_BIND_VIDEO_ENCODER } else { D3D11_BIND_SHADER_RESOURCE };
        let new = texture(device, encoder.size, DXGI_FORMAT_NV12, reader, D3D11_RESOURCE_MISC_FLAG(0));
        ring.push_front(new.map_err(at("Текстура"))?);
    }
    ring.rotate_left(1);
    Ok(ring[ring.len() - 1].clone())
}

/// Снимает основной экран только для стекла: панель или карточка на нём, а в запись он не выбран.
pub fn lens(main: String, who: &AtomicU8) {
    while who.load(Relaxed) != 0 {
        let _ = unsafe { watch(&main, who) };
        sleep(Duration::from_millis(100));
    }
}

unsafe fn watch(main: &str, who: &AtomicU8) -> Result<()> {
    let recorded = || !idle() && TRACKS.lock().unwrap().iter().any(|t| t.screen == main);
    if recorded() {
        return Ok(());
    }
    let display = displays()?.into_iter().find(|d| d.name == main);
    let display = display.ok_or_else(|| Error::from(DXGI_ERROR_NOT_FOUND))?;
    let (device, context) = open_device(&display.adapter, D3D11_CREATE_DEVICE_VIDEO_SUPPORT)?;
    let mut screen = Screen::new(&device, &context, &display)?;
    while who.load(Relaxed) != 0 && !recorded() {
        screen.refresh()?;
        sleep(Duration::from_millis(if who.load(Relaxed) & 2 != 0 { 16 } else { 50 }));
    }
    Ok(())
}

/// Подключённый экран.
pub struct Display {
    /// Имя в Windows без приставки `\\.\`: DISPLAY1. Его и храним в настройках.
    // ponytail: после перестановки кабелей имя может достаться другому экрану; тогда искать по EDID.
    pub name: String,
    /// Место на общем рабочем столе. Основной экран всегда начинается в точке (0, 0).
    rect: RECT,
    /// Видеокарта, к которой экран подключён.
    pub adapter: IDXGIAdapter1,
    output: IDXGIOutput1,
}

impl Display {
    pub fn main(&self) -> bool {
        (self.rect.left, self.rect.top) == (0, 0)
    }

    pub fn size(&self) -> (u32, u32) {
        ((self.rect.right - self.rect.left) as u32, (self.rect.bottom - self.rect.top) as u32)
    }

    /// Для журнала: размер экрана, видеокарта, версия драйвера.
    unsafe fn about(&self) -> String {
        let (w, h) = self.size();
        let output = self.output.cast::<IDXGIOutput6>().and_then(|o| o.GetDesc1());
        let hdr = output.is_ok_and(|o| o.ColorSpace == DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020);
        let card = self.adapter.GetDesc().unwrap_or_default().Description;
        let driver = self.adapter.CheckInterfaceSupport(&IDXGIDevice::IID).unwrap_or(0);
        let driver = [48, 32, 16, 0].map(|n| (driver >> n & 0xFFFF).to_string()).join(".");
        let card = String::from_utf16_lossy(&card);
        let card = card.trim_end_matches('\0');
        format!("{}: {w}×{h}{}, {card}, драйвер {driver}", self.name, if hdr { ", HDR" } else { "" })
    }
}

/// Все экраны слева направо.
pub unsafe fn displays() -> Result<Vec<Display>> {
    let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
    let mut found = vec![];
    for adapter in (0..).map_while(|i| factory.EnumAdapters1(i).ok()) {
        for output in (0..).map_while(|i| adapter.EnumOutputs(i).ok()) {
            let desc = output.GetDesc()?;
            if desc.AttachedToDesktop.as_bool() {
                let name = String::from_utf16_lossy(&desc.DeviceName);
                let name = name.trim_end_matches('\0').trim_start_matches(r"\\.\").into();
                found.push(Display {
                    name,
                    rect: desc.DesktopCoordinates,
                    adapter: adapter.clone(),
                    output: output.cast()?,
                });
            }
        }
    }
    found.sort_by_key(|d| (d.rect.left, d.rect.top));
    Ok(found)
}

pub unsafe fn open_device(
    adapter: &IDXGIAdapter1,
    extra: D3D11_CREATE_DEVICE_FLAG,
) -> Result<(ID3D11Device, ID3D11DeviceContext)> {
    let (mut device, mut context) = (None, None);
    D3D11CreateDevice(
        adapter,
        D3D_DRIVER_TYPE_UNKNOWN,
        HMODULE::default(),
        D3D11_CREATE_DEVICE_BGRA_SUPPORT | extra,
        None,
        D3D11_SDK_VERSION,
        Some(&mut device),
        None,
        Some(&mut context),
    )?;
    Ok((device.unwrap(), context.unwrap()))
}

/// Текстура, в которую можно рисовать; `reader` — кто потом будет из неё читать.
pub unsafe fn texture(
    device: &ID3D11Device,
    (width, height): (u32, u32),
    format: DXGI_FORMAT,
    reader: D3D11_BIND_FLAG,
    misc: D3D11_RESOURCE_MISC_FLAG,
) -> Result<ID3D11Texture2D> {
    let mut texture = None;
    device.CreateTexture2D(
        &D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_RENDER_TARGET.0 | reader.0) as u32,
            CPUAccessFlags: 0,
            MiscFlags: misc.0 as u32,
        },
        None,
        Some(&mut texture),
    )?;
    Ok(texture.unwrap())
}

struct Screen {
    context: ID3D11DeviceContext,
    duplication: IDXGIOutputDuplication,
    /// Место экрана на общем рабочем столе: от него отсчитывается курсор.
    origin: (i32, i32),
    fresh: bool,
    /// Своя копия экрана: на ней можно рисовать курсор, и она остаётся, когда новых кадров нет.
    image: ID3D11Texture2D,
    /// Экран стоит боком или вверх ногами: кадр в том виде, как его отдаёт видеокарта, и поворот из него в `image`.
    turned: Option<(ID3D11Texture2D, Blit)>,
    /// Только у основного экрана: копия без курсора для панели и то, по чему панель её найдёт.
    clean: Option<(ID3D11Texture2D, (isize, u32, u32))>,
}

impl Screen {
    unsafe fn new(device: &ID3D11Device, context: &ID3D11DeviceContext, display: &Display) -> Result<Self> {
        // ponytail: на HDR-экране яркие места будут пересвечены; исправить можно через DuplicateOutput1 и тонмаппинг.
        let duplication = display.output.DuplicateOutput(device)?;
        let (w, h) = display.size();
        let texture = |size, misc| texture(device, size, DXGI_FORMAT_B8G8R8A8_UNORM, D3D11_BIND_SHADER_RESOURCE, misc);
        let image = texture((w, h), D3D11_RESOURCE_MISC_GDI_COMPATIBLE)?;

        let turn = duplication.GetDesc().Rotation;
        let turned = if turn.0 > DXGI_MODE_ROTATION_IDENTITY.0 {
            let aside = turn != DXGI_MODE_ROTATION_ROTATE180;
            let raw = texture(if aside { (h, w) } else { (w, h) }, D3D11_RESOURCE_MISC_FLAG(0))?;
            let blit = Blit::new(device, context, &raw, (w, h), turn, false)?;
            Some((raw, blit))
        } else {
            None
        };
        // У панели своё устройство D3D, поэтому её копия — с общим дескриптором.
        let clean = if display.main() {
            let clean = texture((w, h), D3D11_RESOURCE_MISC_SHARED)?;
            let handle = clean.cast::<IDXGIResource>()?.GetSharedHandle()?;
            Some((clean, (handle.0 as isize, w, h)))
        } else {
            None
        };
        Ok(Self {
            context: context.clone(),
            duplication,
            origin: (display.rect.left, display.rect.top),
            fresh: true,
            image,
            turned,
            clean,
        })
    }

    /// Забирает новый кадр экрана. Если ничего не изменилось, остаётся прошлый.
    unsafe fn refresh(&mut self) -> Result<()> {
        // Просьбу об одном кадре выполняем один раз.
        let panel = if self.clean.is_some() { PANEL.fetch_and(!1, Relaxed) | CARD.fetch_and(!1, Relaxed) } else { 0 };
        // Самого первого кадра ждём, чтобы запись не начиналась с черноты.
        let timeout = if std::mem::take(&mut self.fresh) { 500 } else { 0 };
        let (mut info, mut desktop) = (DXGI_OUTDUPL_FRAME_INFO::default(), None);
        match self.duplication.AcquireNextFrame(timeout, &mut info, &mut desktop) {
            Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => {
                if panel & 1 != 0 {
                    self.show_panel();
                }
                return Ok(());
            }
            other => other?,
        }
        if self.clean.is_some() {
            SHOWN.fetch_add(info.AccumulatedFrames, Relaxed);
        }
        if let Some(desktop) = desktop {
            let desktop = desktop.cast::<ID3D11Texture2D>()?;
            if let Some((raw, turn)) = &self.turned {
                self.context.CopyResource(raw, &desktop);
                turn.run(&self.image)?;
            } else {
                self.context.CopyResource(&self.image, &desktop);
            }
            if panel & 3 != 0 {
                self.show_panel();
            }
        }
        self.duplication.ReleaseFrame()?;
        let _ = self.draw_cursor(); // без курсора кадр всё равно годен
        Ok(())
    }

    unsafe fn show_panel(&self) {
        if let Some((clean, shared)) = &self.clean {
            self.context.CopyResource(clean, &self.image);
            self.context.Flush(); // иначе устройство панели увидит кадр с опозданием
            *BACKDROP.lock().unwrap() = Some(*shared);
        }
    }

    /// Duplication отдаёт экран без курсора. В играх он обычно скрыт, и тогда здесь делать нечего.
    unsafe fn draw_cursor(&self) -> Result<()> {
        let mut cursor = CURSORINFO { cbSize: size_of::<CURSORINFO>() as u32, ..Default::default() };
        GetCursorInfo(&mut cursor)?;
        if cursor.flags != CURSOR_SHOWING {
            return Ok(());
        }
        let icon = HICON(cursor.hCursor.0);
        let mut shape = ICONINFO::default();
        GetIconInfo(icon, &mut shape)?;
        let _ = DeleteObject(shape.hbmMask.into());
        let _ = DeleteObject(shape.hbmColor.into());
        // Курсор на соседнем экране окажется за краем картинки, и там его обрежет GDI.
        let x = cursor.ptScreenPos.x - shape.xHotspot as i32 - self.origin.0;
        let y = cursor.ptScreenPos.y - shape.yHotspot as i32 - self.origin.1;
        let surface: IDXGISurface1 = self.image.cast()?;
        let drawn = DrawIconEx(surface.GetDC(false)?, x, y, icon, 0, 0, 0, None, DI_NORMAL);
        surface.ReleaseDC(None)?;
        drawn
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        if self.clean.is_some() {
            *BACKDROP.lock().unwrap() = None;
        }
    }
}

/// Перенос картинки блоком видеообработки: размер, поворот и цвет за один проход, шейдеры не нужны.
struct Blit {
    device: ID3D11VideoDevice,
    context: ID3D11VideoContext,
    enumerator: ID3D11VideoProcessorEnumerator,
    processor: ID3D11VideoProcessor,
    input: ID3D11VideoProcessorInputView,
}

impl Blit {
    unsafe fn new(
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        from: &ID3D11Texture2D,
        to: (u32, u32),
        turn: DXGI_MODE_ROTATION,
        nv12: bool,
    ) -> Result<Self> {
        let (device, context): (ID3D11VideoDevice, ID3D11VideoContext) = (device.cast()?, context.cast()?);
        let mut source = D3D11_TEXTURE2D_DESC::default();
        from.GetDesc(&mut source);
        let rate = DXGI_RATIONAL { Numerator: 60, Denominator: 1 }; // только подсказка драйверу
        let enumerator = device.CreateVideoProcessorEnumerator(&D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
            InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            InputFrameRate: rate,
            InputWidth: source.Width,
            InputHeight: source.Height,
            OutputFrameRate: rate,
            OutputWidth: to.0,
            OutputHeight: to.1,
            Usage: D3D11_VIDEO_USAGE_OPTIMAL_SPEED,
        })?;
        let processor = device.CreateVideoProcessor(&enumerator, 0)?;
        // Иначе драйвер сам «улучшает» картинку: шумодав, резкость.
        context.VideoProcessorSetStreamAutoProcessingMode(&processor, 0, false);
        if turn.0 > DXGI_MODE_ROTATION_IDENTITY.0 {
            let mut caps = D3D11_VIDEO_PROCESSOR_CAPS::default();
            enumerator.GetVideoProcessorCaps(&mut caps)?;
            if caps.FeatureCaps & D3D11_VIDEO_PROCESSOR_FEATURE_CAPS_ROTATION.0 as u32 == 0 {
                return Err(Error::new(E_FAIL, "Экран повёрнут, а видеокарта не умеет поворачивать картинку"));
            }
            // Те же углы по часовой стрелке, только нумерация на единицу меньше.
            let turn = D3D11_VIDEO_PROCESSOR_ROTATION(turn.0 - 1);
            context.VideoProcessorSetStreamRotation(&processor, 0, true, turn);
        }
        // Битовые поля: RGB 0–255 — нули; у видео матрица BT.709 (бит 2) и диапазон 16–235 (бит 4).
        let rgb = D3D11_VIDEO_PROCESSOR_COLOR_SPACE { _bitfield: 0 };
        let bt709 = D3D11_VIDEO_PROCESSOR_COLOR_SPACE { _bitfield: 1 << 2 | 1 << 4 };
        context.VideoProcessorSetStreamColorSpace(&processor, 0, &rgb);
        context.VideoProcessorSetOutputColorSpace(&processor, if nv12 { &bt709 } else { &rgb });
        let mut input = None;
        device.CreateVideoProcessorInputView(
            from,
            &enumerator,
            &D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
                ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
                ..Default::default()
            },
            Some(&mut input),
        )?;
        Ok(Self { device, context, enumerator, processor, input: input.unwrap() })
    }

    unsafe fn run(&self, to: &ID3D11Texture2D) -> Result<()> {
        let mut view = None;
        self.device.CreateVideoProcessorOutputView(
            to,
            &self.enumerator,
            &D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
                ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
                ..Default::default()
            },
            Some(&mut view),
        )?;
        let stream = D3D11_VIDEO_PROCESSOR_STREAM {
            Enable: true.into(),
            pInputSurface: transmute_copy(&self.input), // взаймы, счётчик ссылок не трогаем
            ..Default::default()
        };
        self.context.VideoProcessorBlt(&self.processor, view.as_ref(), 0, &[stream])
    }
}

/// Кодер из списка Windows. Заведённый объект надо закрыть, даже если до съёмки дело не дошло.
struct Choice(IMFActivate);

impl Drop for Choice {
    fn drop(&mut self) {
        let _ = unsafe { self.0.ShutdownObject() };
    }
}

struct Encoder {
    name: String,
    codec: Codec,
    size: (u32, u32),
    mft: IMFTransform,
    events: Option<IMFMediaEventGenerator>,
    /// Видеокарта, с которой кодер берёт текстуры. None — он ждёт кадры в обычной памяти.
    manager: Option<IMFDXGIDeviceManager>,
    _choice: Choice,
}

/// Кодер, который согласился работать, и номер этого способа. Способы идут от лучшего к худшему:
/// кодеры видеокарты (NVENC, AMF, Quick Sync) с её же текстурами; они же, но с кадрами через обычную память —
/// процессору больше работы, зато так берут все; программный кодер Windows. Первые `skip` уже подвели.
/// HEVC и AV1 пробуем только на видеокарте, а если она их не умеет, пишем в H.264.
unsafe fn open_encoder(
    adapter: &IDXGIAdapter1,
    device: &ID3D11Device,
    size: (u32, u32),
    cfg: &Config,
    skip: usize,
) -> Result<(usize, Encoder)> {
    let (mut token, mut manager) = (0, None);
    MFCreateDXGIDeviceManager(&mut token, &mut manager)?;
    manager.as_ref().unwrap().ResetDevice(device, token)?;

    // В ноутбуке бывает две видеокарты, и чужой кодер не примет наши текстуры: для них ищем только на этой.
    let here = attributes()?;
    let id = adapter.GetDesc()?.AdapterLuid;
    here.SetBlob(&MFT_ENUM_ADAPTER_LUID, slice::from_raw_parts(&raw const id as *const u8, size_of_val(&id)))?;
    // Кадр в памяти, ширина которого не кратна 16, кодер Intel дочитывает за край и падает.
    let even = (size.0 & !15, size.1);
    // Программному кодеру экран 4K не по силам, да и игре надо что-то оставить.
    let small = Config { height: 1080, ..cfg.clone() }.video_size(size.0, size.1);

    let mut number = 0;
    let ways = |codec| {
        [
            (codec, MFT_ENUM_FLAG_HARDWARE, Some(&here), size, ""),
            (codec, MFT_ENUM_FLAG_HARDWARE, None, even, ", через память"),
            (Codec::H264, MFT_ENUM_FLAG_SYNCMFT, None, small, ", программный"),
        ]
    };
    let better = if cfg.codec == Codec::H264 { vec![] } else { ways(cfg.codec)[..2].to_vec() };
    for (codec, kind, here, size, remark) in better.into_iter().chain(ways(Codec::H264)) {
        for choice in choices(codec, kind, here).unwrap_or_default() {
            if number >= skip {
                let name = choice.name() + remark;
                log(format!("Пробую {name}, {}×{}", size.0, size.1));
                match Encoder::new(choice, name.clone(), codec, size, here.and(manager.clone()), cfg) {
                    Ok(encoder) => {
                        static TOLD: AtomicBool = AtomicBool::new(false);
                        if codec != cfg.codec && !TOLD.swap(true, Relaxed) {
                            note(
                                &format!("{} не получился", cfg.codec.name()),
                                "Видеокарта его не осилила, пишу в H.264.".into(),
                            );
                        }
                        return Ok((number, encoder));
                    }
                    Err(e) => log(format!("{name}: {e}")),
                }
            }
            number += 1;
        }
    }
    Err(Error::new(E_FAIL, "Ни один кодер не дал видео. Подробности — в otkat.log рядом с программой."))
}

/// Кодеры, которые есть в системе; с `here` — только на этой видеокарте.
unsafe fn choices(codec: Codec, kind: MFT_ENUM_FLAG, here: Option<&IMFAttributes>) -> Result<Vec<Choice>> {
    let wanted = MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: format(codec) };
    let (mut list, mut count) = (null_mut(), 0);
    let flags = kind | MFT_ENUM_FLAG_SORTANDFILTER;
    MFTEnum2(MFT_CATEGORY_VIDEO_ENCODER, flags, None, Some(&wanted), here, &mut list, &mut count)?;
    if list.is_null() {
        return Ok(vec![]);
    }
    let found =
        slice::from_raw_parts_mut(list, count as usize).iter_mut().filter_map(Option::take).map(Choice).collect();
    CoTaskMemFree(Some(list as _));
    Ok(found)
}

fn format(codec: Codec) -> GUID {
    match codec {
        Codec::H264 => MFVideoFormat_H264,
        Codec::Hevc => MFVideoFormat_HEVC,
        Codec::Av1 => MFVideoFormat_AV1,
    }
}

impl Choice {
    unsafe fn name(&self) -> String {
        let mut name = [0; 128];
        let _ = self.0.GetString(&MFT_FRIENDLY_NAME_Attribute, &mut name, None);
        String::from_utf16_lossy(&name).trim_end_matches('\0').into()
    }
}

unsafe fn attributes() -> Result<IMFAttributes> {
    let mut a = None;
    MFCreateAttributes(&mut a, 1)?;
    Ok(a.unwrap())
}

impl Encoder {
    unsafe fn new(
        choice: Choice,
        name: String,
        codec: Codec,
        size: (u32, u32),
        manager: Option<IMFDXGIDeviceManager>,
        cfg: &Config,
    ) -> Result<Self> {
        let mft: IMFTransform = choice.0.ActivateObject()?;
        let mut events = None;
        if let Ok(attributes) = mft.GetAttributes()
            && attributes.GetUINT32(&MF_TRANSFORM_ASYNC).unwrap_or(0) != 0
        {
            attributes.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1)?;
            events = Some(mft.cast()?);
        }
        if let Some(manager) = &manager {
            mft.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, manager.as_raw() as usize)
                .map_err(at("SET_D3D_MANAGER"))?;
        }

        // Часть настроек действует, только если задать их до SetOutputType.
        // Чего кодер не умеет, то пропускаем: это не повод не писать вовсе.
        let bitrate = cfg.mbps * 1_000_000;
        if let Ok(api) = mft.cast::<ICodecAPI>() {
            let settings = [
                // Тот же режим у Chrome, поэтому на нём кодеры проверены лучше всего.
                (&CODECAPI_AVEncCommonRateControlMode, eAVEncCommonRateControlMode_PeakConstrainedVBR.0 as u32),
                (&CODECAPI_AVEncCommonMaxBitRate, bitrate * 2),
                (&CODECAPI_AVEncCommonMeanBitRate, bitrate),
                (&CODECAPI_AVEncMPVGOPSize, cfg.fps * 2), // клип можно начать только с ключевого кадра
                (&CODECAPI_AVEncMPVDefaultBPictureCount, 0), // без B-кадров порядок кадров = порядок показа
            ];
            // Во второй раз кодеру видеокарты режим не задаём: первый способ мог подвести как раз из-за него.
            let again = events.is_some() && manager.is_none();
            for (key, value) in settings.into_iter().skip(if again { 2 } else { 0 }) {
                let _ = api.SetValue(key, &VARIANT::from(value));
            }
        }
        let output = video_type(&format(codec), size, cfg.fps)?;
        output.SetUINT32(&MF_MT_AVG_BITRATE, bitrate)?;
        match codec {
            Codec::H264 => output.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_High.0 as u32)?,
            Codec::Hevc => output.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH265VProfile_Main_420_8.0 as u32)?,
            Codec::Av1 => {} // единственный восьмибитный профиль кодер выберет сам
        }
        mft.SetOutputType(0, &output, 0).map_err(at("SetOutputType"))?;
        let nv12 = video_type(&MFVideoFormat_NV12, size, cfg.fps)?;
        mft.SetInputType(0, &nv12, 0).map_err(at("SetInputType"))?;

        mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0).map_err(at("BEGIN_STREAMING"))?;
        mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0).map_err(at("START_OF_STREAM"))?;
        Ok(Self { name, codec, size, mft, events, manager, _choice: choice })
    }

    /// Кадр в том виде, в каком его ждёт кодер: сама текстура или её копия в обычной памяти.
    unsafe fn input(&self, picture: &ID3D11Texture2D, time: i64, duration: i64) -> Result<IMFSample> {
        let buffer = MFCreateDXGISurfaceBuffer(&ID3D11Texture2D::IID, picture, 0, false)?;
        let length = buffer.GetMaxLength()?;
        if self.manager.is_none() {
            let mut data = null_mut();
            buffer.Lock(&mut data, None, None)?;
            let copy = sample(slice::from_raw_parts(data, length as usize), time, duration);
            buffer.Unlock()?;
            return copy;
        }
        buffer.SetCurrentLength(length)?; // сначала она нулевая, и часть кодеров считает такой кадр пустым
        let input = MFCreateSample()?;
        input.AddBuffer(&buffer)?;
        input.SetSampleTime(time)?;
        input.SetSampleDuration(duration)?;
        Ok(input)
    }
}

/// Готовый кадр из кодера видео или звука и его время. None — пока ничего нет.
pub unsafe fn pull(mft: &IMFTransform) -> Result<Option<(Result<i64>, Vec<u8>)>> {
    let mut out = [MFT_OUTPUT_DATA_BUFFER::default()];
    let info = mft.GetOutputStreamInfo(0)?;
    let provides = MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0;
    if info.dwFlags & provides as u32 == 0 {
        let sample = MFCreateSample()?;
        sample.AddBuffer(&MFCreateMemoryBuffer(info.cbSize)?)?;
        out[0].pSample = ManuallyDrop::new(Some(sample));
    }
    let result = mft.ProcessOutput(0, &mut out, &mut 0);
    let [MFT_OUTPUT_DATA_BUFFER { pSample, pEvents, .. }] = out;
    let sample = ManuallyDrop::into_inner(pSample);
    drop(ManuallyDrop::into_inner(pEvents));
    match result {
        Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(None),
        Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
            mft.SetOutputType(0, &mft.GetOutputAvailableType(0, 0)?, 0)?;
            return Ok(None); // кадр придёт следующим событием
        }
        other => other?,
    }
    let sample = sample.ok_or_else(|| Error::new(E_FAIL, "пусто"))?;
    let buffer = sample.ConvertToContiguousBuffer()?;
    let (mut data, mut len) = (null_mut(), 0);
    buffer.Lock(&mut data, None, Some(&mut len))?;
    let bytes = slice::from_raw_parts(data, len as usize).to_vec();
    buffer.Unlock()?;
    Ok(Some((sample.GetSampleTime(), bytes)))
}

/// Порция звука или видео в обычной памяти.
pub unsafe fn sample(data: &[u8], time: i64, duration: i64) -> Result<IMFSample> {
    let buffer = MFCreateMemoryBuffer(data.len() as u32)?;
    let mut to = null_mut();
    buffer.Lock(&mut to, None, None)?;
    to.copy_from_nonoverlapping(data.as_ptr(), data.len());
    buffer.Unlock()?;
    buffer.SetCurrentLength(data.len() as u32)?;
    let sample = MFCreateSample()?;
    sample.AddBuffer(&buffer)?;
    sample.SetSampleTime(time)?;
    sample.SetSampleDuration(duration)?;
    Ok(sample)
}
