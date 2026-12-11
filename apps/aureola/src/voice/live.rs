//! Speech to text with Gemini's live transcription model (`gemini-3.5-transcribe-live`), over the
//! Live API's WebSocket: audio goes in as it is spoken, text comes back while you talk (a guess
//! that keeps changing) and when you pause (the final text: in "smart" mode with punctuation and
//! capitals, and for the whole session, so earlier sentences can still change).

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::sync::{mpsc, watch};
use tokio::time::{Instant, sleep_until, timeout};
use tokio_tungstenite::tungstenite::Message;

pub const MODEL: &str = "gemini-3.5-transcribe-live";
const PATH: &str = "/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent";
/// What the model takes: 16-bit mono PCM at 16 kHz.
pub const RATE: u32 = 16_000;
/// 100 ms of audio per message.
const CHUNK: usize = RATE as usize / 10;
/// A session lasts up to 10 minutes; a longer dictation goes on in a new one.
const SESSION: Duration = Duration::from_secs(9 * 60 + 30);
/// After you stop, how long to wait for the last words: longer while some are still being heard.
const LAST_WORDS: Duration = Duration::from_millis(2_500);
const NOTHING_PENDING: Duration = Duration::from_millis(900);

#[derive(Debug, Clone)]
pub struct Settings {
    pub language: String,
    pub smart: bool,
    pub vocabulary: Vec<String>,
}

/// What the window hears from a dictation.
#[derive(Debug, Clone, PartialEq)]
pub enum Heard {
    /// Connected: speak.
    Listening,
    /// The text so far (all of it, not a piece).
    Text(String),
    Failed(String),
    /// Finished: the last `Text` is the result.
    Done,
}

/// The Live API's address for this key (the key is part of it: never log it).
pub fn url(key: &str) -> String {
    #[cfg(debug_assertions)]
    if let Ok(base) = std::env::var("AUREOLA_DEV_GEMINI_URL") {
        let base = base.trim_end_matches('/').replacen("https://", "wss://", 1).replacen("http://", "ws://", 1);
        return format!("{base}{PATH}?key={key}");
    }
    format!("wss://generativelanguage.googleapis.com{PATH}?key={key}")
}

/// The first message of a session.
pub fn setup(settings: &Settings) -> Value {
    let languages: Vec<&str> = if settings.language.is_empty() { Vec::new() } else { vec![settings.language.as_str()] };
    let mut transcription = json!({
        "languageCodes": languages,
        "mode": if settings.smart { "SMART" } else { "VERBATIM" },
    });
    if !settings.vocabulary.is_empty() {
        transcription["customVocabulary"] = json!(settings.vocabulary);
    }
    json!({"setup": {
        "model": format!("models/{MODEL}"),
        "generationConfig": {"responseModalities": ["TEXT"]},
        "inputAudioTranscription": transcription,
    }})
}

/// The text of one session, from the server's messages.
#[derive(Debug, Default)]
pub struct Transcript {
    smart: bool,
    /// Final text: in smart mode the server sends all of it each time; verbatim, piece by piece.
    done: String,
    /// What is being said right now (a guess that changes until the pause).
    now: String,
    /// A final text came since the last `mark`.
    finished: bool,
}

impl Transcript {
    pub fn new(smart: bool) -> Self {
        Self { smart, ..Self::default() }
    }

    /// Takes in one server message; says whether the text changed.
    pub fn apply(&mut self, message: &Value) -> bool {
        let content = &message["serverContent"];
        let before = self.text();
        if let Some(interim) = content.get("interimInputTranscription") {
            self.now = interim["text"].as_str().unwrap_or_default().trim().to_string();
        }
        if let Some(done) = content.get("inputTranscription") {
            // Unset text: everything was deleted ("apaga tudo").
            let text = done["text"].as_str().unwrap_or_default().trim();
            if self.smart {
                self.done = text.to_string();
            } else {
                self.done = join(&self.done, text);
            }
            self.now.clear();
            self.finished = true;
        }
        if content["turnComplete"].as_bool() == Some(true) || content["generationComplete"].as_bool() == Some(true) {
            self.finished = true;
        }
        self.text() != before
    }

    pub fn text(&self) -> String {
        join(&self.done, &self.now)
    }

    /// Words heard but not final yet.
    fn guessing(&self) -> bool {
        !self.now.is_empty()
    }

    /// Whether a final text (or the end of a turn) came since the last call.
    fn take_finished(&mut self) -> bool {
        std::mem::take(&mut self.finished)
    }
}

/// Two pieces of text with one space between them (none when either is empty).
pub fn join(a: &str, b: &str) -> String {
    match (a.trim_end(), b.trim_start()) {
        ("", b) => b.to_string(),
        (a, "") => a.to_string(),
        (a, b) => format!("{a} {b}"),
    }
}

/// Dictates until `stop` turns true (or the audio ends): sessions one after another, each one's
/// text kept before the next's. Says everything through `tell`, ending with `Done` or `Failed`.
pub async fn dictate(
    url: String,
    settings: Settings,
    mut audio: mpsc::UnboundedReceiver<Vec<i16>>,
    mut stop: watch::Receiver<bool>,
    tell: impl Fn(Heard),
) {
    let setup = setup(&settings);
    let mut before = String::new();
    loop {
        match session(&url, &setup, settings.smart, &mut audio, &mut stop, &before, &tell).await {
            Ok(Ended::Stopped(text)) => {
                tell(Heard::Text(join(&before, &text)));
                tell(Heard::Done);
                return;
            }
            Ok(Ended::Again(text)) => before = join(&before, &text),
            Err(e) => {
                tell(Heard::Failed(e));
                return;
            }
        }
    }
}

enum Ended {
    /// You stopped (or the microphone did): the session's text.
    Stopped(String),
    /// The session reached its time limit: go on in a new one.
    Again(String),
}

async fn session(
    url: &str,
    setup: &Value,
    smart: bool,
    audio: &mut mpsc::UnboundedReceiver<Vec<i16>>,
    stop: &mut watch::Receiver<bool>,
    before: &str,
    tell: &impl Fn(Heard),
) -> Result<Ended, String> {
    let (mut ws, _) = timeout(Duration::from_secs(10), tokio_tungstenite::connect_async(url))
        .await
        .map_err(|_| crate::text::VOICE_NO_ANSWER.to_string())?
        .map_err(|e| connect_error(&e))?;
    ws.send(Message::text(setup.to_string())).await.map_err(|e| e.to_string())?;

    // The server says the setup is good before anything else.
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let message = timeout(deadline - Instant::now(), ws.next())
            .await
            .map_err(|_| crate::text::VOICE_NO_ANSWER.to_string())?;
        match message {
            Some(Ok(message)) => match parse(&message) {
                Parsed::Json(value) if value.get("setupComplete").is_some() => break,
                Parsed::Json(value) => tracing::debug!("live: before setup: {value}"),
                Parsed::Closed(reason) => return Err(refused(&reason)),
                Parsed::Other => {}
            },
            Some(Err(e)) => return Err(e.to_string()),
            None => return Err(crate::text::VOICE_CLOSED.into()),
        }
    }
    tell(Heard::Listening);

    let started = Instant::now();
    let mut transcript = Transcript::new(smart);
    let mut pending: Vec<i16> = Vec::new();
    // Once you stop: until when to wait for the last words, and whether a new session follows.
    let mut ending: Option<(Instant, bool)> = None;
    let mut end_now = false;
    let mut again = false;
    loop {
        if end_now && ending.is_none() {
            for chunk in pending.chunks(CHUNK) {
                ws.send(audio_message(chunk)).await.map_err(|e| e.to_string())?;
            }
            pending.clear();
            let end = json!({"realtimeInput": {"audioStreamEnd": true}});
            ws.send(Message::text(end.to_string())).await.map_err(|e| e.to_string())?;
            transcript.take_finished();
            let wait = if transcript.guessing() { LAST_WORDS } else { NOTHING_PENDING };
            ending = Some((Instant::now() + wait, again));
        }
        let waiting = ending.map(|(until, _)| until);
        tokio::select! {
            samples = audio.recv(), if ending.is_none() => match samples {
                Some(samples) => {
                    pending.extend(samples);
                    while pending.len() >= CHUNK {
                        let chunk: Vec<i16> = pending.drain(..CHUNK).collect();
                        ws.send(audio_message(&chunk)).await.map_err(|e| e.to_string())?;
                    }
                }
                None => end_now = true,
            },
            changed = stop.changed(), if ending.is_none() => {
                let changed: Result<(), _> = changed;
                if changed.is_err() || *stop.borrow() {
                    end_now = true;
                }
            }
            _ = sleep_until(started + SESSION), if ending.is_none() => {
                again = true;
                end_now = true;
            }
            _ = sleep_until(waiting.unwrap_or_else(Instant::now)), if waiting.is_some() => break,
            message = ws.next() => match message {
                Some(Ok(message)) => match parse(&message) {
                    Parsed::Json(value) => {
                        if let Some(error) = value.get("error") {
                            return Err(refused(&error["message"].as_str().map_or_else(|| error.to_string(), String::from)));
                        }
                        if transcript.apply(&value) {
                            tell(Heard::Text(join(before, &transcript.text())));
                        }
                        // After the stop, the final text is all we wait for.
                        if ending.is_some() && transcript.take_finished() {
                            break;
                        }
                    }
                    Parsed::Closed(reason) if ending.is_some() || reason.is_empty() => break,
                    Parsed::Closed(reason) => return Err(refused(&reason)),
                    Parsed::Other => {}
                },
                Some(Err(e)) if ending.is_some() => {
                    tracing::debug!("live: after the stop: {e}");
                    break;
                }
                Some(Err(e)) => return Err(e.to_string()),
                None if ending.is_some() => break,
                None => return Err(crate::text::VOICE_CLOSED.into()),
            },
        }
    }
    let _ = ws.close(None).await;
    let text = transcript.text();
    Ok(if ending.is_some_and(|(_, again)| again) { Ended::Again(text) } else { Ended::Stopped(text) })
}

fn audio_message(samples: &[i16]) -> Message {
    let bytes: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
    let message = json!({"realtimeInput": {"audio": {"data": base64(&bytes), "mimeType": "audio/pcm;rate=16000"}}});
    Message::text(message.to_string())
}

enum Parsed {
    Json(Value),
    /// The server closed the session, with its reason.
    Closed(String),
    Other,
}

/// The Live API sends its JSON in text or binary frames.
fn parse(message: &Message) -> Parsed {
    let bytes: &[u8] = match message {
        Message::Text(text) => text.as_bytes(),
        Message::Binary(bytes) => bytes,
        Message::Close(frame) => {
            return Parsed::Closed(frame.as_ref().map(|f| f.reason.to_string()).unwrap_or_default());
        }
        _ => return Parsed::Other,
    };
    match serde_json::from_slice(bytes) {
        Ok(value) => Parsed::Json(value),
        Err(e) => {
            tracing::debug!("live: not JSON: {e}");
            Parsed::Other
        }
    }
}

fn connect_error(e: &tokio_tungstenite::tungstenite::Error) -> String {
    use tokio_tungstenite::tungstenite::Error;
    match e {
        Error::Http(response) => {
            let body = response.body().as_deref().map(String::from_utf8_lossy).unwrap_or_default();
            refused(&format!("HTTP {} {body}", response.status()))
        }
        Error::Io(_) | Error::Tls(_) => crate::text::VOICE_OFFLINE.into(),
        other => other.to_string(),
    }
}

/// Why the server said no, in words the user can act on.
fn refused(reason: &str) -> String {
    let lower = reason.to_ascii_lowercase();
    if lower.contains("api key")
        || lower.contains("api_key")
        || lower.contains("permission")
        || lower.contains("401")
        || lower.contains("403")
    {
        crate::text::VOICE_KEY.into()
    } else if lower.contains("quota") || lower.contains("resource_exhausted") || lower.contains("429") {
        crate::text::VOICE_QUOTA.into()
    } else if reason.trim().is_empty() {
        crate::text::VOICE_CLOSED.into()
    } else {
        format!("{} ({})", crate::text::VOICE_REFUSED, reason.trim())
    }
}

/// Standard base64 (RFC 4648), for the audio.
pub fn base64(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = (u32::from(chunk[0]) << 16)
            | (u32::from(*chunk.get(1).unwrap_or(&0)) << 8)
            | u32::from(*chunk.get(2).unwrap_or(&0));
        out.push(TABLE[(n >> 18) as usize & 63] as char);
        out.push(TABLE[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 { TABLE[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if chunk.len() > 2 { TABLE[n as usize & 63] as char } else { '=' });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_the_standard() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
        assert_eq!(base64(&[0xff, 0xfe, 0x00]), "//4A");
    }

    #[test]
    fn the_setup_asks_for_smart_portuguese_with_the_words() {
        let settings =
            Settings { language: "pt-BR".into(), smart: true, vocabulary: vec!["Aureola".into(), "mano".into()] };
        let setup = setup(&settings);
        assert_eq!(setup["setup"]["model"], "models/gemini-3.5-transcribe-live");
        assert_eq!(setup["setup"]["generationConfig"]["responseModalities"][0], "TEXT");
        let transcription = &setup["setup"]["inputAudioTranscription"];
        assert_eq!(transcription["languageCodes"], json!(["pt-BR"]));
        assert_eq!(transcription["mode"], "SMART");
        assert_eq!(transcription["customVocabulary"], json!(["Aureola", "mano"]));
        let plain = super::setup(&Settings { language: String::new(), smart: false, vocabulary: Vec::new() });
        assert_eq!(plain["setup"]["inputAudioTranscription"], json!({"languageCodes": [], "mode": "VERBATIM"}));
    }

    #[test]
    fn smart_text_is_replaced_and_the_guess_follows_it() {
        let mut t = Transcript::new(true);
        assert!(t.apply(&json!({"serverContent": {"interimInputTranscription": {"text": "oi tudo"}}})));
        assert_eq!(t.text(), "oi tudo");
        t.apply(&json!({"serverContent": {"interimInputTranscription": {"text": "oi tudo bem mano"}}}));
        assert_eq!(t.text(), "oi tudo bem mano");
        t.apply(&json!({"serverContent": {"inputTranscription": {"text": "Oi, tudo bem, mano?"}}}));
        assert_eq!(t.text(), "Oi, tudo bem, mano?");
        t.apply(&json!({"serverContent": {"interimInputTranscription": {"text": "bora lá"}}}));
        assert_eq!(t.text(), "Oi, tudo bem, mano? bora lá");
        // Smart mode sends the whole text again, maybe changed.
        t.apply(&json!({"serverContent": {"inputTranscription": {"text": "Oi, tudo bem, mano? Bora lá."}}}));
        assert_eq!(t.text(), "Oi, tudo bem, mano? Bora lá.");
        // "Apaga tudo": the text comes back unset.
        assert!(t.apply(&json!({"serverContent": {"inputTranscription": {}}})));
        assert_eq!(t.text(), "");
        assert!(!t.apply(&json!({"serverContent": {"turnComplete": true}})), "no text change");
    }

    #[test]
    fn verbatim_pieces_add_up() {
        let mut t = Transcript::new(false);
        t.apply(&json!({"serverContent": {"inputTranscription": {"text": "primeira parte"}}}));
        t.apply(&json!({"serverContent": {"interimInputTranscription": {"text": "segunda"}}}));
        assert_eq!(t.text(), "primeira parte segunda");
        t.apply(&json!({"serverContent": {"inputTranscription": {"text": " segunda parte"}}}));
        assert_eq!(t.text(), "primeira parte segunda parte");
    }

    #[test]
    fn join_puts_one_space() {
        assert_eq!(join("", "b"), "b");
        assert_eq!(join("a ", ""), "a");
        assert_eq!(join("a ", " b"), "a b");
    }

    /// A pretend Live server: checks the setup and the audio, answers with a guess and a final text.
    #[tokio::test]
    async fn a_dictation_streams_audio_and_ends_with_the_final_text() {
        use tokio_tungstenite::tungstenite::Message;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
            let setup: Value = serde_json::from_str(ws.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();
            assert_eq!(setup["setup"]["inputAudioTranscription"]["mode"], "SMART");
            ws.send(Message::binary(br#"{"setupComplete": {}}"#.to_vec())).await.unwrap();
            let mut audio_bytes = 0;
            loop {
                let message: Value =
                    serde_json::from_str(ws.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();
                if let Some(data) = message["realtimeInput"]["audio"]["data"].as_str() {
                    assert_eq!(message["realtimeInput"]["audio"]["mimeType"], "audio/pcm;rate=16000");
                    audio_bytes += data.len() / 4 * 3 - data.matches('=').count();
                    if audio_bytes == 3 * 3_200 {
                        let guess = json!({"serverContent": {"interimInputTranscription": {"text": "fala galera"}}});
                        ws.send(Message::text(guess.to_string())).await.unwrap();
                    }
                } else if message["realtimeInput"]["audioStreamEnd"] == true {
                    let done = json!({"serverContent": {"inputTranscription": {"text": "Fala, galera!"}}});
                    ws.send(Message::text(done.to_string())).await.unwrap();
                    return audio_bytes;
                }
            }
        });

        let (audio_tx, audio_rx) = mpsc::unbounded_channel();
        let (stop_tx, stop_rx) = watch::channel(false);
        let heard = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let log = heard.clone();
        let url = format!("ws://{address}/ws?key=test");
        let settings = Settings { language: "pt-BR".into(), smart: true, vocabulary: Vec::new() };
        let dictation = tokio::spawn(dictate(url, settings, audio_rx, stop_rx, move |h| log.lock().unwrap().push(h)));
        // 350 ms of audio in odd-sized blocks: three 100 ms messages, the rest sent at the stop.
        for _ in 0..7 {
            audio_tx.send(vec![7i16; 800]).unwrap();
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
        stop_tx.send(true).unwrap();
        timeout(Duration::from_secs(5), dictation).await.unwrap().unwrap();
        assert_eq!(server.await.unwrap(), 5_600 * 2, "every sample reached the server");
        let heard = heard.lock().unwrap().clone();
        assert_eq!(
            heard,
            vec![
                Heard::Listening,
                Heard::Text("fala galera".into()),
                Heard::Text("Fala, galera!".into()),
                Heard::Text("Fala, galera!".into()),
                Heard::Done,
            ]
        );
    }
}
