//! Method names and their typed params/results.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::Event;

/// `AuthParams` → `AuthResult`. Must be the first call on a connection.
pub const AUTH: &str = "auth";
/// no params → `PingResult`.
pub const PING: &str = "ping";
/// no params → `DaemonInfo`.
pub const DAEMON_INFO: &str = "daemon.info";
/// no params → the full config as JSON (`aureola_core::Config`).
pub const CONFIG_GET: &str = "config.get";
/// no params → `SubscribeResult`; then `event` notifications follow.
pub const EVENTS_SUBSCRIBE: &str = "events.subscribe";
/// no params → `OkResult`; the daemon then exits cleanly.
pub const DAEMON_SHUTDOWN: &str = "daemon.shutdown";

/// `SendParams` → `SendResult`. Starts a run; its progress arrives as events.
pub const SESSION_SEND: &str = "session.send";
/// `ApprovalParams` → `OkResult`. Answers an `approval_requested` event.
pub const APPROVAL_RESPOND: &str = "approval.respond";
/// `QuestionParams` → `OkResult`. Answers a `question_asked` event (Aureola's `ask_user` tool).
pub const QUESTION_ANSWER: &str = "question.answer";
/// `CancelParams` → `OkResult`. Stops a run.
pub const RUN_CANCEL: &str = "run.cancel";
/// no params → `CostSummary`.
pub const COST_SUMMARY: &str = "cost.summary";
/// no params → `KeyStatus`: whether the daemon has a Gemini API key.
pub const KEY_STATUS: &str = "key.status";
/// no params → `SessionList`: recent conversations, newest first.
pub const SESSION_LIST: &str = "session.list";
/// `TranscriptParams` → `Transcript`: a conversation's events, to redraw it (HUD reopened…).
pub const SESSION_TRANSCRIPT: &str = "session.transcript";
/// `TranscriptParams` → `OkResult`: removes a conversation from the list (not while it runs).
pub const SESSION_DELETE: &str = "session.delete";
/// `ConversationSearchParams` → `ConversationSearchResult`: old conversations whose messages
/// contain the query, newest first. Searches the session logs; no model involved.
pub const SESSION_SEARCH: &str = "session.search";

/// no params → `ToolList`: the tools other programs may use through Aureola (its MCP server).
pub const TOOLS_LIST: &str = "tools.list";
/// `ToolCallParams` → `ToolCallResult`. Runs one of those tools, shown in Aureola's window and under
/// its safety rules (it may wait for the user's approval). Answers when the tool is done.
pub const TOOLS_CALL: &str = "tools.call";

/// Notification pushed to subscribed clients; params = `EventEnvelope`.
pub const EVENT_NOTIFICATION: &str = "event";

/// Seconds a new connection has to authenticate before it is closed.
pub const AUTH_TIMEOUT_SECS: u64 = 5;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthParams {
    pub token: String,
    /// Who is connecting, for logs and events: "aureola-cli", "aureola-hud", "aureola-voice"…
    pub client: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthResult {
    pub client_id: u64,
    pub daemon_version: String,
    pub protocol: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PingResult {
    pub server_time_ms: u64,
    pub uptime_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DaemonInfo {
    pub version: String,
    pub protocol: u32,
    pub pid: u32,
    pub uptime_ms: u64,
    pub clients: usize,
    pub config_file: PathBuf,
    pub log_dir: PathBuf,
    pub data_dir: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubscribeResult {
    /// Sequence number of the last event sent before this subscription; later events are greater.
    pub last_seq: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OkResult {
    pub ok: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SendParams {
    /// Continue this conversation; `None` starts a new one.
    #[serde(default)]
    pub session_id: Option<String>,
    pub text: String,
    /// The user said it out loud (the microphone) rather than typed it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub spoken: bool,
    /// Files on this PC attached to the message (full paths).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SendResult {
    pub session_id: String,
    pub run_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalParams {
    pub approval_id: String,
    pub approve: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuestionParams {
    pub question_id: String,
    /// One of the offered options, or the user's own words.
    pub answer: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CancelParams {
    pub run_id: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CostSummary {
    /// UTC day, `YYYY-MM-DD`.
    pub day: String,
    pub today_usd: f64,
    pub today_runs: u64,
    pub max_per_run_usd: f64,
    pub max_per_day_usd: f64,
    pub model: String,
    /// US$ per 1M tokens today; `None` when Aureola has no price for the model.
    pub price: Option<PriceInfo>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PriceInfo {
    pub input: f64,
    pub output: f64,
    pub cached_input: f64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyStatus {
    pub configured: bool,
    /// `"environment"` or `"credential_manager"`.
    pub source: Option<String>,
    /// e.g. `AIza…9xQk`.
    pub masked: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionInfo {
    pub session_id: String,
    /// The first message, shortened.
    pub title: String,
    pub started_ms: u64,
    pub updated_ms: u64,
    pub runs: u32,
    /// A run of this conversation is in progress.
    pub running: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionList {
    /// Newest first. Kept on disk, so older conversations are listed after a restart too.
    pub sessions: Vec<SessionInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConversationSearchParams {
    pub query: String,
    /// Most hits to return; the daemon caps it.
    #[serde(default)]
    pub limit: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConversationSearchHit {
    pub session_id: String,
    /// The conversation's title when it is in the recent list; `None` for older ones.
    pub title: Option<String>,
    /// `"user"` or `"model"`: whose message matched.
    pub role: String,
    /// The message text around the match.
    pub snippet: String,
    /// When the message was logged (UTC, ISO); empty when unknown.
    pub at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConversationSearchResult {
    /// Newest first.
    pub hits: Vec<ConversationSearchHit>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranscriptParams {
    pub session_id: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Transcript {
    pub session_id: String,
    /// The events of the conversation's runs, in order; consecutive text deltas of a run are
    /// joined into one. Transient events (`gemini_waiting`) are left out.
    pub events: Vec<Event>,
    /// Sequence number of the last event the daemon had emitted when this was taken: live events
    /// with a greater `seq` come after it.
    pub last_seq: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolInfo {
    pub name: String,
    pub description: String,
    /// JSON Schema of the arguments.
    pub schema: serde_json::Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolList {
    pub tools: Vec<ToolInfo>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCallParams {
    pub name: String,
    #[serde(default)]
    pub args: serde_json::Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCallResult {
    pub ok: bool,
    /// The tool's result, or `{"error": "…"}` when it failed or was refused.
    pub output: serde_json::Value,
}
