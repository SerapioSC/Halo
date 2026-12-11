//! Async client for the Aureola daemon.
//!
//! ```no_run
//! # async fn demo() -> Result<(), aureola_client::ClientError> {
//! let paths = aureola_core::Paths::resolve().unwrap();
//! let client = aureola_client::Client::connect_discovered(&paths, "my-tool").await?;
//! let pong = client.ping().await?;
//! println!("daemon up for {} ms", pong.uptime_ms);
//! # Ok(()) }
//! ```

pub mod launch;

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aureola_core::Paths;
use aureola_protocol::methods::{
    self, ApprovalParams, AuthParams, AuthResult, CancelParams, ConversationSearchParams, ConversationSearchResult,
    CostSummary, DaemonInfo, KeyStatus, OkResult, PingResult, QuestionParams, SendParams, SendResult, SessionList,
    SubscribeResult, ToolCallParams, ToolCallResult, ToolList, Transcript, TranscriptParams,
};
use futures_util::{SinkExt, StreamExt};

use aureola_protocol::{EventEnvelope, GatewayInfo, Request, RpcError, ServerMessage};
pub use launch::connect_or_start;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use tokio::sync::{mpsc, oneshot};
use tokio_tungstenite::tungstenite::{self, Message};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const CALL_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    #[error("Aureola is not running (open it, or start it without a window with `aureola-cli start`)")]
    NotRunning,
    #[error("could not read {path}: {source}")]
    ReadGatewayFile { path: String, source: std::io::Error },
    #[error("{path} is not a valid gateway file: {source}")]
    BadGatewayFile { path: String, source: serde_json::Error },
    #[error("could not connect to the daemon: {0}")]
    Connect(Box<tungstenite::Error>),
    #[error("the daemon refused the call: {0}")]
    Rpc(#[from] RpcError),
    #[error("unexpected reply from the daemon: {0}")]
    Protocol(String),
    #[error("the connection to the daemon was closed")]
    Closed,
    #[error("the daemon did not answer in time")]
    Timeout,
    #[error("{0} not found; build it with `cargo build -p aureola-app`")]
    DaemonMissing(String),
    #[error("could not start {path}: {source}")]
    Spawn { path: String, source: std::io::Error },
    #[error("Aureola did not come up within 10 s; see `aureola-cli logs`")]
    StartTimeout,
}

pub type Result<T, E = ClientError> = std::result::Result<T, E>;

type Pending = Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value, RpcError>>>>>;

/// An authenticated connection to the daemon. Cheap to share behind an `Arc`.
pub struct Client {
    out: mpsc::UnboundedSender<String>,
    pending: Pending,
    next_id: AtomicU64,
    events: Mutex<Option<mpsc::UnboundedReceiver<EventEnvelope>>>,
    auth: AuthResult,
}

/// Reads `run\gateway.json`; [`ClientError::NotRunning`] when the daemon has not written it.
pub fn read_gateway_info(paths: &Paths) -> Result<GatewayInfo> {
    let path = paths.gateway_file();
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(ClientError::NotRunning),
        Err(source) => return Err(ClientError::ReadGatewayFile { path: path.display().to_string(), source }),
    };
    serde_json::from_str(&text)
        .map_err(|source| ClientError::BadGatewayFile { path: path.display().to_string(), source })
}

impl Client {
    /// Finds the running daemon through its gateway file and connects to it.
    pub async fn connect_discovered(paths: &Paths, client_name: &str) -> Result<Self> {
        let info = read_gateway_info(paths)?;
        Self::connect(&info, client_name).await
    }

    /// Connects and authenticates.
    pub async fn connect(info: &GatewayInfo, client_name: &str) -> Result<Self> {
        let (ws, _response) =
            match tokio::time::timeout(CONNECT_TIMEOUT, tokio_tungstenite::connect_async(info.ws_url())).await {
                Err(_) => return Err(ClientError::Timeout),
                Ok(Err(tungstenite::Error::Io(e))) if e.kind() == std::io::ErrorKind::ConnectionRefused => {
                    // A gateway file left behind by a daemon that was killed.
                    return Err(ClientError::NotRunning);
                }
                Ok(Err(e)) => return Err(ClientError::Connect(Box::new(e))),
                Ok(Ok(pair)) => pair,
            };

        let (mut sink, mut stream) = ws.split();
        let (out_tx, mut out_rx) = mpsc::unbounded_channel::<String>();
        let (event_tx, event_rx) = mpsc::unbounded_channel::<EventEnvelope>();
        let pending: Pending = Arc::default();

        tokio::spawn(async move {
            while let Some(text) = out_rx.recv().await {
                if sink.send(Message::text(text)).await.is_err() {
                    break;
                }
            }
            let _ = sink.close().await;
        });

        let reader_pending = pending.clone();
        tokio::spawn(async move {
            while let Some(message) = stream.next().await {
                match message {
                    Ok(Message::Text(text)) => dispatch(text.as_str(), &reader_pending, &event_tx),
                    Ok(Message::Close(_)) | Err(_) => break,
                    Ok(_) => {}
                }
            }
            // Dropping the waiting senders turns every pending call into `Closed`.
            reader_pending.lock().expect("pending lock").clear();
        });

        let mut client = Self {
            out: out_tx,
            pending,
            next_id: AtomicU64::new(1),
            events: Mutex::new(Some(event_rx)),
            auth: AuthResult { client_id: 0, daemon_version: String::new(), protocol: 0 },
        };
        let params = AuthParams { token: info.token.clone(), client: client_name.to_string() };
        client.auth = client.call(methods::AUTH, params).await?;
        Ok(client)
    }

    /// What the daemon answered to `auth`.
    pub fn auth(&self) -> &AuthResult {
        &self.auth
    }

    /// Calls `method` and decodes its result.
    pub async fn call<P: Serialize, R: DeserializeOwned>(&self, method: &str, params: P) -> Result<R> {
        self.call_within(method, params, CALL_TIMEOUT).await
    }

    /// [`Client::call`], waiting up to `timeout` for the answer.
    pub async fn call_within<P: Serialize, R: DeserializeOwned>(
        &self,
        method: &str,
        params: P,
        timeout: Duration,
    ) -> Result<R> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let params = serde_json::to_value(params).map_err(|e| ClientError::Protocol(e.to_string()))?;
        let text = serde_json::to_string(&Request::new(id, method, params))
            .map_err(|e| ClientError::Protocol(e.to_string()))?;

        let (tx, rx) = oneshot::channel();
        self.pending.lock().expect("pending lock").insert(id, tx);
        if self.out.send(text).is_err() {
            self.pending.lock().expect("pending lock").remove(&id);
            return Err(ClientError::Closed);
        }

        let outcome = tokio::time::timeout(timeout, rx).await;
        let value = match outcome {
            Err(_) => {
                self.pending.lock().expect("pending lock").remove(&id);
                return Err(ClientError::Timeout);
            }
            Ok(Err(_)) => return Err(ClientError::Closed),
            Ok(Ok(result)) => result?,
        };
        serde_json::from_value(value).map_err(|e| ClientError::Protocol(e.to_string()))
    }

    pub async fn ping(&self) -> Result<PingResult> {
        self.call(methods::PING, ()).await
    }

    pub async fn info(&self) -> Result<DaemonInfo> {
        self.call(methods::DAEMON_INFO, ()).await
    }

    /// The daemon's config as JSON.
    pub async fn config(&self) -> Result<Value> {
        self.call(methods::CONFIG_GET, ()).await
    }

    /// Asks the daemon to exit cleanly.
    pub async fn shutdown(&self) -> Result<OkResult> {
        self.call(methods::DAEMON_SHUTDOWN, ()).await
    }

    /// Sends a message to the agent. Subscribe first to see the run's events.
    pub async fn send(&self, session_id: Option<String>, text: &str) -> Result<SendResult> {
        self.send_as(session_id, text, false).await
    }

    /// Sends a message; `spoken` when the user said it out loud (the microphone).
    pub async fn send_as(&self, session_id: Option<String>, text: &str, spoken: bool) -> Result<SendResult> {
        self.send_with(session_id, text, spoken, Vec::new()).await
    }

    /// A message with files on this PC attached (full paths).
    pub async fn send_with(
        &self,
        session_id: Option<String>,
        text: &str,
        spoken: bool,
        attachments: Vec<String>,
    ) -> Result<SendResult> {
        self.call(methods::SESSION_SEND, SendParams { session_id, text: text.to_string(), spoken, attachments }).await
    }

    /// Answers an approval request.
    pub async fn respond_approval(&self, approval_id: &str, approve: bool) -> Result<OkResult> {
        self.call(methods::APPROVAL_RESPOND, ApprovalParams { approval_id: approval_id.to_string(), approve }).await
    }

    /// Answers one of Aureola's questions (`ask_user`): one of the options, or the user's own words.
    pub async fn answer_question(&self, question_id: &str, answer: &str) -> Result<OkResult> {
        self.call(
            methods::QUESTION_ANSWER,
            QuestionParams { question_id: question_id.to_string(), answer: answer.to_string() },
        )
        .await
    }

    /// Stops a run.
    pub async fn cancel(&self, run_id: &str) -> Result<OkResult> {
        self.call(methods::RUN_CANCEL, CancelParams { run_id: run_id.to_string() }).await
    }

    pub async fn cost_summary(&self) -> Result<CostSummary> {
        self.call(methods::COST_SUMMARY, ()).await
    }

    pub async fn key_status(&self) -> Result<KeyStatus> {
        self.call(methods::KEY_STATUS, ()).await
    }

    /// Recent conversations, newest first.
    pub async fn sessions(&self) -> Result<SessionList> {
        self.call(methods::SESSION_LIST, ()).await
    }

    /// A conversation's events, to redraw it.
    pub async fn transcript(&self, session_id: &str) -> Result<Transcript> {
        self.call(methods::SESSION_TRANSCRIPT, TranscriptParams { session_id: session_id.to_string() }).await
    }

    /// Removes a conversation from the list.
    pub async fn delete_session(&self, session_id: &str) -> Result<OkResult> {
        self.call(methods::SESSION_DELETE, TranscriptParams { session_id: session_id.to_string() }).await
    }

    /// Old conversations whose messages contain `query`, newest first. No model involved.
    pub async fn search_conversations(&self, query: &str, limit: Option<usize>) -> Result<ConversationSearchResult> {
        self.call(methods::SESSION_SEARCH, ConversationSearchParams { query: query.to_string(), limit }).await
    }

    /// The tools other programs may use through Aureola (its MCP server).
    pub async fn tools(&self) -> Result<ToolList> {
        self.call(methods::TOOLS_LIST, ()).await
    }

    /// Runs one of those tools, shown in Aureola's window; it may wait for the user's approval, so it
    /// waits up to `timeout`.
    pub async fn call_tool(&self, name: &str, args: Value, timeout: Duration) -> Result<ToolCallResult> {
        self.call_within(methods::TOOLS_CALL, ToolCallParams { name: name.to_string(), args }, timeout).await
    }

    /// Subscribes to daemon events. Can be called once per connection.
    pub async fn subscribe(&self) -> Result<(SubscribeResult, mpsc::UnboundedReceiver<EventEnvelope>)> {
        let receiver = self
            .events
            .lock()
            .expect("events lock")
            .take()
            .ok_or_else(|| ClientError::Protocol("already subscribed on this connection".into()))?;
        let result = self.call(methods::EVENTS_SUBSCRIBE, ()).await?;
        Ok((result, receiver))
    }
}

fn dispatch(text: &str, pending: &Pending, events: &mpsc::UnboundedSender<EventEnvelope>) {
    match serde_json::from_str::<ServerMessage>(text) {
        Ok(ServerMessage::Response(response)) => {
            let Some(id) = response.id.as_u64() else { return };
            if let Some(waiter) = pending.lock().expect("pending lock").remove(&id) {
                let _ = waiter.send(response.into_result());
            }
        }
        Ok(ServerMessage::Notification(n)) if n.method == methods::EVENT_NOTIFICATION => {
            if let Ok(envelope) = serde_json::from_value::<EventEnvelope>(n.params) {
                let _ = events.send(envelope);
            }
        }
        Ok(ServerMessage::Notification(_)) | Err(_) => {}
    }
}
