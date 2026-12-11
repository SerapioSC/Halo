//! The phone app's server: its page, and a small API that passes what the phone does to the
//! brain (the same calls the window makes) and the brain's events back, live.
//!
//! Every call but the page and the request to be let in needs the phone's secret
//! (`Authorization: Bearer …`, or `?token=` for the live events, which browsers can't give
//! headers).

use std::time::Duration;

use aureola_client::Client;
use aureola_core::Paths;
use axum::Router;
use axum::body::Body;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use super::{PORT, Phone};

const CLIENT_NAME: &str = "Celular";
/// The longest message or body taken from the phone.
const MAX_BODY: usize = 64 * 1024;

pub async fn serve(phone: Phone) -> Result<(), String> {
    let app = Router::new()
        .route("/", get(|| async { page("text/html; charset=utf-8", include_str!("web/index.html")) }))
        .route("/app.js", get(|| async { page("text/javascript; charset=utf-8", include_str!("web/app.js")) }))
        .route("/sw.js", get(|| async { page("text/javascript; charset=utf-8", include_str!("web/sw.js")) }))
        .route(
            "/manifest.webmanifest",
            get(|| async { page("application/manifest+json", include_str!("web/manifest.webmanifest")) }),
        )
        .route("/icon.png", get(icon))
        .route(
            "/icon-maskable.png",
            get(|| async {
                ([(header::CONTENT_TYPE, "image/png")], include_bytes!("../../icons/icon-maskable.png").as_slice())
                    .into_response()
            }),
        )
        // Tells Chrome the Android app (apps/android) is Aureola's own, so it opens full screen.
        .route(
            "/.well-known/assetlinks.json",
            get(|| async { page("application/json", include_str!("../../../android/assetlinks.json")) }),
        )
        .route("/api/pair", post(pair))
        .route("/api/pair/{id}", get(paired))
        .route("/api/me", get(me))
        .route("/api/sessions", get(sessions))
        .route("/api/transcript/{id}", get(transcript))
        .route("/api/send", post(send))
        .route("/api/approve", post(approve))
        .route("/api/answer", post(answer))
        .route("/api/cancel", post(cancel))
        .route("/api/events", get(events))
        .route("/api/push/key", get(push_key))
        .route("/api/link", get(link))
        .route("/api/speech", post(speech))
        .route("/api/ask", post(ask))
        .route("/api/app", get(app_version))
        .route("/api/app/apk", get(app_apk))
        .route("/api/link/blob/{id}", get(blob_out).post(blob_in))
        .route("/api/push", post(set_push))
        .with_state(phone);
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", PORT))
        .await
        .map_err(|e| format!("o servidor do celular não abriu (porta {PORT}): {e}"))?;
    tracing::info!(port = PORT, "phone: serving the app");
    axum::serve(listener, app).await.map_err(|e| e.to_string())
}

fn page(kind: &'static str, body: &'static str) -> Response {
    ([(header::CONTENT_TYPE, kind), (header::CACHE_CONTROL, "no-cache")], body).into_response()
}

async fn icon() -> Response {
    ([(header::CONTENT_TYPE, "image/png")], include_bytes!("../../icons/icon.png").as_slice()).into_response()
}

fn reply(status: StatusCode, body: Value) -> Response {
    let mut response = (status, body.to_string()).into_response();
    response.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
    response
}

fn fail(status: StatusCode, message: impl std::fmt::Display) -> Response {
    reply(status, json!({ "error": message.to_string() }))
}

fn ok(value: impl serde::Serialize) -> Response {
    reply(StatusCode::OK, serde_json::to_value(value).unwrap_or(Value::Null))
}

/// The phone's secret from its request.
fn token(headers: &HeaderMap, query: Option<&str>) -> Option<String> {
    if let Some(value) = headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok())
        && let Some(token) = value.strip_prefix("Bearer ")
    {
        return Some(token.trim().to_string());
    }
    query?.split('&').find_map(|pair| pair.strip_prefix("token=")).map(str::to_string)
}

/// Lets the request through only from a phone that was let in.
fn allowed(phone: &Phone, headers: &HeaderMap, query: Option<&str>) -> Result<(), Response> {
    match token(headers, query).and_then(|t| phone.device(&t)) {
        Some(_) => Ok(()),
        None => Err(fail(StatusCode::UNAUTHORIZED, "este celular não foi liberado no PC")),
    }
}

async fn body<T: DeserializeOwned>(request: Request) -> Result<T, Response> {
    let bytes = axum::body::to_bytes(request.into_body(), MAX_BODY)
        .await
        .map_err(|_| fail(StatusCode::PAYLOAD_TOO_LARGE, "grande demais"))?;
    serde_json::from_slice(&bytes).map_err(|e| fail(StatusCode::BAD_REQUEST, e))
}

/// The brain, reached like the window reaches it.
async fn brain() -> Result<Client, Response> {
    let paths = Paths::resolve().map_err(|e| fail(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Client::connect_discovered(&paths, CLIENT_NAME)
        .await
        .map_err(|e| fail(StatusCode::SERVICE_UNAVAILABLE, format!("a Auréola do PC não respondeu: {e}")))
}

fn done<T: serde::Serialize, E: std::fmt::Display>(result: Result<T, E>) -> Response {
    match result {
        Ok(value) => ok(value),
        Err(e) => fail(StatusCode::BAD_GATEWAY, e),
    }
}

// ---- being let in ----

#[derive(Deserialize)]
struct PairBody {
    #[serde(default)]
    name: String,
}

async fn pair(State(phone): State<Phone>, request: Request) -> Response {
    let PairBody { name } = match body(request).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    match phone.ask(&name) {
        Some(id) => ok(json!({ "id": id })),
        None => fail(StatusCode::TOO_MANY_REQUESTS, "já tem pedidos esperando no PC"),
    }
}

async fn paired(State(phone): State<Phone>, Path(id): Path<String>) -> Response {
    match phone.answer(&id) {
        None => ok(json!({ "status": "waiting" })),
        Some(Some(token)) => ok(json!({ "status": "allowed", "token": token })),
        Some(None) => ok(json!({ "status": "refused" })),
    }
}

async fn me(State(phone): State<Phone>, headers: HeaderMap) -> Response {
    match token(&headers, None).and_then(|t| phone.device(&t)) {
        Some(device) => ok(json!({ "name": device.name })),
        None => fail(StatusCode::UNAUTHORIZED, "este celular não foi liberado no PC"),
    }
}

// ---- conversations ----

async fn sessions(State(phone): State<Phone>, headers: HeaderMap) -> Response {
    if let Err(response) = allowed(&phone, &headers, None) {
        return response;
    }
    match brain().await {
        Ok(client) => done(client.sessions().await),
        Err(response) => response,
    }
}

async fn transcript(State(phone): State<Phone>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    if let Err(response) = allowed(&phone, &headers, None) {
        return response;
    }
    match brain().await {
        Ok(client) => done(client.transcript(&id).await),
        Err(response) => response,
    }
}

#[derive(Deserialize)]
struct SendBody {
    session_id: Option<String>,
    text: String,
    #[serde(default)]
    spoken: bool,
}

#[derive(Deserialize)]
struct ApproveBody {
    approval_id: String,
    approve: bool,
}

#[derive(Deserialize)]
struct AnswerBody {
    question_id: String,
    answer: String,
}

#[derive(Deserialize)]
struct CancelBody {
    run_id: String,
}

/// Checks the phone, reads its body, and does `then` with the brain.
async fn with_brain<T, F, Fut>(phone: &Phone, request: Request, then: F) -> Response
where
    T: DeserializeOwned,
    F: FnOnce(Client, T) -> Fut,
    Fut: std::future::Future<Output = Response>,
{
    if let Err(response) = allowed(phone, request.headers(), None) {
        return response;
    }
    let value: T = match body(request).await {
        Ok(value) => value,
        Err(response) => return response,
    };
    match brain().await {
        Ok(client) => then(client, value).await,
        Err(response) => response,
    }
}

async fn send(State(phone): State<Phone>, request: Request) -> Response {
    let marks = phone.clone();
    with_brain(&phone, request, |client, b: SendBody| async move {
        let phone = marks;
        if b.text.trim().is_empty() {
            return fail(StatusCode::BAD_REQUEST, "mensagem vazia");
        }
        let sent = client.send_as(b.session_id, &b.text, b.spoken).await;
        if let Ok(sent) = &sent {
            phone.sent_from_phone(&sent.run_id);
        }
        done(sent)
    })
    .await
}

async fn approve(State(phone): State<Phone>, request: Request) -> Response {
    with_brain(&phone, request, |client, b: ApproveBody| async move {
        done(client.respond_approval(&b.approval_id, b.approve).await)
    })
    .await
}

async fn answer(State(phone): State<Phone>, request: Request) -> Response {
    with_brain(&phone, request, |client, b: AnswerBody| async move {
        done(client.answer_question(&b.question_id, &b.answer).await)
    })
    .await
}

async fn cancel(State(phone): State<Phone>, request: Request) -> Response {
    with_brain(&phone, request, |client, b: CancelBody| async move { done(client.cancel(&b.run_id).await) }).await
}

// ---- notices ----

async fn push_key(State(phone): State<Phone>, headers: HeaderMap) -> Response {
    if let Err(response) = allowed(&phone, &headers, None) {
        return response;
    }
    match phone.vapid() {
        Some(vapid) => ok(json!({ "key": vapid.public() })),
        None => fail(StatusCode::SERVICE_UNAVAILABLE, "o PC não conseguiu preparar os avisos"),
    }
}

#[derive(Deserialize)]
struct PushBody {
    subscription: Option<super::push::Subscription>,
}

async fn set_push(State(phone): State<Phone>, request: Request) -> Response {
    let Some(token) = token(request.headers(), None).filter(|t| phone.device(t).is_some()) else {
        return fail(StatusCode::UNAUTHORIZED, "este celular não foi liberado no PC");
    };
    let PushBody { subscription } = match body(request).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    if subscription.as_ref().is_some_and(|s| !s.valid()) {
        return fail(StatusCode::BAD_REQUEST, "endereço de avisos inválido");
    }
    tracing::info!(on = subscription.is_some(), "phone: notices");
    phone.set_push(&token, subscription);
    ok(json!({ "ok": true }))
}

// ---- voice ----

#[derive(Deserialize)]
struct SpeechBody {
    text: String,
}

/// An answer in Gemini's voice (the same as the PC's), as a WAV file; 204 when nothing is said.
async fn speech(State(phone): State<Phone>, request: Request) -> Response {
    if let Err(response) = allowed(&phone, request.headers(), None) {
        return response;
    }
    let SpeechBody { text } = match body(request).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    let voice = phone.speech.clone();
    let (tx, rx) = tokio::sync::oneshot::channel();
    // Gemini's voice runs on a thread of its own (it blocks).
    std::thread::spawn(move || {
        let _ = tx.send(crate::voice::phone_voice(&text, &voice));
    });
    match rx.await {
        Ok(Ok(Some(wav))) => ([(header::CONTENT_TYPE, "audio/wav")], wav).into_response(),
        Ok(Ok(None)) => StatusCode::NO_CONTENT.into_response(),
        Ok(Err(e)) => {
            tracing::warn!("phone: no Gemini voice: {e}");
            fail(StatusCode::BAD_GATEWAY, e)
        }
        Err(_) => fail(StatusCode::INTERNAL_SERVER_ERROR, "a voz falhou"),
    }
}

#[derive(Deserialize)]
struct AskBody {
    text: String,
    session_id: Option<String>,
}

/// A spoken request from the phone (its microphone button or "Aureola…"): sends it and waits for the
/// answer, to be said there. When Aureola stops to ask something, says so (the phone gets a notice).
async fn ask(State(phone): State<Phone>, request: Request) -> Response {
    let marks = phone.clone();
    with_brain(&phone, request, |client, b: AskBody| async move {
        let phone = marks;
        if b.text.trim().is_empty() {
            return fail(StatusCode::BAD_REQUEST, "mensagem vazia");
        }
        let mut events = match client.subscribe().await {
            Ok((_, events)) => events,
            Err(e) => return fail(StatusCode::BAD_GATEWAY, e),
        };
        let sent = match client.send_as(b.session_id, &b.text, true).await {
            Ok(sent) => sent,
            Err(e) => return fail(StatusCode::BAD_GATEWAY, e),
        };
        phone.sent_from_phone(&sent.run_id);
        let mut answer = String::new();
        let until = tokio::time::Instant::now() + Duration::from_secs(5 * 60);
        loop {
            let Ok(Some(envelope)) = tokio::time::timeout_at(until, events.recv()).await else {
                return ok(json!({ "session_id": sent.session_id, "answer": "Ainda estou trabalhando nisso. Te aviso quando terminar.", "done": false }));
            };
            use aureola_protocol::events::Event;
            match envelope.event {
                Event::TextDelta { run_id, text } if run_id == sent.run_id => answer.push_str(&text),
                Event::ApprovalRequested { run_id, summary, .. } if run_id == sent.run_id => {
                    return ok(json!({ "session_id": sent.session_id, "done": false,
                        "answer": format!("Preciso da sua permissão para {summary}. Abra a Auréola para responder.") }));
                }
                Event::QuestionAsked { run_id, question, .. } if run_id == sent.run_id => {
                    return ok(json!({ "session_id": sent.session_id, "done": false,
                        "answer": format!("{question} Responda no app da Auréola.") }));
                }
                Event::RunFinished { run_id, outcome, message, .. } if run_id == sent.run_id => {
                    use aureola_protocol::events::RunOutcome;
                    let answer = match outcome {
                        RunOutcome::Done if !answer.trim().is_empty() => answer,
                        RunOutcome::Done => "Pronto.".to_string(),
                        RunOutcome::Cancelled => "Parei.".to_string(),
                        _ => format!("Não consegui: {}", message.unwrap_or_default()),
                    };
                    return ok(json!({ "session_id": sent.session_id, "answer": answer, "done": true }));
                }
                _ => {}
            }
        }
    })
    .await
}

// ---- updating the Android app ----

/// The newest Android app, kept next to Aureola.exe (`Aureola.apk` and `Aureola-android.json`).
fn app_files() -> Option<(std::path::PathBuf, Value)> {
    let folder = std::env::current_exe().ok()?.parent()?.to_path_buf();
    let about: Value = serde_json::from_slice(&std::fs::read(folder.join("Aureola-android.json")).ok()?).ok()?;
    let apk = folder.join("Aureola.apk");
    apk.is_file().then_some((apk, about))
}

async fn app_version(State(phone): State<Phone>, headers: HeaderMap) -> Response {
    if let Err(response) = allowed(&phone, &headers, None) {
        return response;
    }
    match app_files() {
        Some((_, about)) => ok(about),
        None => fail(StatusCode::NOT_FOUND, "nenhuma versão do app guardada no PC"),
    }
}

async fn app_apk(State(phone): State<Phone>, headers: HeaderMap) -> Response {
    if let Err(response) = allowed(&phone, &headers, None) {
        return response;
    }
    let Some((apk, _)) = app_files() else {
        return fail(StatusCode::NOT_FOUND, "nenhuma versão do app guardada no PC");
    };
    match tokio::fs::read(&apk).await {
        Ok(bytes) => ([(header::CONTENT_TYPE, "application/vnd.android.package-archive")], bytes).into_response(),
        Err(e) => fail(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

// ---- the Android app's link (Aureola's hands on the phone) ----

async fn link(State(phone): State<Phone>, upgrade: WebSocketUpgrade, request: Request<Body>) -> Response {
    if let Err(response) = allowed(&phone, request.headers(), request.uri().query()) {
        return response;
    }
    let link = phone.link.clone();
    upgrade.max_message_size(4 * 1024 * 1024).on_upgrade(move |socket| link.attach(socket))
}

/// A file going to the phone.
async fn blob_out(State(phone): State<Phone>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    if let Err(response) = allowed(&phone, &headers, None) {
        return response;
    }
    let Some(path) = phone.link.take_outgoing(&id) else {
        return fail(StatusCode::NOT_FOUND, "nenhum arquivo com esse número");
    };
    match tokio::fs::read(&path).await {
        Ok(bytes) => ([(header::CONTENT_TYPE, "application/octet-stream")], bytes).into_response(),
        Err(e) => fail(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

/// A file coming from the phone.
async fn blob_in(State(phone): State<Phone>, request: Request) -> Response {
    if let Err(response) = allowed(&phone, request.headers(), None) {
        return response;
    }
    let id = request.uri().path().rsplit('/').next().unwrap_or_default().to_string();
    let Some(path) = phone.link.take_incoming(&id) else {
        return fail(StatusCode::NOT_FOUND, "nenhum arquivo com esse número");
    };
    let bytes = match axum::body::to_bytes(request.into_body(), super::link::MAX_FILE).await {
        Ok(bytes) => bytes,
        Err(_) => return fail(StatusCode::PAYLOAD_TOO_LARGE, "grande demais"),
    };
    match tokio::fs::write(&path, &bytes).await {
        Ok(()) => {
            tracing::info!(bytes = bytes.len(), "phone: a file came from the phone");
            ok(json!({ "ok": true }))
        }
        Err(e) => fail(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

// ---- live events ----

async fn events(State(phone): State<Phone>, upgrade: WebSocketUpgrade, request: Request<Body>) -> Response {
    if let Err(response) = allowed(&phone, request.headers(), request.uri().query()) {
        return response;
    }
    upgrade.on_upgrade(move |socket| stream_events(socket, phone))
}

/// Counts an app on screen while it says so, until its connection ends.
struct Shown {
    phone: Phone,
    shown: bool,
}

impl Shown {
    fn set(&mut self, shown: bool) {
        if shown != self.shown {
            self.shown = shown;
            self.phone.app_shown(shown);
        }
    }
}

impl Drop for Shown {
    fn drop(&mut self) {
        self.set(false);
    }
}

/// The brain's events, as they happen, until the phone goes away. The app says when it is on
/// screen (`{"visible": true}`), so no notice comes while you are looking at it.
async fn stream_events(mut socket: WebSocket, phone: Phone) {
    let mut shown = Shown { phone, shown: false };
    let client = match brain().await {
        Ok(client) => client,
        Err(_) => {
            let _ = socket.send(Message::Text(json!({"type": "offline"}).to_string().into())).await;
            return;
        }
    };
    let mut events = match client.subscribe().await {
        Ok((_, events)) => events,
        Err(e) => {
            tracing::warn!("phone: no events: {e}");
            return;
        }
    };
    let mut ping = tokio::time::interval(Duration::from_secs(25));
    loop {
        tokio::select! {
            event = events.recv() => match event {
                Some(envelope) => {
                    let Ok(text) = serde_json::to_string(&envelope) else { continue };
                    if socket.send(Message::Text(text.into())).await.is_err() {
                        return;
                    }
                }
                None => {
                    let _ = socket.send(Message::Text(json!({"type": "offline"}).to_string().into())).await;
                    return;
                }
            },
            _ = ping.tick() => {
                if socket.send(Message::Ping(Vec::new().into())).await.is_err() {
                    return;
                }
            }
            incoming = socket.recv() => match incoming {
                Some(Ok(Message::Close(_))) | None | Some(Err(_)) => return,
                Some(Ok(Message::Text(text))) => {
                    if let Ok(said) = serde_json::from_str::<Value>(&text)
                        && let Some(visible) = said["visible"].as_bool()
                    {
                        shown.set(visible);
                    }
                }
                Some(Ok(_)) => {}
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_secret_comes_from_the_header_or_the_address() {
        let mut headers = HeaderMap::new();
        assert_eq!(token(&headers, Some("a=1&token=abc")), Some("abc".into()));
        assert_eq!(token(&headers, None), None);
        headers.insert(header::AUTHORIZATION, HeaderValue::from_static("Bearer xyz"));
        assert_eq!(token(&headers, Some("token=abc")), Some("xyz".into()));
    }
}
