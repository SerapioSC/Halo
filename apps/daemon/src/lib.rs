//! The Halo daemon as a library, so the gateway can be started in tests without a tray or a
//! second process. `main.rs` adds the process concerns: single instance, logs, tray, Ctrl+C.

pub mod events;
pub mod gateway;
pub mod instance;
pub mod logging;
pub mod shutdown;

#[cfg(windows)]
pub mod autostart;
#[cfg(windows)]
pub mod tray;

use std::net::Ipv4Addr;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::Context;
use halo_core::{ConfigStore, Paths};
use halo_protocol::{Event, GatewayInfo, PROTOCOL_VERSION};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

pub use events::EventBus;
pub use shutdown::Shutdown;

/// A running gateway. Stop it by triggering its [`Shutdown`], then await [`Daemon::stopped`].
pub struct Daemon {
    port: u16,
    events: EventBus,
    shutdown: Shutdown,
    server: JoinHandle<()>,
    gateway: gateway::GatewayState,
    gateway_file: PathBuf,
}

/// Opens the gateway on `127.0.0.1`, publishes `run\gateway.json` and starts serving clients.
pub async fn start(paths: Paths, config: ConfigStore, shutdown: Shutdown) -> anyhow::Result<Daemon> {
    let wanted_port = config.get().gateway.port;
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, wanted_port))
        .await
        .with_context(|| format!("could not open the gateway on 127.0.0.1:{wanted_port}"))?;
    let port = listener.local_addr()?.port();

    let events = EventBus::new();
    let token = gateway::new_token()?;
    let state = gateway::GatewayState::new(token.clone(), paths.clone(), config, events.clone(), shutdown.clone());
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
        async move {
            shutdown.wait().await;
            events.emit(Event::ShuttingDown);
        }
    });

    events.emit(Event::DaemonStarted { version: halo_core::VERSION.to_string() });
    tracing::info!(port, "gateway listening on 127.0.0.1");
    Ok(Daemon { port, events, shutdown, server, gateway: state, gateway_file })
}

impl Daemon {
    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn events(&self) -> &EventBus {
        &self.events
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
