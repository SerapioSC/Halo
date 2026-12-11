//! In-process event bus. Every client that subscribed gets every event, in order. Run events are
//! also kept per conversation ([`Transcripts`]) under the same lock that numbers them, so a
//! transcript and the live stream line up exactly by `seq`.

use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use aureola_protocol::methods::{SessionInfo, Transcript};
use aureola_protocol::{Event, EventEnvelope};
use tokio::sync::broadcast;

use crate::transcripts::Transcripts;

/// Events kept for slow subscribers before they start missing some (answers stream as many small
/// text events).
const CAPACITY: usize = 4096;

#[derive(Clone)]
pub struct EventBus {
    tx: broadcast::Sender<EventEnvelope>,
    state: Arc<Mutex<State>>,
}

#[derive(Default)]
struct State {
    seq: u64,
    transcripts: Transcripts,
}

impl Default for EventBus {
    fn default() -> Self {
        Self::new()
    }
}

impl EventBus {
    /// Conversations kept in memory only.
    pub fn new() -> Self {
        let (tx, _) = broadcast::channel(CAPACITY);
        Self { tx, state: Arc::default() }
    }

    /// Conversations saved in `dir` (and the ones saved there before, read back).
    pub fn saving_to(dir: std::path::PathBuf) -> Self {
        let (tx, _) = broadcast::channel(CAPACITY);
        let state = State { seq: 0, transcripts: Transcripts::open(dir) };
        Self { tx, state: Arc::new(Mutex::new(state)) }
    }

    /// Removes a conversation from the list (and from disk). `false` if unknown or running.
    pub fn delete_session(&self, session_id: &str) -> bool {
        self.state.lock().expect("event bus lock").transcripts.delete(session_id)
    }

    /// Publishes an event and returns its sequence number.
    pub fn emit(&self, event: Event) -> u64 {
        let mut state = self.state.lock().expect("event bus lock");
        state.seq += 1;
        let seq = state.seq;
        let at_ms = now_ms();
        tracing::debug!(seq, ?event, "event");
        state.transcripts.record(at_ms, &event);
        // No subscribers is fine: nobody is watching. Sending never blocks.
        let _ = self.tx.send(EventEnvelope { seq, at_ms, event });
        seq
    }

    /// A receiver for future events, plus the last sequence number emitted before it.
    pub fn subscribe(&self) -> (u64, broadcast::Receiver<EventEnvelope>) {
        let state = self.state.lock().expect("event bus lock");
        (state.seq, self.tx.subscribe())
    }

    /// Recent conversations, newest first.
    pub fn sessions(&self) -> Vec<SessionInfo> {
        self.state.lock().expect("event bus lock").transcripts.list()
    }

    /// A conversation's events and the `seq` they are current up to; `None` if unknown.
    pub fn transcript(&self, session_id: &str) -> Option<Transcript> {
        let mut state = self.state.lock().expect("event bus lock");
        let events = state.transcripts.events(session_id)?;
        Some(Transcript { session_id: session_id.to_string(), events, last_seq: state.seq })
    }
}

/// Unix time in milliseconds.
pub fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn subscribers_get_events_in_order() {
        let bus = EventBus::new();
        bus.emit(Event::ConfigChanged);
        let (last, mut rx) = bus.subscribe();
        assert_eq!(last, 1);
        bus.emit(Event::ShuttingDown);
        let got = rx.recv().await.unwrap();
        assert_eq!(got.seq, 2);
        assert_eq!(got.event, Event::ShuttingDown);
    }

    #[test]
    fn transcripts_line_up_with_seq() {
        let bus = EventBus::new();
        bus.emit(Event::RunStarted {
            run_id: "r".into(),
            session_id: "s".into(),
            model: "m".into(),
            text: "hi".into(),
            client: None,
            files: Vec::new(),
        });
        bus.emit(Event::TextDelta { run_id: "r".into(), text: "hello".into() });
        let transcript = bus.transcript("s").unwrap();
        assert_eq!((transcript.events.len(), transcript.last_seq), (2, 2));
        assert_eq!(bus.sessions()[0].title, "hi");
        assert!(bus.transcript("other").is_none());
    }
}
