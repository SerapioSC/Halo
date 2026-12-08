// Release builds run without a console window; dev builds keep one for the log output.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::process::ExitCode;
use std::time::Duration;

use clap::Parser;
use halo_core::{ConfigStore, Paths};
use halo_daemon::instance::{self, LockError};
use halo_daemon::{Shutdown, logging};

/// Halo's always-on daemon. Usually started by `halo start` or at Windows login.
#[derive(Parser)]
#[command(name = "halo-daemon", version)]
struct Args {
    /// Run without the tray icon (CI, servers, debugging). Stop it with Ctrl+C or `halo stop`.
    #[arg(long)]
    no_tray: bool,
    /// Also print the log to the console (always on in dev builds).
    #[arg(long)]
    console: bool,
}

fn main() -> ExitCode {
    match run(Args::parse()) {
        Ok(code) => code,
        Err(e) => {
            tracing::error!("{e:#}");
            eprintln!("halo-daemon: {e:#}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: Args) -> anyhow::Result<ExitCode> {
    let paths = Paths::resolve()?;
    paths.ensure()?;

    let _lock = match instance::acquire(&paths.lock_file()) {
        Ok(lock) => lock,
        Err(LockError::AlreadyRunning) => {
            eprintln!("Halo is already running.");
            return Ok(ExitCode::SUCCESS);
        }
        Err(e) => return Err(e.into()),
    };

    let (config, report) = ConfigStore::open(paths.config_file())?;
    let _log_guard =
        logging::init(&paths.log_dir(), &config.get().general.log_level, args.console || cfg!(debug_assertions))?;
    tracing::info!(version = halo_core::VERSION, pid = std::process::id(), "Halo daemon starting");
    if report.created {
        tracing::info!("created {}", config.path().display());
    }
    if let Some(backup) = &report.backed_up_to {
        tracing::warn!("config did not parse; saved it as {} and started from defaults", backup.display());
    }
    for fix in &report.fixes {
        tracing::warn!("config: {fix}");
    }

    // Valid after `ConfigStore::open` sanitized it; "off" (or anything else) means no hotkey.
    let hud_hotkey = halo_core::hotkey::parse(&config.get().hud.hotkey).ok().flatten();
    let stop_hotkey = halo_core::hotkey::parse(&config.get().safety.stop_hotkey).ok().flatten();

    let runtime =
        tokio::runtime::Builder::new_multi_thread().worker_threads(2).thread_name("halo-rt").enable_all().build()?;

    let shutdown = Shutdown::new();
    let daemon = runtime.block_on(halo_daemon::start_with(paths.clone(), config, shutdown.clone(), options()))?;

    runtime.spawn({
        let shutdown = shutdown.clone();
        async move {
            if tokio::signal::ctrl_c().await.is_ok() {
                tracing::info!("Ctrl+C received");
                shutdown.trigger();
            }
        }
    });

    if args.no_tray {
        runtime.block_on(shutdown.wait());
    } else {
        let hotkeys = Hotkeys { hud: hud_hotkey, stop: stop_hotkey };
        run_tray(&runtime, &paths, &shutdown, &daemon, hotkeys);
    }

    runtime.block_on(daemon.stopped());
    runtime.shutdown_timeout(Duration::from_secs(2));
    tracing::info!("Halo daemon stopped");
    Ok(ExitCode::SUCCESS)
}

struct Hotkeys {
    hud: Option<halo_core::hotkey::Hotkey>,
    stop: Option<halo_core::hotkey::Hotkey>,
}

#[cfg(windows)]
fn run_tray(
    runtime: &tokio::runtime::Runtime,
    paths: &Paths,
    shutdown: &Shutdown,
    daemon: &halo_daemon::Daemon,
    hotkeys: Hotkeys,
) {
    use halo_daemon::{autostart, tray};

    let thread_id = tray::current_thread_id();
    let (commands, command_rx) = tokio::sync::mpsc::unbounded_channel();
    runtime.spawn(tray::handle_commands(command_rx, paths.clone(), shutdown.clone(), daemon.stopper()));

    // Whatever stops the daemon (tray, Ctrl+C, `halo stop`) also ends the tray's message loop.
    runtime.spawn({
        let shutdown = shutdown.clone();
        async move {
            shutdown.wait().await;
            for _ in 0..40 {
                if tray::request_quit(thread_id) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }
    });

    let options = tray::TrayOptions {
        tooltip: format!("Halo — gateway on port {}", daemon.port()),
        autostart: autostart::is_enabled().unwrap_or(false),
        hotkey: hotkeys.hud,
        stop_hotkey: hotkeys.stop,
    };
    if let Err(e) = tray::run(options, commands) {
        tracing::error!("tray icon failed, running without it: {e:#}");
        runtime.block_on(shutdown.wait());
    }
    shutdown.trigger();
}

#[cfg(not(windows))]
fn run_tray(
    runtime: &tokio::runtime::Runtime,
    _paths: &Paths,
    shutdown: &Shutdown,
    _daemon: &halo_daemon::Daemon,
    _hotkeys: Hotkeys,
) {
    runtime.block_on(shutdown.wait());
}

/// Debug builds only: `HALO_DEV_GEMINI_URL` points the daemon at a fake Gemini (to work on the
/// HUD without spending tokens). The real key is never sent there.
fn options() -> halo_daemon::DaemonOptions {
    match std::env::var("HALO_DEV_GEMINI_URL") {
        Ok(url) if cfg!(debug_assertions) => {
            tracing::warn!(%url, "using a fake Gemini (HALO_DEV_GEMINI_URL)");
            halo_daemon::DaemonOptions {
                gemini_base_url: url,
                gemini_key: std::sync::Arc::new(|| Ok(Some("dev-key-not-real".into()))),
            }
        }
        _ => halo_daemon::DaemonOptions::default(),
    }
}
