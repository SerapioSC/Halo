//! HTTP side: `POST {base}/v1beta/models/{model}:streamGenerateContent?alt=sse`.
//!
//! The key travels in the `x-goog-api-key` header, never in the URL, so it can't leak into error
//! messages or logs.

use std::collections::VecDeque;
use std::time::Duration;

use futures_util::StreamExt;
use futures_util::stream::BoxStream;
use serde_json::Value;

use crate::sse::SseDecoder;
use crate::types::{GenerateContentRequest, GenerateContentResponse};

pub const DEFAULT_BASE_URL: &str = "https://generativelanguage.googleapis.com";

/// A stream that sends nothing for this long is treated as dead.
const IDLE_TIMEOUT: Duration = Duration::from_secs(90);

/// An API error in words: another provider's message already starts with its name ("Claude: …").
fn api_text(status: u16, code: &str, message: &str) -> String {
    match message.split_once(": ") {
        Some((name, rest)) if ["Claude", "OpenAI", "DeepSeek"].contains(&name) => {
            format!("{name} answered {status} {code}: {rest}")
        }
        _ => format!("Gemini answered {status} {code}: {message}"),
    }
}
#[derive(Debug, thiserror::Error)]
pub enum GeminiError {
    #[error("could not reach Gemini: {0}")]
    Network(String),
    #[error("{}", api_text(*.status, .code, .message))]
    Api { status: u16, code: String, message: String, retry_after: Option<Duration> },
    #[error("Gemini sent something Aureola could not read: {0}")]
    Decode(String),
    #[error("Gemini stopped sending data for {0} s")]
    Idle(u64),
    #[error("{0:?} is not a valid model id")]
    BadModel(String),
}

impl GeminiError {
    /// Worth trying again after a pause: rate limits, overload, network trouble.
    pub fn is_retryable(&self) -> bool {
        match self {
            Self::Network(_) | Self::Idle(_) => true,
            Self::Api { status, .. } => matches!(status, 429 | 500 | 502 | 503 | 504),
            Self::Decode(_) | Self::BadModel(_) => false,
        }
    }

    /// How long Gemini asked us to wait, if it said.
    pub fn retry_after(&self) -> Option<Duration> {
        match self {
            Self::Api { retry_after, .. } => *retry_after,
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct GeminiClient {
    pub(crate) http: reqwest::Client,
    pub(crate) base_url: String,
    /// The longest wait for Gemini to start answering, or for more of the answer.
    wait: Duration,
}

impl GeminiClient {
    /// `base_url` is [`DEFAULT_BASE_URL`] in real use; tests point it at a local fake server.
    pub fn new(base_url: impl Into<String>) -> Result<Self, GeminiError> {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(15))
            .user_agent(concat!("aureola/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|e| GeminiError::Network(e.to_string()))?;
        Ok(Self { http, base_url: base_url.into().trim_end_matches('/').to_string(), wait: IDLE_TIMEOUT })
    }

    /// Starts a streamed answer. Errors before the first byte (bad key, rate limit…) come back here;
    /// later ones come out of [`ResponseStream::next`].
    pub async fn stream(
        &self,
        api_key: &str,
        model: &str,
        request: &GenerateContentRequest,
    ) -> Result<ResponseStream, GeminiError> {
        if model.is_empty() || !model.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_')) {
            return Err(GeminiError::BadModel(model.to_string()));
        }
        let url = format!("{}/v1beta/models/{model}:streamGenerateContent?alt=sse", self.base_url);
        // Parts another provider left in the conversation (Claude's thinking) mean nothing here.
        let clean = crate::providers::strip_foreign(request);
        let body =
            serde_json::to_vec(clean.as_ref().unwrap_or(request)).map_err(|e| GeminiError::Decode(e.to_string()))?;

        let send = self
            .http
            .post(url)
            .header("x-goog-api-key", api_key)
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .body(body)
            .send();
        // A busy Gemini sometimes takes the request and never answers: without this the run would
        // wait forever. Timing out is retried like a network error (or another model is tried).
        let response = tokio::time::timeout(self.wait, send)
            .await
            .map_err(|_| GeminiError::Idle(self.wait.as_secs()))?
            .map_err(|e| GeminiError::Network(e.without_url().to_string()))?;

        let status = response.status();
        if !status.is_success() {
            let retry_after = response
                .headers()
                .get(reqwest::header::RETRY_AFTER)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.trim().parse::<u64>().ok())
                .map(Duration::from_secs);
            let text = response.text().await.unwrap_or_default();
            return Err(api_error(status.as_u16(), &text, retry_after));
        }

        let bytes = response.bytes_stream().map(|chunk| chunk.map(|b| b.to_vec())).boxed();
        Ok(ResponseStream {
            bytes,
            decoder: SseDecoder::default(),
            ready: VecDeque::new(),
            done: false,
            wait: self.wait,
            whole: None,
        })
    }

    /// One answer from another provider (Claude, OpenAI, DeepSeek), read like a Gemini stream.
    /// `model_id` names the key (for the meter); `model` is the provider's model.
    pub async fn stream_other(
        &self,
        provider: aureola_core::keys::Provider,
        key: &str,
        model_id: &str,
        model: &str,
        request: &GenerateContentRequest,
    ) -> Result<ResponseStream, GeminiError> {
        let answer = crate::providers::generate(&self.http, provider, key, model_id, model, request).await?;
        Ok(ResponseStream {
            bytes: futures_util::stream::empty().boxed(),
            decoder: SseDecoder::default(),
            ready: VecDeque::new(),
            done: true,
            wait: self.wait,
            whole: Some(answer),
        })
    }

    /// The HTTP client, for the providers' other calls (telling a key's provider, balances).
    pub fn http(&self) -> &reqwest::Client {
        &self.http
    }
}

/// The chunks of one streamed answer, in order.
pub struct ResponseStream {
    bytes: BoxStream<'static, reqwest::Result<Vec<u8>>>,
    decoder: SseDecoder,
    ready: VecDeque<String>,
    done: bool,
    wait: Duration,
    /// A whole answer from another provider, given at once.
    whole: Option<GenerateContentResponse>,
}

impl ResponseStream {
    pub async fn next(&mut self) -> Option<Result<GenerateContentResponse, GeminiError>> {
        if let Some(answer) = self.whole.take() {
            return Some(Ok(answer));
        }
        loop {
            if let Some(data) = self.ready.pop_front() {
                return Some(parse_chunk(&data));
            }
            if self.done {
                return None;
            }
            match tokio::time::timeout(self.wait, self.bytes.next()).await {
                Err(_) => {
                    self.done = true;
                    return Some(Err(GeminiError::Idle(self.wait.as_secs())));
                }
                Ok(None) => {
                    self.done = true;
                    self.ready.extend(self.decoder.finish());
                }
                Ok(Some(Err(e))) => {
                    self.done = true;
                    return Some(Err(GeminiError::Network(e.without_url().to_string())));
                }
                Ok(Some(Ok(chunk))) => self.ready.extend(self.decoder.feed(&chunk)),
            }
        }
    }
}

fn parse_chunk(data: &str) -> Result<GenerateContentResponse, GeminiError> {
    let value: Value = serde_json::from_str(data).map_err(|e| GeminiError::Decode(e.to_string()))?;
    if let Some(error) = value.get("error") {
        return Err(error_from_value(error, 0, None));
    }
    serde_json::from_value(value).map_err(|e| GeminiError::Decode(e.to_string()))
}

/// Gemini errors look like `{"error": {"code": 429, "message": "…", "status": "RESOURCE_EXHAUSTED",
/// "details": [...]}}`.
pub(crate) fn api_error(status: u16, body: &str, retry_after: Option<Duration>) -> GeminiError {
    match serde_json::from_str::<Value>(body).ok().as_ref().and_then(|v| v.get("error")) {
        Some(error) => error_from_value(error, status, retry_after),
        None => {
            GeminiError::Api { status, code: String::new(), message: body.chars().take(300).collect(), retry_after }
        }
    }
}

fn error_from_value(error: &Value, status: u16, retry_after: Option<Duration>) -> GeminiError {
    let retry_delay = error["details"]
        .as_array()
        .and_then(|details| details.iter().find_map(|d| d["retryDelay"].as_str()))
        .and_then(parse_seconds);
    GeminiError::Api {
        status: error["code"].as_u64().map_or(status, |c| c as u16),
        code: error["status"].as_str().unwrap_or_default().to_string(),
        message: error["message"].as_str().unwrap_or("no message").to_string(),
        retry_after: retry_after.or(retry_delay),
    }
}

/// `"23s"` / `"1.5s"` → a duration (at most two days: a daily quota says when it resets).
fn parse_seconds(text: &str) -> Option<Duration> {
    let secs: f64 = text.trim().strip_suffix('s')?.parse().ok()?;
    (secs.is_finite() && secs >= 0.0).then(|| Duration::from_secs_f64(secs.min(172_800.0)))
}

#[cfg(test)]
mod tests {
    use axum::Router;
    use axum::body::Body;
    use axum::http::{HeaderMap, StatusCode};
    use axum::response::{IntoResponse, Response};
    use axum::routing::post;
    use futures_util::stream;

    use super::*;
    use crate::types::Content;

    async fn serve(app: Router) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        format!("http://{address}")
    }

    fn request() -> GenerateContentRequest {
        GenerateContentRequest { contents: vec![Content::user_text("hi")], ..Default::default() }
    }

    #[tokio::test]
    async fn streams_chunks_and_sends_the_key_in_a_header() {
        let app = Router::new().route(
            "/v1beta/models/{call}",
            post(|headers: HeaderMap, axum::extract::RawQuery(query): axum::extract::RawQuery| async move {
                assert_eq!(headers["x-goog-api-key"], "test-key");
                assert_eq!(query.as_deref(), Some("alt=sse"));
                let chunks = [
                    "data: {\"candidates\":[{\"content\":{\"role\":\"model\",\"parts\":[{\"text\":\"Ol\"}]}}]}\r\n\r\n",
                    "data: {\"candidates\":[{\"content\":{\"role\":\"model\",\"parts\":[{\"text\":\"á\"}]},",
                    "\"finishReason\":\"STOP\"}],\"usageMetadata\":{\"promptTokenCount\":5}}\r\n\r\n",
                ];
                let body =
                    Body::from_stream(stream::iter(chunks.map(|c| Ok::<_, std::io::Error>(c.as_bytes().to_vec()))));
                Response::builder().header("content-type", "text/event-stream").body(body).unwrap()
            }),
        );
        let base = serve(app).await;
        let client = GeminiClient::new(base).unwrap();
        let mut stream = client.stream("test-key", "gemini-3.8-flash", &request()).await.unwrap();

        let first = stream.next().await.unwrap().unwrap();
        assert_eq!(first.candidates[0].content.as_ref().unwrap().text(), "Ol");
        let second = stream.next().await.unwrap().unwrap();
        assert_eq!(second.candidates[0].finish_reason.as_deref(), Some("STOP"));
        assert_eq!(second.usage_metadata.unwrap().prompt_token_count, 5);
        assert!(stream.next().await.is_none());
    }

    #[tokio::test]
    async fn a_gemini_that_never_answers_is_given_up_on() {
        // Takes the request and says nothing.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((socket, _)) = listener.accept().await {
                held.push(socket);
            }
        });
        let mut client = GeminiClient::new(format!("http://{address}")).unwrap();
        client.wait = Duration::from_millis(300);
        let error = client.stream("k", "gemini-3.8-flash", &request()).await.err().unwrap();
        assert!(matches!(error, GeminiError::Idle(_)), "{error:?}");
        assert!(error.is_retryable());
    }

    #[tokio::test]
    async fn rate_limits_are_retryable_with_the_suggested_delay() {
        let app = Router::new().route(
            "/v1beta/models/{call}",
            post(|| async {
                let body = r#"{"error":{"code":429,"message":"Quota exceeded","status":"RESOURCE_EXHAUSTED",
                    "details":[{"@type":"type.googleapis.com/google.rpc.RetryInfo","retryDelay":"7s"}]}}"#;
                (StatusCode::TOO_MANY_REQUESTS, body).into_response()
            }),
        );
        let client = GeminiClient::new(serve(app).await).unwrap();
        let Err(error) = client.stream("k", "gemini-3.8-flash", &request()).await else { panic!("expected an error") };
        assert!(error.is_retryable());
        assert_eq!(error.retry_after(), Some(Duration::from_secs(7)));
        assert!(error.to_string().contains("RESOURCE_EXHAUSTED"));
    }

    #[tokio::test]
    async fn bad_keys_are_not_retried() {
        let app = Router::new().route(
            "/v1beta/models/{call}",
            post(|| async {
                let body = r#"{"error":{"code":400,"message":"API key not valid.","status":"INVALID_ARGUMENT"}}"#;
                (StatusCode::BAD_REQUEST, body).into_response()
            }),
        );
        let client = GeminiClient::new(serve(app).await).unwrap();
        let Err(error) = client.stream("k", "gemini-3.8-flash", &request()).await else { panic!("expected an error") };
        assert!(!error.is_retryable());
        assert!(error.to_string().contains("API key not valid"));
    }

    #[tokio::test]
    async fn model_ids_cannot_change_the_url() {
        let client = GeminiClient::new("http://127.0.0.1:9").unwrap();
        let result = client.stream("k", "../evil?x=", &request()).await;
        assert!(matches!(result, Err(GeminiError::BadModel(_))));
    }

    #[test]
    fn retry_delays_parse() {
        assert_eq!(parse_seconds("23s"), Some(Duration::from_secs(23)));
        assert_eq!(parse_seconds("1.5s"), Some(Duration::from_millis(1500)));
        assert_eq!(parse_seconds("soon"), None);
    }
}
