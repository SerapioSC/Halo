//! Small building blocks: ids, cancellation, approvals and questions waiting for the user.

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

/// Answers the user still has to give, by id.
pub struct Waiting<T>(Mutex<HashMap<String, oneshot::Sender<T>>>);

/// Yes/no on a risky step.
pub type Approvals = Waiting<bool>;
/// Answers to Aureola's questions (`ask_user`).
pub type Questions = Waiting<String>;

impl<T> Default for Waiting<T> {
    fn default() -> Self {
        Self(Mutex::default())
    }
}

impl<T> Waiting<T> {
    pub fn register(&self, id: &str) -> oneshot::Receiver<T> {
        let (tx, rx) = oneshot::channel();
        self.0.lock().expect("waiting lock").insert(id.to_string(), tx);
        rx
    }

    /// Delivers the user's answer. `false` when nobody is waiting for that id (already answered,
    /// timed out, or never asked).
    pub fn respond(&self, id: &str, answer: T) -> bool {
        match self.0.lock().expect("waiting lock").remove(id) {
            Some(tx) => tx.send(answer).is_ok(),
            None => false,
        }
    }

    pub fn forget(&self, id: &str) {
        self.0.lock().expect("waiting lock").remove(id);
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
