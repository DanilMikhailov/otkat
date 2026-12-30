//! Что и когда писать на диск: повтор из буфера и обычная запись.
//! Обе берут одни и те же сжатые кадры, поэтому обычная запись видеокарту почти не нагружает.

use crate::words::tr;
use crate::{
    CONFIG, RECORDING, SAVING, TRACKS, beep,
    chime::{self, Tune},
    clip::{Clip, Saved},
    clips, clock, fail, folder, game, idle,
    ring::{Format, Packet, SEC},
    settings::megabytes,
    share, status, tell,
    toast::Kind,
    video::{Track, now},
};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
    thread::{self, JoinHandle, sleep},
    time::Duration,
};
use windows::{
    Win32::{
        Foundation::E_FAIL,
        Storage::FileSystem::GetDiskFreeSpaceExW,
        System::{Com::*, SystemInformation::GetLocalTime},
    },
    core::{Error, HSTRING, Result},
};

/// Когда на диске остаётся меньше, обычная запись сама заканчивается: без места файл не закрыть.
const RESERVE: u64 = 500_000_000;
/// После такой паузы (сон, блокировка) обычная запись продолжается в новом файле.
const BREAK: i64 = 10 * SEC;

/// Идёт обычная запись или дописываются её последние кадры: съёмку останавливать нельзя.
pub static FOLLOWING: AtomicBool = AtomicBool::new(false);
/// Файлы, сохранённые последними.
pub static LAST: Mutex<Vec<Saved>> = Mutex::new(Vec::new());
/// Когда ставили метки.
static MARKS: Mutex<Vec<i64>> = Mutex::new(Vec::new());
/// Потоки, которые сейчас пишут файлы.
static THREADS: Mutex<Vec<JoinHandle<()>>> = Mutex::new(Vec::new());

fn spawn(work: impl FnOnce() + Send + 'static) {
    let mut threads = THREADS.lock().unwrap();
    threads.retain(|t| !t.is_finished());
    threads.push(thread::spawn(|| {
        let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        work();
    }));
}

/// Заканчивает обычную запись и ждёт, пока закроются все файлы: недописанный MP4 не откроется.
pub fn finish() {
    RECORDING.store(0, Relaxed);
    let threads = std::mem::take(&mut *THREADS.lock().unwrap());
    for thread in threads {
        let _ = thread.join();
    }
}

/// Отмечает этот момент. Метка попадёт и в обычную запись, и в повтор, если они его захватят.
pub fn mark() {
    if TRACKS.lock().unwrap().iter().all(|t| t.video.lock().unwrap().length() == 0) {
        return refuse("Метка не поставлена");
    }
    MARKS.lock().unwrap().push(now());
    chime::play(Tune::Mark);
}

/// Метки между двумя моментами, в секундах от первого.
pub fn marks(from: i64, to: i64) -> Vec<f64> {
    let marks = MARKS.lock().unwrap();
    marks.iter().filter(|mark| (from..to).contains(*mark)).map(|mark| (mark - from) as f64 / SEC as f64).collect()
}

/// Сохраняет повтор: последние `last` единиц времени из каждого буфера, по файлу на экран.
pub fn save(last: i64) {
    if SAVING.load(Relaxed) {
        return;
    }
    let tracks = TRACKS.lock().unwrap().clone();
    let clips: Vec<_> = tracks
        .into_iter()
        .map(|t| (t.video.lock().unwrap().snapshot(last), t.clone()))
        .filter(|((_, frames), _)| !frames.is_empty())
        .collect();
    if clips.is_empty() {
        return refuse("Сохранять пока нечего");
    }
    SAVING.store(true, Relaxed);
    tell(Kind::Busy, "Сохраняю повтор…", String::new(), None);
    let folder = folder();
    spawn(move || {
        let (mut done, mut trouble) = (vec![], None);
        for ((format, frames), track) in clips {
            match unsafe { write(&folder, format, &frames, &track) } {
                Ok((saved, mute)) => {
                    done.push(saved);
                    trouble = trouble.or(mute);
                }
                Err(e) => trouble = Some(e),
            }
        }
        report(["Повтор сохранён", "Повтор сохранён не весь", "Повтор не сохранился"], &done, trouble);
        SAVING.store(false, Relaxed);
        clips::tidy();
        if CONFIG.lock().unwrap().shrink && !done.is_empty() {
            share::shrink(done, false);
        }
    });
}

unsafe fn write(
    folder: &Path,
    format: Format,
    frames: &[Arc<Packet>],
    track: &Track,
) -> Result<(Saved, Option<Error>)> {
    let mut clip = create(folder, "", track, format, frames[0].time, false)?;
    let written = frames.iter().try_for_each(|frame| clip.push(frame));
    let saved = clip.saved.clone();
    let closed = clip.finish();
    match written.and(closed) {
        Ok(mute) => Ok((saved, mute)),
        Err(e) => {
            let _ = fs::remove_file(saved.path);
            Err(e)
        }
    }
}

/// Начинает обычную запись или заканчивает её.
pub fn record() {
    if RECORDING.swap(0, Relaxed) != 0 {
        return; // поток записи увидит это сам и закроет файлы
    }
    // Экран, который ещё запускается, подождём, а сломанный не мешает писать остальные.
    let broken = |t: &Arc<Track>| t.status.lock().unwrap().as_ref().is_err_and(|why| !why.is_empty());
    if TRACKS.lock().unwrap().iter().all(broken) {
        return refuse("Запись не началась");
    }
    chime::play(Tune::Start);
    let hint = match CONFIG.lock().unwrap().record.as_str() {
        "" => String::new(),
        key => format!("{key} — остановить"),
    };
    tell(Kind::Record, "Идёт запись", hint, None);
    let quiet = if chime::VOLUME.load(Relaxed) > 0 { chime::START * 1.15 } else { 0.0 };
    let began = now() + (quiet * SEC as f32) as i64; // пусть сигнал отзвучит, чтобы не попасть в файл
    FOLLOWING.store(true, Relaxed);
    RECORDING.store(began, Relaxed);
    let folder = folder();
    spawn(move || {
        let (done, mut trouble) = unsafe { follow(began, &folder) };
        // Могла закончиться и сама. А если за это время начали новую, съёмка ещё нужна.
        let _ = RECORDING.compare_exchange(began, 0, Relaxed, Relaxed);
        FOLLOWING.store(RECORDING.load(Relaxed) != 0, Relaxed);
        if done.is_empty() {
            trouble.get_or_insert(Error::new(E_FAIL, "За это время не пришло ни одного кадра."));
        }
        report(["Запись сохранена", "Запись сохранена не вся", "Запись не сохранилась"], &done, trouble);
    });
}

fn refuse(title: &str) {
    beep(false);
    let why = match status() {
        _ if idle() => "Вне игры съёмка стоит. Снимать всегда можно в настройках, в разделе «Игры».".into(),
        Ok(_) => "Съёмка экрана только началась.".into(),
        Err(why) if why.is_empty() => "Съёмка экрана ещё запускается.".into(),
        Err(why) => format!("Экран не снимается. {why}"),
    };
    fail(title, why);
}

fn size_of_file(path: &Path) -> String {
    megabytes(fs::metadata(path).map_or(0, |m| m.len()))
}

/// Звук — единственный сигнал, который заметен в полноэкранной игре.
fn report([whole, partly, nothing]: [&str; 3], done: &[Saved], trouble: Option<Error>) {
    beep(trouble.is_none());
    let names: Vec<_> = done.iter().map(|s| s.path.file_name().unwrap_or_default().to_string_lossy()).collect();
    let names = names.join("\n");
    match trouble {
        None => {
            let about = match done {
                [one] => format!("{names}\n{}, {}", clock(one.seconds as i64), size_of_file(&one.path)),
                _ => names,
            };
            tell(Kind::Done, whole, about, done.last().map(|saved| saved.path.clone()));
        }
        Some(e) if names.is_empty() => fail(nothing, e.to_string()),
        Some(e) => fail(partly, format!("{e}\n{names}")),
    }
    if !done.is_empty() {
        *LAST.lock().unwrap() = done.into();
    }
}

/// Экран в обычной записи.
struct Part {
    track: Arc<Track>,
    file: Option<Clip>,
    /// Номер следующего кадра. None — ещё ищем ключевой, с которого начать.
    next: Option<usize>,
    /// Время последнего взятого кадра.
    last: i64,
}

/// Перекладывает новые кадры из буферов в файлы, пока запись не остановят.
/// Возвращает готовые файлы и причину, если запись закончилась не по просьбе.
unsafe fn follow(began: i64, folder: &Path) -> (Vec<Saved>, Option<Error>) {
    let (mut parts, mut done): (Vec<Part>, _) = (vec![], vec![]);
    let (mut trouble, mut end) = (None, i64::MAX);
    sleep(Duration::from_nanos((began - now()).max(0) as u64 * 100));
    for track in TRACKS.lock().unwrap().iter() {
        track.cut.store(true, Relaxed);
    }
    loop {
        sleep(Duration::from_millis(200));
        if end == i64::MAX {
            if free_space(folder) < RESERVE {
                trouble = Some(Error::new(E_FAIL, "На диске почти не осталось места."));
            }
            if trouble.is_some() || RECORDING.load(Relaxed) != began {
                end = now();
            }
        }
        // Экран могли добавить и посреди записи.
        for track in TRACKS.lock().unwrap().iter().filter(|_| end == i64::MAX) {
            if !parts.iter().any(|p| Arc::ptr_eq(&p.track, track)) {
                parts.push(Part { track: track.clone(), file: None, next: None, last: 0 });
            }
        }
        // Звук приходит чуть позже картинки, поэтому держимся на треть секунды позади.
        let until = end.min(now() - SEC / 3);
        parts.retain_mut(|part| {
            let mut keep = part.track.alive(); // экран отключили или сняли с записи — его файл закончен
            if let Err(e) = part.take(began, until, folder, &mut done) {
                trouble.get_or_insert(e);
                keep = false;
            }
            if !keep && let Err(e) = part.close(&mut done) {
                trouble.get_or_insert(e);
            }
            keep
        });
        // Кодер отдаёт кадры с задержкой: ждём последние, но не вечно.
        let whole = parts.iter().all(|p| p.track.video.lock().unwrap().newest().is_some_and(|t| t >= end));
        if until == end && (whole || now() > end + 3 * SEC) {
            break;
        }
    }
    for mut part in parts {
        if let Err(e) = part.close(&mut done) {
            trouble.get_or_insert(e);
        }
    }
    (done, trouble)
}

impl Part {
    unsafe fn take(&mut self, began: i64, until: i64, folder: &Path, done: &mut Vec<Saved>) -> Result<()> {
        let (format, frames) = {
            let video = self.track.video.lock().unwrap();
            // Файл начинается только с ключевого кадра. Если кодер не сделал его по просьбе,
            // берём прошлый: лучше до двух секунд лишних, чем пропущенное начало.
            let late = now() > began + SEC / 2;
            self.next = self.next.or(video.key_since(began - SEC / 20)).or(late.then(|| video.key_before(began)));
            match &mut self.next {
                Some(next) => video.take(next, until),
                None => return Ok(()),
            }
        };
        for frame in &frames {
            // Кодер запустился с другими параметрами: в прежний файл такие кадры не сложить.
            let same = self.file.as_ref().is_some_and(|clip| clip.format.header == format.header);
            if !same || frame.key && frame.time - self.last > BREAK {
                self.close(done)?;
                self.file =
                    Some(create(folder, &format!(" {}", tr("запись")), &self.track, format.clone(), frame.time, true)?);
            }
            if let Some(clip) = &mut self.file {
                clip.push(frame)?;
            }
            self.last = frame.time;
        }
        Ok(())
    }

    unsafe fn close(&mut self, done: &mut Vec<Saved>) -> Result<()> {
        if let Some(clip) = self.file.take() {
            done.push(clip.saved.clone());
            return clip.finish()?.map_or(Ok(()), Err);
        }
        Ok(())
    }
}

/// Заводит файл с названием игры и датой в имени.
unsafe fn create(folder: &Path, kind: &str, track: &Track, format: Format, start: i64, live: bool) -> Result<Clip> {
    let cfg = CONFIG.lock().unwrap().clone();
    let game = game::name(start);
    // Папка игры — удобство. Если завести её нельзя, ролик ложится в общую.
    let own = game.as_ref().filter(|_| cfg.folders).map(|game| folder.join(game));
    let folder = own.filter(|own| fs::create_dir_all(own).is_ok()).unwrap_or(folder.into());
    fs::create_dir_all(&folder)?;
    let t = GetLocalTime();
    let (date, time) = ((t.wYear, t.wMonth, t.wDay), (t.wHour, t.wMinute, t.wSecond));
    let mut name = game.filter(|_| cfg.title).map_or(String::new(), |game| game + " ");
    name += &format!("{:04}-{:02}-{:02} {:02}-{:02}-{:02}", date.0, date.1, date.2, time.0, time.1, time.2);
    name += kind;
    if TRACKS.lock().unwrap().len() > 1 {
        name += &format!(" {} {}", tr("экран"), track.number.load(Relaxed));
    }
    Clip::create(free(&folder, &name), format, start, live)
}

/// Свободное имя для ролика: существующий файл никогда не затираем.
pub fn free(folder: &Path, name: &str) -> PathBuf {
    let names = (1..).map(|n| if n == 1 { format!("{name}.mp4") } else { format!("{name} ({n}).mp4") });
    names.map(|name| folder.join(name)).find(|path| !path.exists()).unwrap()
}

unsafe fn free_space(folder: &Path) -> u64 {
    let mut free = u64::MAX; // не удалось узнать — не мешаем
    let _ = GetDiskFreeSpaceExW(&HSTRING::from(folder), Some(&mut free), None, None);
    free
}
