//! Aureola on your phone: a small web app (installable from the browser, "Add to home screen") that
//! Aureola serves itself, to talk to Aureola from anywhere while the PC is on.
//!
//! - The server listens on this PC only (127.0.0.1). Tailscale, a private network of your own
//!   devices, carries it to the phone over HTTPS (`tailscale serve`); nobody else can reach it.
//! - A phone must be let in once, here on the PC: it asks, and Aureola's window shows "Liberar?".
//!   It then keeps a secret of its own; removing it in the window shuts it out.
//! - Everything goes through the brain like the window's own messages: the same conversations,
//!   permissions and questions (answered from the phone, or here).

pub mod link;
pub mod panel;
mod push;
mod server;
mod tailscale;

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::egui;
use serde::{Deserialize, Serialize};

pub use link::Link;
pub use tailscale::Net;

/// Where the server listens, on this PC.
pub const PORT: u16 = 47_821;
/// A phone's request to be let in waits this long for an answer.
const ASK_FOR: Duration = Duration::from_secs(5 * 60);

/// A phone let in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Device {
    pub name: String,
    pub token: String,
    pub added_ms: u64,
    /// Where its notices go, once it turned them on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub push: Option<push::Subscription>,
}

/// A phone asking to be let in.
#[derive(Debug, Clone)]
pub struct Request {
    pub id: String,
    pub name: String,
    asked: Instant,
    /// `Some(Some(token))` let in, `Some(None)` refused.
    answer: Option<Option<String>>,
}

#[derive(Default)]
struct Shared {
    devices: Vec<Device>,
    requests: Vec<Request>,
    net: Net,
    /// The server could not start (the port taken…).
    failed: Option<String>,
    /// Runs sent from the phone, still going (their news is told on the phone).
    phone_runs: HashSet<String>,
    /// Phone apps open on screen right now (then no notices).
    open_apps: usize,
}

/// The phone server, shared with the window.
#[derive(Clone)]
pub struct Phone {
    shared: Arc<Mutex<Shared>>,
    file: Arc<PathBuf>,
    ctx: egui::Context,
    recheck: Arc<tokio::sync::Notify>,
    vapid: Option<Arc<push::Vapid>>,
    link: Arc<Link>,
    /// Gemini's voice, for the answers said on the phone.
    speech: crate::voice::Voice,
}

impl Phone {
    /// Starts the server and the Tailscale check, on a thread of their own.
    /// `serve`: start the phone server (a preview of a new Aureola has none).
    pub fn start(
        ctx: egui::Context,
        data_dir: &Path,
        link: Arc<Link>,
        speech: crate::voice::Voice,
        serve: bool,
    ) -> Self {
        let file = data_dir.join("phones.json");
        let devices = std::fs::read(&file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        let phone = Self {
            shared: Arc::new(Mutex::new(Shared { devices, ..Shared::default() })),
            file: Arc::new(file),
            ctx,
            recheck: Arc::new(tokio::sync::Notify::new()),
            vapid: push::Vapid::load_or_create(data_dir).map(Arc::new),
            link,
            speech,
        };
        if !serve {
            return phone;
        }
        let running = phone.clone();
        let spawned = std::thread::Builder::new().name("phone".into()).spawn(move || {
            let runtime = match tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build() {
                Ok(runtime) => runtime,
                Err(e) => return running.fail(e.to_string()),
            };
            runtime.block_on(async {
                let checker = running.clone();
                tokio::spawn(async move { checker.watch_network().await });
                tokio::spawn(push::watch(running.clone()));
                if let Err(e) = server::serve(running.clone()).await {
                    running.fail(e);
                }
            });
        });
        if let Err(e) = spawned {
            phone.fail(e.to_string());
        }
        phone
    }

    /// Tells the phones with notices on (once the Tailscale address is ready, within a minute).
    pub fn tell(&self, title: &str, body: &str) {
        let (phone, title, body) = (self.clone(), title.to_string(), body.to_string());
        std::thread::spawn(move || {
            let Ok(runtime) = tokio::runtime::Builder::new_current_thread().enable_all().build() else { return };
            runtime.block_on(async {
                for _ in 0..60 {
                    if matches!(phone.net(), Net::Ready(_)) {
                        break;
                    }
                    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                }
                push::tell(&phone, &title, &body).await;
            });
        });
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Shared> {
        self.shared.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn fail(&self, error: String) {
        tracing::warn!("phone: {error}");
        self.lock().failed = Some(error);
        self.ctx.request_repaint();
    }

    /// Tailscale's state, checked now and every few minutes (or when asked).
    async fn watch_network(&self) {
        loop {
            let net = tokio::task::spawn_blocking(|| tailscale::check(PORT)).await.unwrap_or_default();
            tracing::info!(?net, "phone: tailscale");
            let ready = matches!(net, Net::Ready(_));
            self.lock().net = net;
            self.ctx.request_repaint();
            let wait = if ready { Duration::from_secs(600) } else { Duration::from_secs(60) };
            let _ = tokio::time::timeout(wait, self.recheck.notified()).await;
        }
    }

    // ---- for the window ----

    pub fn net(&self) -> Net {
        self.lock().net.clone()
    }

    pub fn failed(&self) -> Option<String> {
        self.lock().failed.clone()
    }

    /// Checks Tailscale again (after you install it or sign in).
    pub fn recheck(&self) {
        self.lock().net = Net::Checking;
        self.recheck.notify_one();
    }

    pub fn devices(&self) -> Vec<Device> {
        self.lock().devices.clone()
    }

    /// Phones waiting for an answer.
    pub fn requests(&self) -> Vec<Request> {
        let mut shared = self.lock();
        shared.requests.retain(|r| r.asked.elapsed() < ASK_FOR);
        shared.requests.iter().filter(|r| r.answer.is_none()).cloned().collect()
    }

    /// Lets a phone in, or not.
    pub fn decide(&self, id: &str, allow: bool) {
        let mut shared = self.lock();
        let Some(request) = shared.requests.iter_mut().find(|r| r.id == id && r.answer.is_none()) else { return };
        if !allow {
            request.answer = Some(None);
            return;
        }
        let token = secret(32);
        request.answer = Some(Some(token.clone()));
        let device = Device { name: request.name.clone(), token, added_ms: now_ms(), push: None };
        tracing::info!(name = %device.name, "phone: let in");
        shared.devices.push(device);
        self.store(&shared.devices);
    }

    /// Shuts a phone out.
    pub fn remove(&self, token: &str) {
        let mut shared = self.lock();
        shared.devices.retain(|d| d.token != token);
        self.store(&shared.devices);
    }

    fn store(&self, devices: &[Device]) {
        if let Ok(bytes) = serde_json::to_vec_pretty(devices)
            && let Err(e) = aureola_core::fs::atomic_write(&self.file, &bytes)
        {
            tracing::warn!("phone: could not save the phones: {e}");
        }
    }

    // ---- for the server ----

    /// The phone with this secret, if it was let in.
    fn device(&self, token: &str) -> Option<Device> {
        if token.len() < 32 {
            return None;
        }
        self.lock().devices.iter().find(|d| d.token == token).cloned()
    }

    /// A phone asks to be let in: the window shows it. At most a few at once.
    fn ask(&self, name: &str) -> Option<String> {
        let mut shared = self.lock();
        shared.requests.retain(|r| r.asked.elapsed() < ASK_FOR);
        if shared.requests.iter().filter(|r| r.answer.is_none()).count() >= 3 {
            return None;
        }
        let name: String = name.trim().chars().filter(|c| !c.is_control()).take(40).collect();
        let name = if name.is_empty() { "Celular".to_string() } else { name };
        let id = secret(12);
        shared.requests.push(Request { id: id.clone(), name, asked: Instant::now(), answer: None });
        drop(shared);
        self.ctx.request_repaint();
        Some(id)
    }

    /// The answer to a request: `None` while waiting (or unknown), then the secret or a refusal.
    fn answer(&self, id: &str) -> Option<Option<String>> {
        let mut shared = self.lock();
        let at = shared.requests.iter().position(|r| r.id == id)?;
        let answer = shared.requests[at].answer.clone()?;
        // Told once.
        shared.requests.remove(at);
        Some(answer)
    }

    // ---- notices ----

    fn vapid(&self) -> Option<Arc<push::Vapid>> {
        self.vapid.clone()
    }

    /// Where a phone gets its notices (`None`: it turned them off).
    fn set_push(&self, token: &str, push: Option<push::Subscription>) -> bool {
        let mut shared = self.lock();
        let Some(device) = shared.devices.iter_mut().find(|d| d.token == token) else { return false };
        device.push = push;
        self.store(&shared.devices);
        true
    }

    fn subscriptions(&self) -> Vec<(String, push::Subscription)> {
        self.lock().devices.iter().filter_map(|d| Some((d.token.clone(), d.push.clone()?))).collect()
    }

    /// Notes a run sent from the phone; `done` forgets it. Says whether it was.
    fn phone_run(&self, run_id: &str, done: bool) -> bool {
        let mut shared = self.lock();
        if done { shared.phone_runs.remove(run_id) } else { shared.phone_runs.contains(run_id) }
    }

    fn sent_from_phone(&self, run_id: &str) {
        self.lock().phone_runs.insert(run_id.to_string());
    }

    /// An app on screen (`true`) or not any more.
    fn app_shown(&self, shown: bool) {
        let mut shared = self.lock();
        shared.open_apps = if shown { shared.open_apps + 1 } else { shared.open_apps.saturating_sub(1) };
    }

    fn app_open(&self) -> bool {
        self.lock().open_apps > 0
    }
}

/// Unix time in milliseconds.
fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

/// Random letters and digits.
fn secret(bytes: usize) -> String {
    let mut raw = vec![0_u8; bytes];
    if getrandom::fill(&mut raw).is_err() {
        // Never a guessable secret: no phone gets in this way.
        return String::new();
    }
    raw.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn phone(dir: &Path) -> Phone {
        Phone {
            shared: Arc::new(Mutex::new(Shared::default())),
            file: Arc::new(dir.join("phones.json")),
            ctx: egui::Context::default(),
            recheck: Arc::new(tokio::sync::Notify::new()),
            vapid: None,
            link: Link::new(),
            speech: crate::voice::Voice { model: String::new(), speaker: String::new() },
        }
    }

    #[test]
    fn a_phone_gets_in_only_once_let_in() {
        let dir = tempfile::tempdir().unwrap();
        let phone = phone(dir.path());
        let id = phone.ask("Galaxy do Serapio").unwrap();
        assert_eq!(phone.answer(&id), None, "waiting");
        assert_eq!(phone.requests().len(), 1);
        phone.decide(&id, true);
        let token = phone.answer(&id).unwrap().unwrap();
        assert_eq!(token.len(), 64);
        assert_eq!(phone.answer(&id), None, "the secret is told once");
        assert_eq!(phone.device(&token).unwrap().name, "Galaxy do Serapio");
        assert!(phone.device("wrong").is_none());
        let saved: Vec<Device> =
            serde_json::from_slice(&std::fs::read(dir.path().join("phones.json")).unwrap()).unwrap();
        assert_eq!(saved.len(), 1);

        phone.remove(&token);
        assert!(phone.device(&token).is_none());

        let refused = phone.ask("").unwrap();
        phone.decide(&refused, false);
        assert_eq!(phone.answer(&refused), Some(None));
        assert!(phone.devices().is_empty());
    }

    #[test]
    fn too_many_requests_are_turned_away() {
        let dir = tempfile::tempdir().unwrap();
        let phone = phone(dir.path());
        for _ in 0..3 {
            assert!(phone.ask("x").is_some());
        }
        assert!(phone.ask("x").is_none());
    }
}
