//! The microphone: Windows' default input device (WASAPI, through cpal), turned into what the
//! transcription wants: mono 16-bit PCM at 16 kHz, in small blocks, plus how loud it is.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use tokio::sync::mpsc::UnboundedSender;

use super::live::RATE;

/// Where the sound comes from. Kept alive while dictating; dropping it closes the microphone.
pub enum Source {
    Mic(#[allow(dead_code)] cpal::Stream),
    /// Debug builds: a WAV file played as if spoken (`AUREOLA_DEV_MIC_WAV`), for tests without a mic.
    #[cfg_attr(not(debug_assertions), allow(dead_code))]
    File(Arc<AtomicBool>),
}

impl Drop for Source {
    fn drop(&mut self) {
        if let Source::File(stop) = self {
            stop.store(true, Ordering::Relaxed);
        }
    }
}

/// How loud the last block was, 0 to 1, shared with the window (an `f32` in an atomic).
#[derive(Clone, Default)]
pub struct Level(Arc<AtomicU32>);

impl Level {
    pub fn get(&self) -> f32 {
        f32::from_bits(self.0.load(Ordering::Relaxed))
    }

    fn set(&self, samples: &[f32]) {
        if samples.is_empty() {
            return;
        }
        let rms = (samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32).sqrt();
        // Speech sits around 0.02–0.2 RMS: spread that over 0..1.
        let level = (rms * 6.0).sqrt().min(1.0);
        self.0.store(level.to_bits(), Ordering::Relaxed);
    }
}

/// Starts listening: 16 kHz mono blocks go to `audio`.
pub fn open(audio: UnboundedSender<Vec<i16>>, level: Level) -> Result<Source, String> {
    #[cfg(debug_assertions)]
    if let Some(path) = std::env::var_os("AUREOLA_DEV_MIC_WAV") {
        return play_file(std::path::PathBuf::from(path), audio, level);
    }
    let host = cpal::default_host();
    let device = host.default_input_device().ok_or_else(|| crate::text::MIC_NONE.to_string())?;
    let config = device.default_input_config().map_err(|e| format!("{}: {e}", crate::text::MIC_FAILED))?;
    let channels = usize::from(config.channels()).max(1);
    let rate = config.sample_rate();
    tracing::info!(rate, channels, format = ?config.sample_format(), "microphone open");
    let stream = match config.sample_format() {
        cpal::SampleFormat::F32 => build::<f32>(&device, config.into(), channels, rate, audio, level),
        cpal::SampleFormat::I16 => build::<i16>(&device, config.into(), channels, rate, audio, level),
        cpal::SampleFormat::I32 => build::<i32>(&device, config.into(), channels, rate, audio, level),
        cpal::SampleFormat::U16 => build::<u16>(&device, config.into(), channels, rate, audio, level),
        other => Err(format!("{}: formato {other}", crate::text::MIC_FAILED)),
    }?;
    stream.play().map_err(|e| mic_error(&e.to_string()))?;
    Ok(Source::Mic(stream))
}

fn build<T>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    channels: usize,
    rate: u32,
    audio: UnboundedSender<Vec<i16>>,
    level: Level,
) -> Result<cpal::Stream, String>
where
    T: cpal::SizedSample,
    f32: cpal::FromSample<T>,
{
    let mut resampler = Resampler::new(rate, RATE);
    let mut mono = Vec::new();
    let data = move |data: &[T], _: &cpal::InputCallbackInfo| {
        mono.clear();
        mono.extend(data.chunks(channels).map(|frame| {
            frame.iter().map(|s| <f32 as cpal::FromSample<T>>::from_sample_(*s)).sum::<f32>() / frame.len() as f32
        }));
        level.set(&mono);
        let mut out = Vec::with_capacity(mono.len() * RATE as usize / rate as usize + 2);
        resampler.push(&mono, &mut out);
        if !out.is_empty() {
            let _ = audio.send(out);
        }
    };
    let error = |e: cpal::Error| tracing::warn!("microphone: {e}");
    device.build_input_stream(config, data, error, None).map_err(|e| mic_error(&e.to_string()))
}

/// Windows refuses the microphone when its privacy setting is off for desktop apps.
fn mic_error(detail: &str) -> String {
    let lower = detail.to_ascii_lowercase();
    if lower.contains("denied") || lower.contains("negado") || lower.contains("0x80070005") {
        crate::text::MIC_BLOCKED.to_string()
    } else {
        format!("{}: {detail}", crate::text::MIC_FAILED)
    }
}

/// Plays a 16-bit PCM WAV file at real-time pace, then silence until stopped.
#[cfg(debug_assertions)]
fn play_file(path: std::path::PathBuf, audio: UnboundedSender<Vec<i16>>, level: Level) -> Result<Source, String> {
    let bytes = std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let (rate, channels, samples) =
        read_wav(&bytes).ok_or_else(|| format!("{}: not a 16-bit PCM WAV", path.display()))?;
    let mono: Vec<f32> = samples
        .chunks(channels)
        .map(|frame| frame.iter().map(|&s| f32::from(s) / 32768.0).sum::<f32>() / frame.len() as f32)
        .collect();
    let stop = Arc::new(AtomicBool::new(false));
    let stopped = stop.clone();
    std::thread::spawn(move || {
        let mut resampler = Resampler::new(rate, RATE);
        let block = (rate / 10) as usize;
        let mut blocks = mono.chunks(block).map(<[f32]>::to_vec).chain(std::iter::repeat(vec![0.0; block]));
        while !stopped.load(Ordering::Relaxed) {
            let Some(chunk) = blocks.next() else { break };
            level.set(&chunk);
            let mut out = Vec::new();
            resampler.push(&chunk, &mut out);
            if audio.send(out).is_err() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    });
    Ok(Source::File(stop))
}

/// Rate, channels and samples of a 16-bit PCM WAV.
#[cfg(debug_assertions)]
pub(super) fn read_wav(bytes: &[u8]) -> Option<(u32, usize, Vec<i16>)> {
    if bytes.get(0..4)? != b"RIFF" || bytes.get(8..12)? != b"WAVE" {
        return None;
    }
    let (mut at, mut format) = (12, None);
    while at + 8 <= bytes.len() {
        let id = &bytes[at..at + 4];
        let size = u32::from_le_bytes(bytes[at + 4..at + 8].try_into().ok()?) as usize;
        let body = bytes.get(at + 8..(at + 8 + size).min(bytes.len()))?;
        if id == b"fmt " {
            let tag = u16::from_le_bytes(body.get(0..2)?.try_into().ok()?);
            let channels = u16::from_le_bytes(body.get(2..4)?.try_into().ok()?);
            let rate = u32::from_le_bytes(body.get(4..8)?.try_into().ok()?);
            let bits = u16::from_le_bytes(body.get(14..16)?.try_into().ok()?);
            if (tag != 1 && tag != 0xFFFE) || bits != 16 || channels == 0 {
                return None;
            }
            format = Some((rate, usize::from(channels)));
        } else if id == b"data" {
            let (rate, channels) = format?;
            let samples = body.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])).collect();
            return Some((rate, channels, samples));
        }
        at += 8 + size + (size & 1);
    }
    None
}

/// Converts a stream of samples from one rate to another, block by block. Going down (48 kHz to
/// 16 kHz) each output sample is the average of the input samples it covers, which keeps the high
/// pitches that 16 kHz cannot carry from folding back as noise; going up, it interpolates.
pub struct Resampler {
    /// Input samples per output sample.
    step: f64,
    /// Where the next output sample falls, in `pending`'s samples.
    at: f64,
    pending: Vec<f32>,
}

impl Resampler {
    pub fn new(from: u32, to: u32) -> Self {
        Self { step: f64::from(from.max(1)) / f64::from(to.max(1)), at: 0.0, pending: Vec::new() }
    }

    pub fn push(&mut self, input: &[f32], out: &mut Vec<i16>) {
        self.pending.extend_from_slice(input);
        let half = self.step / 2.0;
        loop {
            let value = if self.step > 1.0 {
                let start = (self.at - half).max(0.0).floor() as usize;
                let end = (self.at + half).ceil() as usize;
                if end > self.pending.len() {
                    break;
                }
                let span = &self.pending[start..end.max(start + 1)];
                span.iter().sum::<f32>() / span.len() as f32
            } else {
                let low = self.at.floor() as usize;
                if low + 1 >= self.pending.len() {
                    break;
                }
                let k = (self.at - low as f64) as f32;
                self.pending[low] * (1.0 - k) + self.pending[low + 1] * k
            };
            out.push((value.clamp(-1.0, 1.0) * 32767.0).round() as i16);
            self.at += self.step;
        }
        // Forget what no later output sample needs.
        let used = ((self.at - half).floor().max(0.0) as usize).min(self.pending.len());
        self.pending.drain(..used);
        self.at -= used as f64;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forty_eight_khz_becomes_sixteen_and_keeps_the_signal() {
        let tone: Vec<f32> =
            (0..48_000).map(|i| (i as f32 * 440.0 * std::f32::consts::TAU / 48_000.0).sin() * 0.5).collect();
        let mut resampler = Resampler::new(48_000, 16_000);
        let mut out = Vec::new();
        for block in tone.chunks(480) {
            resampler.push(block, &mut out);
        }
        assert!((15_990..=16_000).contains(&out.len()), "{}", out.len());
        let peak = out.iter().map(|s| s.unsigned_abs()).max().unwrap();
        assert!((15_000..=16_500).contains(&peak), "a 440 Hz tone keeps its loudness: {peak}");
    }

    #[test]
    fn odd_rates_and_upsampling_work_too() {
        for (from, expected) in [(44_100, 16_000), (8_000, 16_000), (16_000, 16_000)] {
            let mut resampler = Resampler::new(from, 16_000);
            let mut out = Vec::new();
            let input = vec![0.25; from as usize];
            for block in input.chunks(333) {
                resampler.push(block, &mut out);
            }
            assert!(out.len().abs_diff(expected) <= 3, "{from}: {}", out.len());
            assert!(out.iter().all(|&s| (8_100..=8_200).contains(&s)), "{from}: a steady level stays steady");
        }
    }

    #[test]
    fn reads_a_wav_file() {
        let mut wav = b"RIFF\0\0\0\0WAVEfmt ".to_vec();
        wav.extend(16u32.to_le_bytes());
        wav.extend(1u16.to_le_bytes());
        wav.extend(2u16.to_le_bytes());
        wav.extend(22_050u32.to_le_bytes());
        wav.extend((22_050u32 * 4).to_le_bytes());
        wav.extend(4u16.to_le_bytes());
        wav.extend(16u16.to_le_bytes());
        wav.extend(b"data");
        wav.extend(8u32.to_le_bytes());
        for s in [1i16, -1, 300, -300] {
            wav.extend(s.to_le_bytes());
        }
        assert_eq!(read_wav(&wav), Some((22_050, 2, vec![1, -1, 300, -300])));
        assert_eq!(read_wav(b"nope"), None);
    }
}
