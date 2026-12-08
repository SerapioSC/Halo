//! In-process event bus. Every client that subscribed gets every event, in order.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use halo_protocol::{Event, EventEnvelope};
use tokio::sync::broadcast;

/// Events kept for slow subscribers before they start missing some (answers stream as many small
/// text events).
const CAPACITY: usize = 4096;

#[derive(Clone)]
pub struct EventBus {
    tx: broadcast::Sender<EventEnvelope>,
    seq: Arc<AtomicU64>,
}

impl Default for EventBus {
    fn default() -> Self {
        Self::new()
    }
}

impl EventBus {
    pub fn new() -> Self {
        let (tx, _) = broadcast::channel(CAPACITY);
        Self { tx, seq: Arc::default() }
    }

    /// Publishes an event and returns its sequence number.
    pub fn emit(&self, event: Event) -> u64 {
        let seq = self.seq.fetch_add(1, Ordering::SeqCst) + 1;
        tracing::debug!(seq, ?event, "event");
        // No subscribers is fine: nobody is watching.
        let _ = self.tx.send(EventEnvelope { seq, at_ms: now_ms(), event });
        seq
    }

    /// A receiver for future events, plus the last sequence number emitted before it.
    pub fn subscribe(&self) -> (u64, broadcast::Receiver<EventEnvelope>) {
        let rx = self.tx.subscribe();
        (self.seq.load(Ordering::SeqCst), rx)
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
}
