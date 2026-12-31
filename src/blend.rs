//! Звук готового ролика: раскодировать дорожки, свести их с нужной громкостью и сжать снова.
//! Видео при этом не трогаем.
// ponytail: повторное сжатие сдвигает звук на один кадр AAC, 21 мс. На слух не заметно; если помешает — отбросить его.

use crate::{
    audio::FORMAT,
    clip::{FRAME, aac, audio_type},
    ring::{RATE, SEC},
    video::{at, pull, sample},
};
use std::collections::VecDeque;
use windows::{
    Win32::{
        Foundation::E_FAIL,
        Media::MediaFoundation::*,
        System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance},
    },
    core::{Error, Result},
};

type Pcm = VecDeque<[i16; 2]>;

struct Input {
    gain: f32,
    decoder: IMFTransform,
    fed: i64,
    /// Сколько отсчётов в начале выбросить: первый кадр после разреза раскодируется с треском, поэтому берём лишний.
    skip: usize,
    pcm: Pcm,
}

/// Сводит несколько дорожек в одну.
pub struct Mixer {
    inputs: Vec<Input>,
    fade: Fade,
}

/// Плавные края: сколько отсчётов длится каждый, сколько всего и сколько уже сделано.
struct Fade {
    long: i64,
    total: i64,
    done: i64,
}

impl Mixer {
    /// Для каждой дорожки — её громкость и берём ли лишний кадр в начале. `fade` и `total` — в секундах.
    pub unsafe fn new(inputs: &[(f32, bool)], fade: f64, total: f64) -> Result<Self> {
        let one = |&(gain, extra): &(f32, bool)| {
            let skip = if extra { FRAME as usize } else { 0 };
            Ok(Input { gain, decoder: decoder()?, fed: 0, skip, pcm: VecDeque::new() })
        };
        let samples = |seconds: f64| (seconds * RATE as f64) as i64;
        let fade = Fade { long: samples(fade.min(total / 2.0)), total: samples(total), done: 0 };
        Ok(Self { inputs: inputs.iter().map(one).collect::<Result<_>>()?, fade })
    }

    /// Даёт дорожке её очередной кадр AAC.
    pub unsafe fn feed(&mut self, input: usize, data: &[u8]) -> Result<()> {
        let input = &mut self.inputs[input];
        let frame = sample(data, input.fed * SEC / RATE, FRAME * SEC / RATE)?;
        input.decoder.ProcessInput(0, &frame, 0).map_err(at("Раскодирование звука"))?;
        input.fed += FRAME;
        while let Some((_, data)) = pull(&input.decoder).map_err(at("Раскодирование звука"))? {
            // По ходу дела раскодировщик вправе сменить вид звука, а из чужого вида получился бы шум.
            let now = input.decoder.GetOutputCurrentType(0)?;
            if now.GetGUID(&MF_MT_SUBTYPE)? != MFAudioFormat_PCM || now.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS)? != 2 {
                return Err(Error::new(E_FAIL, "Windows раскодирует звук в непонятный вид."));
            }
            let sounds = data.as_chunks::<4>().0.iter();
            input.pcm.extend(sounds.map(|b| [i16::from_le_bytes([b[0], b[1]]), i16::from_le_bytes([b[2], b[3]])]));
        }
        let extra = input.skip.min(input.pcm.len());
        input.pcm.drain(..extra);
        input.skip -= extra;
        Ok(())
    }

    /// Готовый звук. В конце, `whole`, недостающее у коротких дорожек заменяет тишина.
    pub fn take(&mut self, whole: bool) -> Vec<[i16; 2]> {
        let lengths = self.inputs.iter().map(|i| i.pcm.len());
        let ready = if whole { lengths.max() } else { lengths.min() }.unwrap_or(0);
        let mut parts: Vec<(f32, &mut Pcm)> = self.inputs.iter_mut().map(|i| (i.gain, &mut i.pcm)).collect();
        mix(&mut parts, ready, &mut self.fade)
    }
}

fn mix(inputs: &mut [(f32, &mut Pcm)], count: usize, fade: &mut Fade) -> Vec<[i16; 2]> {
    let one = |_| {
        let sum = inputs.iter_mut().fold([0.0; 2], |sum: [f32; 2], (gain, pcm)| {
            let s = pcm.pop_front().unwrap_or_default();
            [sum[0] + s[0] as f32 * *gain, sum[1] + s[1] as f32 * *gain]
        });
        let near = fade.done.min(fade.total - 1 - fade.done).max(0); // сколько до ближнего края
        let edge = if near < fade.long { near as f32 / fade.long as f32 } else { 1.0 };
        fade.done += 1;
        sum.map(|v| (v * edge) as i16) // приведение само не выпускает за пределы
    };
    (0..count).map(one).collect()
}

/// Сжимает сведённый звук обратно в AAC.
pub struct Blend {
    pub mixer: Mixer,
    coder: IMFTransform,
    pcm: Vec<[i16; 2]>,
    done: i64,
}

impl Blend {
    pub unsafe fn new(mixer: Mixer) -> Result<Self> {
        Ok(Self { mixer, coder: aac()?, pcm: vec![], done: 0 })
    }

    /// Готовые кадры AAC.
    pub unsafe fn take(&mut self, whole: bool) -> Result<Vec<Vec<u8>>> {
        self.pcm.extend(self.mixer.take(whole));
        if whole {
            self.pcm.resize(self.pcm.len().next_multiple_of(FRAME as usize), [0; 2]);
        }
        let mut frames = vec![];
        let full = self.pcm.len() / FRAME as usize * FRAME as usize;
        for part in self.pcm.drain(..full).collect::<Vec<_>>().chunks(FRAME as usize) {
            let bytes: Vec<u8> = part.as_flattened().iter().flat_map(|v| v.to_le_bytes()).collect();
            let input = sample(&bytes, self.done * SEC / RATE, FRAME * SEC / RATE)?;
            self.coder.ProcessInput(0, &input, 0).map_err(at("Сжатие звука"))?;
            self.done += FRAME;
            while let Some((_, data)) = pull(&self.coder).map_err(at("Сжатие звука"))? {
                frames.push(data);
            }
        }
        if whole {
            self.coder.ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0)?; // последние кадры ещё в кодере
            while let Ok(Some((_, data))) = pull(&self.coder) {
                frames.push(data);
            }
        }
        Ok(frames)
    }
}

/// Раскодировщик AAC, который входит в Windows. Дорожки «Отката» всегда 48 кГц, стерео.
unsafe fn decoder() -> Result<IMFTransform> {
    let decoder: IMFTransform = CoCreateInstance(&CMSAACDecMFT, None, CLSCTX_INPROC_SERVER)?;
    let from = audio_type(&MFAudioFormat_AAC, 24_000)?;
    // Хвост структуры HEAACWAVEINFO и описание потока: AAC LC, 48 кГц, два канала.
    from.SetBlob(&MF_MT_USER_DATA, &[0, 0, 0x29, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x11, 0x90])?;
    decoder.SetInputType(0, &from, 0).map_err(at("Раскодирование звука"))?;
    decoder.SetOutputType(0, &audio_type(&MFAudioFormat_PCM, FORMAT.nAvgBytesPerSec)?, 0)?;
    decoder.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
    decoder.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
    Ok(decoder)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tracks_add_up_and_edges_are_smooth() {
        let track = |v: i16, n: usize| -> Pcm { vec![[v, -v]; n].into() };
        let (mut a, mut b) = (track(1000, 10), track(400, 6));
        let mut plain = Fade { long: 0, total: 10, done: 0 };
        let sum = mix(&mut [(1.0, &mut a), (0.5, &mut b)], 10, &mut plain);
        assert_eq!((sum[0], sum[5], sum[6]), ([1200, -1200], [1200, -1200], [1000, -1000])); // короткая кончилась
        let mut loud = track(30000, 1);
        assert_eq!(mix(&mut [(2.0, &mut loud)], 1, &mut Fade { long: 0, total: 1, done: 0 }), [[i16::MAX, i16::MIN]]);
        // Края одинаковы, даже если звук приходит кусками.
        let (mut c, mut fade) = (track(1000, 100), Fade { long: 10, total: 100, done: 0 });
        let mut all = mix(&mut [(1.0, &mut c)], 37, &mut fade);
        all.extend(mix(&mut [(1.0, &mut c)], 63, &mut fade));
        assert_eq!((all[0][0], all[5][0], all[50][0], all[94][0], all[99][0]), (0, 500, 1000, 500, 0));
    }
}
