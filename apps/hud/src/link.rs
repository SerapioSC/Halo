//! The HUD's link to the daemon, on its own thread with a small tokio runtime. It connects
//! (starting the daemon the first time), reports state to the window as [`Update`]s, and runs the
//! window's [`Command`]s. A daemon that went away is not restarted on its own (the user may have
//! quit it): the window offers a button for that.

use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use eframe::egui;
use halo_client::{Client, connect_or_start};
use halo_core::{Paths, secrets};
use halo_protocol::methods::{CostSummary, KeyStatus, SessionInfo};
use halo_protocol::{Event, EventEnvelope};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

const CLIENT_NAME: &str = "halo-hud";
const RETRY_MIN: Duration = Duration::from_millis(500);
const RETRY_MAX: Duration = Duration::from_secs(5);
/// A conversation untouched for longer than this is not reopened; the HUD starts a new one.
const RESUME_WITHIN_MS: u64 = 8 * 60 * 60 * 1000;

pub enum Command {
    Send { session_id: Option<String>, text: String },
    Approve { approval_id: String, approve: bool },
    Cancel { run_id: String },
    SaveKey(String),
    StartDaemon,
}

pub enum Update {
    Connected,
    Disconnected {
        error: Option<String>,
    },
    /// After (re)connecting: the key, today's cost, and the conversation to show (if any).
    Synced {
        key: Option<KeyStatus>,
        cost: Option<CostSummary>,
        conversation: Option<(String, Vec<Event>)>,
    },
    Event(Box<EventEnvelope>),
    /// A message was accepted; `fresh` when the daemon had forgotten the old conversation.
    Sent {
        session_id: String,
        fresh: bool,
    },
    Key(KeyStatus),
    Notice(String),
    /// Halo was quit (tray, `halo stop`, an update): the face goes too.
    Quit,
}

/// What the window and the link both need to know.
#[derive(Default)]
pub struct Shared {
    /// The conversation shown, so a reconnect reopens it.
    pub session_id: Mutex<Option<String>>,
}

pub struct Link {
    commands: UnboundedSender<Command>,
    pub updates: mpsc::Receiver<Update>,
    pub shared: Arc<Shared>,
}

impl Link {
    pub fn start(ctx: egui::Context) -> Self {
        let (commands, command_rx) = unbounded_channel();
        let (update_tx, updates) = mpsc::channel();
        let shared = Arc::new(Shared::default());
        let out = Out { tx: update_tx, ctx };
        let task_shared = shared.clone();
        std::thread::Builder::new()
            .name("halo-link".into())
            .spawn(move || {
                let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build();
                match runtime {
                    Ok(runtime) => runtime.block_on(run(out, command_rx, task_shared)),
                    Err(e) => out.send(Update::Disconnected { error: Some(e.to_string()) }),
                }
            })
            .expect("could not start the HUD's link thread");
        Self { commands, updates, shared }
    }

    pub fn send(&self, command: Command) {
        let _ = self.commands.send(command);
    }
}

/// Sends to the window and wakes it (even when hidden).
struct Out {
    tx: mpsc::Sender<Update>,
    ctx: egui::Context,
}

impl Out {
    fn send(&self, update: Update) {
        let _ = self.tx.send(update);
        self.ctx.request_repaint();
    }
}

async fn run(out: Out, mut commands: UnboundedReceiver<Command>, shared: Arc<Shared>) {
    let paths = match Paths::resolve() {
        Ok(paths) => paths,
        Err(e) => return out.send(Update::Disconnected { error: Some(e.to_string()) }),
    };
    let mut start = true;
    let mut delay = RETRY_MIN;
    loop {
        let attempt = if start {
            connect_or_start(&paths, CLIENT_NAME).await.map(|(client, _)| client)
        } else {
            Client::connect_discovered(&paths, CLIENT_NAME).await
        };
        start = false;
        match attempt {
            Ok(client) => {
                delay = RETRY_MIN;
                match connected(&out, &client, &mut commands, &shared).await {
                    Ended::Quit => return out.send(Update::Quit),
                    Ended::Dropped(error) => out.send(Update::Disconnected { error }),
                }
            }
            Err(e) => out.send(Update::Disconnected { error: Some(e.to_string()) }),
        }
        // Wait to retry; meanwhile only "start the daemon" means anything.
        let sleep = tokio::time::sleep(delay);
        tokio::pin!(sleep);
        loop {
            tokio::select! {
                () = &mut sleep => break,
                command = commands.recv() => match command {
                    None => return,
                    Some(Command::StartDaemon) => { start = true; break }
                    Some(Command::SaveKey(key)) => out.send(match save_key(&key) {
                        Ok(()) => Update::Notice("Chave salva. Ligue o Halo para usá-la.".into()),
                        Err(e) => Update::Notice(e),
                    }),
                    Some(_) => out.send(Update::Notice("O Halo está desligado.".into())),
                },
            }
        }
        delay = (delay * 2).min(RETRY_MAX);
    }
}

enum Ended {
    Quit,
    Dropped(Option<String>),
}

async fn connected(out: &Out, client: &Client, commands: &mut UnboundedReceiver<Command>, shared: &Shared) -> Ended {
    let (subscribed, mut events) = match client.subscribe().await {
        Ok(pair) => pair,
        Err(e) => return Ended::Dropped(Some(e.to_string())),
    };
    out.send(Update::Connected);

    // Live events queue up in `events` while the transcript loads; only newer ones are applied.
    let mut after = subscribed.last_seq;
    let key = client.key_status().await.ok();
    let cost = client.cost_summary().await.ok();
    let known = shared.session_id.lock().expect("session lock").clone();
    let pick = match client.sessions().await {
        Ok(list) => pick_session(&list.sessions, known.as_deref(), now_ms()),
        Err(_) => None,
    };
    let mut conversation = None;
    if let Some(id) = pick
        && let Ok(transcript) = client.transcript(&id).await
    {
        after = after.max(transcript.last_seq);
        conversation = Some((id, transcript.events));
    }
    out.send(Update::Synced { key, cost, conversation });

    loop {
        tokio::select! {
            envelope = events.recv() => {
                let Some(envelope) = envelope else { return Ended::Dropped(None) };
                if envelope.seq <= after {
                    continue;
                }
                let quitting = matches!(envelope.event, Event::ShuttingDown);
                out.send(Update::Event(Box::new(envelope)));
                if quitting {
                    return Ended::Quit;
                }
            }
            command = commands.recv() => {
                let Some(command) = command else { return Ended::Quit };
                if let Some(update) = execute(client, command).await {
                    out.send(update);
                }
            }
        }
    }
}

async fn execute(client: &Client, command: Command) -> Option<Update> {
    match command {
        Command::Send { session_id, text } => {
            let fresh = session_id.is_none();
            match client.send(session_id, &text).await {
                Ok(sent) => Some(Update::Sent { session_id: sent.session_id, fresh }),
                // The daemon restarted and forgot the conversation: this message starts a new one.
                Err(e) if e.to_string().contains("unknown conversation") => match client.send(None, &text).await {
                    Ok(sent) => Some(Update::Sent { session_id: sent.session_id, fresh: true }),
                    Err(e) => Some(Update::Notice(e.to_string())),
                },
                Err(e) => Some(Update::Notice(e.to_string())),
            }
        }
        Command::Approve { approval_id, approve } => {
            client.respond_approval(&approval_id, approve).await.err().map(|e| Update::Notice(e.to_string()))
        }
        Command::Cancel { run_id } => client.cancel(&run_id).await.err().map(|e| Update::Notice(e.to_string())),
        Command::SaveKey(key) => Some(match save_key(&key) {
            Ok(()) => match client.key_status().await {
                Ok(status) => Update::Key(status),
                Err(e) => Update::Notice(e.to_string()),
            },
            Err(e) => Update::Notice(e),
        }),
        Command::StartDaemon => None,
    }
}

/// Stores a pasted Gemini key in Windows Credential Manager (the daemon reads it from there).
fn save_key(key: &str) -> Result<(), String> {
    if !secrets::plausible_gemini_key(key) {
        return Err("Isso não parece uma chave do Gemini (é uma palavra longa que começa com AIza).".into());
    }
    secrets::set_gemini_key(key.trim()).map_err(|e| format!("Não consegui salvar a chave: {e}"))
}

/// The conversation to reopen: the one on screen if the daemon still knows it; on a fresh start,
/// the latest one if it was used recently.
fn pick_session(sessions: &[SessionInfo], known: Option<&str>, now_ms: u64) -> Option<String> {
    match known {
        Some(id) => sessions.iter().find(|s| s.session_id == id).map(|s| s.session_id.clone()),
        None => sessions
            .iter()
            .filter(|s| now_ms.saturating_sub(s.updated_ms) < RESUME_WITHIN_MS)
            .max_by_key(|s| s.updated_ms)
            .map(|s| s.session_id.clone()),
    }
}

fn now_ms() -> u64 {
    crate::conversation::now_ms()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(id: &str, updated_ms: u64) -> SessionInfo {
        SessionInfo { session_id: id.into(), title: String::new(), started_ms: 0, updated_ms, runs: 1, running: false }
    }

    #[test]
    fn reopens_the_known_or_a_recent_conversation() {
        let now = RESUME_WITHIN_MS * 2;
        let list = [info("old", 1), info("recent", now - 1000)];
        assert_eq!(pick_session(&list, Some("old"), now).as_deref(), Some("old"));
        assert_eq!(pick_session(&list, Some("gone"), now), None);
        assert_eq!(pick_session(&list, None, now).as_deref(), Some("recent"));
        assert_eq!(pick_session(&[info("old", 1)], None, now), None);
    }
}
