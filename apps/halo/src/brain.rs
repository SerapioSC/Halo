//! Halo's brain inside the app: the agent and its local gateway on a small tokio runtime. The
//! window talks to it through the gateway like any client (so the CLI still works while Halo is
//! open), and it stops when the window closes.

use std::sync::Arc;
use std::time::Duration;

use halo_core::{ConfigStore, Paths};
use halo_daemon::instance::{self, InstanceLock, LockError};
use halo_daemon::{Daemon, DaemonOptions, Shutdown};
use halo_tools::{Tool, Workbench};

pub struct Brain {
    runtime: tokio::runtime::Runtime,
    daemon: Daemon,
    shutdown: Shutdown,
    _lock: InstanceLock,
}

impl Brain {
    /// Starts the brain for this Halo home. `None` when one already runs in another process (Halo
    /// started without a window by `halo-cli`): the window then uses that one.
    pub fn start(
        paths: &Paths,
        config: ConfigStore,
        extra_tools: Vec<Arc<dyn Tool>>,
        workbench: Option<Arc<dyn Workbench>>,
    ) -> anyhow::Result<Option<Self>> {
        let lock = match instance::acquire(&paths.lock_file()) {
            Ok(lock) => lock,
            Err(LockError::AlreadyRunning) => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("halo-rt")
            .enable_all()
            .build()?;
        let shutdown = Shutdown::new();
        let daemon = runtime.block_on(halo_daemon::start_with(
            paths.clone(),
            config,
            shutdown.clone(),
            // A preview of a new Halo leaves the user's vault alone.
            DaemonOptions {
                extra_tools,
                workbench,
                memory: !crate::upgrade::is_preview(),
                // Only the installed Halo asks Windows to open it for reminders.
                waker: (crate::shell::installed() && !crate::upgrade::is_preview())
                    .then(crate::alarm::TaskWaker::start)
                    .flatten()
                    .map(|waker| Arc::new(waker) as Arc<dyn halo_agent::reminders::Waker>),
                ..DaemonOptions::from_env()
            },
        ))?;
        Ok(Some(Self { runtime, daemon, shutdown, _lock: lock }))
    }

    /// Stops every run now (the emergency stop hotkey).
    pub fn stopper(&self) -> Arc<dyn Fn() + Send + Sync> {
        self.daemon.stopper()
    }

    /// Without a window: runs until `halo-cli stop` or Ctrl+C.
    pub fn wait(&self) {
        let shutdown = self.shutdown.clone();
        self.runtime.spawn(async move {
            if tokio::signal::ctrl_c().await.is_ok() {
                tracing::info!("Ctrl+C received");
                shutdown.trigger();
            }
        });
        self.runtime.block_on(self.shutdown.wait());
    }

    /// Stops the brain: cancels runs, says goodbye to clients, closes the gateway.
    pub fn stop(self) {
        let Self { runtime, daemon, shutdown, _lock } = self;
        shutdown.trigger();
        runtime.block_on(daemon.stopped());
        runtime.shutdown_timeout(Duration::from_secs(2));
    }
}
