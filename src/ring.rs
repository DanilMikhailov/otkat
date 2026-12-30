//! Кольцевые буферы: последние N секунд сжатого видео и несжатого звука.
//! Здесь нет Windows API, поэтому логика целиком покрыта тестами внизу файла.
// ponytail: всё в ОЗУ (2 мин × 20 Мбит/с ≈ 300 МБ). Если понадобятся десятки минут — хранить кадры в файле.

use crate::codec::Codec;
use std::{collections::VecDeque, sync::Arc};

/// Всё время в программе — в единицах по 100 нс, как в Media Foundation и WASAPI.
pub const SEC: i64 = 10_000_000;
pub const RATE: i64 = 48_000;

/// Время → номер отсчёта звука. 3/625 = 48000/10⁷; так произведение не переполняется.
pub fn sample_at(time: i64) -> i64 {
    time * 3 / 625
}

pub struct Packet {
    pub time: i64,
    pub key: bool,
    pub data: Vec<u8>,
}

/// Что нужно знать о видеопотоке, чтобы собрать из него файл.
#[derive(Clone, Default)]
pub struct Format {
    pub codec: Codec,
    pub size: (u32, u32),
    /// Параметры потока: у H.264 это SPS и PPS в виде Annex B.
    pub header: Vec<u8>,
}

pub struct Video {
    pub keep: i64,
    format: Format,
    packets: VecDeque<Arc<Packet>>,
    /// Номер первого кадра в буфере, если считать все кадры с самого начала.
    first: usize,
}

impl Video {
    pub const fn new() -> Self {
        Self {
            keep: 0,
            format: Format { codec: Codec::H264, size: (0, 0), header: Vec::new() },
            packets: VecDeque::new(),
            first: 0,
        }
    }

    /// Добавляет кадр и говорит, сколько их теперь в буфере. Ноль — кадр не пригодился:
    /// до него не было ключевого или это вообще не видео.
    pub fn push(&mut self, time: i64, (codec, size): (Codec, (u32, u32)), data: Vec<u8>) -> usize {
        let (key, header) = codec.inspect(&data);
        if !header.is_empty() && header != self.format.header {
            // Кодер запустился с другими параметрами: старые кадры в один файл с новыми не сложить.
            self.forget(self.packets.len());
            self.format = Format { codec, size, header };
        }
        if self.packets.back().is_some_and(|last| time - last.time > self.keep) {
            // Компьютер спал или был заблокирован дольше, чем длится повтор: прежнее устарело.
            self.forget(self.packets.len());
        }
        if self.packets.is_empty() && !key {
            return 0; // клип обязан начинаться с ключевого кадра
        }
        self.packets.push_back(Arc::new(Packet { time, key, data }));
        // Выбрасываем старую группу кадров целиком и только когда оставшихся хватает на `keep`.
        while let Some(next) = self.packets.iter().skip(1).position(|p| p.key).map(|i| i + 1) {
            if self.packets[next].time > time - self.keep {
                break;
            }
            self.forget(next);
        }
        if self.length() > 2 * self.keep + 60 * SEC {
            // Кодер не ставит ключевых кадров, и резать буфер негде. Лучше начать заново, чем съесть всю память.
            self.forget(self.packets.len());
        }
        self.packets.len()
    }

    /// Ключевого кадра не было уже три секунды.
    pub fn stale(&self) -> bool {
        let recent = |last| self.packets.iter().rev().take_while(move |p| p.time > last - 3 * SEC);
        self.newest().is_some_and(|last| !recent(last).any(|p| p.key))
    }

    /// Освобождает память.
    pub fn clear(&mut self) {
        self.forget(self.packets.len());
        self.packets.shrink_to_fit();
    }

    fn forget(&mut self, count: usize) {
        self.packets.drain(..count);
        self.first += count;
    }

    /// Сколько уже накоплено.
    pub fn length(&self) -> i64 {
        match (self.packets.front(), self.packets.back()) {
            (Some(first), Some(last)) => last.time - first.time,
            _ => 0,
        }
    }

    /// Номер первого ключевого кадра начиная с `time`.
    pub fn key_since(&self, time: i64) -> Option<usize> {
        self.packets.iter().position(|p| p.key && p.time >= time).map(|i| self.first + i)
    }

    /// Номер последнего ключевого кадра не позже `time`.
    pub fn key_before(&self, time: i64) -> usize {
        self.first + self.packets.iter().rposition(|p| p.key && p.time <= time).unwrap_or(0)
    }

    /// Время самого нового кадра.
    pub fn newest(&self) -> Option<i64> {
        self.packets.back().map(|p| p.time)
    }

    /// Очередная порция обычной записи: кадры с номера `next`, но не новее `until`.
    /// Сдвигает `next` за последний отданный. Чего в буфере уже нет, пропускает.
    pub fn take(&self, next: &mut usize, until: i64) -> (Format, Vec<Arc<Packet>>) {
        let from = next.saturating_sub(self.first).min(self.packets.len());
        let frames: Vec<_> = self.packets.range(from..).take_while(|p| p.time <= until).cloned().collect();
        *next = self.first + from + frames.len();
        (self.format.clone(), frames)
    }

    /// Последние `last` единиц времени или чуть больше: начинается клип с ключевого кадра.
    /// Копируются только ссылки на кадры, так что запись почти не ждёт.
    pub fn snapshot(&self, last: i64) -> (Format, Vec<Arc<Packet>>) {
        let since = self.newest().unwrap_or(0).saturating_sub(last);
        let from = self.key_before(since) - self.first;
        (self.format.clone(), self.packets.range(from..).cloned().collect())
    }
}

pub struct Audio {
    pub keep: usize,
    first: i64,
    pcm: VecDeque<[i16; 2]>,
}

impl Audio {
    pub const fn new() -> Self {
        Self { keep: 0, first: 0, pcm: VecDeque::new() }
    }

    /// Освобождает память.
    pub fn clear(&mut self) {
        *self = Self { keep: self.keep, ..Self::new() };
    }

    /// Подмешивает звук, начиная с отсчёта `at`. Пропуски остаются тишиной.
    pub fn mix(&mut self, at: i64, frames: &[[i16; 2]]) {
        // Пока всё молчит, WASAPI ничего не присылает — не забиваем память долгой тишиной.
        if self.pcm.is_empty() || at > self.first + (self.pcm.len() + self.keep) as i64 {
            self.pcm.clear();
            self.first = at;
        }
        let end = usize::try_from(at + frames.len() as i64 - self.first).unwrap_or(0);
        if end > self.pcm.len() {
            self.pcm.resize(end, [0; 2]);
        }
        for (i, frame) in (at - self.first..).zip(frames) {
            if let Some(old) = usize::try_from(i).ok().and_then(|i| self.pcm.get_mut(i)) {
                *old = [old[0].saturating_add(frame[0]), old[1].saturating_add(frame[1])];
            }
        }
        let extra = self.pcm.len().saturating_sub(self.keep);
        self.pcm.drain(..extra);
        self.first += extra as i64;
    }

    /// Отсчёты с `from` по `to`; чего нет в буфере — тишина.
    pub fn range(&self, from: i64, to: i64) -> Vec<[i16; 2]> {
        let get = |i: i64| usize::try_from(i - self.first).ok().and_then(|i| self.pcm.get(i));
        (from..to).map(|i| get(i).copied().unwrap_or_default()).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SPS: &[u8] = &[0, 0, 0, 1, 0x67, 1, 2, 3];
    const PPS: &[u8] = &[0, 0, 0, 1, 0x68, 4];

    /// Как у Intel: разделитель кадров, а PPS — перед каждым кадром, а не только перед ключевым.
    fn frame(key: bool, sps: &[u8]) -> Vec<u8> {
        let mut v = vec![0, 0, 0, 1, 0x09, 0x10];
        if key {
            v.extend([sps, PPS, &[0, 0, 1, 0x65, 0x88]].concat());
        } else {
            v.extend([PPS, &[0, 0, 1, 0x41, 0x9A]].concat());
        }
        v
    }

    /// 60 к/с, ключевой кадр каждые 2 с.
    fn feed(v: &mut Video, frames: std::ops::Range<i64>, sps: &[u8]) {
        for n in frames {
            v.push(n * SEC / 60, (Codec::H264, (1920, 1080)), frame(n % 120 == 0, sps));
        }
    }

    #[test]
    fn finds_key_frames_and_headers() {
        assert_eq!(Codec::H264.inspect(&frame(true, SPS)), (true, [SPS, PPS].concat()));
        assert_eq!(Codec::H264.inspect(&frame(false, SPS)), (false, vec![]));
        assert_eq!(Codec::H264.inspect(&[]), (false, vec![]));
        assert_eq!(Codec::H264.inspect(&[0, 0, 1]), (false, vec![]));
    }

    #[test]
    fn short_clip_is_the_end_of_the_long_one() {
        let mut v = Video { keep: 60 * SEC, ..Video::new() };
        feed(&mut v, 0..1800, SPS);
        let short = v.snapshot(5 * SEC).1;
        assert!(short[0].key && short.last().map(|p| p.time) == v.newest());
        assert!((5 * SEC..=7 * SEC).contains(&(v.newest().unwrap() - short[0].time)));
        assert_eq!(v.snapshot(i64::MAX).1.len(), 1800);
        v.clear();
        assert!(v.snapshot(5 * SEC).1.is_empty() && v.length() == 0);
        feed(&mut v, 1801..2000, SPS); // после паузы — снова с ключевого кадра
        assert_eq!(v.snapshot(i64::MAX).1[0].time, 1920 * SEC / 60);
    }

    #[test]
    fn clip_covers_the_requested_time_and_starts_with_a_key_frame() {
        let mut v = Video { keep: 10 * SEC, ..Video::new() };
        feed(&mut v, 1..60, SPS); // без ключевого кадра начинать нельзя
        assert!(v.snapshot(i64::MAX).1.is_empty());
        for end in [120, 600, 601, 719, 720, 721, 3600, 4000] {
            let mut v = Video { keep: 10 * SEC, ..Video::new() };
            feed(&mut v, 0..end + 1, SPS);
            let (format, clip) = v.snapshot(i64::MAX);
            let length = clip.last().unwrap().time - clip[0].time;
            assert!(clip[0].key);
            assert!(length >= (end * SEC / 60).min(10 * SEC), "{end}: {length}");
            assert!(length < 12 * SEC + SEC / 60, "{end}: {length}");
            assert_eq!(format.header, [SPS, PPS].concat());
        }
    }

    #[test]
    fn restart_keeps_frames_unless_the_stream_changed() {
        let mut v = Video { keep: 10 * SEC, ..Video::new() };
        feed(&mut v, 0..120, SPS);
        feed(&mut v, 240..360, SPS); // тот же кодер после паузы
        assert_eq!(v.snapshot(i64::MAX).1.len(), 240);
        feed(&mut v, 360..370, &[0, 0, 0, 1, 0x67, 9]);
        assert_eq!(v.snapshot(i64::MAX).1.len(), 10);
    }

    #[test]
    fn long_pause_drops_what_is_too_old() {
        let mut v = Video { keep: 10 * SEC, ..Video::new() };
        feed(&mut v, 0..240, SPS);
        feed(&mut v, 600..610, SPS); // 6 секунд паузы — ещё в пределах повтора
        assert_eq!(v.snapshot(i64::MAX).1.len(), 250);
        feed(&mut v, 60 * 3600..60 * 3600 + 5, SPS); // час сна
        assert_eq!(v.snapshot(i64::MAX).1.len(), 5);
        assert_eq!(v.length(), 4 * SEC / 60);
    }

    #[test]
    fn encoder_without_key_frames_is_noticed_and_cannot_eat_all_memory() {
        let mut v = Video { keep: 10 * SEC, ..Video::new() };
        assert_eq!(v.push(0, (Codec::H264, (1, 1)), vec![7; 100]), 0); // не H.264
        assert_eq!(v.push(0, (Codec::H264, (1, 1)), frame(false, SPS)), 0);
        for n in 0..60 * 600 {
            v.push(n * SEC / 60, (Codec::H264, (1, 1)), frame(n == 0, SPS));
            assert_eq!(v.stale(), v.length() >= 3 * SEC, "{n}");
            assert!(v.length() <= 80 * SEC);
        }
        assert!(v.snapshot(i64::MAX).1.is_empty()); // ждём ключевого кадра
        assert!(!v.stale());
        assert_eq!(v.push(600 * SEC, (Codec::H264, (1, 1)), frame(true, SPS)), 1);
    }

    #[test]
    fn recording_takes_every_frame_once() {
        let mut v = Video { keep: 5 * SEC, ..Video::new() };
        feed(&mut v, 0..1000, SPS); // начало уже вытеснено из буфера
        let mut next = v.key_before(999 * SEC / 60);
        let (_, frames) = v.take(&mut next, 970 * SEC / 60);
        assert!(frames[0].key);
        assert_eq!(frames[0].time, 960 * SEC / 60); // ближайший ключевой кадр перед началом
        let mut times: Vec<_> = frames.iter().map(|p| p.time).collect();
        for n in 1000..1900 {
            // Кодер, который переставляет соседние кадры, не должен сбить счёт.
            let time = (n ^ (n % 120 / 2 % 2)) * SEC / 60;
            v.push(time, (Codec::H264, (1920, 1080)), frame(n % 120 == 0, SPS));
            if n % 13 == 0 {
                times.extend(v.take(&mut next, (n - 20) * SEC / 60).1.iter().map(|p| p.time));
            }
        }
        times.extend(v.take(&mut next, i64::MAX).1.iter().map(|p| p.time));
        times.sort();
        assert_eq!(times, (960..1900).map(|n| n * SEC / 60).collect::<Vec<_>>());
        assert!(v.take(&mut next, i64::MAX).1.is_empty());
        // Запись отстала больше, чем на весь буфер: продолжаем с ключевого кадра, а не с середины группы.
        assert!(v.take(&mut 0, i64::MAX).1[0].key);
        assert_eq!(Video::new().key_before(0), 0);
        let mut next = v.key_since(1700 * SEC / 60).unwrap();
        assert_eq!(v.take(&mut next, i64::MAX).1[0].time, 1800 * SEC / 60);
        assert_eq!(v.key_since(1801 * SEC / 60), None);
    }

    #[test]
    fn audio_mixes_pads_and_trims() {
        let mut a = Audio { keep: 100, ..Audio::new() };
        a.mix(1000, &[[1, 1]; 10]);
        a.mix(1020, &[[2, 2]; 10]); // 10 отсчётов тишины между пакетами
        a.mix(1005, &[[i16::MAX, 5]; 10]); // второй источник поверх первого, с насыщением
        let r = a.range(998, 1031);
        assert_eq!(r[..3], [[0, 0], [0, 0], [1, 1]]);
        assert_eq!(r[7], [i16::MAX, 6]);
        assert_eq!(r[12], [i16::MAX, 5]);
        assert_eq!(r[17..22], [[0, 0]; 5]);
        assert_eq!(r[22..], [[2, 2]; 10].into_iter().chain([[0, 0]]).collect::<Vec<_>>());

        a.mix(1100, &[[3, 3]; 50]);
        assert_eq!((a.first, a.pcm.len()), (1050, 100));
        a.mix(0, &[[9, 9]; 5]); // опоздавший пакет — мимо
        assert_eq!(a.range(1050, 1051), [[0, 0]]);
        a.mix(i64::MAX / 2, &[[4, 4]; 5]); // час тишины не должен занять память
        assert_eq!(a.pcm.len(), 5);
    }
}
