//! Готовый ролик: что в нём лежит и как вырезать из него кусок. Кадры и звук переписываются как есть, без сжатия,
//! поэтому это быстро, а качество прежнее. Понимает файлы, которые сделал сам «Откат».
// ponytail: начало куска — на ключевом кадре, они идут раз в две секунды. Точнее — только пересжать начало.

use crate::mp4::{Kind, Mp4};
use std::{
    fs::File,
    io::{Error, Read, Result, Seek, SeekFrom},
    path::Path,
};

struct Sample {
    place: u64,
    size: u32,
    /// Начало и длительность в шагах времени дорожки.
    time: u64,
    duration: u32,
    shift: i32,
    key: bool,
}

struct Track {
    sound: bool,
    name: String,
    scale: u32,
    size: (u32, u32),
    /// Описание сжатия, как оно лежит в файле.
    entry: Vec<u8>,
    samples: Vec<Sample>,
}

pub struct Movie {
    tracks: Vec<Track>,
    /// Метки, секунды от начала.
    pub marks: Vec<f64>,
    pub seconds: f64,
    pub size: (u32, u32),
    pub fps: u32,
    pub sound: bool,
}

/// Содержимое всех блоков с таким именем.
fn find<'a>(data: &'a [u8], name: &str) -> Vec<&'a [u8]> {
    let (mut rest, mut found) = (data, vec![]);
    while let Some(size) = long(rest, 0).map(|n| n as usize).filter(|n| (8..=rest.len()).contains(n)) {
        if &rest[4..8] == name.as_bytes() {
            found.push(&rest[8..size]);
        }
        rest = &rest[size..];
    }
    found
}

/// Первый блок по пути вида «mdia/minf/stbl».
fn dig<'a>(data: &'a [u8], path: &str) -> Option<&'a [u8]> {
    path.split('/').try_fold(data, |data, name| find(data, name).first().copied())
}

fn long(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(data.get(at..at + 4)?.try_into().ok()?))
}

fn wide(data: &[u8], at: usize) -> Option<u64> {
    Some((long(data, at)? as u64) << 32 | long(data, at + 4)? as u64)
}

/// Строки таблицы: сколько их, написано в `at`, в каждой `N` чисел. Числу строк не верим больше, чем длине блока.
fn table<const N: usize>(data: Option<&[u8]>, at: usize) -> Option<Vec<[u32; N]>> {
    let Some(data) = data else { return Some(vec![]) };
    let count = long(data, at)? as usize;
    let body = data.get(at + 4..)?.get(..count.checked_mul(N * 4)?)?;
    Some(body.chunks_exact(N * 4).map(|row| std::array::from_fn(|i| long(row, i * 4).unwrap_or(0))).collect())
}

impl Track {
    fn read(data: &[u8]) -> Option<Self> {
        let media = dig(data, "mdia")?;
        let (header, handler) = (dig(media, "mdhd")?, dig(media, "hdlr")?);
        let scale = long(header, if header[0] == 1 { 20 } else { 12 }).filter(|scale| *scale > 0)?;
        let list = dig(media, "minf/stbl")?;
        let entry = dig(list, "stsd")?.get(8..)?.to_vec();
        let part = |n: usize| entry.get(n..n + 2).map(|b| u16::from_be_bytes([b[0], b[1]]) as u32);
        let sound = handler.get(8..12)? == b"soun";
        let size = if sound { (0, 0) } else { (part(32)?, part(34)?) };

        let sizes = table::<1>(dig(list, "stsz"), 8)?;
        let far = dig(list, "co64");
        let chunks: Vec<u64> = match far {
            Some(_) => table::<2>(far, 4)?.iter().map(|[a, b]| (*a as u64) << 32 | *b as u64).collect(),
            None => table::<1>(dig(list, "stco"), 4)?.iter().map(|[a]| *a as u64).collect(),
        };
        let spread = |rows: Vec<[u32; 2]>| rows.into_iter().flat_map(|[n, v]| std::iter::repeat_n(v, n as usize));
        let mut durations = spread(table::<2>(dig(list, "stts"), 4)?);
        let mut shifts = spread(table::<2>(dig(list, "ctts"), 4)?);
        let keys: Vec<u32> = table::<1>(dig(list, "stss"), 4)?.into_iter().map(|[n]| n).collect();
        let runs = table::<3>(dig(list, "stsc"), 4)?;

        let (mut samples, mut time) = (vec![], 0);
        for (i, chunk) in chunks.iter().enumerate() {
            let run = runs.iter().rev().find(|run| run[0] as usize <= i + 1)?;
            let mut place = *chunk;
            for _ in 0..run[1] {
                let n = samples.len();
                let Some([size]) = sizes.get(n).copied() else { break };
                let duration = durations.next().unwrap_or(0);
                let shift = shifts.next().unwrap_or(0) as i32;
                let key = sound || keys.binary_search(&(n as u32 + 1)).is_ok();
                samples.push(Sample { place, size, time, duration, shift, key });
                place += size as u64;
                time += duration as u64;
            }
        }
        let name = String::from_utf8_lossy(handler.get(24..)?).trim_end_matches('\0').into();
        Some(Self { sound, name, scale, size, entry, samples })
    }

    fn length(&self) -> f64 {
        self.samples.last().map_or(0.0, |s| (s.time + s.duration as u64) as f64 / self.scale as f64)
    }
}

impl Movie {
    pub fn open(path: &Path) -> Result<Self> {
        let mut file = File::open(path)?;
        let length = file.metadata()?.len();
        let mut at = 0;
        while at + 8 <= length {
            let mut head = [0; 16];
            file.seek(SeekFrom::Start(at))?;
            file.read_exact(&mut head[..8])?;
            let mut size = long(&head, 0).unwrap_or(0) as u64;
            if size == 1 {
                file.read_exact(&mut head[8..])?;
                size = wide(&head, 8).unwrap_or(0);
            }
            if size < 8 || size > length - at {
                break;
            }
            if &head[4..8] == b"moov" {
                if size > 256 << 20 {
                    break;
                }
                let mut index = vec![0; size as usize - 8];
                file.seek(SeekFrom::Start(at + 8))?;
                file.read_exact(&mut index)?;
                return Self::read(&index).ok_or_else(|| Error::other("Этот ролик не разобрать."));
            }
            at += size;
        }
        Err(Error::other("В файле нет оглавления: запись оборвалась."))
    }

    fn read(index: &[u8]) -> Option<Self> {
        let tracks = find(index, "trak").into_iter().map(Track::read).collect::<Option<Vec<_>>>()?;
        let video = tracks.iter().find(|t| !t.sound && !t.samples.is_empty())?;
        let (seconds, size) = (video.length(), video.size);
        let fps = (video.samples.len() as f64 / seconds.max(0.001)).round() as u32;
        let marks = dig(index, "udta/chpl").map_or(vec![], |data| marks(data).unwrap_or_default());
        Some(Self { marks, seconds, size, fps: fps.max(1), sound: tracks.iter().any(|t| t.sound), tracks })
    }

    /// Момент ключевого кадра не позже `seconds`: с него кусок и начнётся.
    pub fn key(&self, seconds: f64) -> f64 {
        let Some(video) = self.tracks.iter().find(|t| !t.sound) else { return 0.0 };
        let limit = (seconds * video.scale as f64).round() as u64;
        let key = video.samples.iter().rev().find(|s| s.key && s.time <= limit);
        key.map_or(0.0, |s| s.time as f64 / video.scale as f64)
    }

    /// Соседний ключевой кадр: `by` −1 — раньше, 1 — позже.
    pub fn beside(&self, seconds: f64, by: i32) -> f64 {
        let Some(video) = self.tracks.iter().find(|t| !t.sound) else { return seconds };
        let mut keys = video.samples.iter().filter(|s| s.key).map(|s| s.time as f64 / video.scale as f64);
        let near = 0.001;
        if by > 0 { keys.find(|t| *t > seconds + near) } else { keys.rfind(|t| *t < seconds - near) }.unwrap_or(seconds)
    }

    /// Переписывает кусок в новый файл.
    pub fn cut(&self, from: &Path, to: &Path, start: f64, end: f64) -> Result<()> {
        let start = self.key(start);
        if end - start < 0.1 {
            return Err(Error::other("Кусок слишком короткий."));
        }
        let mut source = File::open(from)?;
        let kinds = self.tracks.iter().map(|t| Kind::Ready {
            sound: t.sound,
            name: t.name.clone(),
            size: t.size,
            scale: t.scale,
            entry: t.entry.clone(),
        });
        let mut mp4 = Mp4::new(File::create_new(to)?, kinds.collect())?;
        mp4.marks = self.marks.iter().filter(|mark| (start..end).contains(*mark)).map(|mark| mark - start).collect();
        // Звук берём с ближайшего своего кадра: он длится 21 мс, и расхождение на слух не заметить.
        let first = |t: &Track| {
            let middle = |s: &Sample| (s.time as f64 + s.duration as f64 / 2.0) / t.scale as f64;
            t.samples.partition_point(|s| middle(s) <= start)
        };
        let mut next: Vec<usize> = self.tracks.iter().map(first).collect();
        let mut until = start;
        while until < end {
            until = (until + 2.0).min(end);
            for (i, track) in self.tracks.iter().enumerate() {
                while let Some(s) = track.samples.get(next[i])
                    && (s.time as f64) < until * track.scale as f64 - 0.5
                {
                    let mut data = vec![0; s.size as usize];
                    source.seek(SeekFrom::Start(s.place))?;
                    source.read_exact(&mut data)?;
                    mp4.push(i, &data, s.duration, s.shift, s.key);
                    next[i] += 1;
                }
            }
            mp4.flush()?;
        }
        mp4.finish()
    }
}

/// Метки лежат как главы: их показывают и другие плееры.
fn marks(data: &[u8]) -> Option<Vec<f64>> {
    let (mut at, mut found) = (9, vec![]);
    for _ in 0..*data.get(8)? {
        found.push(wide(data, at)? as f64 / 1e7);
        at += 9 + *data.get(at + 8)? as usize;
    }
    Some(found)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{codec::Codec, mp4::TICKS};
    use std::fs;

    #[test]
    fn a_piece_keeps_frames_sound_and_marks() {
        let name = |n| std::env::temp_dir().join(format!("otkat-cut-{n}-{}.mp4", std::process::id()));
        let (whole, piece) = (name(1), name(2));
        let _ = fs::remove_file(&piece);
        let header = [&[0, 0, 0, 1, 0x67, 100, 0, 51, 7][..], &[0, 0, 0, 1, 0x68, 4]].concat();
        let kinds = vec![Kind::Video(Codec::H264, (1920, 1080), header), Kind::Sound("Игра")];
        let mut mp4 = Mp4::new(File::create(&whole).unwrap(), kinds).unwrap();
        // Десять секунд, 10 кадров в секунду, ключевой раз в две секунды.
        for n in 0..100u32 {
            let nal = [0, 0, 1, if n % 20 == 0 { 0x65 } else { 0x41 }, 0x80 + n as u8];
            mp4.push(0, &nal, TICKS as u32 / 10, 0, n % 20 == 0);
            for _ in 0..if n % 10 < 7 { 5 } else { 4 } {
                mp4.push(1, &[n as u8, 1, 2], 1024, 0, true);
            }
            if n % 7 == 6 {
                mp4.flush().unwrap();
            }
        }
        mp4.marks = vec![1.0, 5.5];
        mp4.finish().unwrap();
        let movie = Movie::open(&whole).unwrap();
        assert_eq!(
            (movie.size, movie.fps, movie.sound, movie.tracks[1].name.as_str()),
            ((1920, 1080), 10, true, "Игра")
        );
        assert_eq!((movie.seconds, &movie.marks[..]), (10.0, &[1.0, 5.5][..]));
        assert_eq!((movie.key(5.9), movie.key(6.0), movie.key(-1.0), movie.key(99.0)), (4.0, 6.0, 0.0, 8.0));
        assert_eq!((movie.beside(4.0, 1), movie.beside(4.0, -1), movie.beside(8.0, 1)), (6.0, 2.0, 8.0));
        movie.cut(&whole, &piece, 5.0, 7.5).unwrap();
        let cut = Movie::open(&piece).unwrap();
        assert_eq!((cut.seconds, &cut.marks[..], cut.tracks[0].samples[0].key), (3.5, &[1.5][..], true));
        assert!((cut.tracks[1].length() - 3.5).abs() < 0.03);
        let file = fs::read(&piece).unwrap();
        let body = |s: &Sample| file[s.place as usize..][..s.size as usize].to_vec();
        assert_eq!(body(&cut.tracks[0].samples[0]), [0, 0, 0, 2, 0x65, 0x80 + 40]);
        assert_eq!(body(&cut.tracks[0].samples[34]), [0, 0, 0, 2, 0x41, 0x80 + 74]);
        assert_eq!(cut.tracks[0].entry, movie.tracks[0].entry);
        assert!(movie.cut(&whole, &piece, 1.0, 2.0).is_err()); // чужой файл не затираем
        fs::write(&piece, &file[..file.len() / 2]).unwrap();
        assert!(Movie::open(&piece).is_err() && Movie::read(&[0; 40]).is_none());
        let _ = (fs::remove_file(whole), fs::remove_file(piece));
    }
}
