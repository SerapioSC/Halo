//! The Halo daemon as a library, so the gateway can be started in tests without a tray or a
//! second process. `main.rs` adds the process concerns: single instance, logs, tray, Ctrl+C.

pub mod events;
pub mod gateway;
pub mod instance;
pub mod logging;
pub mod shutdown;
pub mod transcripts;

#[cfg(windows)]
pub mod autostart;
#[cfg(windows)]
pub mod hud;
#[cfg(windows)]
pub mod tray;

use std::net::Ipv4Addr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use halo_agent::{Agent, AgentOptions, KeyProvider};
use halo_core::{ConfigStore, Paths};
use halo_protocol::{Event, GatewayInfo, PROTOCOL_VERSION};
use halo_tools::{Registry, ToolCx};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

pub use events::EventBus;
pub use shutdown::Shutdown;

/// How the daemon reaches Gemini. The default is the real API with the key from Credential
/// Manager (or `GEMINI_API_KEY`); tests swap in a fake server and a fixed key.
pub struct DaemonOptions {
    pub gemini_base_url: String,
    pub gemini_key: KeyProvider,
}

impl Default for DaemonOptions {
    fn default() -> Self {
        Self {
            gemini_base_url: halo_gemini::DEFAULT_BASE_URL.into(),
            gemini_key: Arc::new(|| halo_core::secrets::gemini_key().map(|found| found.map(|(key, _)| key))),
        }
    }
}

/// A running gateway. Stop it by triggering its [`Shutdown`], then await [`Daemon::stopped`].
pub struct Daemon {
    port: u16,
    events: EventBus,
    shutdown: Shutdown,
    server: JoinHandle<()>,
    gateway: gateway::GatewayState,
    gateway_file: PathBuf,
    agent: Arc<Agent>,
}

/// Opens the gateway on `127.0.0.1`, publishes `run\gateway.json` and starts serving clients.
pub async fn start(paths: Paths, config: ConfigStore, shutdown: Shutdown) -> anyhow::Result<Daemon> {
    start_with(paths, config, shutdown, DaemonOptions::default()).await
}

/// [`start`] with a chosen Gemini endpoint and key source.
pub async fn start_with(
    paths: Paths,
    config: ConfigStore,
    shutdown: Shutdown,
    options: DaemonOptions,
) -> anyhow::Result<Daemon> {
    let wanted_port = config.get().gateway.port;
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, wanted_port))
        .await
        .with_context(|| format!("could not open the gateway on 127.0.0.1:{wanted_port}"))?;
    let port = listener.local_addr()?.port();

    let events = EventBus::new();
    let agent = Agent::new(AgentOptions {
        gemini_base_url: options.gemini_base_url,
        data_dir: paths.data_dir().to_path_buf(),
        tools: Registry::builtin(),
        tool_cx: ToolCx::for_current_user(paths.data_dir().to_path_buf()),
        key: options.gemini_key,
        events: {
            let events = events.clone();
            Arc::new(move |event| {
                events.emit(event);
            })
        },
    })
    .context("could not set up the Gemini client")?;

    let token = gateway::new_token()?;
    let state = gateway::GatewayState::new(
        token.clone(),
        paths.clone(),
        config,
        events.clone(),
        shutdown.clone(),
        agent.clone(),
    );
    let server = tokio::spawn(gateway::serve(listener, state.clone()));

    let info = GatewayInfo {
        protocol: PROTOCOL_VERSION,
        port,
        token,
        pid: std::process::id(),
        version: halo_core::VERSION.to_string(),
        started_at_ms: events::now_ms(),
    };
    let gateway_file = paths.gateway_file();
    halo_core::fs::atomic_write(&gateway_file, &serde_json::to_vec_pretty(&info)?)?;

    tokio::spawn({
        let events = events.clone();
        let shutdown = shutdown.clone();
        let agent = agent.clone();
        async move {
            shutdown.wait().await;
            agent.cancel_all();
            events.emit(Event::ShuttingDown);
        }
    });

    events.emit(Event::DaemonStarted { version: halo_core::VERSION.to_string() });
    tracing::info!(port, "gateway listening on 127.0.0.1");
    Ok(Daemon { port, events, shutdown, server, gateway: state, gateway_file, agent })
}

impl Daemon {
    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn events(&self) -> &EventBus {
        &self.events
    }

    /// Stops every run now (the emergency stop hotkey). Returns a function so the tray thread can
    /// hold it.
    pub fn stopper(&self) -> Arc<dyn Fn() + Send + Sync> {
        let agent = self.agent.clone();
        Arc::new(move || agent.cancel_all())
    }

    /// Waits for the shutdown signal, lets clients say goodbye, and removes the gateway file.
    pub async fn stopped(self) {
        self.shutdown.wait().await;
        if tokio::time::timeout(Duration::from_secs(3), self.server).await.is_err() {
            tracing::warn!("gateway did not stop within 3 s");
        }
        // Upgraded WebSocket sessions outlive the HTTP server; give them time to close cleanly.
        let left = self.gateway.wait_for_sessions(Duration::from_secs(1)).await;
        if left > 0 {
            tracing::warn!(left, "closing with client sessions still open");
        }
        if let Err(e) = std::fs::remove_file(&self.gateway_file)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!("could not remove {}: {e}", self.gateway_file.display());
        }
    }
}
