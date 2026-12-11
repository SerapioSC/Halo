//! Hands-free: saying "Aureola" starts listening, with no click.
//!
//! Windows' own speech recognition, on this PC, waits for Aureola's name with a small grammar: the
//! name (as it is said here: "Auréola"), maybe after "ei" or "oi", maybe with more words
//! after it. Meanwhile the microphone's last seconds are kept here, so what you said right after
//! the name ("Aureola, abre o YouTube") is not lost: the dictation gets it first, then goes on live.
//! Nothing leaves the PC until the name is heard.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, SystemTime};

use eframe::egui;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

use super::live::RATE;
use super::mic;

/// How much of the microphone is kept, for what came right after the name.
const KEEP: Duration = Duration::from_secs(12);
/// Taken from a little before the name started, so its first sound is whole.
const BEFORE: Duration = Duration::from_millis(350);

/// What the listener has to say.
#[derive(Debug, Clone, PartialEq)]
pub enum Woke {
    /// The name was said; the phrase started then.
    Called(SystemTime),
    /// Listening for the name is not possible (no microphone, no speech recognition).
    Failed(String),
}

/// The last seconds of the microphone, and where they go once you are heard.
struct Ear {
    ring: VecDeque<i16>,
    /// When the last sample was heard.
    end: SystemTime,
    tap: Option<UnboundedSender<Vec<i16>>>,
}

impl Ear {
    fn new() -> Self {
        Self { ring: VecDeque::new(), end: SystemTime::now(), tap: None }
    }

    fn hear(&mut self, samples: Vec<i16>, now: SystemTime) {
        if let Some(tap) = &self.tap
            && tap.send(samples.clone()).is_err()
        {
            self.tap = None;
        }
        self.ring.extend(samples);
        let excess = self.ring.len().saturating_sub(KEEP.as_secs() as usize * RATE as usize);
        self.ring.drain(..excess);
        self.end = now;
    }

    /// What was heard from `at` on.
    fn since(&self, at: SystemTime) -> Vec<i16> {
        let back = self.end.duration_since(at).unwrap_or_default();
        let count = ((back.as_secs_f64() * f64::from(RATE)) as usize).min(self.ring.len());
        self.ring.range(self.ring.len() - count..).copied().collect()
    }
}

/// Listening for "Aureola". Dropping it stops listening and closes the microphone.
pub struct Wake {
    woke: mpsc::Receiver<Woke>,
    ear: Arc<Mutex<Ear>>,
    level: mic::Level,
    _source: mic::Source,
    stop: mpsc::Sender<Control>,
}

enum Control {
    Stop,
    /// The recognizer stopped by itself (its status), so it starts again.
    Ended(String),
}

impl Wake {
    /// Opens the microphone and starts waiting for the name, on threads of their own. If that
    /// fails later (no speech recognition for Portuguese, say), `poll` says so.
    pub fn start(ctx: egui::Context) -> Result<Self, String> {
        let level = mic::Level::default();
        let (audio_tx, mut audio_rx) = unbounded_channel();
        let source = mic::open(audio_tx, level.clone())?;
        let ear = Arc::new(Mutex::new(Ear::new()));
        let kept = ear.clone();
        std::thread::Builder::new()
            .name("wake-ear".into())
            .spawn(move || {
                while let Some(samples) = audio_rx.blocking_recv() {
                    if let Ok(mut ear) = kept.lock() {
                        ear.hear(samples, SystemTime::now());
                    }
                }
            })
            .map_err(|e| e.to_string())?;

        let (tell, woke) = mpsc::channel();
        let (stop, control) = mpsc::channel();
        let ended = stop.clone();
        let say = move |w: Woke| {
            let _ = tell.send(w);
            ctx.request_repaint();
        };
        std::thread::Builder::new()
            .name("wake".into())
            .spawn(move || {
                #[cfg(debug_assertions)]
                if let Some(after) = std::env::var("AUREOLA_DEV_WAKE_AT").ok().and_then(|s| s.parse::<f32>().ok()) {
                    return pretend(after, &say, &control);
                }
                if let Err(e) = recognizer::listen(&say, &control, &ended) {
                    tracing::warn!("wake: {e}");
                    say(Woke::Failed(e));
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(Self { woke, ear, level, _source: source, stop })
    }

    pub fn poll(&self) -> Vec<Woke> {
        self.woke.try_iter().collect()
    }

    /// The microphone from `since` on (from now, without it): for the dictation that follows the
    /// name. It flows until the receiver is dropped.
    pub fn listen(&self, since: Option<SystemTime>) -> (UnboundedReceiver<Vec<i16>>, mic::Level) {
        let (tx, rx) = unbounded_channel();
        if let Ok(mut ear) = self.ear.lock() {
            if let Some(since) = since {
                let before = ear.since(since.checked_sub(BEFORE).unwrap_or(since));
                if !before.is_empty() {
                    let _ = tx.send(before);
                }
            }
            ear.tap = Some(tx);
        }
        (rx, self.level.clone())
    }

    /// Stops sending the microphone to a dictation.
    pub fn release(&self) {
        if let Ok(mut ear) = self.ear.lock() {
            ear.tap = None;
        }
    }
}

impl Drop for Wake {
    fn drop(&mut self) {
        let _ = self.stop.send(Control::Stop);
    }
}

/// Debug builds: the name "heard" once, `after` seconds from the start, as if said at the start
/// (with `AUREOLA_DEV_MIC_WAV`, the file's words come after it).
#[cfg(debug_assertions)]
fn pretend(after: f32, say: &impl Fn(Woke), control: &mpsc::Receiver<Control>) {
    let started = SystemTime::now();
    if control.recv_timeout(Duration::from_secs_f32(after)).is_ok() {
        return;
    }
    tracing::info!("wake: pretending the name was said");
    say(Woke::Called(started));
    let _ = control.recv();
}

/// The words that wake Aureola, and what may come around them (SRGS). Spelled the ways it is heard;
/// "Aureola" written alone would be read as "alô", which people say all the time.
const GRAMMAR: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<grammar version="1.0" xml:lang="pt-BR" root="wake" xmlns="http://www.w3.org/2001/06/grammar">
  <rule id="wake" scope="public">
    <item repeat="0-1"><one-of><item>ei</item><item>oi</item><item>olá</item><item>ô</item></one-of></item>
    <one-of><item>Auréola</item><item>Aureola</item><item>Aurélia</item><item>Oréola</item><item>Orela</item></one-of>
    <item repeat="0-1"><ruleref special="GARBAGE"/></item>
  </rule>
</grammar>
"#;

/// The name with what is said before it, at the start of a dictation Aureola's name started: taken
/// off ("Aureola, abre o YouTube" is "abre o YouTube"). The transcription spells the name many ways
/// ("Aurélia", "Oréola", "Orela"), so a word close to one of them counts, but only as the
/// first word (or after a greeting).
pub fn without_name(text: &str) -> String {
    const GREETINGS: &[&str] = &["ei", "oi", "ola", "o", "hey", "e ai"];
    let gap = |c: char| c.is_whitespace() || ",.!?;:".contains(c);
    // The first words, with where each ends.
    let mut words = Vec::new();
    let mut rest = text.trim_start_matches(gap);
    while words.len() < 2 && !rest.is_empty() {
        let len = rest.find(gap).unwrap_or(rest.len());
        let end = text.len() - rest.len() + len;
        words.push((&rest[..len], end));
        rest = rest[len..].trim_start_matches(gap);
    }
    let cut = match words.as_slice() {
        [(first, end), ..] if is_name(first) => *end,
        [(first, _), (second, end), ..] if GREETINGS.contains(&plain(first).as_str()) && is_name(second) => *end,
        _ => return text.to_string(),
    };
    capitalize(text[cut..].trim_start_matches(gap))
}

/// A word close enough to Aureola's name as it gets written.
fn is_name(word: &str) -> bool {
    const NAMES: &[&str] = &["aureola", "aurelia", "oreola", "orela"];
    let word = plain(word);
    let length = word.chars().count();
    (4..=8).contains(&length) && NAMES.iter().any(|name| distance(&word, name) <= if name.len() <= 5 { 1 } else { 2 })
}

/// Lowercase, without accents.
fn plain(word: &str) -> String {
    word.to_lowercase()
        .chars()
        .map(|c| match c {
            'á' | 'à' | 'â' | 'ã' => 'a',
            'é' | 'ê' => 'e',
            'í' => 'i',
            'ó' | 'ô' | 'õ' => 'o',
            'ú' | 'ü' => 'u',
            'ç' => 'c',
            c => c,
        })
        .collect()
}

/// How many letters must change, go or come to turn one word into the other.
fn distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut diagonal = row[0];
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let next = (row[j + 1] + 1).min(row[j] + 1).min(diagonal + usize::from(ca != *cb));
            diagonal = row[j + 1];
            row[j + 1] = next;
        }
    }
    row[b.len()]
}
fn capitalize(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

#[cfg(windows)]
mod recognizer {
    use std::sync::mpsc;
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    use windows::Foundation::{DateTime, TimeSpan, TypedEventHandler};
    use windows::Globalization::Language;
    use windows::Media::SpeechRecognition::{
        ISpeechRecognitionConstraint, SpeechContinuousRecognitionCompletedEventArgs,
        SpeechContinuousRecognitionResultGeneratedEventArgs, SpeechContinuousRecognitionSession,
        SpeechRecognitionConfidence, SpeechRecognitionGrammarFileConstraint, SpeechRecognitionResultStatus,
        SpeechRecognizer,
    };
    use windows::Storage::StorageFile;
    use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
    use windows_core::{HSTRING, Interface, Ref};

    use super::{Control, GRAMMAR, Woke};

    /// Waits for the name until told to stop. Returns only on a stop, or when it can't listen.
    pub fn listen(
        say: &(impl Fn(Woke) + Send + Sync + Clone + 'static),
        control: &mpsc::Receiver<Control>,
        ended: &mpsc::Sender<Control>,
    ) -> Result<(), String> {
        // SAFETY: this thread is the recognizer's own; it joins the multithreaded apartment once.
        let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        let failed = |what: &str, e: windows_core::Error| format!("{what}: {}", e.message());
        let path = std::env::temp_dir().join("aureola-wake.grxml");
        std::fs::write(&path, GRAMMAR).map_err(|e| format!("grammar file: {e}"))?;

        let language = Language::CreateLanguage(&HSTRING::from("pt-BR")).map_err(|e| failed("language", e))?;
        let recognizer = SpeechRecognizer::Create(&language).map_err(|e| failed(crate::text::WAKE_NO_SPEECH, e))?;
        let file = StorageFile::GetFileFromPathAsync(&HSTRING::from(path.to_string_lossy().as_ref()))
            .and_then(|op| op.join())
            .map_err(|e| failed("grammar file", e))?;
        let constraint = SpeechRecognitionGrammarFileConstraint::Create(&file).map_err(|e| failed("grammar", e))?;
        recognizer
            .Constraints()
            .and_then(|list| list.Append(&constraint.cast::<ISpeechRecognitionConstraint>()?))
            .map_err(|e| failed("grammar", e))?;
        let compiled =
            recognizer.CompileConstraintsAsync().and_then(|op| op.join()).map_err(|e| failed("grammar", e))?;
        let status = compiled.Status().map_err(|e| failed("grammar", e))?;
        if status != SpeechRecognitionResultStatus::Success {
            return Err(format!("{}: {status:?}", crate::text::WAKE_NO_SPEECH));
        }
        // The name is short: a short pause ends it.
        if let Ok(timeouts) = recognizer.Timeouts() {
            let _ = timeouts.SetEndSilenceTimeout(TimeSpan { Duration: 4_000_000 });
        }
        let session = recognizer.ContinuousRecognitionSession().map_err(|e| failed("session", e))?;
        let _ = session.SetAutoStopSilenceTimeout(TimeSpan { Duration: 24 * 3600 * 10_000_000 });
        let heard = say.clone();
        session
            .ResultGenerated(&TypedEventHandler::new(
                move |_: Ref<SpeechContinuousRecognitionSession>,
                      args: Ref<SpeechContinuousRecognitionResultGeneratedEventArgs>| {
                    let result = args.ok()?.Result()?;
                    let confidence = result.Confidence()?;
                    let raw = result.RawConfidence().unwrap_or_default();
                    let text = result.Text().map(|t| t.to_string()).unwrap_or_default();
                    let good = result.Status()? == SpeechRecognitionResultStatus::Success && accepted(confidence, raw);
                    tracing::info!(text, raw, ?confidence, good, "wake: heard");
                    if good {
                        heard(Woke::Called(time(result.PhraseStartTime()?)));
                    }
                    Ok(())
                },
            ))
            .map_err(|e| failed("session", e))?;
        let ended = ended.clone();
        session
            .Completed(&TypedEventHandler::new(
                move |_: Ref<SpeechContinuousRecognitionSession>,
                      args: Ref<SpeechContinuousRecognitionCompletedEventArgs>| {
                    let status = args.ok()?.Status()?;
                    let _ = ended.send(Control::Ended(format!("{status:?}")));
                    Ok(())
                },
            ))
            .map_err(|e| failed("session", e))?;

        // Started again whenever it stops by itself; given up if that keeps happening.
        let mut restarts: Vec<Instant> = Vec::new();
        loop {
            session.StartAsync().and_then(|op| op.join()).map_err(|e| failed(crate::text::WAKE_NO_SPEECH, e))?;
            tracing::info!("wake: listening for the name");
            match control.recv() {
                Ok(Control::Ended(status)) => {
                    tracing::info!(status, "wake: the recognizer stopped; starting again");
                    restarts.retain(|t| t.elapsed() < Duration::from_secs(60));
                    restarts.push(Instant::now());
                    if restarts.len() > 5 {
                        return Err(format!("{}: {status}", crate::text::WAKE_NO_SPEECH));
                    }
                    if let Ok(Control::Stop) = control.recv_timeout(Duration::from_secs(1)) {
                        return Ok(());
                    }
                }
                Ok(Control::Stop) | Err(_) => {
                    let _ = session.StopAsync().and_then(|op| op.join());
                    return Ok(());
                }
            }
        }
    }

    /// Whether what was heard is the name. Windows rates the name said in Portuguese ("Rálo")
    /// "low" even when it is right (raw ≈ 0.2), while room noise matched to the grammar stays
    /// far below (raw < 0.05): a low rating counts from `LOW_ENOUGH` up.
    fn accepted(confidence: SpeechRecognitionConfidence, raw: f64) -> bool {
        const LOW_ENOUGH: f64 = 0.12;
        match confidence {
            SpeechRecognitionConfidence::High | SpeechRecognitionConfidence::Medium => true,
            SpeechRecognitionConfidence::Low => raw >= LOW_ENOUGH,
            _ => false,
        }
    }

    /// A Windows time (100 ns steps since 1601) as the system's.
    fn time(at: DateTime) -> SystemTime {
        const FROM_1601: i64 = 116_444_736_000_000_000;
        let ticks = (at.UniversalTime - FROM_1601).max(0) as u64;
        UNIX_EPOCH + Duration::from_nanos(ticks * 100)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn the_name_said_here_counts_and_noise_does_not() {
            // From the log: "Rálo" said to Aureola, then the room.
            assert!(accepted(SpeechRecognitionConfidence::Low, 0.209));
            assert!(!accepted(SpeechRecognitionConfidence::Low, 0.0262));
            assert!(!accepted(SpeechRecognitionConfidence::Low, 0.0005));
            assert!(!accepted(SpeechRecognitionConfidence::Rejected, 0.9));
            assert!(accepted(SpeechRecognitionConfidence::Medium, 0.1));
        }

        #[test]
        fn windows_times_become_system_times() {
            let at = DateTime { UniversalTime: 116_444_736_000_000_000 + 15_000_000 };
            assert_eq!(time(at), UNIX_EPOCH + Duration::from_millis(1_500));
        }
    }
}

#[cfg(not(windows))]
mod recognizer {
    use super::{Control, Woke};
    use std::sync::mpsc;

    pub fn listen(
        _: &(impl Fn(Woke) + Send + Sync + Clone + 'static),
        _: &mpsc::Receiver<Control>,
        _: &mpsc::Sender<Control>,
    ) -> Result<(), String> {
        Err(crate::text::WAKE_NO_SPEECH.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_name_and_its_greeting_come_off_the_start() {
        assert_eq!(without_name("Aureola, abre o YouTube."), "Abre o YouTube.");
        assert_eq!(without_name("Ei Auréola que horas são?"), "Que horas são?");
        assert_eq!(without_name("aureola"), "");
        assert_eq!(without_name("  Olá, Aureola! Tudo bem?"), "Tudo bem?");
        // Not the name, or not at the start: kept as said.
        assert_eq!(without_name("Aureolagênio é um elemento"), "Aureolagênio é um elemento");
        assert_eq!(without_name("Abre a Auréola"), "Abre a Auréola");
        assert_eq!(without_name("Aurélia, quanto é 2 + 2?"), "Quanto é 2 + 2?");
        assert_eq!(without_name("Orela, tudo bem?"), "Tudo bem?");
        assert_eq!(without_name("Belo dia hoje"), "Belo dia hoje");
        assert_eq!(without_name("Oi, tudo bem?"), "Oi, tudo bem?");
    }

    #[test]
    fn what_came_after_the_name_is_kept_for_the_dictation() {
        let start = SystemTime::UNIX_EPOCH + Duration::from_secs(100);
        let mut ear = Ear::new();
        // Two seconds, one sample value per second.
        ear.hear(vec![1; RATE as usize], start + Duration::from_secs(1));
        ear.hear(vec![2; RATE as usize], start + Duration::from_secs(2));
        let last = ear.since(start + Duration::from_millis(1_500));
        assert_eq!(last.len(), RATE as usize / 2);
        assert!(last.iter().all(|&s| s == 2));
        assert_eq!(ear.since(start).len(), 2 * RATE as usize, "never more than was heard");

        let (tx, mut rx) = unbounded_channel();
        ear.tap = Some(tx);
        ear.hear(vec![3; 10], start + Duration::from_secs(3));
        assert_eq!(rx.try_recv().unwrap(), vec![3; 10]);
        drop(rx);
        ear.hear(vec![4; 10], start + Duration::from_secs(4));
        assert!(ear.tap.is_none(), "a dictation that ended stops the flow");

        // Only the last seconds stay.
        ear.hear(vec![0; 20 * RATE as usize], start + Duration::from_secs(24));
        assert_eq!(ear.ring.len(), KEEP.as_secs() as usize * RATE as usize);
    }
}
