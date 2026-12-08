//! Method names and their typed params/results.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// `AuthParams` → `AuthResult`. Must be the first call on a connection.
pub const AUTH: &str = "auth";
/// no params → `PingResult`.
pub const PING: &str = "ping";
/// no params → `DaemonInfo`.
pub const DAEMON_INFO: &str = "daemon.info";
/// no params → the full config as JSON (`halo_core::Config`).
pub const CONFIG_GET: &str = "config.get";
/// no params → `SubscribeResult`; then `event` notifications follow.
pub const EVENTS_SUBSCRIBE: &str = "events.subscribe";
/// no params → `OkResult`; the daemon then exits cleanly.
pub const DAEMON_SHUTDOWN: &str = "daemon.shutdown";

/// Notification pushed to subscribed clients; params = `EventEnvelope`.
pub const EVENT_NOTIFICATION: &str = "event";

/// Seconds a new connection has to authenticate before it is closed.
pub const AUTH_TIMEOUT_SECS: u64 = 5;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthParams {
    pub token: String,
    /// Who is connecting, for logs and events: "halo-cli", "halo-hud", "halo-voice"…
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
