//! Events the daemon broadcasts. The UI animates from these; later phases add agent events
//! (thoughts, tool calls, approvals, speech, cost).

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    DaemonStarted { version: String },
    ClientConnected { client_id: u64, client: String },
    ClientDisconnected { client_id: u64, client: String },
    ConfigChanged,
    ShuttingDown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventEnvelope {
    /// Increases by one for every event the daemon emits.
    pub seq: u64,
    /// Unix time in milliseconds.
    pub at_ms: u64,
    #[serde(flatten)]
    pub event: Event,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn envelope_is_flat_and_tagged() {
        let env = EventEnvelope {
            seq: 3,
            at_ms: 10,
            event: Event::ClientConnected { client_id: 2, client: "halo-cli".into() },
        };
        let text = serde_json::to_string(&env).unwrap();
        assert_eq!(text, r#"{"seq":3,"at_ms":10,"type":"client_connected","client_id":2,"client":"halo-cli"}"#);
        assert_eq!(serde_json::from_str::<EventEnvelope>(&text).unwrap(), env);

        let unit = serde_json::to_string(&EventEnvelope { seq: 4, at_ms: 11, event: Event::ShuttingDown }).unwrap();
        assert_eq!(unit, r#"{"seq":4,"at_ms":11,"type":"shutting_down"}"#);
    }
}
