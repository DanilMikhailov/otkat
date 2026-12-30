//! Уменьшенная копия ролика, которую примет чат. Сжимает сама Windows, а здесь выбирается, насколько.

use crate::words::tr;
use crate::{CONFIG, beep, clip::Saved, clock, fail, files, log, note, video::at};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
    thread,
    time::Duration,
};
use windows::{
    Media::{
        MediaProperties::{MediaEncodingProfile, VideoEncodingQuality},
        Transcoding::MediaTranscoder,
    },
    Storage::{CreationCollisionOption, StorageFile, StorageFolder},
    Win32::{
        Foundation::{E_FAIL, HANDLE, HGLOBAL, HWND},
        System::{
            Com::{COINIT_MULTITHREADED, CoInitializeEx},
            DataExchange::{CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData},
            Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock},
            Ole::{CF_HDROP, CF_UNICODETEXT},
        },
        UI::Shell::DROPFILES,
    },
    core::{Error, HSTRING, Result},
};

/// Прямо сейчас сжимается ролик.
pub static SHRINKING: AtomicBool = AtomicBool::new(false);
/// Готовые ролики, которые пора положить в буфер обмена.
pub static READY: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

/// Звук в маленьком ролике, бит в секунду.
const SOUND: u32 = 96_000;

/// Текст из буфера обмена.
pub unsafe fn from_clipboard(window: HWND) -> Option<String> {
    OpenClipboard(Some(window)).ok()?;
    let read = || {
        let memory = HGLOBAL(GetClipboardData(CF_UNICODETEXT.0 as u32).ok()?.0);
        let text = GlobalLock(memory) as *const u16;
        let size = GlobalSize(memory) / 2;
        let text = (!text.is_null()).then(|| std::slice::from_raw_parts(text, size.min(2000)))?;
        let end = text.iter().position(|c| *c == 0).unwrap_or(text.len());
        let answer = String::from_utf16_lossy(&text[..end]);
        let _ = GlobalUnlock(memory);
        Some(answer)
    };
    let text = read();
    let _ = CloseClipboard();
    text
}

/// Делает рядом с роликами маленькие копии. `copy` — положить их в буфер обмена, чтобы вставить в чат.
pub fn shrink(clips: Vec<Saved>, copy: bool) {
    if clips.is_empty() {
        beep(false);
        return fail("Сжимать пока нечего", "Сначала сохраните повтор или запись.".into());
    }
    if SHRINKING.swap(true, Relaxed) {
        return;
    }
    // Ждать этот поток при выходе не нужно: недоделанный файл так и называется: «Сжимается».
    thread::spawn(move || {
        let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        let limit = CONFIG.lock().unwrap().limit;
        let (mut done, mut trouble) = (vec![], None);
        for clip in clips {
            match small(&clip, limit) {
                Ok(path) => done.push(path),
                Err(e) => trouble = Some(at("Сжатие")(e)),
            }
        }
        beep(trouble.is_none());
        let size = |p: &PathBuf| fs::metadata(p).map_or(0, |m| m.len()) as f64 / 1e6;
        let name = |p: &PathBuf| {
            let size = format!("{:.1}", size(p)).replace('.', ",");
            format!("{size} МБ: {}", p.file_name().unwrap_or_default().to_string_lossy())
        };
        let names = done.iter().map(name).collect::<Vec<_>>().join("\n");
        match trouble {
            Some(e) => fail("Ролик не сжался", format!("{e}\n{names}")),
            None if copy => note("Готово, вставьте в чат: Ctrl+V", names),
            None => note("Повтор сохранён и сжат", names),
        }
        if copy && !done.is_empty() {
            *READY.lock().unwrap() = done;
        }
        SHRINKING.store(false, Relaxed);
    });
}

fn small(clip: &Saved, limit: u32) -> Result<PathBuf> {
    let most = limit as u64 * 1_000_000;
    let path = std::path::absolute(&clip.path)?; // другие пути эта часть Windows не принимает
    if fs::metadata(&path)?.len() <= most {
        return Ok(path); // он и так помещается
    }
    let temp = path.with_file_name("Сжимается.mp4");
    // Служебные данные MP4 и неровность кодера съедают немного, поэтому целимся чуть ниже.
    let mut budget = most as f64 * 8.0 * 0.96;
    for _ in 0..3 {
        let plan = fit(budget / clip.seconds - SOUND as f64, clip.size, clip.fps).ok_or_else(|| {
            let length = clock(clip.seconds as i64);
            Error::new(E_FAIL, format!("{length} — слишком долго для {limit} МБ. Сохраните короткий повтор."))
        })?;
        let go = |hardware| transcode(&path, &temp, plan, clip.sound, hardware);
        let done = go(true).or_else(|e| {
            log(format!("Сжатие на видеокарте: {e}"));
            go(false)
        });
        done.inspect_err(|_| drop(fs::remove_file(&temp)))?;
        let got = fs::metadata(&temp)?.len();
        if got <= most {
            let name =
                format!("{} {}", path.file_stem().unwrap_or_default().to_string_lossy(), tr(&format!("{limit} МБ")));
            let small = files::free(path.parent().unwrap_or(&path), &name);
            let mut moved = fs::rename(&temp, &small);
            for _ in 0..20 {
                if moved.is_err() {
                    thread::sleep(Duration::from_millis(100)); // новый файл ещё может держать антивирус
                    moved = fs::rename(&temp, &small);
                }
            }
            moved?;
            return Ok(small);
        }
        budget *= most as f64 / got as f64 * 0.95; // кодер превысил битрейт, просим меньше
    }
    let _ = fs::remove_file(&temp);
    Err(Error::new(E_FAIL, format!("Не удалось уложиться в {limit} МБ.")))
}

/// Размер картинки, частота и битрейт для маленького ролика.
type Plan = (u32, u32, u32, u32);

/// Чем меньше битов, тем меньше картинка: лучше чёткая мелкая, чем крупная в квадратах.
fn fit(bitrate: f64, (w, h): (u32, u32), fps: u32) -> Option<Plan> {
    let steps = [(1080, 60), (720, 60), (720, 30), (540, 30), (480, 30), (360, 30)];
    let plans = steps.map(|(height, rate)| {
        let height = height.min(h);
        // Ширина, кратная 16, удобна любому кодеру.
        let width = (w as f64 * height as f64 / h as f64 / 16.0).round().max(1.0) as u32 * 16;
        (width, height & !1, rate.min(fps), bitrate as u32)
    });
    let enough = |bits: f64| move |&(w, h, fps, _): &Plan| bitrate >= (w * h * fps) as f64 * bits;
    plans.into_iter().find(enough(0.07)).or_else(|| plans.last().copied().filter(enough(0.03)))
}

fn transcode(from: &Path, to: &Path, (w, h, fps, bitrate): Plan, sound: bool, hardware: bool) -> Result<()> {
    let from = StorageFile::GetFileFromPathAsync(&HSTRING::from(from))?.join()?;
    let folder = StorageFolder::GetFolderFromPathAsync(&HSTRING::from(to.parent().unwrap_or(to)))?.join()?;
    let name = HSTRING::from(to.file_name().unwrap_or_default());
    let to = folder.CreateFileAsync(&name, CreationCollisionOption::ReplaceExisting)?.join()?;
    let profile = MediaEncodingProfile::CreateMp4(VideoEncodingQuality::HD720p)?;
    let video = profile.Video()?;
    video.SetWidth(w)?;
    video.SetHeight(h)?;
    video.SetBitrate(bitrate)?;
    video.FrameRate()?.SetNumerator(fps)?;
    video.FrameRate()?.SetDenominator(1)?;
    if sound {
        profile.Audio()?.SetBitrate(SOUND)?;
    } else {
        profile.SetAudio(None)?;
    }
    let transcoder = MediaTranscoder::new()?;
    transcoder.SetHardwareAccelerationEnabled(hardware)?;
    let ready = transcoder.PrepareFileTranscodeAsync(&from, &to, &profile)?.join()?;
    if !ready.CanTranscode()? {
        return Err(Error::new(
            E_FAIL,
            format!("Windows не берётся за этот ролик, причина {}.", ready.FailureReason()?.0),
        ));
    }
    ready.TranscodeAsync()?.join()
}

/// Кладёт файлы в буфер обмена, как «Копировать» в Проводнике.
pub unsafe fn to_clipboard(window: HWND, files: &[PathBuf]) -> Result<()> {
    let names: String = files.iter().map(|f| format!("{}\0", f.display())).collect();
    let names: Vec<u16> = names.encode_utf16().chain([0]).collect();
    let head = DROPFILES { pFiles: size_of::<DROPFILES>() as u32, fWide: true.into(), ..Default::default() };
    OpenClipboard(Some(window))?;
    let put = || {
        EmptyClipboard()?;
        let memory = GlobalAlloc(GMEM_MOVEABLE, size_of::<DROPFILES>() + names.len() * 2)?;
        let to = GlobalLock(memory) as *mut DROPFILES;
        to.write_unaligned(head);
        (to.add(1) as *mut u16).copy_from_nonoverlapping(names.as_ptr(), names.len());
        let _ = GlobalUnlock(memory);
        SetClipboardData(CF_HDROP.0 as u32, Some(HANDLE(memory.0))).map(drop) // дальше памятью владеет Windows
    };
    let done = put();
    CloseClipboard()?;
    done
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_clips_stay_sharp() {
        let laptop = (1728, 1080);
        let plan = |megabytes: f64, seconds: f64| fit(megabytes * 8e6 * 0.96 / seconds - SOUND as f64, laptop, 120);
        assert_eq!(plan(20.0, 15.0).map(|p| (p.0, p.1, p.2)), Some((1728, 1080, 60)));
        assert_eq!(plan(20.0, 30.0).map(|p| (p.0, p.1, p.2)), Some((1152, 720, 60)));
        assert_eq!(plan(20.0, 120.0).map(|p| (p.0, p.1, p.2)), Some((864, 540, 30)));
        assert_eq!(plan(20.0, 1200.0), None); // двадцать минут в двадцать мегабайт не положить
        // Маленький экран вверх не растягиваем, частоту не завышаем.
        assert_eq!(fit(9e6, (1280, 720), 30).map(|p| (p.0, p.1, p.2)), Some((1280, 720, 30)));
    }
}
