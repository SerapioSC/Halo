//! Events the daemon broadcasts. Clients draw from these: the CLI prints them, the HUD animates them.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use ts_rs::TS;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "type", rename_all = "snake_case")]
#[ts(export)]
pub enum Event {
    DaemonStarted {
        version: String,
    },
    ClientConnected {
        #[ts(type = "number")]
        client_id: u64,
        client: String,
    },
    ClientDisconnected {
        #[ts(type = "number")]
        client_id: u64,
        client: String,
    },
    ConfigChanged,
    ShuttingDown,

    /// The agent started working on a message.
    RunStarted {
        run_id: String,
        session_id: String,
        model: String,
        /// The user's message.
        text: String,
    },
    /// Gemini is rate-limited or busy; Halo waits and tries again.
    GeminiWaiting {
        run_id: String,
        attempt: u32,
        #[ts(type = "number")]
        delay_ms: u64,
        reason: String,
    },
    /// More of the answer, as it streams in.
    TextDelta {
        run_id: String,
        text: String,
    },
    /// The model asked for a tool.
    ToolCallStarted {
        run_id: String,
        call_id: String,
        tool: String,
        /// One line saying what it will do.
        summary: String,
        args: Value,
    },
    /// A risky tool call waits for the user. Answer with `approval.respond`.
    ApprovalRequested {
        run_id: String,
        approval_id: String,
        call_id: String,
        tool: String,
        summary: String,
        args: Value,
    },
    ApprovalResolved {
        run_id: String,
        approval_id: String,
        approved: bool,
    },
    ToolCallFinished {
        run_id: String,
        call_id: String,
        tool: String,
        ok: bool,
        /// The error, or a short note about the result.
        summary: String,
    },
    RunFinished {
        run_id: String,
        session_id: String,
        outcome: RunOutcome,
        /// Why it stopped, when it is not a normal end.
        message: Option<String>,
        /// Model calls made.
        steps: u32,
        usage: TokenUsage,
        /// Estimated at paid-tier prices; `None` when the model has no known price.
        cost_usd: Option<f64>,
        /// Estimated total of the day (UTC), this run included.
        today_usd: f64,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum RunOutcome {
    /// The model gave its answer.
    Done,
    /// The user stopped it.
    Cancelled,
    /// A step, cost or day limit stopped it.
    Limit,
    /// Something went wrong (no key, Gemini error…); see `message`.
    Failed,
}

/// Tokens used by a run, summed over its steps.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct TokenUsage {
    /// Prompt tokens, cached ones included.
    #[ts(type = "number")]
    pub input: u64,
    /// Prompt tokens served from Gemini's cache (cheaper).
    #[ts(type = "number")]
    pub cached: u64,
    /// Answer tokens.
    #[ts(type = "number")]
    pub output: u64,
    /// Thinking tokens (billed as output).
    #[ts(type = "number")]
    pub thoughts: u64,
}

impl TokenUsage {
    pub fn add(&mut self, other: TokenUsage) {
        self.input += other.input;
        self.cached += other.cached;
        self.output += other.output;
        self.thoughts += other.thoughts;
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct EventEnvelope {
    /// Increases by one for every event the daemon emits.
    #[ts(type = "number")]
    pub seq: u64,
    /// Unix time in milliseconds.
    #[ts(type = "number")]
    pub at_ms: u64,
    #[serde(flatten)]
    #[ts(flatten)]
    pub event: Event,
}

impl Event {
    /// The run this event belongs to, if any.
    pub fn run_id(&self) -> Option<&str> {
        match self {
            Self::RunStarted { run_id, .. }
            | Self::GeminiWaiting { run_id, .. }
            | Self::TextDelta { run_id, .. }
            | Self::ToolCallStarted { run_id, .. }
            | Self::ApprovalRequested { run_id, .. }
            | Self::ApprovalResolved { run_id, .. }
            | Self::ToolCallFinished { run_id, .. }
            | Self::RunFinished { run_id, .. } => Some(run_id),
            _ => None,
        }
    }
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

    #[test]
    fn run_events_round_trip() {
        let event = Event::RunFinished {
            run_id: "r-1".into(),
            session_id: "s-1".into(),
            outcome: RunOutcome::Done,
            message: None,
            steps: 2,
            usage: TokenUsage { input: 10, cached: 4, output: 3, thoughts: 1 },
            cost_usd: Some(0.0012),
            today_usd: 0.5,
        };
        let text = serde_json::to_string(&event).unwrap();
        assert!(text.contains(r#""type":"run_finished""#) && text.contains(r#""outcome":"done""#));
        assert_eq!(serde_json::from_str::<Event>(&text).unwrap(), event);
        assert_eq!(event.run_id(), Some("r-1"));
        assert_eq!(Event::ShuttingDown.run_id(), None);
    }
}
