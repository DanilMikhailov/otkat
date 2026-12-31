//! Один ролик: сжатые кадры из буфера как есть и звук, который по дороге кодируется в AAC.

use crate::{
    AUDIO,
    audio::FORMAT,
    current, files, log,
    mp4::{Kind, Mp4, TICKS},
    ring::{Format, Packet, RATE, SEC, sample_at},
    video::{at, pull, sample},
};
use std::{
    collections::VecDeque,
    fs::{self, File},
    path::PathBuf,
    sync::Arc,
};
use windows::{
    Win32::{
        Media::MediaFoundation::*,
        System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance},
    },
    core::{Error, GUID, Result},
};

/// Отсчётов в одном кадре AAC.
pub const FRAME: i64 = 1024;
/// На сколько кадров заглядываем вперёд, чтобы узнать порядок их показа.
const AHEAD: usize = 4;

/// Дорожка звука: какие линии буфера в неё входят и свой кодер.
struct Voice {
    lines: &'static [usize],
    coder: IMFTransform,
}

/// Что известно о файле, когда он готов.
#[derive(Clone)]
pub struct Saved {
    pub path: PathBuf,
    pub size: (u32, u32),
    pub fps: u32,
    pub seconds: f64,
    pub sound: bool,
}

pub struct Clip {
    pub format: Format,
    pub saved: Saved,
    mp4: Mp4,
    voices: Vec<Voice>,
    /// Почему звука в файле нет или он оборвался. Видео важнее, поэтому файл из-за этого не бросаем.
    mute: Option<Error>,
    /// Обычная запись: каждый кусок сразу отправляем на диск, чтобы он пережил зависание.
    live: bool,
    start: i64,
    /// Время, до которого файл уже на диске.
    flushed: i64,
    /// Сколько отсчётов звука уже записано.
    heard: i64,
    /// Кадры в порядке кодера, которых в файле ещё нет, и моменты их показа по возрастанию. Обычно порядок один
    /// и тот же, но кодер может и не послушаться просьбы не сжимать кадры вперемешку.
    queue: VecDeque<Arc<Packet>>,
    times: Vec<i64>,
}

impl Clip {
    /// `start` — время первого кадра, с него же начинается звук.
    pub unsafe fn create(path: PathBuf, format: Format, start: i64, live: bool) -> Result<Self> {
        let cfg = current();
        // Плееры играют первую дорожку, поэтому на ней всегда всё вместе.
        let mut plan: Vec<(&str, &[usize])> = vec![];
        if !cfg.sound.is_empty() {
            plan.push(("Компьютер", &[0]));
        }
        plan.extend([("Микрофон", &[1][..]), ("Микрофон 2", &[2]), ("Микрофон 3", &[3])].iter().take(cfg.mic.len()));
        if plan.len() < 2 || !cfg.split {
            plan.clear(); // порознь то же самое, что и вместе
        }
        if !(cfg.sound.is_empty() && cfg.mic.is_empty()) {
            plan.insert(0, ("Всё вместе", &[0, 1, 2, 3]));
        }
        let voices = plan.iter().map(|&(_, lines)| Ok(Voice { lines, coder: aac()? })).collect::<Result<Vec<_>>>();
        let (voices, mute) = voices.map_or_else(|e| (vec![], Some(silent(e))), |v| (v, None));
        let sounds = plan.iter().take(voices.len()).map(|(name, _)| Kind::Sound(name));
        let kinds = [Kind::Video(format.codec, format.size, format.header.clone())].into_iter().chain(sounds).collect();
        let file = File::create_new(&path)?; // дальше файл точно наш, и при неудаче его можно убрать
        let mp4 = Mp4::new(file, kinds).inspect_err(|_| drop(fs::remove_file(&path)))?;
        let saved = Saved { path, size: format.size, fps: cfg.fps, seconds: 0.0, sound: !voices.is_empty() };
        Ok(Self {
            format,
            saved,
            mp4,
            voices,
            mute,
            live,
            start,
            flushed: start,
            heard: 0,
            queue: VecDeque::new(),
            times: vec![],
        })
    }

    /// Принимает очередной кадр, а пишет один из прежних.
    pub unsafe fn push(&mut self, frame: &Arc<Packet>) -> Result<()> {
        self.times.insert(self.times.partition_point(|time| *time <= frame.time), frame.time);
        self.queue.push_back(frame.clone());
        if self.queue.len() > AHEAD { self.write() } else { Ok(()) }
    }

    /// Дописывает последние кадры и закрывает файл. Закрыть пробуем и после ошибки: иначе пропадёт всё.
    /// Возвращает, что не так со звуком.
    pub unsafe fn finish(mut self) -> Result<Option<Error>> {
        let written = (0..self.queue.len()).try_for_each(|_| self.write());
        for (i, voice) in self.voices.iter().enumerate() {
            let _ = voice.coder.ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0); // последние кадры ещё в кодере
            while let Ok(Some((_, data))) = pull(&voice.coder) {
                self.mp4.push(i + 1, &data, FRAME as u32, 0, true);
            }
        }
        self.mp4.marks = files::marks(self.start, self.start + (self.saved.seconds * SEC as f64) as i64);
        self.mp4.finish()?;
        written.map(|_| self.mute)
    }

    unsafe fn write(&mut self) -> Result<()> {
        let frame = self.queue.pop_front().unwrap();
        // Кадр занимает в файле очередной по порядку момент, а показывают его, может быть, раньше или позже.
        let time = self.times.remove(0);
        let end = self.times.first().copied().unwrap_or(time + SEC / self.saved.fps as i64);
        let ticks = |time: i64| (time - self.start) * TICKS / SEC;
        let (duration, shift) = (ticks(end) - ticks(time), ticks(frame.time) - ticks(time));
        self.mp4.push(0, &frame.data, duration as u32, shift as i32, frame.key);
        if let Err(e) = self.listen(sample_at(end) - sample_at(self.start)) {
            self.voices.clear();
            self.mute = Some(silent(e));
        }
        self.saved.seconds = (end - self.start) as f64 / SEC as f64;
        if end - self.flushed > 2 * SEC {
            self.flushed = end;
            self.mp4.flush()?;
            if self.live {
                self.mp4.file.sync_data()?;
            }
        }
        Ok(())
    }

    /// Кодирует звук до отсчёта `until`.
    unsafe fn listen(&mut self, until: i64) -> Result<()> {
        while !self.voices.is_empty() && self.heard + FRAME <= until {
            let from = sample_at(self.start) + self.heard;
            let lines = AUDIO.lock().unwrap().each_ref().map(|line| line.range(from, from + FRAME));
            for (i, voice) in self.voices.iter().enumerate() {
                let sum = |n: usize| {
                    voice.lines.iter().fold(0i16, |sum, &line| sum.saturating_add(lines[line][n / 2][n % 2]))
                };
                let pcm: Vec<u8> = (0..FRAME as usize * 2).flat_map(|n| sum(n).to_le_bytes()).collect();
                let input = sample(&pcm, self.heard * SEC / RATE, FRAME * SEC / RATE)?;
                voice.coder.ProcessInput(0, &input, 0).map_err(at("ProcessInput"))?;
                while let Some((_, data)) = pull(&voice.coder).map_err(at("ProcessOutput"))? {
                    self.mp4.push(i + 1, &data, FRAME as u32, 0, true);
                }
            }
            self.heard += FRAME;
        }
        Ok(())
    }
}

fn silent(e: Error) -> Error {
    let e = at("Звук не записался")(e);
    log(e.to_string());
    e
}

/// Кодер AAC, который входит в Windows.
pub unsafe fn aac() -> Result<IMFTransform> {
    let coder: IMFTransform = CoCreateInstance(&AACMFTEncoder, None, CLSCTX_INPROC_SERVER)?;
    coder.SetInputType(0, &audio_type(&MFAudioFormat_PCM, FORMAT.nAvgBytesPerSec)?, 0).map_err(at("SetInputType"))?;
    coder.SetOutputType(0, &audio_type(&MFAudioFormat_AAC, 24_000)?, 0).map_err(at("SetOutputType"))?; // 192 кбит/с
    coder.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
    coder.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
    Ok(coder)
}

pub unsafe fn audio_type(subtype: &GUID, bytes_per_second: u32) -> Result<IMFMediaType> {
    let t = MFCreateMediaType()?;
    t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
    t.SetGUID(&MF_MT_SUBTYPE, subtype)?;
    t.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, FORMAT.nSamplesPerSec)?;
    t.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, FORMAT.nChannels as u32)?;
    t.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, FORMAT.wBitsPerSample as u32)?;
    t.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, bytes_per_second)?;
    if *subtype == MFAudioFormat_PCM {
        t.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, FORMAT.nBlockAlign as u32)?;
    }
    Ok(t)
}
