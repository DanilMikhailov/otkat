//! Файл MP4: одна дорожка видео и сколько угодно дорожек звука. Здесь нет Windows API.
//! Встроенный в Windows сборщик не подходит: звуковая дорожка у него одна, а недописанный файл не открывается.
//!
//! Файл пишется кусками, и каждый кусок сам себя описывает, поэтому после зависания компьютера
//! открывается всё, что успело лечь на диск. В конце к файлу дописывается общее оглавление, а куски
//! вместе со своими описаниями прячутся внутрь одного блока данных. Получается обычный MP4.
// ponytail: прерванный файл так и остаётся из кусков: плееры его открывают, но не каждый редактор. Если мешает,
// при запуске программы можно дописать ему оглавление по уже лежащим в нём описаниям.

use crate::codec::Codec;
use crate::words::tr;
use std::{
    fs::File,
    io::{Result, Seek, SeekFrom, Write},
    time::{SystemTime, UNIX_EPOCH},
};

/// Шаг времени видео — 1/90000 секунды, как принято в MP4.
pub const TICKS: i64 = 90_000;

pub enum Kind {
    /// Чем сжато, размер картинки и параметры потока.
    Video(Codec, (u32, u32), Vec<u8>),
    /// Название дорожки звука: AAC, 48 кГц, стерео.
    Sound(&'static str),
    /// Дорожка из готового ролика: её кадры и описание сжатия переписываются как есть.
    Ready { sound: bool, name: String, size: (u32, u32), scale: u32, entry: Vec<u8> },
}

struct Sample {
    size: u32,
    duration: u32,
    /// На сколько показ расходится с очередью в файле. Почти всегда ноль.
    shift: i32,
    key: bool,
}

struct Track {
    kind: Kind,
    /// Все кадры с начала файла: по ним в конце составляется оглавление.
    samples: Vec<Sample>,
    /// Где в файле лежат куски дорожки и сколько в каждом кадров.
    chunks: Vec<(u64, usize)>,
    /// Длительность того, что уже в файле.
    time: u64,
    /// Данные кадров, которых в файле ещё нет, и сколько этих кадров.
    fresh: Vec<u8>,
    count: usize,
}

pub struct Mp4 {
    pub file: File,
    /// Метки, секунды от начала. Попадают в файл в самом конце.
    pub marks: Vec<f64>,
    tracks: Vec<Track>,
    /// Сюда в конце встанет заголовок общего блока данных.
    hole: u64,
    end: u64,
    fragment: u32,
    created: u32,
}

impl Mp4 {
    pub fn new(file: File, kinds: Vec<Kind>) -> Result<Self> {
        let track = |kind| Track { kind, samples: vec![], chunks: vec![], time: 0, fresh: vec![], count: 0 };
        let tracks = kinds.into_iter().map(track).collect();
        // В MP4 годы считают с 1904-го.
        let created = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |t| t.as_secs() + 2_082_844_800) as u32;
        let head = atom("ftyp", &[b"isom", &[0, 0, 2, 0], b"isomiso2iso5iso6avc1av01mp41"]);
        let mut new = Self { file, marks: vec![], tracks, hole: head.len() as u64, end: 0, fragment: 0, created };
        let head = [head, atom("free", &[&[0; 8]]), new.index(false)].concat();
        new.file.write_all(&head)?;
        new.end = head.len() as u64;
        Ok(new)
    }

    /// Добавляет в дорожку кадр. Видео — в виде Annex B, времена — в шагах времени дорожки.
    pub fn push(&mut self, track: usize, data: &[u8], duration: u32, shift: i32, key: bool) {
        let track = &mut self.tracks[track];
        let before = track.fresh.len();
        match track.kind {
            Kind::Video(codec, ..) => codec.store(data, &mut track.fresh),
            _ => track.fresh.extend(data),
        }
        track.samples.push(Sample { size: (track.fresh.len() - before) as u32, duration, shift, key });
        track.count += 1;
    }

    /// Дописывает на диск всё, что накопилось, отдельным куском.
    pub fn flush(&mut self) -> Result<()> {
        if self.tracks.iter().all(|t| t.count == 0) {
            return Ok(());
        }
        self.fragment += 1;
        // Смещения данных зависят от длины описания, а она от самих смещений — нет.
        let length = self.describe(0).len() as u32 + 8;
        let mut piece = self.describe(length);
        let size: usize = self.tracks.iter().map(|t| t.fresh.len()).sum();
        piece.extend((size as u32 + 8).to_be_bytes());
        piece.extend(b"mdat");
        for t in self.tracks.iter_mut().filter(|t| t.count > 0) {
            t.chunks.push((self.end + piece.len() as u64, t.count));
            t.time += t.samples[t.samples.len() - t.count..].iter().map(|s| s.duration as u64).sum::<u64>();
            piece.append(&mut t.fresh);
            t.count = 0;
        }
        self.file.write_all(&piece)?;
        self.end += piece.len() as u64;
        Ok(())
    }

    /// Превращает файл из кусков в обычный MP4.
    pub fn finish(mut self) -> Result<()> {
        self.flush()?;
        let index = self.index(true);
        self.file.write_all(&index)?;
        // Заголовок меняем, только когда оглавление точно на диске: до этого файл остаётся читаемым по кускам.
        self.file.sync_data()?;
        self.file.seek(SeekFrom::Start(self.hole))?;
        self.file.write_all(&[&[0, 0, 0, 1], b"mdat", &(self.end - self.hole).to_be_bytes()[..]].concat())
    }

    /// Описание очередного куска. `data` — где начинаются данные, если считать от начала описания.
    fn describe(&self, mut data: u32) -> Vec<u8> {
        let mut parts = vec![atom("mfhd", &[&[0; 4], &be(self.fragment)])];
        for (i, t) in self.tracks.iter().enumerate().filter(|(_, t)| t.count > 0) {
            // Есть смещение данных, а у каждого кадра — длительность, размер и пометка, ключевой ли он.
            // Сдвиг показа пишем, только если он бывает.
            let samples = &t.samples[t.samples.len() - t.count..];
            let mixed = samples.iter().any(|s| s.shift != 0);
            let mut run = [be(if mixed { 0x0100_0F01 } else { 0x701 }), be(t.count as u32), be(data)].concat();
            for s in samples {
                run.extend([be(s.duration), be(s.size), be(if s.key { 0x0200_0000 } else { 0x0101_0000 })].concat());
                if mixed {
                    run.extend(be(s.shift as u32));
                }
            }
            let header = atom("tfhd", &[&be(0x02_0000), &be(i as u32 + 1)]); // смещения — от начала описания
            let time = atom("tfdt", &[&be(0x0100_0000), &t.time.to_be_bytes()]);
            parts.push(atom("traf", &[&header, &time, &atom("trun", &[&run])]));
            data += t.fresh.len() as u32;
        }
        atom("moof", &[&parts.concat()])
    }

    /// Оглавление. Пока файл пишется, в нём только описания дорожек (`whole` = false).
    fn index(&self, whole: bool) -> Vec<u8> {
        let duration = |t: &Track| if whole { (t.time * 1000 / t.scale() as u64) as u32 } else { 0 };
        let longest = self.tracks.iter().map(duration).max().unwrap_or(0);
        let next = self.tracks.len() as u32 + 1;
        let mut parts = vec![atom(
            "mvhd",
            &[
                &[0; 4],
                &be(self.created),
                &be(self.created),
                &be(1000),
                &be(longest),
                &be(0x1_0000),
                &[1, 0],
                &[0; 10],
                &matrix(),
                &[0; 24],
                &be(next),
            ],
        )];
        for (i, t) in self.tracks.iter().enumerate() {
            parts.push(t.index(i as u32, self.created, duration(t), whole));
        }
        if whole && !self.marks.is_empty() {
            let marks = &self.marks[..self.marks.len().min(255)];
            let mut list = [&[1, 0, 0, 0, 0, 0, 0, 0][..], &[marks.len() as u8]].concat();
            for (i, mark) in marks.iter().enumerate() {
                let name = tr(&format!("Метка {}", i + 1));
                list.extend(((mark * 1e7) as u64).to_be_bytes());
                list.push(name.len() as u8);
                list.extend(name.as_bytes());
            }
            parts.push(atom("udta", &[&atom("chpl", &[&list])]));
        }
        if !whole {
            let each = (1..next).map(|id| atom("trex", &[&[0; 4], &be(id), &be(1), &[0; 12]]));
            parts.push(atom("mvex", &[&each.collect::<Vec<_>>().concat()]));
        }
        atom("moov", &[&parts.concat()])
    }
}

impl Track {
    fn scale(&self) -> u32 {
        match self.kind {
            Kind::Video(..) => TICKS as u32,
            Kind::Sound(_) => 48_000,
            Kind::Ready { scale, .. } => scale,
        }
    }

    fn sound(&self) -> bool {
        matches!(self.kind, Kind::Sound(_) | Kind::Ready { sound: true, .. })
    }

    fn index(&self, i: u32, created: u32, milliseconds: u32, whole: bool) -> Vec<u8> {
        let sound = self.sound();
        let ((w, h), name) = match &self.kind {
            Kind::Video(_, size, _) => (*size, tr("Видео")),
            Kind::Sound(name) => ((0, 0), tr(name)),
            Kind::Ready { size, name, .. } => (*size, name.clone()),
        };
        // Дорожки звука — в одной группе: плеер играет первую, а не все сразу.
        let group: [u8; 8] = if sound { [0, 0, 0, 1, 1, 0, 0, 0] } else { [0; 8] };
        let header = atom(
            "tkhd",
            &[
                &be(3),
                &be(created),
                &be(created),
                &be(i + 1),
                &[0; 4],
                &be(milliseconds),
                &[0; 8],
                &group,
                &matrix(),
                &be(w << 16),
                &be(h << 16),
            ],
        );

        // Запись на полсуток не помещается в 32 бита, тогда поля вдвое шире.
        let time = if whole { self.time } else { 0 };
        let wide = time > u32::MAX as u64;
        let num = |n: u64| if wide { n.to_be_bytes().to_vec() } else { be(n as u32).to_vec() };
        let date = num(created as u64);
        let media = [&be((wide as u32) << 24)[..], &date, &date, &be(self.scale()), &num(time), &[0x55, 0xC4, 0, 0]];
        let handler = if sound { b"soun" } else { b"vide" };
        let handler = atom("hdlr", &[&[0; 8], handler, &[0; 12], name.as_bytes(), &[0]]);
        let kind = if sound { atom("smhd", &[&[0; 8]]) } else { atom("vmhd", &[&be(1), &[0; 8]]) };
        let place = atom("dinf", &[&atom("dref", &[&[0; 4], &be(1), &atom("url ", &[&be(1)])])]);
        let info = atom("minf", &[&kind, &place, &self.table(whole)]);
        let media = atom("mdia", &[&atom("mdhd", &media), &handler, &info]);
        let label = if sound { atom("udta", &[&atom("name", &[name.as_bytes()])]) } else { vec![] };
        atom("trak", &[&header, &media, &label])
    }

    /// Где лежит каждый кадр, сколько весит и сколько длится.
    fn table(&self, whole: bool) -> Vec<u8> {
        let samples = if whole { &self.samples[..] } else { &[] };
        let chunks = if whole { &self.chunks[..] } else { &[] };
        let list = |rows: Vec<Vec<u8>>| [be(rows.len() as u32).to_vec(), rows.concat()].concat();
        let durations = samples.chunk_by(|a, b| a.duration == b.duration);
        let durations = list(durations.map(|run| [be(run.len() as u32), be(run[0].duration)].concat()).collect());
        let shifts = samples.chunk_by(|a, b| a.shift == b.shift);
        let shifts = list(shifts.map(|run| [be(run.len() as u32), be(run[0].shift as u32)].concat()).collect());
        let mixed = samples.iter().any(|s| s.shift != 0);
        let shifts = if mixed { atom("ctts", &[&be(0x0100_0000), &shifts]) } else { vec![] };
        let (mut first, mut runs) = (1, vec![]);
        for run in chunks.chunk_by(|a, b| a.1 == b.1) {
            runs.push([be(first), be(run[0].1 as u32), be(1)].concat());
            first += run.len() as u32;
        }
        let sizes: Vec<_> = samples.iter().flat_map(|s| be(s.size)).collect();
        let far = chunks.last().is_some_and(|c| c.0 > u32::MAX as u64);
        let place = |c: &(u64, usize)| if far { c.0.to_be_bytes().to_vec() } else { be(c.0 as u32).to_vec() };
        let keys = match self.sound() {
            true => vec![],
            false => {
                let keys = samples.iter().enumerate().filter(|(_, s)| s.key);
                atom("stss", &[&[0; 4], &list(keys.map(|(i, _)| be(i as u32 + 1).to_vec()).collect())])
            }
        };
        atom(
            "stbl",
            &[
                &atom("stsd", &[&[0; 4], &be(1), &self.format()]),
                &atom("stts", &[&[0; 4], &durations]),
                &shifts,
                &keys,
                &atom("stsc", &[&[0; 4], &list(runs)]),
                &atom("stsz", &[&[0; 8], &be(samples.len() as u32), &sizes]),
                &atom(if far { "co64" } else { "stco" }, &[&[0; 4], &list(chunks.iter().map(place).collect())]),
            ],
        )
    }

    /// Чем сжата дорожка.
    fn format(&self) -> Vec<u8> {
        let reference: [u8; 8] = [0, 0, 0, 0, 0, 0, 0, 1];
        match &self.kind {
            Kind::Sound(_) => {
                // AAC-LC, 48 кГц, 2 канала, 192 кбит/с.
                let decoder = [&[4, 17, 0x40, 0x15, 0, 0, 0][..], &be(192_000), &be(192_000), &[5, 2, 0x11, 0x90]];
                let descriptor = [&[3, 25, 0, 0, 0][..], &decoder.concat(), &[6, 1, 2]].concat();
                let sizes = [&[0; 8][..], &[0, 2, 0, 16, 0, 0, 0, 0], &be(48_000 << 16)].concat();
                atom("mp4a", &[&reference, &sizes, &atom("esds", &[&[0; 4], &descriptor])])
            }
            Kind::Ready { entry, .. } => entry.clone(),
            Kind::Video(codec, (w, h), header) => {
                let (name, setup) = codec.describe(header);
                let color = atom("colr", &[b"nclx", &[0, 1, 0, 1, 0, 1, 0]]); // BT.709, 16–235
                let size = [(*w as u16).to_be_bytes(), (*h as u16).to_be_bytes()].concat();
                let dots =
                    [&be(72 << 16)[..], &be(72 << 16), &[0; 4], &[0, 1], &[0; 32], &[0, 24, 0xFF, 0xFF]].concat();
                atom(name, &[&reference, &[0; 16], &size, &dots, &setup, &color])
            }
        }
    }
}

fn be(n: u32) -> [u8; 4] {
    n.to_be_bytes()
}

/// Блок MP4: длина, имя, содержимое.
pub fn atom(name: &str, parts: &[&[u8]]) -> Vec<u8> {
    let body = parts.concat();
    [&be(body.len() as u32 + 8), name.as_bytes(), &body].concat()
}

/// Картинка без поворота и сдвига.
fn matrix() -> Vec<u8> {
    [0x1_0000, 0, 0, 0, 0x1_0000, 0, 0, 0, 0x4000_0000].map(be).concat()
}

/// Части кадра Annex B: то, что лежит между метками 00 00 01.
pub fn nals(data: &[u8]) -> impl Iterator<Item = &[u8]> {
    let next = |from: usize| data[from..].windows(3).position(|w| w == [0, 0, 1]).map(|i| from + i);
    let mut mark = next(0);
    std::iter::from_fn(move || {
        let start = mark? + 3;
        mark = next(start);
        let mut nal = &data[start..mark.unwrap_or(data.len())];
        while let [rest @ .., 0] = nal {
            nal = rest; // нуль перед 00 00 01 относится к следующей метке
        }
        Some(nal)
    })
    .filter(|nal| !nal.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// Блоки верхнего уровня: имя, место, длина.
    fn atoms(file: &[u8]) -> Vec<(String, usize, usize)> {
        let (mut at, mut found) = (0, vec![]);
        while at + 8 <= file.len() {
            let mut size = u32::from_be_bytes(file[at..at + 4].try_into().unwrap()) as usize;
            if size == 1 {
                size = u64::from_be_bytes(file[at + 8..at + 16].try_into().unwrap()) as usize;
            }
            found.push((String::from_utf8_lossy(&file[at + 4..at + 8]).into(), at, size));
            at += size;
        }
        assert_eq!(at, file.len(), "{found:?}");
        found
    }

    #[test]
    fn readable_in_pieces_while_recording_and_whole_at_the_end() {
        let path = std::env::temp_dir().join(format!("otkat-test-{}.mp4", std::process::id()));
        let header = [&[0, 0, 0, 1, 0x67, 100, 0, 51, 7][..], &[0, 0, 0, 1, 0x68, 4]].concat();
        let frame = |key: bool, body: u8| [&header[..], &[0, 0, 1, if key { 0x65 } else { 0x41 }, body, 0, 0]].concat();
        let kinds =
            vec![Kind::Video(Codec::H264, (1920, 1080), header.clone()), Kind::Sound("Игра"), Kind::Sound("Микрофон")];
        let mut mp4 = Mp4::new(File::create(&path).unwrap(), kinds).unwrap();
        for n in 0..4 {
            mp4.push(0, &frame(n % 2 == 0, 0x90 + n), 1500, 0, n % 2 == 0);
            mp4.push(1, &[1, 2, 3], 1024, 0, true);
            mp4.push(2, &[9; 5], 1024, 0, true);
            if n % 2 == 1 {
                mp4.flush().unwrap();
            }
        }
        let names = |file: &[u8]| atoms(file).into_iter().map(|a| a.0).collect::<Vec<_>>().join(" ");
        assert_eq!(names(&fs::read(&path).unwrap()), "ftyp free moov moof mdat moof mdat");

        let chunks: Vec<Vec<_>> = mp4.tracks.iter().map(|t| t.chunks.clone()).collect();
        mp4.finish().unwrap();
        let file = fs::read(&path).unwrap();
        fs::remove_file(&path).unwrap();
        assert_eq!(names(&file), "ftyp mdat moov");
        // Параметры потока и разделители выброшены, перед кадром — его длина.
        let at = chunks[0][1].0 as usize;
        assert_eq!(file[at..at + 12], [0, 0, 0, 2, 0x65, 0x92, 0, 0, 0, 2, 0x41, 0x93]);
        assert_eq!(file[chunks[1][0].0 as usize..][..6], [1, 2, 3, 1, 2, 3]);
        assert_eq!(file[chunks[2][1].0 as usize..][..10], [9; 10]);
    }

    #[test]
    fn splits_annex_b() {
        let found = |data: &[u8]| nals(data).map(<[u8]>::to_vec).collect::<Vec<_>>();
        assert_eq!(found(&[0, 0, 0, 1, 7, 7, 0, 0, 1, 8, 0, 0, 0, 1, 5, 0, 3]), [vec![7, 7], vec![8], vec![5, 0, 3]]);
        assert!(found(&[]).is_empty() && found(&[0, 0, 1]).is_empty() && found(&[1, 2, 3]).is_empty());
    }
}
