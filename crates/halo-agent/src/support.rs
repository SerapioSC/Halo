//! Small building blocks: ids, cancellation, pending approvals.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use tokio::sync::{oneshot, watch};

/// `prefix-` + 12 random hex characters, e.g. `r-3f9a01c2b7de`.
pub fn new_id(prefix: &str) -> String {
    let mut bytes = [0u8; 6];
    // A failure here only makes ids less random; they are not secrets.
    let _ = getrandom::fill(&mut bytes);
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    format!("{prefix}-{hex}")
}

/// A stop button shared by everything a run does.
#[derive(Clone)]
pub struct Cancel(Arc<watch::Sender<bool>>);

impl Default for Cancel {
    fn default() -> Self {
        Self(Arc::new(watch::channel(false).0))
    }
}

impl Cancel {
    pub fn cancel(&self) {
        self.0.send_replace(true);
    }

    pub fn is_cancelled(&self) -> bool {
        *self.0.borrow()
    }

    /// Resolves once [`Cancel::cancel`] has been called (immediately if it already was).
    pub async fn cancelled(&self) {
        let mut rx = self.0.subscribe();
        let _ = rx.wait_for(|stopped| *stopped).await;
    }
}

/// Approvals waiting for the user, by id.
#[derive(Default)]
pub struct Approvals(Mutex<HashMap<String, oneshot::Sender<bool>>>);

impl Approvals {
    pub fn register(&self, approval_id: &str) -> oneshot::Receiver<bool> {
        let (tx, rx) = oneshot::channel();
        self.0.lock().expect("approvals lock").insert(approval_id.to_string(), tx);
        rx
    }

    /// Delivers the user's answer. `false` when nobody is waiting for that id (already answered,
    /// timed out, or never asked).
    pub fn respond(&self, approval_id: &str, approved: bool) -> bool {
        match self.0.lock().expect("approvals lock").remove(approval_id) {
            Some(tx) => tx.send(approved).is_ok(),
            None => false,
        }
    }

    pub fn forget(&self, approval_id: &str) {
        self.0.lock().expect("approvals lock").remove(approval_id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn cancel_wakes_waiters_and_late_comers() {
        let cancel = Cancel::default();
        let waiter = tokio::spawn({
            let cancel = cancel.clone();
            async move { cancel.cancelled().await }
        });
        cancel.cancel();
        waiter.await.unwrap();
        // Already cancelled: returns at once.
        cancel.cancelled().await;
        assert!(cancel.is_cancelled());
    }

    #[tokio::test]
    async fn approvals_are_answered_once() {
        let approvals = Approvals::default();
        let rx = approvals.register("a-1");
        assert!(approvals.respond("a-1", true));
        assert!(rx.await.unwrap());
        assert!(!approvals.respond("a-1", false));
        assert!(!approvals.respond("a-unknown", true));
    }

    #[test]
    fn ids_have_a_prefix_and_differ() {
        let a = new_id("r");
        assert!(a.starts_with("r-") && a.len() == 14);
        assert_ne!(a, new_id("r"));
    }
}
