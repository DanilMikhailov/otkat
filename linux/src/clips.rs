//! Готовые ролики: список, кадры, обрезка и сжатие. Всю работу с видео делает ffmpeg; без него остаётся только список.

use crate::{Event, canvas::Picture, config::Config, engine::on_path, free, log, words::tr};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering::Relaxed},
        mpsc::Sender,
    },
    thread,
    time::SystemTime,
};

#[derive(Clone)]
pub struct Clip {
    pub path: PathBuf,
    /// Когда сделан и сколько весит.
    pub about: String,
}

/// Открытый ролик и что из него вырезать.
#[derive(Clone, PartialEq)]
pub struct Edit {
    pub path: PathBuf,
    pub seconds: f64,
    /// Сколько в нём звуковых дорожек.
    pub tracks: usize,
    pub start: f64,
    pub end: f64,
    /// Какой кадр показывать.
    pub look: f64,
    /// 0 — все дорожки, дальше по одной, последнее — без звука.
    pub voice: usize,
    pub volume: u32,
    /// Плавные края, десятые доли секунды.
    pub fade: u32,
}

pub static SHRINKING: AtomicBool = AtomicBool::new(false);

pub fn able() -> bool {
    on_path("ffmpeg") && on_path("ffprobe")
}

/// Ролики в папке, новые сверху.
pub fn scan(folder: &str) -> Vec<Clip> {
    let files = fs::read_dir(folder).into_iter().flatten().flatten().map(|f| f.path());
    let mut all: Vec<_> = files
        .filter(|p| p.extension().is_some_and(|e| e == "mp4"))
        .filter(|p| !p.file_name().is_some_and(|n| n.to_string_lossy().starts_with('.')))
        .filter_map(|p| fs::metadata(&p).ok().and_then(|m| Some((m.modified().ok()?, m.len(), p))))
        .collect();
    all.sort_by(|a, b| b.cmp(a));
    all.truncate(200);
    let about = |time: SystemTime, size: u64| {
        let since = time.duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let when = crate::local(since as i64); // 2026-12-31 19-21-00
        let (y, m, d, time) = (&when[..4], &when[5..7], &when[8..10], when[11..16].replace('-', ":"));
        format!("{d}.{m}.{y}, {time}, {}", weight(size))
    };
    all.into_iter().map(|(time, size, path)| Clip { path, about: about(time, size) }).collect()
}

pub fn weight(size: u64) -> String {
    match size / 1_000_000 {
        big if big >= 1000 => tr(&format!("{},{} ГБ", big / 1000, big % 1000 / 100)),
        big => tr(&format!("{big} МБ")),
    }
}

fn ask(program: &str, args: &[&str], path: &Path) -> Option<String> {
    let out = Command::new(program).args(args).arg(path).stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
    String::from_utf8(out.stdout).ok()
}

pub fn open(path: &Path) -> Option<Edit> {
    let seconds = ["-v", "error", "-show_entries", "format=duration", "-of", "csv=p=0"];
    let seconds = ask("ffprobe", &seconds, path)?.trim().parse::<f64>().ok().filter(|s| s.is_finite() && *s > 0.0)?;
    let sounds = ["-v", "error", "-select_streams", "a", "-show_entries", "stream=index", "-of", "csv=p=0"];
    let tracks = ask("ffprobe", &sounds, path)?.lines().count();
    let path = path.to_path_buf();
    Some(Edit { path, seconds, tracks, start: 0.0, end: seconds, look: 0.0, voice: 0, volume: 100, fade: 0 })
}

type Shown = ((PathBuf, u32, u32), Option<Arc<Picture>>);

/// Кадр ролика на этой секунде. Пока он готовится — None.
pub fn picture(path: &Path, seconds: f64, width: u32) -> Option<Arc<Picture>> {
    static KNOWN: Mutex<Vec<Shown>> = Mutex::new(vec![]);
    static ONE: Mutex<()> = Mutex::new(());
    let key = (path.to_path_buf(), (seconds * 10.0) as u32, width);
    let mut known = KNOWN.lock().unwrap();
    if let Some((_, picture)) = known.iter().find(|(k, _)| *k == key) {
        return picture.clone();
    }
    if known.len() > 60 {
        known.remove(0);
    }
    known.push((key.clone(), None));
    thread::spawn(move || {
        let _turn = ONE.lock().unwrap(); // по одному: рядом игра
        let picture = frame(&key.0, seconds, width);
        if let Some(place) = KNOWN.lock().unwrap().iter_mut().find(|(k, _)| *k == key) {
            place.1 = picture;
        }
    });
    None
}

fn frame(path: &Path, seconds: f64, width: u32) -> Option<Arc<Picture>> {
    let scale = format!("scale={width}:-2");
    let mut c = Command::new("ffmpeg");
    c.args(["-v", "error", "-ss", &format!("{seconds:.2}"), "-i"]).arg(path);
    c.args(["-frames:v", "1", "-vf", &scale, "-f", "rawvideo", "-pix_fmt", "rgba", "-"]);
    let data = c.stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?.stdout;
    let height = data.len() as u32 / 4 / width;
    (height > 0 && data.len() == (width * height * 4) as usize)
        .then(|| Arc::new(Picture { size: (width, height), data }))
}

/// Что сказать ffmpeg, чтобы вырезать кусок. Видео переписывается как есть, без сжатия.
// ponytail: начало куска — на ключевом кадре рядом, точнее можно только пересжав видео.
fn trim(e: &Edit) -> Vec<String> {
    let mut all: Vec<String> = vec!["-ss".into(), format!("{:.3}", e.start), "-to".into(), format!("{:.3}", e.end)];
    all.extend(["-i".into(), e.path.to_string_lossy().into(), "-map".into(), "0:v".into()]);
    let mut add = |words: &[&str]| all.extend(words.iter().map(|w| w.to_string()));
    add(&["-c:v", "copy"]);
    if e.tracks > 0 && e.voice <= e.tracks {
        add(&["-map", &if e.voice == 0 { "0:a".into() } else { format!("0:a:{}", e.voice - 1) }]);
        let mut filters = vec![];
        if e.volume != 100 {
            filters.push(format!("volume={}", e.volume as f64 / 100.0));
        }
        if e.fade > 0 {
            let long = (e.fade as f64 / 10.0).min((e.end - e.start) / 2.0);
            filters.push(format!("afade=t=in:d={long:.2}"));
            filters.push(format!("afade=t=out:st={:.2}:d={long:.2}", e.end - e.start - long));
        }
        match filters.is_empty() {
            true => add(&["-c:a", "copy"]),
            false => add(&["-c:a", "aac", "-b:a", "192k", "-af", &filters.join(",")]),
        }
    }
    add(&["-avoid_negative_ts", "make_zero", "-movflags", "+faststart"]);
    all
}

/// Запускает ffmpeg и возвращает причину неудачи. Пока файл пишется, он скрытый, и недописанный никто не увидит.
fn run(args: &[String], to: &Path) -> Result<(), String> {
    let part = to.with_file_name(format!(".{}", to.file_name().unwrap_or_default().to_string_lossy()));
    let mut c = Command::new("nice");
    c.args(["-n", "15", "ffmpeg", "-v", "error", "-y"]).args(args).arg(&part).stdin(Stdio::null());
    let out = c.output().map_err(|e| e.to_string())?;
    if out.status.success() {
        return fs::rename(part, to).map_err(|e| e.to_string());
    }
    let _ = fs::remove_file(part);
    let why = String::from_utf8_lossy(&out.stderr).into_owned();
    log(format!("ffmpeg {}: {why}", args.join(" ")));
    Err(why.lines().last().unwrap_or("ffmpeg").into())
}

pub fn cut(edit: Edit, tell: Sender<Event>) {
    thread::spawn(move || {
        let stem = edit.path.file_stem().unwrap_or_default().to_string_lossy();
        let to = free(edit.path.parent().unwrap_or(Path::new("/")), &format!("{stem} {}", tr("фрагмент")));
        let _ = tell.send(match run(&trim(&edit), &to) {
            Ok(()) => Event::Made("Фрагмент сохранён", to),
            Err(why) => Event::Failed("Фрагмент не сохранился", why),
        });
    });
}

/// Сколько килобит в секунду можно отдать видео, чтобы уложиться в столько мегабайт.
fn rate(limit: u32, seconds: f64) -> u32 {
    ((limit as f64 * 8000.0 * 0.93 / seconds - 128.0) as u32).clamp(150, 50_000)
}

pub fn shrink(path: PathBuf, limit: u32, tell: Sender<Event>) {
    if SHRINKING.swap(true, Relaxed) {
        return;
    }
    thread::spawn(move || {
        let done = smaller(&path, limit);
        SHRINKING.store(false, Relaxed);
        let _ = tell.send(match done {
            Ok(to) => Event::Made("Готово для чата", to),
            Err(why) => Event::Failed("Ролик не сжался", why),
        });
    });
}

fn smaller(path: &Path, limit: u32) -> Result<PathBuf, String> {
    let size = fs::metadata(path).map_err(|e| e.to_string())?.len();
    if size <= limit as u64 * 1_000_000 {
        return Ok(path.into());
    }
    let edit = open(path).ok_or("ffprobe")?;
    let rate = rate(limit, edit.seconds);
    let height = [(1500, 480), (5000, 720)].into_iter().find(|(most, _)| rate < *most).map_or(1080, |(_, h)| h);
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let to = free(path.parent().unwrap_or(Path::new("/")), &format!("{stem} {limit} MB"));
    let mut why = String::new();
    // Не в каждой системе ffmpeg собран с x264: в Fedora вместо него OpenH264.
    for codec in ["libx264", "libopenh264"] {
        let mut args: Vec<String> = vec!["-i".into(), path.to_string_lossy().into()];
        let (rate, room) = (format!("{rate}k"), format!("{}k", rate * 2));
        let scale = format!("scale=-2:'min({height},ih)'");
        let rest = ["-map", "0:v", "-map", "0:a:0?", "-vf", &scale, "-c:v", codec, "-b:v", &rate, "-maxrate", &rate];
        args.extend(rest.map(String::from));
        args.extend(["-bufsize", &room, "-pix_fmt", "yuv420p", "-c:a", "aac", "-b:a", "128k"].map(String::from));
        args.extend(["-movflags", "+faststart"].map(String::from));
        match run(&args, &to) {
            Ok(()) => return Ok(to),
            Err(e) => why = e,
        }
    }
    Err(why)
}

pub fn delete(path: &Path) -> Result<(), String> {
    let out = Command::new("gio").arg("trash").arg(path).output().map_err(|e| e.to_string())?;
    if out.status.success() { Ok(()) } else { Err(String::from_utf8_lossy(&out.stderr).trim().into()) }
}

/// Какой ролик сжимать по кнопке на главной: последний сохранённый, а если его нет — самый новый.
pub fn last(config: &Config) -> Option<PathBuf> {
    let last = crate::desk::LAST.lock().unwrap().clone().filter(|p| p.exists());
    last.or_else(|| scan(&config.folder).first().map(|c| c.path.clone()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ffmpeg_gets_what_was_chosen() {
        let whole = Edit {
            path: "/v/a.mp4".into(),
            seconds: 60.0,
            tracks: 3,
            start: 0.0,
            end: 60.0,
            look: 0.0,
            voice: 0,
            volume: 100,
            fade: 0,
        };
        let text = |e: &Edit| trim(e).join(" ");
        assert!(text(&whole).contains("-map 0:v -c:v copy -map 0:a -c:a copy"));
        assert!(!text(&Edit { voice: 4, ..whole.clone() }).contains("0:a"));
        let loud = text(&Edit { voice: 2, volume: 150, fade: 20, start: 10.0, end: 13.0, ..whole });
        for part in ["-ss 10.000 -to 13.000", "0:a:1", "volume=1.5", "afade=t=in:d=1.50", "st=1.50:d=1.50", "-c:v copy"]
        {
            assert!(loud.contains(part), "{part}: {loud}");
        }
        assert_eq!((rate(20, 60.0), rate(5, 3600.0)), (2352, 150));
    }

    #[test]
    fn a_real_clip_is_cut_and_shrunk() {
        if !able() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("otkat-clips-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("Replay 1.mp4");
        let made = Command::new("ffmpeg")
            .args(["-v", "error", "-y", "-f", "lavfi", "-i", "testsrc2=s=320x180:r=30:d=6", "-f", "lavfi", "-i"])
            .args(["sine=440:d=6", "-c:v", "libx264", "-g", "15", "-c:a", "aac"])
            .arg(&path)
            .status();
        if made.is_ok_and(|s| s.success()) {
            let edit = open(&path).unwrap();
            assert!((edit.seconds - 6.0).abs() < 0.2 && edit.tracks == 1);
            assert_eq!(frame(&path, 1.0, 160).unwrap().size, (160, 90));
            let to = dir.join("cut.mp4");
            run(&trim(&Edit { start: 2.0, end: 4.0, volume: 50, ..edit }), &to).unwrap();
            assert!((open(&to).unwrap().seconds - 2.0).abs() < 0.3);
            assert_eq!(scan(&dir.to_string_lossy()).len(), 2);
        }
        fs::remove_dir_all(dir).unwrap();
    }
}
