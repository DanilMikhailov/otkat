//! Свои звуки программы. Они считаются здесь же, поэтому не зависят от звуковой схемы Windows, а в микшере громкости
//! у них отдельный ползунок «Откат».

use std::{
    f32::consts::TAU,
    sync::atomic::{AtomicU32, Ordering::Relaxed},
    thread,
};
#[cfg(windows)]
use {
    std::sync::atomic::AtomicBool,
    windows::{
        Win32::Media::Audio::{PlaySoundW, SND_MEMORY, SND_NODEFAULT, SND_SYNC},
        core::PCWSTR,
    },
};

const RATE: u32 = 48_000;

/// Громкость в процентах, ноль — молчать.
pub static VOLUME: AtomicU32 = AtomicU32::new(60);

#[derive(Clone, Copy, PartialEq)]
pub enum Tune {
    /// Обычная запись началась. Короткий: запись ждёт, пока он отзвучит.
    Start,
    Done,
    Mark,
    Bad,
}

/// Сколько звучит начало записи, в секундах.
pub const START: f32 = 0.26;

/// Ноты: частота, начало, как долго гаснет, громкость.
fn notes(tune: Tune) -> &'static [(f32, f32, f32, f32)] {
    match tune {
        Tune::Start => &[(659.3, 0.0, 0.07, 0.8), (987.8, 0.08, 0.05, 1.0)],
        Tune::Done => &[(784.0, 0.0, 0.16, 0.7), (1046.5, 0.09, 0.2, 0.8), (1568.0, 0.18, 0.34, 0.9)],
        Tune::Mark => &[(1318.5, 0.0, 0.05, 0.8)],
        Tune::Bad => &[(392.0, 0.0, 0.14, 1.0), (311.1, 0.14, 0.24, 1.0)],
    }
}

/// Не задерживает того, кто попросил.
pub fn play(tune: Tune) {
    let volume = VOLUME.load(Relaxed);
    if volume > 0 {
        thread::spawn(move || {
            sound(&wave(tune, volume as f32 / 100.0));
        });
    }
}

/// Играет файл WAV и ждёт, пока он кончится.
#[cfg(windows)]
fn sound(file: &[u8]) {
    let _ = unsafe { PlaySoundW(PCWSTR(file.as_ptr() as _), None, SND_MEMORY | SND_SYNC | SND_NODEFAULT) };
}

/// У PipeWire, PulseAudio и ALSA свои проигрыватели; какой-нибудь есть в каждой системе.
#[cfg(not(windows))]
fn sound(file: &[u8]) {
    let path = std::env::temp_dir().join(format!("otkat-{}.wav", std::process::id()));
    if std::fs::write(&path, file).is_ok() {
        let play = |by| std::process::Command::new(by).arg(&path).output().is_ok_and(|o| o.status.success());
        let _ = ["pw-play", "paplay", "aplay"].into_iter().any(play);
        let _ = std::fs::remove_file(path);
    }
}

/// Идёт ли прослушивание ролика.
#[cfg(windows)]
pub static LISTENING: AtomicBool = AtomicBool::new(false);

#[cfg(windows)]
/// Играет готовый стереозвук и ждёт, пока он кончится или его остановят.
pub fn listen(sound: &[[i16; 2]]) {
    self::sound(&file(2, sound.as_flattened()));
}
#[cfg(windows)]
pub fn hush() {
    let _ = unsafe { PlaySoundW(PCWSTR::null(), None, Default::default()) };
}

/// Файл WAV целиком: 48 кГц, 16 бит.
fn file(channels: u16, sound: &[i16]) -> Vec<u8> {
    let size = sound.len() as u32 * 2;
    let mut all = Vec::with_capacity(44 + size as usize);
    all.extend(b"RIFF");
    all.extend((36 + size).to_le_bytes());
    all.extend(b"WAVEfmt ");
    all.extend(16u32.to_le_bytes());
    all.extend([1, channels].map(u16::to_le_bytes).as_flattened()); // PCM
    all.extend([RATE, RATE * 2 * channels as u32].map(u32::to_le_bytes).as_flattened());
    all.extend([2 * channels, 16].map(u16::to_le_bytes).as_flattened());
    all.extend(b"data");
    all.extend(size.to_le_bytes());
    all.extend(sound.iter().flat_map(|v| v.to_le_bytes()));
    all
}

/// Мелодия файлом WAV, моно.
fn wave(tune: Tune, volume: f32) -> Vec<u8> {
    let notes = notes(tune);
    let long = notes.iter().map(|n| n.1 + n.2 * 6.0).fold(0.0, f32::max);
    let long = if tune == Tune::Start { START } else { long };
    let count = (long * RATE as f32) as u32;
    let one = |i: u32| {
        let t = i as f32 / RATE as f32;
        let tone = |&(pitch, from, fade, loud): &(f32, f32, f32, f32)| {
            let t = t - from;
            if t < 0.0 {
                return 0.0;
            }
            // Мягкий колокольчик: обертоны гаснут быстрее основного тона, а начало не щёлкает.
            let wave = |k: f32, part: f32| part * (TAU * pitch * k * t).sin() * (-t * k / fade).exp();
            (t / 0.004).min(1.0) * loud * (wave(1.0, 1.0) + wave(2.0, 0.35) + wave(3.0, 0.12))
        };
        let end = ((long - t) / 0.01).min(1.0); // и конец не щёлкает
        let v = notes.iter().map(tone).sum::<f32>() * 0.32 * volume * end;
        (v.clamp(-1.0, 1.0) * i16::MAX as f32) as i16
    };
    file(1, &(0..count).map(one).collect::<Vec<_>>())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sounds_are_whole_files_without_clipping() {
        for tune in [Tune::Start, Tune::Done, Tune::Mark, Tune::Bad] {
            let sound = wave(tune, 1.0);
            let size = |at: usize| u32::from_le_bytes(sound[at..at + 4].try_into().unwrap()) as usize;
            assert_eq!((size(4), size(40)), (sound.len() - 8, sound.len() - 44));
            let loud =
                |s: &[u8]| s.as_chunks::<2>().0.iter().map(|v| i16::from_le_bytes(*v).unsigned_abs()).max().unwrap();
            assert!((3000..32000).contains(&loud(&sound[44..])), "{}", loud(&sound[44..]));
            assert!(loud(&sound[sound.len() - 20..]) < 200); // кончается тишиной
            assert!(loud(&wave(tune, 0.25)[44..]) * 3 < loud(&sound[44..]));
        }
    }
}
