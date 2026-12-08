//! The HUD's link to the daemon. All logic stays in Rust: the page only draws what arrives here
//! and calls the commands below. Events are forwarded as `halo-event`; the connection state as
//! `halo-status`.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use halo_client::{Client, connect_or_start};
use halo_core::Paths;
use halo_core::secrets;
use halo_protocol::Event;
use halo_protocol::methods::{CostSummary, KeyStatus, SendResult, SessionList, Transcript};
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, State};
use tokio::sync::{Notify, RwLock};

const CLIENT_NAME: &str = "halo-hud";
pub const EVENT: &str = "halo-event";
pub const STATUS: &str = "halo-status";
const RETRY_MIN: Duration = Duration::from_millis(500);
const RETRY_MAX: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Default, Serialize)]
pub struct Status {
    pub connected: bool,
    /// When connected: the last event emitted before this connection; live events come after it.
    pub last_seq: Option<u64>,
    pub daemon_version: Option<String>,
    /// Why there is no connection, when known.
    pub error: Option<String>,
}

#[derive(Default)]
pub struct Bridge {
    client: RwLock<Option<Arc<Client>>>,
    status: std::sync::Mutex<Status>,
    /// Set by `start_daemon`: the next attempt may start the daemon.
    start_requested: AtomicBool,
    wake: Notify,
}

impl Bridge {
    async fn client(&self) -> Result<Arc<Client>, String> {
        self.client.read().await.clone().ok_or_else(|| "O Halo não está conectado.".to_string())
    }

    fn set_status(&self, app: &AppHandle, status: Status) {
        *self.status.lock().expect("status lock") = status.clone();
        let _ = app.emit(STATUS, status);
    }
}

/// Connects (starting the daemon the first time), forwards events, and reconnects when the link
/// drops. A daemon that went away is not restarted on its own (the user may have quit it): the
/// page offers a button for that.
pub fn spawn(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        let bridge = app.state::<Bridge>();
        let paths = match Paths::resolve() {
            Ok(paths) => paths,
            Err(e) => {
                bridge.set_status(&app, Status { error: Some(e.to_string()), ..Status::default() });
                return;
            }
        };
        let mut may_start = true;
        let mut delay = RETRY_MIN;
        loop {
            let start = may_start || bridge.start_requested.swap(false, Ordering::SeqCst);
            may_start = false;
            let attempt = if start {
                connect_or_start(&paths, CLIENT_NAME).await.map(|(client, _)| client)
            } else {
                Client::connect_discovered(&paths, CLIENT_NAME).await
            };
            match attempt {
                Ok(client) => match client.subscribe().await {
                    Ok((subscribed, mut events)) => {
                        delay = RETRY_MIN;
                        let version = client.auth().daemon_version.clone();
                        *bridge.client.write().await = Some(Arc::new(client));
                        bridge.set_status(
                            &app,
                            Status {
                                connected: true,
                                last_seq: Some(subscribed.last_seq),
                                daemon_version: Some(version),
                                error: None,
                            },
                        );
                        while let Some(envelope) = events.recv().await {
                            let quitting = matches!(envelope.event, Event::ShuttingDown);
                            let _ = app.emit(EVENT, envelope);
                            if quitting {
                                // Halo was quit (tray, `halo stop`, an update): the face goes too.
                                tokio::time::sleep(Duration::from_millis(200)).await;
                                app.exit(0);
                                return;
                            }
                        }
                        *bridge.client.write().await = None;
                        bridge.set_status(&app, Status { error: None, ..Status::default() });
                    }
                    Err(e) => bridge.set_status(&app, Status { error: Some(e.to_string()), ..Status::default() }),
                },
                Err(e) => bridge.set_status(&app, Status { error: Some(e.to_string()), ..Status::default() }),
            }
            tokio::select! {
                () = tokio::time::sleep(delay) => {}
                () = bridge.wake.notified() => {}
            }
            delay = (delay * 2).min(RETRY_MAX);
        }
    });
}

#[tauri::command]
pub fn status(bridge: State<'_, Bridge>) -> Status {
    bridge.status.lock().expect("status lock").clone()
}

/// Starts the daemon (after it was quit) and connects.
#[tauri::command]
pub fn start_daemon(bridge: State<'_, Bridge>) {
    bridge.start_requested.store(true, Ordering::SeqCst);
    bridge.wake.notify_one();
}

#[tauri::command]
pub async fn send(bridge: State<'_, Bridge>, session_id: Option<String>, text: String) -> Result<SendResult, String> {
    bridge.client().await?.send(session_id, &text).await.map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn respond_approval(bridge: State<'_, Bridge>, approval_id: String, approve: bool) -> Result<bool, String> {
    let client = bridge.client().await?;
    client.respond_approval(&approval_id, approve).await.map(|r| r.ok).map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn cancel(bridge: State<'_, Bridge>, run_id: String) -> Result<bool, String> {
    bridge.client().await?.cancel(&run_id).await.map(|r| r.ok).map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn cost_summary(bridge: State<'_, Bridge>) -> Result<CostSummary, String> {
    bridge.client().await?.cost_summary().await.map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn key_status(bridge: State<'_, Bridge>) -> Result<KeyStatus, String> {
    bridge.client().await?.key_status().await.map_err(|e| e.to_string())
}

/// Stores a pasted Gemini key in Windows Credential Manager (the daemon reads it from there).
#[tauri::command]
pub async fn save_key(bridge: State<'_, Bridge>, key: String) -> Result<KeyStatus, String> {
    if !secrets::plausible_gemini_key(&key) {
        return Err("Isso não parece uma chave do Gemini (é uma palavra longa que começa com AIza).".into());
    }
    secrets::set_gemini_key(key.trim()).map_err(|e| format!("Não consegui salvar a chave: {e}"))?;
    bridge.client().await?.key_status().await.map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn sessions(bridge: State<'_, Bridge>) -> Result<SessionList, String> {
    bridge.client().await?.sessions().await.map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn transcript(bridge: State<'_, Bridge>, session_id: String) -> Result<Transcript, String> {
    bridge.client().await?.transcript(&session_id).await.map_err(|e| e.to_string())
}

/// Opens a web link in the default browser. Only http(s): links in answers come from the model.
#[tauri::command]
pub fn open_url(url: String) -> Result<(), String> {
    let lower = url.to_ascii_lowercase();
    if !(lower.starts_with("https://") || lower.starts_with("http://")) || url.chars().any(char::is_control) {
        return Err("Só abro links http(s).".into());
    }
    shell_open(&url).map_err(|e| format!("Não consegui abrir o link: {e}"))
}

#[cfg(windows)]
fn shell_open(target: &str) -> std::io::Result<()> {
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let (verb, file) = (wide("open"), wide(target));
    // SAFETY: both strings are NUL-terminated and outlive the call; the other pointers are null.
    let result = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            verb.as_ptr(),
            file.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    // ShellExecuteW reports success with a value above 32.
    if result as isize > 32 { Ok(()) } else { Err(std::io::Error::last_os_error()) }
}

#[cfg(not(windows))]
fn shell_open(target: &str) -> std::io::Result<()> {
    std::process::Command::new("xdg-open").arg(target).spawn().map(drop)
}
