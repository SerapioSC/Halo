//! Aureola's brain as a library: the agent behind a local gateway (WebSocket on 127.0.0.1) that the
//! window and the CLI talk to. The app (`Aureola.exe`) starts it in its own process and stops it when
//! its window closes; tests start it directly.

pub mod events;
pub mod gateway;
pub mod instance;
pub mod logging;
pub mod shutdown;
pub mod transcripts;

use std::net::Ipv4Addr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use aureola_agent::{Agent, AgentOptions, KeyProvider};
use aureola_core::{ConfigStore, Paths};
use aureola_protocol::{Event, GatewayInfo, PROTOCOL_VERSION};
use aureola_tools::{Registry, Tool, ToolCx, Workbench};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

pub use events::EventBus;
pub use shutdown::Shutdown;

/// How the daemon reaches Gemini. The default is the real API with the key from Credential
/// Manager (or `GEMINI_API_KEY`); tests swap in a fake server and a fixed key.
pub struct DaemonOptions {
    pub gemini_base_url: String,
    pub gemini_key: KeyProvider,
    /// Tools besides the built-in ones (the app adds its browser).
    pub extra_tools: Vec<Arc<dyn Tool>>,
    /// Where research helpers work (the app's browser); `None`: no `research` tool.
    pub workbench: Option<Arc<dyn Workbench>>,
    /// Use the Obsidian vault (`[memory]` in the config) as Aureola's long memory. Off by default, so
    /// tests never write into a real vault; the app turns it on.
    pub memory: bool,
    /// Starts Aureola at a reminder's time when it is closed (the installed app's); `None`: no wake-ups.
    pub waker: Option<Arc<dyn aureola_agent::reminders::Waker>>,
}

impl Default for DaemonOptions {
    fn default() -> Self {
        Self {
            gemini_base_url: aureola_gemini::DEFAULT_BASE_URL.into(),
            gemini_key: Arc::new(|| aureola_core::secrets::gemini_key().map(|found| found.map(|(key, _)| key))),
            extra_tools: Vec::new(),
            workbench: None,
            memory: false,
            waker: None,
        }
    }
}

impl DaemonOptions {
    /// The default, except in debug builds with `AUREOLA_DEV_GEMINI_URL` set: then Aureola talks to a fake
    /// Gemini at that address (to work on the window without spending tokens). The real key is never
    /// sent there.
    pub fn from_env() -> Self {
        match std::env::var("AUREOLA_DEV_GEMINI_URL") {
            Ok(url) if cfg!(debug_assertions) => {
                tracing::warn!(%url, "using a fake Gemini (AUREOLA_DEV_GEMINI_URL)");
                Self {
                    gemini_base_url: url,
                    gemini_key: Arc::new(|| Ok(Some("dev-key-not-real".into()))),
                    extra_tools: Vec::new(),
                    workbench: None,
                    memory: false,
                    waker: None,
                }
            }
            _ => Self::default(),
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

    let events = EventBus::saving_to(paths.data_dir().join("conversations"));
    let mut tools = Registry::builtin();
    for tool in options.extra_tools {
        tools.add_shared(tool);
    }
    let vault = if options.memory {
        let memory = config.get().memory.clone();
        let root = aureola_agent::memory::find(&memory.vault);
        match aureola_agent::memory::Vault::open(root.clone(), aureola_agent::memory::local_clock()) {
            Ok(vault) => {
                tracing::info!(vault = %root.display(), "memory: the Obsidian vault");
                Some(Arc::new(vault))
            }
            Err(e) => {
                tracing::warn!(vault = %root.display(), error = %e, "memory: could not open the vault");
                None
            }
        }
    } else {
        None
    };
    let agent = Agent::new(AgentOptions {
        gemini_base_url: options.gemini_base_url,
        data_dir: paths.data_dir().to_path_buf(),
        tools,
        tool_cx: ToolCx::for_current_user(paths.data_dir().to_path_buf()),
        key: options.gemini_key,
        events: {
            let events = events.clone();
            Arc::new(move |event| {
                events.emit(event);
            })
        },
        workbench: options.workbench,
        vault,
        waker: options.waker,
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
        version: aureola_core::VERSION.to_string(),
        started_at_ms: events::now_ms(),
    };
    let gateway_file = paths.gateway_file();
    aureola_core::fs::atomic_write(&gateway_file, &serde_json::to_vec_pretty(&info)?)?;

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

    // Reminders, what is watched and the morning brief: wake-ups set again, then a look every few seconds. The first look waits a
    // little, so a window opened by a reminder's wake-up is connected before it is said.
    tokio::spawn({
        let agent = agent.clone();
        let state = state.clone();
        let shutdown = shutdown.clone();
        async move {
            agent.resync_reminders();
            let mut wait = Duration::from_secs(6);
            loop {
                tokio::select! {
                    () = shutdown.wait() => break,
                    () = tokio::time::sleep(wait) => {}
                }
                agent.tick(&state.settings(), aureola_tools::system::idle_secs()).await;
                wait = Duration::from_secs(10);
            }
        }
    });

    events.emit(Event::DaemonStarted { version: aureola_core::VERSION.to_string() });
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
