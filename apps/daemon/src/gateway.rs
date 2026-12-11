//! The gateway: JSON-RPC 2.0 over a WebSocket on 127.0.0.1, protected by a per-run token.
//!
//! Security model: only local processes can reach the port; they also need the token from
//! `run\gateway.json`, which lives in the user's profile. Browser pages could still try to reach
//! localhost, so any request carrying an `Origin` header that is not Aureola's own HUD is refused.

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use aureola_agent::{Agent, Settings};
use aureola_core::{ConfigStore, Paths};
use aureola_protocol::methods::{
    self, ApprovalParams, AuthParams, AuthResult, CancelParams, ConversationSearchHit, ConversationSearchParams,
    ConversationSearchResult, DaemonInfo, KeyStatus, OkResult, PingResult, QuestionParams, SendParams, SendResult,
    SessionList, SubscribeResult, ToolCallParams, ToolCallResult, ToolInfo, ToolList, TranscriptParams,
};
use aureola_protocol::rpc::codes;
use aureola_protocol::{Event, Notification, PROTOCOL_VERSION, Request, Response, RpcError, WS_PATH};
use axum::Router;
use axum::extract::State;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response as HttpResponse};
use axum::routing::get;
use futures_util::stream::SplitStream;
use futures_util::{SinkExt, StreamExt};
use serde::de::DeserializeOwned;
use serde_json::Value;
use tokio::net::TcpListener;
use tokio::sync::{broadcast, mpsc};
use tokio::task::JoinHandle;

use crate::events::{EventBus, now_ms};
use crate::shutdown::Shutdown;

/// Largest message a client may send.
const MAX_MESSAGE_BYTES: usize = 1 << 20;
/// Time sessions get to flush their last messages (e.g. `shutting_down`) before closing.
const CLOSE_GRACE: Duration = Duration::from_millis(150);

/// Origins allowed to open a WebSocket: the Tauri HUD (Phase 2). Clients without an `Origin`
/// header (CLI, voice, tests) are not browsers and are allowed.
const ALLOWED_ORIGINS: [&str; 3] = ["tauri://localhost", "http://tauri.localhost", "https://tauri.localhost"];

#[derive(Clone)]
pub struct GatewayState(Arc<Inner>);

struct Inner {
    token: String,
    paths: Paths,
    config: Mutex<ConfigStore>,
    events: EventBus,
    shutdown: Shutdown,
    started: Instant,
    next_client_id: AtomicU64,
    clients: AtomicUsize,
    agent: Arc<Agent>,
}

impl GatewayState {
    pub fn new(
        token: String,
        paths: Paths,
        config: ConfigStore,
        events: EventBus,
        shutdown: Shutdown,
        agent: Arc<Agent>,
    ) -> Self {
        Self(Arc::new(Inner {
            token,
            paths,
            config: Mutex::new(config),
            events,
            shutdown,
            started: Instant::now(),
            next_client_id: AtomicU64::new(1),
            clients: AtomicUsize::new(0),
            agent,
        }))
    }

    /// Run settings from the current config.
    pub(crate) fn settings(&self) -> Settings {
        Settings::from_config(self.0.config.lock().expect("config lock").get())
    }

    fn uptime_ms(&self) -> u64 {
        self.0.started.elapsed().as_millis() as u64
    }

    /// Waits until every authenticated session has closed, or `limit` passes. Returns how many are
    /// still open. Only used during shutdown.
    pub async fn wait_for_sessions(&self, limit: Duration) -> usize {
        let deadline = Instant::now() + limit;
        loop {
            let open = self.0.clients.load(Ordering::SeqCst);
            if open == 0 || Instant::now() >= deadline {
                return open;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
}

/// A fresh 256-bit token, hex encoded.
pub fn new_token() -> anyhow::Result<String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|e| anyhow::anyhow!("no secure random source: {e}"))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

pub async fn serve(listener: TcpListener, state: GatewayState) {
    let shutdown = state.0.shutdown.clone();
    let app = Router::new().route(WS_PATH, get(upgrade)).with_state(state);
    let result = axum::serve(listener, app).with_graceful_shutdown(async move { shutdown.wait().await }).await;
    if let Err(e) = result {
        tracing::error!("gateway stopped with an error: {e}");
    }
}

async fn upgrade(State(state): State<GatewayState>, headers: HeaderMap, ws: WebSocketUpgrade) -> HttpResponse {
    if let Some(origin) = headers.get(header::ORIGIN)
        && !origin_allowed(origin)
    {
        tracing::warn!(?origin, "refused a WebSocket from a foreign origin");
        return (StatusCode::FORBIDDEN, "origin not allowed").into_response();
    }
    ws.max_message_size(MAX_MESSAGE_BYTES).on_upgrade(move |socket| session(socket, state))
}

fn origin_allowed(origin: &HeaderValue) -> bool {
    origin.to_str().is_ok_and(|o| ALLOWED_ORIGINS.contains(&o))
}

async fn session(socket: WebSocket, state: GatewayState) {
    let (mut sink, mut stream) = socket.split();
    let (out, mut out_rx) = mpsc::unbounded_channel::<String>();
    let writer = tokio::spawn(async move {
        while let Some(text) = out_rx.recv().await {
            if sink.send(Message::Text(text.into())).await.is_err() {
                break;
            }
        }
        let _ = sink.send(Message::Close(None)).await;
    });

    let first = tokio::time::timeout(Duration::from_secs(methods::AUTH_TIMEOUT_SECS), next_text(&mut stream)).await;
    let client = match first {
        Ok(Some(text)) => match authenticate(&state, &text) {
            Ok((reply, client)) => {
                let _ = out.send(reply);
                client
            }
            Err(reply) => {
                let _ = out.send(reply);
                drop(out);
                let _ = writer.await;
                return;
            }
        },
        // Closed, or silent for too long.
        _ => {
            drop(out);
            let _ = writer.await;
            return;
        }
    };

    state.0.clients.fetch_add(1, Ordering::SeqCst);
    tracing::info!(client_id = client.id, client = %client.name, "client connected");
    state.0.events.emit(Event::ClientConnected { client_id: client.id, client: client.name.clone() });

    let mut forwarder: Option<JoinHandle<()>> = None;
    let shutdown = state.0.shutdown.clone();
    loop {
        tokio::select! {
            message = next_text(&mut stream) => match message {
                Some(text) => {
                    if let Some(reply) = handle(&state, &client, &text, &out, &mut forwarder) {
                        let _ = out.send(reply);
                    }
                }
                None => break,
            },
            () = shutdown.wait() => {
                tokio::time::sleep(CLOSE_GRACE).await;
                break;
            }
        }
    }

    if let Some(task) = forwarder {
        task.abort();
        let _ = task.await;
    }
    drop(out);
    let _ = writer.await;

    // Its tool calls (an MCP client's) end with it.
    state.0.agent.external_gone(client.id);
    state.0.clients.fetch_sub(1, Ordering::SeqCst);
    tracing::info!(client_id = client.id, client = %client.name, "client disconnected");
    state.0.events.emit(Event::ClientDisconnected { client_id: client.id, client: client.name });
}

struct ClientInfo {
    id: u64,
    name: String,
}

/// Next text frame; `None` when the client closed or the connection broke.
async fn next_text(stream: &mut SplitStream<WebSocket>) -> Option<String> {
    while let Some(message) = stream.next().await {
        match message {
            Ok(Message::Text(text)) => return Some(text.to_string()),
            Ok(Message::Close(_)) | Err(_) => return None,
            Ok(_) => continue,
        }
    }
    None
}

fn authenticate(state: &GatewayState, text: &str) -> Result<(String, ClientInfo), String> {
    let request: Request = serde_json::from_str(text)
        .map_err(|e| reply(Value::Null, Err(RpcError::new(codes::PARSE_ERROR, e.to_string()))))?;
    let id = request.id.clone();

    if request.method != methods::AUTH {
        return Err(reply(id, Err(RpcError::new(codes::UNAUTHORIZED, "authenticate first (method \"auth\")"))));
    }
    let params: AuthParams = serde_json::from_value(request.params)
        .map_err(|e| reply(id.clone(), Err(RpcError::new(codes::INVALID_PARAMS, e.to_string()))))?;
    if !constant_time_eq(params.token.as_bytes(), state.0.token.as_bytes()) {
        tracing::warn!(client = %params.client, "refused a client with a wrong token");
        return Err(reply(id, Err(RpcError::new(codes::UNAUTHORIZED, "wrong token"))));
    }

    let client = ClientInfo { id: state.0.next_client_id.fetch_add(1, Ordering::SeqCst), name: params.client };
    let result = AuthResult {
        client_id: client.id,
        daemon_version: aureola_core::VERSION.to_string(),
        protocol: PROTOCOL_VERSION,
    };
    Ok((reply(id, to_value(result)), client))
}

/// The reply to one request; `None` when it comes later, by itself (`tools.call`).
fn handle(
    state: &GatewayState,
    client: &ClientInfo,
    text: &str,
    out: &mpsc::UnboundedSender<String>,
    forwarder: &mut Option<JoinHandle<()>>,
) -> Option<String> {
    let request: Request = match serde_json::from_str(text) {
        Ok(request) => request,
        Err(e) => return Some(reply(Value::Null, Err(RpcError::new(codes::PARSE_ERROR, e.to_string())))),
    };
    if request.method == methods::TOOLS_CALL {
        let p = match params::<ToolCallParams>(request.params) {
            Ok(p) => p,
            Err(e) => return Some(reply(request.id, Err(e))),
        };
        // It may wait for the user's approval: answer when it is done, without holding up the rest.
        let (state, out, id, client_id) = (state.clone(), out.clone(), request.id, client.id);
        let label = client.name.strip_prefix("mcp:").unwrap_or(&client.name).to_string();
        tokio::spawn(async move {
            let settings = state.settings();
            let result = state.0.agent.call_external(client_id, &label, &p.name, p.args, &settings).await;
            let result = match result {
                Ok(output) => ToolCallResult { ok: true, output },
                Err(e) => ToolCallResult { ok: false, output: serde_json::json!({"error": e.0}) },
            };
            let _ = out.send(reply(id, to_value(result)));
        });
        return None;
    }

    let result = match request.method.as_str() {
        methods::PING => to_value(PingResult { server_time_ms: now_ms(), uptime_ms: state.uptime_ms() }),
        methods::DAEMON_INFO => to_value(DaemonInfo {
            version: aureola_core::VERSION.to_string(),
            protocol: PROTOCOL_VERSION,
            pid: std::process::id(),
            uptime_ms: state.uptime_ms(),
            clients: state.0.clients.load(Ordering::SeqCst),
            config_file: state.0.paths.config_file(),
            log_dir: state.0.paths.log_dir(),
            data_dir: state.0.paths.data_dir().to_path_buf(),
        }),
        methods::CONFIG_GET => {
            let config = state.0.config.lock().expect("config lock").get().clone();
            to_value(config)
        }
        methods::EVENTS_SUBSCRIBE => {
            let (last_seq, rx) = state.0.events.subscribe();
            if forwarder.is_none() {
                *forwarder = Some(tokio::spawn(forward_events(rx, out.clone())));
            }
            to_value(SubscribeResult { last_seq })
        }
        methods::DAEMON_SHUTDOWN => {
            tracing::info!("shutdown requested by a client");
            state.0.shutdown.trigger();
            to_value(OkResult { ok: true })
        }
        methods::SESSION_SEND => params::<SendParams>(request.params).and_then(|p| {
            let settings = aureola_agent::Settings { spoken: p.spoken, ..state.settings() };
            match state.0.agent.send_with(p.session_id, &p.text, p.attachments, settings) {
                Ok((session_id, run_id)) => to_value(SendResult { session_id, run_id }),
                Err(e) => Err(RpcError::new(codes::REFUSED, e.to_string())),
            }
        }),
        methods::APPROVAL_RESPOND => params::<ApprovalParams>(request.params).and_then(|p| {
            if state.0.agent.respond_approval(&p.approval_id, p.approve) {
                to_value(OkResult { ok: true })
            } else {
                Err(RpcError::new(codes::REFUSED, "that approval is not waiting (already answered or expired)"))
            }
        }),
        methods::QUESTION_ANSWER => params::<QuestionParams>(request.params).and_then(|p| {
            if state.0.agent.answer_question(&p.question_id, &p.answer) {
                to_value(OkResult { ok: true })
            } else {
                Err(RpcError::new(codes::REFUSED, "that question is not waiting (already answered or expired)"))
            }
        }),
        methods::RUN_CANCEL => params::<CancelParams>(request.params)
            .and_then(|p| to_value(OkResult { ok: state.0.agent.cancel(&p.run_id) })),
        methods::COST_SUMMARY => to_value(state.0.agent.cost_summary(&state.settings())),
        methods::KEY_STATUS => match aureola_core::secrets::gemini_key() {
            Ok(found) => to_value(KeyStatus {
                configured: found.is_some(),
                source: found.as_ref().and_then(|(_, source)| {
                    serde_json::to_value(source).ok().and_then(|v| v.as_str().map(String::from))
                }),
                masked: found.as_ref().map(|(key, _)| aureola_core::secrets::mask(key)),
            }),
            Err(e) => Err(RpcError::new(codes::INTERNAL_ERROR, format!("could not read the key: {e}"))),
        },
        methods::SESSION_LIST => to_value(SessionList { sessions: state.0.events.sessions() }),
        methods::SESSION_TRANSCRIPT => {
            params::<TranscriptParams>(request.params).and_then(|p| match state.0.events.transcript(&p.session_id) {
                Some(transcript) => to_value(transcript),
                None => Err(RpcError::new(
                    codes::REFUSED,
                    format!("unknown conversation {:?} (the daemon may have restarted)", p.session_id),
                )),
            })
        }
        methods::SESSION_DELETE => params::<TranscriptParams>(request.params).and_then(|p| {
            if state.0.events.delete_session(&p.session_id) {
                state.0.agent.forget(&p.session_id);
                to_value(OkResult { ok: true })
            } else {
                Err(RpcError::new(codes::REFUSED, "that conversation is unknown or still running"))
            }
        }),
        methods::SESSION_SEARCH => params::<ConversationSearchParams>(request.params).and_then(|p| {
            let titles: std::collections::HashMap<String, String> =
                state.0.events.sessions().into_iter().map(|s| (s.session_id, s.title)).collect();
            let limit = p.limit.unwrap_or(50).min(200);
            let hits = state
                .0
                .agent
                .search_sessions(&p.query)
                .into_iter()
                .take(limit)
                .map(|hit| ConversationSearchHit {
                    title: titles.get(&hit.session_id).cloned(),
                    session_id: hit.session_id,
                    role: hit.role,
                    snippet: hit.snippet,
                    at: hit.at,
                })
                .collect();
            to_value(ConversationSearchResult { hits })
        }),
        methods::TOOLS_LIST => to_value(ToolList {
            tools: state
                .0
                .agent
                .external_tools()
                .into_iter()
                .map(|spec| ToolInfo {
                    name: spec.name.into(),
                    description: spec.description.into(),
                    schema: spec.schema,
                })
                .collect(),
        }),
        methods::AUTH => Err(RpcError::new(codes::INVALID_REQUEST, "already authenticated")),
        other => Err(RpcError::new(codes::METHOD_NOT_FOUND, format!("unknown method {other:?}"))),
    };
    Some(reply(request.id, result))
}

async fn forward_events(
    mut rx: broadcast::Receiver<aureola_protocol::EventEnvelope>,
    out: mpsc::UnboundedSender<String>,
) {
    loop {
        match rx.recv().await {
            Ok(envelope) => {
                let Ok(params) = serde_json::to_value(envelope) else { continue };
                let notification = Notification::new(methods::EVENT_NOTIFICATION, params);
                let Ok(text) = serde_json::to_string(&notification) else { continue };
                if out.send(text).is_err() {
                    break;
                }
            }
            Err(broadcast::error::RecvError::Lagged(missed)) => {
                tracing::warn!(missed, "a slow client missed events");
            }
            Err(broadcast::error::RecvError::Closed) => break,
        }
    }
}

fn params<T: DeserializeOwned>(value: Value) -> Result<T, RpcError> {
    serde_json::from_value(value).map_err(|e| RpcError::new(codes::INVALID_PARAMS, e.to_string()))
}

fn to_value(value: impl serde::Serialize) -> Result<Value, RpcError> {
    serde_json::to_value(value).map_err(|e| RpcError::new(codes::INTERNAL_ERROR, e.to_string()))
}

fn reply(id: Value, result: Result<Value, RpcError>) -> String {
    let response = match result {
        Ok(value) => Response::ok(id, value),
        Err(error) => Response::err(id, error),
    };
    serde_json::to_string(&response).expect("a response always serializes")
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_are_long_and_unique() {
        let a = new_token().unwrap();
        let b = new_token().unwrap();
        assert_eq!(a.len(), 64);
        assert_ne!(a, b);
    }

    #[test]
    fn only_aureola_origins_are_allowed() {
        assert!(origin_allowed(&HeaderValue::from_static("http://tauri.localhost")));
        assert!(!origin_allowed(&HeaderValue::from_static("https://evil.example")));
        assert!(!origin_allowed(&HeaderValue::from_static("http://localhost:3000")));
    }

    #[test]
    fn constant_time_eq_works() {
        assert!(constant_time_eq(b"abc", b"abc"));
        assert!(!constant_time_eq(b"abc", b"abd"));
        assert!(!constant_time_eq(b"abc", b"ab"));
    }
}
