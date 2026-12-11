//! Text to speech: `POST {base}/v1beta/interactions` with a TTS model (`gemini-3.8-flash-tts`),
//! as documented in Gemini's speech generation guide (checked 2026-12-10). The answer is a WAV
//! file: 24 kHz, mono, 16-bit.

use std::time::Duration;

use serde_json::{Value, json};

use crate::client::{GeminiClient, GeminiError, api_error};

/// The longest Aureola waits for the voice (a long answer takes a few seconds to make).
const TIMEOUT: Duration = Duration::from_secs(45);

/// Sample rate of the audio Gemini sends back.
pub const SPEECH_RATE: u32 = 24_000;

impl GeminiClient {
    /// Says `text` with `voice` ("Puck", "Kore"…), in the manner `style` describes ("animado e
    /// caloroso"). Returns a WAV file.
    pub async fn speech(
        &self,
        api_key: &str,
        model: &str,
        text: &str,
        voice: &str,
        style: &str,
    ) -> Result<Vec<u8>, GeminiError> {
        if model.is_empty() || !model.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_')) {
            return Err(GeminiError::BadModel(model.to_string()));
        }
        let mut content = json!({"type": "text", "text": text});
        if !style.is_empty() {
            content["annotations"] = json!([{"type": "speech_metadata", "style": style}]);
        }
        let body = json!({
            "model": model,
            "input": [{"type": "user_input", "content": [content]}],
            "response_format": {"type": "audio"},
            "generation_config": {"speech_config": [{"voice": voice}]}
        });
        let response = self
            .http
            .post(format!("{}/v1beta/interactions", self.base_url))
            .header("x-goog-api-key", api_key)
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .timeout(TIMEOUT)
            .body(body.to_string())
            .send()
            .await
            .map_err(|e| GeminiError::Network(e.without_url().to_string()))?;
        let status = response.status();
        let text = response.text().await.map_err(|e| GeminiError::Network(e.without_url().to_string()))?;
        if !status.is_success() {
            return Err(api_error(status.as_u16(), &text, None));
        }
        let json: Value = serde_json::from_str(&text).map_err(|e| GeminiError::Decode(e.to_string()))?;
        let data = find_audio(&json).ok_or_else(|| GeminiError::Decode("the answer has no audio".into()))?;
        let bytes = base64_decode(data).ok_or_else(|| GeminiError::Decode("the audio is not base64".into()))?;
        Ok(if bytes.starts_with(b"RIFF") { bytes } else { wav(&bytes, SPEECH_RATE) })
    }
}

/// The base64 audio somewhere in the answer: an `{"type": "audio", "data": …}` part (the
/// Interactions API) or an `inlineData` with an audio type (generateContent).
fn find_audio(value: &Value) -> Option<&str> {
    match value {
        Value::Object(map) => {
            if map.get("type").and_then(Value::as_str) == Some("audio")
                && let Some(data) = map.get("data").and_then(Value::as_str)
            {
                return Some(data);
            }
            if let Some(inline) = map.get("inlineData").or_else(|| map.get("inline_data"))
                && inline
                    .get("mimeType")
                    .or_else(|| inline.get("mime_type"))
                    .and_then(Value::as_str)
                    .is_some_and(|m| m.starts_with("audio"))
                && let Some(data) = inline.get("data").and_then(Value::as_str)
            {
                return Some(data);
            }
            map.values().find_map(find_audio)
        }
        Value::Array(items) => items.iter().find_map(find_audio),
        _ => None,
    }
}

/// A WAV file around raw 16-bit mono samples.
pub fn wav(pcm: &[u8], rate: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(44 + pcm.len());
    let len = pcm.len() as u32;
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + len).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&1u16.to_le_bytes()); // mono
    out.extend_from_slice(&rate.to_le_bytes());
    out.extend_from_slice(&(rate * 2).to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(pcm);
    out
}

fn base64_decode(text: &str) -> Option<Vec<u8>> {
    let value = |c: u8| -> Option<u32> {
        Some(match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => return None,
        } as u32)
    };
    let mut out = Vec::with_capacity(text.len() * 3 / 4);
    let (mut buffer, mut bits) = (0u32, 0u32);
    for &c in text.as_bytes() {
        if c == b'=' || c.is_ascii_whitespace() {
            continue;
        }
        buffer = (buffer << 6) | value(c)?;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buffer >> bits) as u8);
            buffer &= (1 << bits) - 1;
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use axum::Router;
    use axum::routing::post;

    use super::*;

    #[test]
    fn base64_round_trips() {
        assert_eq!(base64_decode("YXVyZW9sYQ==").unwrap(), b"aureola");
        assert_eq!(base64_decode("QXVyZW9sYSBmYWxhIQ").unwrap(), b"Aureola fala!");
        assert!(base64_decode("not*base64").is_none());
    }

    #[tokio::test]
    async fn speech_asks_for_the_voice_and_wraps_raw_audio_in_a_wav() {
        let app = Router::new().route(
            "/v1beta/interactions",
            post(|body: String| async move {
                let body: Value = serde_json::from_str(&body).unwrap();
                assert_eq!(body["model"], "gemini-3.8-flash-tts");
                assert_eq!(body["generation_config"]["speech_config"][0]["voice"], "Puck");
                assert_eq!(body["input"][0]["content"][0]["annotations"][0]["style"], "animado");
                assert_eq!(body["input"][0]["content"][0]["text"], "E aí!");
                // Four samples of raw audio, base64.
                json!({"steps": [{"type": "model_output", "content": [
                    {"type": "audio", "mime_type": "audio/l16", "data": "AQACAAMABAA="}
                ]}]})
                .to_string()
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let client = GeminiClient::new(format!("http://{address}")).unwrap();
        let wav = client.speech("k", "gemini-3.8-flash-tts", "E aí!", "Puck", "animado").await.unwrap();
        assert!(wav.starts_with(b"RIFF"));
        assert_eq!(wav.len(), 44 + 8);
        assert_eq!(&wav[44..], &[1, 0, 2, 0, 3, 0, 4, 0]);
        assert_eq!(u32::from_le_bytes(wav[24..28].try_into().unwrap()), SPEECH_RATE);
    }
}
