//! Чем сжато видео: H.264, HEVC или AV1. Здесь всё, чем они отличаются для буфера и для MP4. Windows API здесь нет.

use crate::mp4::{atom, nals};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Codec {
    #[default]
    H264,
    Hevc,
    Av1,
}
use Codec::*;

pub const CODECS: [Codec; 3] = [H264, Hevc, Av1];

impl Codec {
    pub fn name(self) -> &'static str {
        ["H.264", "HEVC", "AV1"][self as usize]
    }

    /// Ключевой ли это кадр и какие в нём параметры потока. Они нужны, чтобы собрать файл, и меняются только вместе
    /// с кодером.
    pub fn inspect(self, data: &[u8]) -> (bool, Vec<u8>) {
        if self == Av1 {
            return av1(data);
        }
        let mut header = vec![];
        for nal in nals(data) {
            let kind = self.kind(nal);
            if self.picture(kind) {
                return (if self == H264 { kind == 5 } else { (16..=21).contains(&kind) }, header);
            }
            // Одиночный PPS не считаем: Intel повторяет его перед каждым кадром, и буфер принимал бы каждый кадр
            // за начало нового потока.
            let first = if self == H264 { kind == 7 } else { matches!(kind, 32 | 33) };
            if self.setup(kind) && (first || !header.is_empty()) {
                header.extend([0, 0, 0, 1]);
                header.extend(nal);
            }
        }
        (false, header)
    }

    fn kind(self, nal: &[u8]) -> u8 {
        if self == H264 { nal[0] & 0x1F } else { nal[0] >> 1 & 0x3F }
    }

    fn picture(self, kind: u8) -> bool {
        if self == H264 { matches!(kind, 1..=5) } else { kind < 32 }
    }

    /// Параметры потока: SPS и PPS, а у HEVC ещё VPS.
    fn setup(self, kind: u8) -> bool {
        if self == H264 { matches!(kind, 7 | 8) } else { matches!(kind, 32..=34) }
    }

    /// Дописывает кадр в том виде, в каком его хранит MP4.
    pub fn store(self, data: &[u8], to: &mut Vec<u8>) {
        if self == Av1 {
            // Разделители кадров (2) и набивка (15) в MP4 не нужны.
            for part in parts(data).filter(|part| !matches!(part.kind, 2 | 15)) {
                part.store(to);
            }
            return;
        }
        // Параметры потока уже в оглавлении, а разделители кадров в MP4 не нужны.
        let border = if self == H264 { 9 } else { 35 };
        for nal in nals(data).filter(|nal| !self.setup(self.kind(nal)) && self.kind(nal) != border) {
            to.extend((nal.len() as u32).to_be_bytes());
            to.extend(nal);
        }
    }

    /// Имя вида сжатия в MP4 и блок с параметрами потока.
    pub fn describe(self, header: &[u8]) -> (&'static str, Vec<u8>) {
        let set = |kind| {
            let sets: Vec<_> = nals(header).filter(|nal| self.kind(nal) == kind).collect();
            let sized = sets.iter().map(|nal| [&(nal.len() as u16).to_be_bytes()[..], nal].concat());
            (sets.len() as u8, sized.collect::<Vec<_>>().concat())
        };
        match self {
            H264 => {
                let ((n, sps), (m, pps)) = (set(7), set(8));
                let profile = sps.get(3..6).unwrap_or(&[100, 0, 51]).to_vec();
                // У старших профилей дописывается вид картинки: 4:2:0, 8 бит.
                let deep: &[u8] = if profile[0] >= 100 { &[0xFD, 0xF8, 0xF8, 0] } else { &[] };
                ("avc1", atom("avcC", &[&[1], &profile, &[0xFF, 0xE0 | n], &sps, &[m], &pps, deep]))
            }
            Hevc => {
                let sps = nals(header).find(|nal| self.kind(nal) == 33).map_or(vec![], plain);
                // В SPS за двумя байтами заголовка и одним служебным лежат двенадцать: профиль и уровень.
                let profile = sps.get(3..15).unwrap_or(&[1, 0x60, 0, 0, 0, 0x90, 0, 0, 0, 0, 0, 153]).to_vec();
                let service = sps.get(2).copied().unwrap_or(1);
                let layers = ((service >> 1 & 7) + 1) << 3 | (service & 1) << 2 | 3; // длина кадра — четыре байта
                let sets = [32, 33, 34].map(|kind| {
                    let (count, sized) = set(kind);
                    [&[0x80 | kind, 0, count][..], &sized].concat()
                });
                // Дальше: деление картинки неизвестно, 4:2:0, 8 бит, частота неизвестна.
                let rest = [0xF0, 0, 0xFC, 0xFD, 0xF8, 0xF8, 0, 0, layers, 3];
                ("hvc1", atom("hvcC", &[&[1], &profile, &rest, &sets.concat()]))
            }
            Av1 => {
                let (profile, level, tier) = sequence(header).unwrap_or((0, 13, 0));
                // 8 бит, 4:2:0.
                ("av01", atom("av1C", &[&[0x81, profile << 5 | level, tier << 7 | 0x0C, 0], header]))
            }
        }
    }
}

/// Убирает из NAL вставленные тройки: 00 00 03 в потоке значит 00 00.
fn plain(nal: &[u8]) -> Vec<u8> {
    let mut clean: Vec<u8> = vec![];
    for byte in nal {
        if !(*byte == 3 && clean.ends_with(&[0, 0])) {
            clean.push(*byte);
        }
    }
    clean
}

/// Часть потока AV1.
struct Part<'a> {
    kind: u8,
    /// Первый байт и, если есть, второй.
    head: &'a [u8],
    body: &'a [u8],
}

impl Part<'_> {
    /// Записывает часть вместе с её длиной: последнюю в кадре кодер имеет право отдать без неё.
    fn store(&self, to: &mut Vec<u8>) {
        to.push(self.head[0] | 2);
        to.extend(&self.head[1..]);
        let mut size = self.body.len();
        loop {
            let more = size > 0x7F;
            to.push((size & 0x7F) as u8 | (more as u8) << 7);
            size >>= 7;
            if !more {
                break;
            }
        }
        to.extend(self.body);
    }
}

fn parts(mut data: &[u8]) -> impl Iterator<Item = Part<'_>> {
    std::iter::from_fn(move || {
        let first = *data.first()?;
        let (head, mut rest) = data.split_at_checked(1 + (first >> 2 & 1) as usize)?;
        let mut size = rest.len();
        if first & 2 != 0 {
            size = 0;
            for i in 0..8 {
                let (byte, tail) = rest.split_first()?;
                size |= ((byte & 0x7F) as usize) << (7 * i);
                rest = tail;
                if byte & 0x80 == 0 {
                    break;
                }
            }
        }
        let (body, tail) = rest.split_at_checked(size)?;
        data = tail;
        Some(Part { kind: first >> 3 & 15, head, body })
    })
}

fn av1(data: &[u8]) -> (bool, Vec<u8>) {
    let mut header = vec![];
    for part in parts(data) {
        match part.kind {
            1 => part.store(&mut header),
            // Кадр. Старший бит — «показать прежний», следующие два — вид, и ноль среди них значит ключевой.
            3 | 6 => return (part.body.first().is_some_and(|b| b & 0xE0 == 0), header),
            _ => {}
        }
    }
    (false, header)
}

/// Профиль, уровень и разряд из заголовка потока AV1.
fn sequence(header: &[u8]) -> Option<(u8, u8, u8)> {
    let part = parts(header).find(|part| part.kind == 1)?;
    let mut at = 0;
    let mut bits = |count: usize| -> Option<u32> {
        let mut value = 0;
        for _ in 0..count {
            value = value << 1 | (part.body.get(at / 8)? >> (7 - at % 8) & 1) as u32;
            at += 1;
        }
        Some(value)
    };
    let profile = bits(3)? as u8;
    bits(1)?; // одиночный снимок
    if bits(1)? == 1 {
        return Some((profile, bits(5)? as u8, 0)); // короткий заголовок
    }
    if bits(1)? == 1 {
        // Сведения о частоте кадров: пропускаем.
        bits(64)?;
        if bits(1)? == 1 {
            let mut zeros = 0;
            while bits(1)? == 0 {
                zeros += 1;
            }
            bits(zeros)?;
        }
        if bits(1)? == 1 {
            bits(47)?;
        }
    }
    bits(1 + 5 + 12)?; // задержка показа, число слоёв и какие из них нужны
    let level = bits(5)? as u8;
    Some((profile, level, if level > 7 { bits(1)? as u8 } else { 0 }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hevc_frames() {
        let nal = |kind: u8, body: &[u8]| [&[0, 0, 0, 1, kind << 1, 1][..], body].concat();
        let sps = [1, 1, 0x60, 0, 0, 3, 0, 0x90, 0, 0, 3, 0, 0, 3, 0, 120, 0xA0];
        let sets = [nal(32, &[7]), nal(33, &sps), nal(34, &[9])].concat();
        let key = [nal(35, &[0x50]), sets.clone(), nal(19, &[0x80, 1])].concat();
        assert_eq!(Hevc.inspect(&key), (true, sets.clone()));
        assert_eq!(Hevc.inspect(&nal(1, &[0x80])), (false, vec![]));
        assert_eq!(Hevc.inspect(&[nal(34, &[9]), nal(1, &[0x80])].concat()), (false, vec![])); // один PPS — не начало
        let mut stored = vec![];
        Hevc.store(&key, &mut stored);
        assert_eq!(stored, [0, 0, 0, 4, 19 << 1, 1, 0x80, 1]);
        let (name, about) = Hevc.describe(&sets);
        // Тройки-вставки из профиля убраны, уровень 4.0 встал на своё место.
        assert_eq!((name, &about[8..21]), ("hvc1", &[1, 1, 0x60, 0, 0, 0, 0x90, 0, 0, 0, 0, 0, 120][..]));
        assert_eq!(about[29..31], [0x0F, 3]);
    }

    #[test]
    fn av1_frames() {
        // Заголовок потока: профиль 0, уровень 13 (5.1), разряд 0.
        let sequence_header = [0x0A, 4, 0x00, 0x00, 0x00, 0x68];
        let key = [&[0x12, 0][..], &sequence_header, &[0x32, 2, 0x10, 5]].concat();
        assert_eq!(Av1.inspect(&key), (true, sequence_header.to_vec()));
        assert_eq!(Av1.inspect(&[0x12, 0, 0x32, 2, 0x30, 5]), (false, vec![]));
        assert_eq!(sequence(&sequence_header), Some((0, 13, 0)));
        let mut stored = vec![];
        Av1.store(&[0x12, 0, 0x30, 0x10, 5], &mut stored); // последняя часть без длины
        assert_eq!(stored, [0x32, 2, 0x10, 5]);
        assert_eq!(Av1.describe(&sequence_header).1[8..12], [0x81, 13, 0x0C, 0]);
        assert_eq!((parts(&[0x32, 9, 1]).count(), Av1.inspect(&[]).0), (0, false)); // обрезанный кадр
    }
}
