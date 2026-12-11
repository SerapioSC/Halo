//! Aureola says its answers out loud: Gemini's voice (`voice.speech_model`, `voice.speaker`), or,
//! when Gemini can't (no quota, no internet), Windows' own Portuguese voice.
//!
//! One answer at a time, on a thread of its own; stopping (Esc, a new message, the microphone)
//! cuts it at once.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::egui;

/// How Aureola speaks, from the config.
#[derive(Debug, Clone)]
pub struct Voice {
    pub model: String,
    pub speaker: String,
}

/// How the words are said (Gemini's voices follow a description of the manner).
const STYLE: &str = "Português do Brasil, animado e caloroso, como um amigo conversando, num ritmo natural";
/// The longest text said out loud (characters); a longer answer is said up to a sentence end.
const MAX_CHARS: usize = 1_500;
/// The loudness is measured over windows this long.
const WINDOW: Duration = Duration::from_millis(40);
/// About how many characters a second Windows' voice says (its progress is not reported).
const WINDOWS_PACE: f32 = 14.0;

#[derive(Default)]
struct Shared {
    /// When the sound started, and its loudness in [`WINDOW`]s (Gemini's voice).
    playing: Option<(Instant, Vec<f32>)>,
    /// Windows' voice is speaking, since then (its loudness is not known: Aureola pulses gently).
    fallback: Option<Instant>,
    done: bool,
}

/// An answer being said. Dropping it stops it.
pub struct Speaker {
    stop: Arc<AtomicBool>,
    shared: Arc<Mutex<Shared>>,
    started: Instant,
    /// What is said (the answer without its Markdown), for the caption.
    words: String,
}

impl Speaker {
    /// Starts saying `text`. Nothing is said when nothing in it is speakable.
    pub fn say(text: &str, voice: &Voice, ctx: egui::Context) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let shared = Arc::new(Mutex::new(Shared::default()));
        let words = speakable(text);
        let speaker =
            Self { stop: stop.clone(), shared: shared.clone(), started: Instant::now(), words: words.clone() };
        if words.is_empty() {
            shared.lock().expect("speaker lock").done = true;
            return speaker;
        }
        let voice = voice.clone();
        let spawned = std::thread::Builder::new().name("speak".into()).spawn(move || {
            speak(&words, &voice, &stop, &shared, &ctx);
            shared.lock().expect("speaker lock").done = true;
            ctx.request_repaint();
        });
        if spawned.is_err() {
            speaker.shared.lock().expect("speaker lock").done = true;
        }
        speaker
    }

    /// Still making the voice or saying it.
    pub fn active(&self) -> bool {
        !self.shared.lock().expect("speaker lock").done
    }

    /// How loud Aureola is right now, 0 to 1 (for the orb and the lights).
    pub fn level(&self) -> f32 {
        let shared = self.shared.lock().expect("speaker lock");
        if shared.done {
            return 0.0;
        }
        if let Some((start, levels)) = &shared.playing {
            let i = (start.elapsed().as_secs_f32() / WINDOW.as_secs_f32()) as usize;
            return levels.get(i).copied().unwrap_or(0.0);
        }
        if shared.fallback.is_some() {
            let t = self.started.elapsed().as_secs_f32();
            return 0.35 + 0.2 * (t * 9.0).sin() * (t * 2.3).sin().abs();
        }
        0.0
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }

    /// The words being said.
    pub fn words(&self) -> &str {
        &self.words
    }

    /// How much of the words is said, 0 to 1; `None` while the voice is still being made. Gemini's
    /// voice moves only while it sounds (its pauses hold the place); Windows' at its usual pace.
    pub fn progress(&self) -> Option<f32> {
        let shared = self.shared.lock().expect("speaker lock");
        if shared.done {
            return Some(1.0);
        }
        if let Some((start, levels)) = &shared.playing {
            let now = (start.elapsed().as_secs_f32() / WINDOW.as_secs_f32()) as usize;
            return Some(voiced_share(levels, now));
        }
        let since = shared.fallback?;
        let chars = self.words.chars().count().max(1) as f32;
        Some((since.elapsed().as_secs_f32() * WINDOWS_PACE / chars).min(1.0))
    }
}

/// The share of the sounding windows of `levels` that come before window `now` (silence counts
/// for nothing, so the caption waits during pauses).
fn voiced_share(levels: &[f32], now: usize) -> f32 {
    let loudest = levels.iter().copied().fold(0.0_f32, f32::max);
    if loudest <= 0.0 {
        return (now as f32 / levels.len().max(1) as f32).min(1.0);
    }
    let sounds = |level: &&f32| **level > loudest * 0.12;
    let total = levels.iter().filter(sounds).count().max(1);
    let done = levels.iter().take(now).filter(sounds).count();
    (done as f32 / total as f32).min(1.0)
}

impl Drop for Speaker {
    fn drop(&mut self) {
        self.stop();
    }
}

fn speak(words: &str, voice: &Voice, stop: &AtomicBool, shared: &Mutex<Shared>, ctx: &egui::Context) {
    match gemini_voice(words, voice) {
        Ok(wav) if !stop.load(Ordering::Relaxed) => play(&wav, stop, shared, ctx),
        Ok(_) => {}
        Err(e) => {
            tracing::warn!(error = %e, "Gemini could not speak; Windows' voice speaks");
            if !stop.load(Ordering::Relaxed) {
                shared.lock().expect("speaker lock").fallback = Some(Instant::now());
                ctx.request_repaint();
                windows_voice(words, stop);
            }
        }
    }
}

/// `text` in Gemini's voice for the phone app: a WAV file, or `None` when nothing in it is said.
pub fn for_phone(text: &str, voice: &Voice) -> Result<Option<Vec<u8>>, String> {
    let words = speakable(text);
    if words.is_empty() {
        return Ok(None);
    }
    gemini_voice(&words, voice).map(Some)
}

/// The answer in Gemini's voice, as a WAV file.
fn gemini_voice(words: &str, voice: &Voice) -> Result<Vec<u8>, String> {
    let (key, _) = aureola_core::secrets::gemini_key().map_err(|e| e.to_string())?.ok_or("no Gemini key")?;
    // A fake Gemini in debug builds (it has no voice: Windows' voice speaks then).
    let base = match std::env::var("AUREOLA_DEV_GEMINI_URL") {
        Ok(url) if cfg!(debug_assertions) => url,
        _ => aureola_gemini::DEFAULT_BASE_URL.to_string(),
    };
    let client = aureola_gemini::GeminiClient::new(base).map_err(|e| e.to_string())?;
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|e| e.to_string())?;
    let started = Instant::now();
    let wav =
        runtime.block_on(client.speech(&key, &voice.model, words, &voice.speaker, STYLE)).map_err(|e| e.to_string())?;
    tracing::info!(model = %voice.model, ms = started.elapsed().as_millis() as u64, bytes = wav.len(), "voice made");
    Ok(wav)
}

/// Plays a WAV file to the end (or until stopped), keeping its loudness for the orb.
fn play(wav: &[u8], stop: &AtomicBool, shared: &Mutex<Shared>, ctx: &egui::Context) {
    let Some((rate, samples)) = pcm(wav) else {
        tracing::warn!("the voice is not a 16-bit mono WAV");
        return;
    };
    let length = Duration::from_secs_f64(samples.len() as f64 / f64::from(rate));
    let levels = loudness(&samples, rate);
    #[cfg(windows)]
    {
        use windows::Win32::Media::Audio::{PlaySoundW, SND_ASYNC, SND_MEMORY, SND_NODEFAULT};
        use windows::core::PCWSTR;
        // SAFETY: with SND_MEMORY the "name" is the WAV in memory; `wav` outlives the sound,
        // which is stopped (PlaySoundW with no sound) before this function returns.
        let started = unsafe { PlaySoundW(PCWSTR(wav.as_ptr().cast()), None, SND_MEMORY | SND_ASYNC | SND_NODEFAULT) };
        if !started.as_bool() {
            tracing::warn!("Windows could not play the voice");
            return;
        }
        shared.lock().expect("speaker lock").playing = Some((Instant::now(), levels));
        let start = Instant::now();
        while start.elapsed() < length + Duration::from_millis(150) && !stop.load(Ordering::Relaxed) {
            ctx.request_repaint();
            std::thread::sleep(Duration::from_millis(30));
        }
        // SAFETY: no sound: stops what is playing.
        unsafe {
            let _ = PlaySoundW(PCWSTR::null(), None, Default::default());
        }
    }
    #[cfg(not(windows))]
    let _ = (stop, shared, ctx, length, levels);
}

/// A short, soft two-note sound: Aureola heard its name and is listening.
pub fn chime() {
    static SOUND: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    let wav = SOUND.get_or_init(|| {
        const RATE: u32 = 24_000;
        let mut pcm = Vec::new();
        for (pitch, ms) in [(784.0_f32, 90), (1175.0_f32, 140)] {
            let count = RATE as usize * ms / 1000;
            for i in 0..count {
                let t = i as f32 / RATE as f32;
                // Quick rise, slow fall: a soft "plim".
                let envelope = (i as f32 / 240.0).min(1.0) * (1.0 - i as f32 / count as f32).powi(2);
                let sample = (t * pitch * std::f32::consts::TAU).sin() * envelope * 0.16;
                pcm.extend_from_slice(&((sample * f32::from(i16::MAX)) as i16).to_le_bytes());
            }
        }
        aureola_gemini::speech::wav(&pcm, RATE)
    });
    #[cfg(windows)]
    {
        use windows::Win32::Media::Audio::{PlaySoundW, SND_ASYNC, SND_MEMORY, SND_NODEFAULT};
        use windows::core::PCWSTR;
        // SAFETY: with SND_MEMORY the "name" is the WAV in memory, which lives as long as Aureola.
        let _ = unsafe { PlaySoundW(PCWSTR(wav.as_ptr().cast()), None, SND_MEMORY | SND_ASYNC | SND_NODEFAULT) };
    }
    #[cfg(not(windows))]
    let _ = wav;
}

/// Says the words with Windows' own voice (a Portuguese one when there is one), until done or
/// stopped.
fn windows_voice(words: &str, stop: &AtomicBool) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        // The words go as base64, so no quote or accent in them can break the command.
        let encoded = super::live::base64(words.as_bytes());
        let script = format!(
            "Add-Type -AssemblyName System.Speech; $s = New-Object System.Speech.Synthesis.SpeechSynthesizer; \
             $v = $s.GetInstalledVoices() | Where-Object {{ $_.Enabled -and $_.VoiceInfo.Culture.Name -eq 'pt-BR' }} | \
             Sort-Object {{ $_.VoiceInfo.Gender -ne 'Female' }} | Select-Object -First 1; if ($v) {{ $s.SelectVoice($v.VoiceInfo.Name) }}; $s.Rate = 1; \
             $s.Speak([Text.Encoding]::UTF8.GetString([Convert]::FromBase64String('{encoded}')))"
        );
        let child = std::process::Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", &script])
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn();
        let Ok(mut child) = child else {
            tracing::warn!("Windows' voice could not start");
            return;
        };
        loop {
            if stop.load(Ordering::Relaxed) {
                let _ = child.kill();
                let _ = child.wait();
                return;
            }
            match child.try_wait() {
                Ok(Some(_)) | Err(_) => return,
                Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            }
        }
    }
    #[cfg(not(windows))]
    let _ = (words, stop);
}

/// The samples of a 16-bit mono WAV, with its rate.
fn pcm(wav: &[u8]) -> Option<(u32, Vec<i16>)> {
    if wav.len() < 44 || &wav[0..4] != b"RIFF" || &wav[8..12] != b"WAVE" {
        return None;
    }
    let mut at = 12;
    let (mut rate, mut channels, mut bits) = (0u32, 0u16, 0u16);
    while at + 8 <= wav.len() {
        let id = &wav[at..at + 4];
        let size = u32::from_le_bytes(wav[at + 4..at + 8].try_into().ok()?) as usize;
        let body = &wav[at + 8..(at + 8 + size).min(wav.len())];
        if id == b"fmt " && body.len() >= 16 {
            channels = u16::from_le_bytes([body[2], body[3]]);
            rate = u32::from_le_bytes(body[4..8].try_into().ok()?);
            bits = u16::from_le_bytes([body[14], body[15]]);
        } else if id == b"data" {
            if channels != 1 || bits != 16 || rate == 0 {
                return None;
            }
            let samples = body.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])).collect();
            return Some((rate, samples));
        }
        at += 8 + size + (size & 1);
    }
    None
}

/// Loudness, 0 to 1, in each [`WINDOW`] of the sound.
fn loudness(samples: &[i16], rate: u32) -> Vec<f32> {
    let per = ((rate as f32 * WINDOW.as_secs_f32()) as usize).max(1);
    samples
        .chunks(per)
        .map(|chunk| {
            let power = chunk.iter().map(|&s| (f32::from(s) / 32768.0).powi(2)).sum::<f32>() / chunk.len() as f32;
            // Speech sits around -30 to -10 dBFS: that range fills 0..1.
            let db = 10.0 * power.max(1e-9).log10();
            ((db + 42.0) / 32.0).clamp(0.0, 1.0)
        })
        .collect()
}

/// What of an answer can be said: no Markdown marks, code, tables, links' addresses or emoji, and
/// not too long (cut at a sentence end).
pub fn speakable(text: &str) -> String {
    let mut lines = Vec::new();
    let mut in_code = false;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("```") {
            in_code = !in_code;
            continue;
        }
        if in_code || trimmed.starts_with('|') || trimmed.is_empty() {
            continue;
        }
        let trimmed = trimmed.trim_start_matches('#').trim_start_matches('>').trim();
        let trimmed = trimmed.strip_prefix("- ").or_else(|| trimmed.strip_prefix("* ")).unwrap_or(trimmed);
        lines.push(trimmed.to_string());
    }
    let joined = lines.join(" ");
    let mut out = String::with_capacity(joined.len());
    let mut rest = joined.as_str();
    // Links: the words stay, the address goes.
    while let Some(open) = rest.find('[') {
        let after = &rest[open + 1..];
        match (after.find("]("), after.find(']')) {
            (Some(close), Some(first)) if close == first => {
                let tail = &after[close + 2..];
                if let Some(end) = tail.find(')') {
                    out.push_str(&rest[..open]);
                    out.push_str(&after[..close]);
                    rest = &tail[end + 1..];
                    continue;
                }
                out.push_str(&rest[..=open]);
                rest = after;
            }
            _ => {
                out.push_str(&rest[..=open]);
                rest = after;
            }
        }
    }
    out.push_str(rest);
    let words: Vec<&str> =
        out.split_whitespace().filter(|w| !w.starts_with("http://") && !w.starts_with("https://")).collect();
    let clean: String =
        words.join(" ").chars().filter(|&c| !matches!(c, '*' | '_' | '`' | '~') && !is_emoji(c)).collect();
    let clean = clean.split_whitespace().collect::<Vec<_>>().join(" ");
    if clean.chars().count() <= MAX_CHARS {
        return clean;
    }
    let cut: String = clean.chars().take(MAX_CHARS).collect();
    match cut.rfind(['.', '!', '?']) {
        Some(end) if end > MAX_CHARS / 3 => cut[..=end].to_string(),
        _ => cut,
    }
}

fn is_emoji(c: char) -> bool {
    matches!(c as u32, 0x1F000..=0x1FAFF | 0x2600..=0x27BF | 0xFE0F | 0x200D)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_caption_waits_while_the_voice_pauses() {
        // Sound, a pause, sound: halfway through the pause, half the words are said.
        let levels = [0.0, 0.8, 0.9, 0.0, 0.0, 0.7, 0.8, 0.0];
        assert_eq!(voiced_share(&levels, 0), 0.0);
        assert_eq!(voiced_share(&levels, 3), 0.5);
        assert_eq!(voiced_share(&levels, 5), 0.5, "the pause holds the place");
        assert_eq!(voiced_share(&levels, 8), 1.0);
        assert_eq!(voiced_share(&levels, 99), 1.0);
        assert_eq!(voiced_share(&[0.0; 4], 2), 0.5, "a silent sound moves with time");
    }

    #[test]
    fn only_words_are_said() {
        let answer = "## Pronto\n\nAchei **3 arquivos** no [site](https://example.com) 🎉\n\n| a | b |\n|---|---|\n\n```\ncode\n```\n- Primeiro `item`\nVeja https://x.com também.";
        assert_eq!(speakable(answer), "Pronto Achei 3 arquivos no site Primeiro item Veja também.");
        assert_eq!(speakable("[1] e [nota]"), "[1] e [nota]");
        let long = "Frase curta. ".repeat(200);
        let said = speakable(&long);
        assert!(said.chars().count() <= MAX_CHARS && said.ends_with('.'));
    }

    #[test]
    fn a_wav_is_read_and_measured() {
        let mut samples = vec![0i16; 960];
        samples.extend(std::iter::repeat_n(8_000i16, 960));
        let bytes: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
        let wav = aureola_gemini::speech::wav(&bytes, 24_000);
        let (rate, read) = pcm(&wav).unwrap();
        assert_eq!((rate, read.len()), (24_000, 1_920));
        let levels = loudness(&read, rate);
        assert_eq!(levels.len(), 2);
        assert_eq!(levels[0], 0.0);
        assert!(levels[1] > 0.8, "{levels:?}");
    }

    /// The real thing, by hand: `AUREOLA_TEST_OUT=<a .wav to write> cargo test -p aureola-app real_speech -- --ignored --nocapture`.
    #[test]
    #[ignore = "talks to Gemini with your key"]
    fn real_speech() {
        let voice = Voice {
            model: aureola_core::config::DEFAULT_SPEECH_MODEL.into(),
            speaker: aureola_core::config::DEFAULT_SPEAKER.into(),
        };
        let started = Instant::now();
        let wav = gemini_voice("E aí, mano! Tudo certo por aqui, bora trabalhar?", &voice).unwrap();
        let (rate, samples) = pcm(&wav).expect("a 16-bit mono WAV");
        println!(
            "{} samples at {rate} Hz ({:.1} s) in {:?}",
            samples.len(),
            samples.len() as f32 / rate as f32,
            started.elapsed()
        );
        if let Ok(out) = std::env::var("AUREOLA_TEST_OUT") {
            std::fs::write(out, &wav).unwrap();
        }
    }
}
