//! Dictation: the microphone button in the message box. While it is on, what you say is written in
//! the box as you speak (Gemini's live transcription), and you send it when you want.
//!
//! Nothing is sent before you press the button or say Aureola's name (`wake`: heard on this PC), and
//! the microphone goes back to waiting for the name when you are done.

mod live;
mod mic;
mod speak;
mod wake;

use std::sync::mpsc;

use eframe::egui;

use live::Settings;
pub use live::{Heard, join};
pub use speak::{Speaker, Voice, chime, for_phone as phone_voice};
pub use wake::{Wake, Woke, without_name};

/// Words Aureola knows you may say: names it would misspell, and the slang of everyday Portuguese, so
/// the transcription keeps them as said. Yours (`[voice] vocabulary`) are added to these.
const WORDS: &[&str] = &[
    "Aureola",
    "Gemini",
    "Claude",
    "Claude Code",
    "WhatsApp",
    "YouTube",
    "Instagram",
    "TikTok",
    "Spotify",
    "GitHub",
    "PowerShell",
    "Windows",
    "Chrome",
    "commit",
    "push",
    "pull request",
    "deploy",
    "build",
    "bug",
    "print",
    "link",
    "login",
    "app",
    "e-mail",
    "Wi-Fi",
    "tipo",
    "mano",
    "véi",
    "cara",
    "bagulho",
    "parada",
    "massa",
    "top",
    "daora",
    "suave",
    "de boa",
    "beleza",
    "pô",
    "tá ligado",
    "partiu",
    "bora",
    "trampo",
    "rolê",
    "zap",
    "mó",
    "tô",
    "cê",
    "firmeza",
    "sussa",
    "valeu",
    "falou",
    "caraca",
    "eita",
    "uai",
    "oxe",
    "bah",
    "tchê",
    "parça",
    "treta",
    "zoeira",
    "rapaziada",
    "galera",
    "crush",
    "stories",
    "printar",
];

/// How to dictate and how Aureola speaks, from the config.
#[derive(Debug, Clone)]
pub struct Options {
    dictation: Settings,
    /// When Aureola says its answers: "spoken", "always" or "off" (`voice.speak`).
    speak: String,
    pub speech: speak::Voice,
    /// Aureola's name starts listening (`voice.wake`), until switched off in the title bar.
    pub wake: bool,
    /// After a spoken answer, listen a little more (`voice.follow_up`).
    pub follow_up: bool,
}

impl Options {
    pub fn from_config(voice: &aureola_core::config::Voice) -> Self {
        let mut vocabulary: Vec<String> = Vec::new();
        for word in voice.vocabulary.iter().map(String::as_str).chain(WORDS.iter().copied()) {
            if vocabulary.len() < 1_000 && !vocabulary.iter().any(|w| w.eq_ignore_ascii_case(word)) {
                vocabulary.push(word.to_string());
            }
        }
        Self {
            dictation: Settings { language: voice.language.clone(), smart: voice.mode != "verbatim", vocabulary },
            speak: voice.speak.clone(),
            speech: speak::Voice { model: voice.speech_model.clone(), speaker: voice.speaker.clone() },
            wake: voice.wake,
            follow_up: voice.follow_up,
        }
    }

    /// Whether an answer is said out loud, given how its message came.
    pub fn speaks(&self, spoken: bool) -> bool {
        match self.speak.as_str() {
            "always" => true,
            "off" => false,
            _ => spoken,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// Opening the microphone and connecting.
    Starting,
    Listening,
    /// Stopped: waiting for the last words.
    Finishing,
}

/// A dictation in progress. Dropping it stops it (and nothing more of it is heard).
pub struct Dictation {
    heard: mpsc::Receiver<Heard>,
    stop: tokio::sync::watch::Sender<bool>,
    level: mic::Level,
    shown_level: f32,
    pub state: State,
}

impl Dictation {
    /// Opens the microphone and starts transcribing, on a thread of its own.
    pub fn start(options: &Options, ctx: egui::Context) -> Self {
        Self::begin(options, ctx, None)
    }

    /// Transcribes what comes from `audio` (the microphone Aureola's name was heard on), already open.
    pub fn start_from(
        options: &Options,
        ctx: egui::Context,
        audio: tokio::sync::mpsc::UnboundedReceiver<Vec<i16>>,
        level: mic::Level,
    ) -> Self {
        Self::begin(options, ctx, Some((audio, level)))
    }

    fn begin(
        options: &Options,
        ctx: egui::Context,
        fed: Option<(tokio::sync::mpsc::UnboundedReceiver<Vec<i16>>, mic::Level)>,
    ) -> Self {
        let (tell, heard) = mpsc::channel();
        let (stop, stopped) = tokio::sync::watch::channel(false);
        let (fed, level) = match fed {
            Some((audio, level)) => (Some(audio), level),
            None => (None, mic::Level::default()),
        };
        let settings = options.dictation.clone();
        let mic_level = level.clone();
        let spawned = std::thread::Builder::new().name("dictation".into()).spawn(move || {
            let say = move |h: Heard| {
                let _ = tell.send(h);
                ctx.request_repaint();
            };
            let key = match aureola_core::secrets::gemini_key() {
                Ok(Some((key, _))) => key,
                Ok(None) => return say(Heard::Failed(crate::text::VOICE_KEY.into())),
                Err(e) => return say(Heard::Failed(format!("{}: {e}", crate::text::VOICE_KEY))),
            };
            let runtime = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
                Ok(runtime) => runtime,
                Err(e) => return say(Heard::Failed(e.to_string())),
            };
            // The microphone opens at once: what you say while Aureola connects is kept and sent.
            let (audio_rx, source) = match fed {
                Some(audio) => (audio, None),
                None => {
                    let (audio_tx, audio_rx) = tokio::sync::mpsc::unbounded_channel();
                    match mic::open(audio_tx, mic_level) {
                        Ok(source) => (audio_rx, Some(source)),
                        Err(e) => return say(Heard::Failed(e)),
                    }
                }
            };
            tracing::info!(model = live::MODEL, language = %settings.language, smart = settings.smart, "dictation started");
            runtime.block_on(live::dictate(live::url(&key), settings, audio_rx, stopped, &say));
            drop(source);
            tracing::info!("dictation ended");
        });
        let (heard, state) = match spawned {
            Ok(_) => (heard, State::Starting),
            Err(e) => {
                let (tell, heard) = mpsc::channel();
                let _ = tell.send(Heard::Failed(e.to_string()));
                (heard, State::Starting)
            }
        };
        Self { heard, stop, level, shown_level: 0.0, state }
    }

    /// Stops listening; the last words still come (then `Done`).
    pub fn finish(&mut self) {
        let _ = self.stop.send(true);
        self.state = State::Finishing;
    }

    /// What was heard since the last call.
    pub fn poll(&mut self) -> Vec<Heard> {
        let heard: Vec<Heard> = self.heard.try_iter().collect();
        if self.state == State::Starting && heard.contains(&Heard::Listening) {
            self.state = State::Listening;
        }
        heard
    }

    /// How loud you are, 0 to 1, smoothed for drawing (falls slowly, rises at once).
    pub fn level(&mut self) -> f32 {
        let now = if self.state == State::Finishing { 0.0 } else { self.level.get() };
        self.shown_level = if now > self.shown_level { now } else { self.shown_level * 0.85 + now * 0.15 };
        self.shown_level
    }

    /// How loud the microphone is right now, 0 to 1 (not smoothed).
    pub fn loudness(&self) -> f32 {
        self.level.get()
    }

    /// The level last drawn (without moving it on).
    pub fn shown_level(&self) -> f32 {
        self.shown_level
    }
}

impl Drop for Dictation {
    fn drop(&mut self) {
        let _ = self.stop.send(true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn your_words_come_first_and_repeats_go() {
        let voice = aureola_core::config::Voice {
            language: "pt-BR".into(),
            mode: "smart".into(),
            vocabulary: vec!["Serapio".into(), "MANO".into()],
            ..Default::default()
        };
        let options = Options::from_config(&voice);
        assert!(options.speaks(true) && !options.speaks(false), "by default only a spoken message is answered aloud");
        let settings = options.dictation;
        assert_eq!(settings.vocabulary[0], "Serapio");
        assert_eq!(settings.vocabulary[1], "MANO");
        assert_eq!(settings.vocabulary.iter().filter(|w| w.eq_ignore_ascii_case("mano")).count(), 1);
        assert!(settings.smart && settings.vocabulary.len() <= 100, "{}", settings.vocabulary.len());
        let verbatim = aureola_core::config::Voice { mode: "verbatim".into(), ..voice };
        assert!(!Options::from_config(&verbatim).dictation.smart);
    }

    /// The real thing, by hand: `AUREOLA_TEST_WAV=<a 16-bit WAV> cargo test -p aureola-app real_dictation -- --ignored --nocapture`.
    /// Plays the file to Gemini at speaking pace and prints what comes back, with the time.
    #[tokio::test]
    #[ignore = "talks to Gemini with your key"]
    async fn real_dictation() {
        let path = std::env::var("AUREOLA_TEST_WAV").expect("AUREOLA_TEST_WAV");
        let (rate, channels, samples) = mic::read_wav(&std::fs::read(path).unwrap()).expect("a 16-bit WAV");
        let mono: Vec<f32> = samples
            .chunks(channels)
            .map(|f| f.iter().map(|&s| f32::from(s) / 32768.0).sum::<f32>() / f.len() as f32)
            .collect();
        let (key, _) = aureola_core::secrets::gemini_key().unwrap().expect("a Gemini key");
        let voice = aureola_core::config::Voice::default();
        let settings = Options::from_config(&voice).dictation;
        let (audio_tx, audio_rx) = tokio::sync::mpsc::unbounded_channel();
        let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
        let start = std::time::Instant::now();
        let feeder = tokio::spawn(async move {
            let mut resampler = mic::Resampler::new(rate, live::RATE);
            for block in mono.chunks((rate / 10) as usize) {
                let mut out = Vec::new();
                resampler.push(block, &mut out);
                let _ = audio_tx.send(out);
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
            // A second of silence, then the stop button.
            for _ in 0..10 {
                let _ = audio_tx.send(vec![0; 1_600]);
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
            let _ = stop_tx.send(true);
            std::mem::forget(audio_tx);
        });
        live::dictate(live::url(&key), settings, audio_rx, stop_rx, |heard| {
            println!("{:>6.2}s {heard:?}", start.elapsed().as_secs_f32());
        })
        .await;
        feeder.await.unwrap();
    }
}
