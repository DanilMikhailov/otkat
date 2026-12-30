//! Картинки из роликов: для списка и для выбора куска. Кадры раскодирует Windows в своём потоке, панель не ждёт.

use crate::{log, ring::SEC};
use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    slice,
    sync::{Arc, Mutex},
    thread,
};
use windows::{
    Win32::{
        Foundation::E_FAIL,
        Media::MediaFoundation::*,
        System::Com::{COINIT_MULTITHREADED, CoInitializeEx, StructuredStorage::PROPVARIANT},
    },
    core::{Error, GUID, HSTRING, Result},
};

pub struct Picture {
    pub size: (u32, u32),
    /// Синий, зелёный, красный и лишний байт на точку, сверху вниз.
    pub data: Vec<u8>,
}

/// Ролик, момент в миллисекундах и ширина картинки.
type Want = (PathBuf, i64, u32);

struct Shelf {
    /// Чего ждут. Последнее просили позже всех, его и делаем первым.
    wanted: Vec<Want>,
    /// Готовое. None — кадр достать не вышло.
    ready: VecDeque<(Want, Option<Arc<Picture>>)>,
    working: bool,
}

static SHELF: Mutex<Shelf> = Mutex::new(Shelf { wanted: vec![], ready: VecDeque::new(), working: false });

/// Кадр, если он уже готов. Если нет, просит его сделать.
pub fn picture(path: &Path, seconds: f64, width: u32) -> Option<Arc<Picture>> {
    let want = (path.to_path_buf(), (seconds * 1000.0) as i64, width);
    let mut shelf = SHELF.lock().unwrap();
    if let Some((_, found)) = shelf.ready.iter().find(|(made, _)| *made == want) {
        return found.clone();
    }
    shelf.wanted.retain(|w| *w != want);
    shelf.wanted.push(want);
    let extra = shelf.wanted.len().saturating_sub(16);
    shelf.wanted.drain(..extra);
    if !std::mem::replace(&mut shelf.working, true) {
        thread::spawn(work);
    }
    None
}

/// Забывает неудачи: файл могли тогда ещё писать.
pub fn retry() {
    SHELF.lock().unwrap().ready.retain(|(_, found)| found.is_some());
}

fn work() {
    let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    loop {
        let want = {
            let mut shelf = SHELF.lock().unwrap();
            let Some(want) = shelf.wanted.pop() else {
                shelf.working = false;
                return;
            };
            want
        };
        let made = unsafe { decode(&want.0, want.1 * SEC / 1000, want.2) }
            .inspect_err(|e| log(format!("Картинка из ролика: {e}")))
            .ok()
            .map(Arc::new);
        let mut shelf = SHELF.lock().unwrap();
        shelf.wanted.retain(|w| *w != want);
        shelf.ready.push_back((want, made));
        if shelf.ready.len() > 80 {
            shelf.ready.pop_front();
        }
    }
}

unsafe fn decode(path: &Path, time: i64, width: u32) -> Result<Picture> {
    const VIDEO: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
    let mut attributes = None;
    MFCreateAttributes(&mut attributes, 1)?;
    let attributes = attributes.unwrap();
    attributes.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1)?;
    let reader = MFCreateSourceReaderFromURL(&HSTRING::from(path), &attributes)?;
    reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)?;
    reader.SetStreamSelection(VIDEO, true)?;
    let wanted = MFCreateMediaType()?;
    wanted.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
    wanted.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)?;
    reader.SetCurrentMediaType(VIDEO, None, &wanted)?;
    let kind = reader.GetCurrentMediaType(VIDEO)?;
    let size = kind.GetUINT64(&MF_MT_FRAME_SIZE)?;
    let (w, h) = ((size >> 32) as usize, size as u32 as usize);
    let upside_down = kind.GetUINT32(&MF_MT_DEFAULT_STRIDE).is_ok_and(|stride| (stride as i32) < 0);
    if time > 0 {
        reader.SetCurrentPosition(&GUID::zeroed(), &PROPVARIANT::from(time))?;
    }
    // Раскодировать приходится от ключевого кадра, а он бывает двумя секундами раньше.
    let mut last = None;
    for _ in 0..300 {
        let (mut flags, mut now, mut sample) = (0, 0, None);
        reader.ReadSample(VIDEO, 0, None, Some(&mut flags), Some(&mut now), Some(&mut sample))?;
        last = sample.or(last);
        if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 || last.is_some() && now >= time - SEC / 100 {
            break;
        }
    }
    let buffer = last.ok_or_else(|| Error::new(E_FAIL, "нет кадра"))?.ConvertToContiguousBuffer()?;
    let (mut data, mut length) = (std::ptr::null_mut(), 0);
    buffer.Lock(&mut data, None, Some(&mut length))?;
    let picture = shrink(slice::from_raw_parts(data, length as usize), (w, h), width as usize, upside_down);
    buffer.Unlock()?;
    picture.ok_or_else(|| Error::new(E_FAIL, "кадр обрезан"))
}

/// Уменьшает картинку: каждая точка — среднее по своему прямоугольнику.
fn shrink(data: &[u8], (w, h): (usize, usize), width: usize, upside_down: bool) -> Option<Picture> {
    if w == 0 || h == 0 || data.len() < w * h * 4 {
        return None;
    }
    let width = width.min(w);
    let height = (h * width / w).max(1);
    let mut small = Vec::with_capacity(width * height * 4);
    for y in 0..height {
        let rows = y * h / height..((y + 1) * h / height).max(y * h / height + 1);
        for x in 0..width {
            let columns = x * w / width..((x + 1) * w / width).max(x * w / width + 1);
            let mut sum = [0u32; 3];
            for row in rows.clone() {
                let row = if upside_down { h - 1 - row } else { row };
                for column in columns.clone() {
                    let at = (row * w + column) * 4;
                    (0..3).for_each(|i| sum[i] += data[at + i] as u32);
                }
            }
            let count = (rows.len() * columns.len()) as u32;
            small.extend(sum.map(|v| (v / count) as u8));
            small.push(255);
        }
    }
    Some(Picture { size: (width as u32, height as u32), data: small })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_shrink_and_stand_upright() {
        let dot = |v: u8| [v, v, v, 0];
        let data = [10, 20, 30, 50, 60, 70, 80, 100].map(dot).concat(); // 4×2
        let small = shrink(&data, (4, 2), 2, false).unwrap();
        assert_eq!((small.size, small.data), ((2, 1), vec![40, 40, 40, 255, 65, 65, 65, 255]));
        let turned = shrink(&data, (4, 2), 4, true).unwrap();
        assert_eq!((turned.size, turned.data[0]), ((4, 2), 60));
        assert!(shrink(&data, (4, 3), 2, false).is_none());
    }
}
