//! The protocol every Aureola client speaks: JSON-RPC 2.0 text frames over a WebSocket on
//! `ws://127.0.0.1:<port>/ws`.
//!
//! 1. Read [`GatewayInfo`] from `%LOCALAPPDATA%\Aureola\run\gateway.json` (port + token).
//! 2. Connect and send [`methods::AUTH`] within 5 seconds; every other call before it is refused.
//! 3. Call methods; after [`methods::EVENTS_SUBSCRIBE`] the daemon also pushes
//!    [`methods::EVENT_NOTIFICATION`] notifications carrying an [`EventEnvelope`].

pub mod events;
pub mod methods;
pub mod rpc;

pub use events::{Event, EventEnvelope, RunOutcome, TokenUsage};
pub use rpc::{Notification, Request, Response, RpcError, ServerMessage};

use serde::{Deserialize, Serialize};

/// Bumped on breaking changes to methods or events. 2: agent runs (Phase 1). 3: conversation
/// list and transcripts, the user's text in `run_started` (Phase 2).
pub const PROTOCOL_VERSION: u32 = 3;

/// Path of the WebSocket endpoint on the gateway.
pub const WS_PATH: &str = "/ws";

/// Contents of `run\gateway.json`, written by the daemon while it is running.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GatewayInfo {
    pub protocol: u32,
    pub port: u16,
    /// Secret every client must send in [`methods::AuthParams`].
    pub token: String,
    pub pid: u32,
    pub version: String,
    pub started_at_ms: u64,
}

impl GatewayInfo {
    pub fn ws_url(&self) -> String {
        format!("ws://127.0.0.1:{}{WS_PATH}", self.port)
    }
}
