//! `Aureola.exe`, the app: one ordinary window (taskbar, Alt+Tab, minimize, close quits) with Aureola's
//! brain inside the same process.
//!
//! - `brain`: the agent and its local gateway (the window and the CLI talk to it);
//! - `app`: the window and what it draws; `link`: its connection to the brain;
//! - `browser`: Aureola's own browser, a panel in the window that the agent uses like a person;
//! - `conversation`: the conversation folded from the brain's events; `orb`: the shader;
//! - `instance`: one window per Aureola home (opening Aureola again brings it forward);
//! - `hotkeys`: front/minimize and the emergency stop; `window`: Win32 bits;
//! - `shell`: the Start-menu shortcut; `update`: restarting into a newer Aureola.exe; `upgrade`: Aureola
//!   building and installing changes to its own code, with a lock on its safety rules and a rollback.
//!
//! `Aureola.exe --headless` runs the brain without a window (for the CLI and tests); `Aureola.exe mcp`
//! is Aureola's MCP server for other agents (`mcp`), relaying to the open Aureola.

// Release builds have no console window.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod alarm;
mod app;
mod attachments;
mod backdrop;
mod border;
mod brain;
mod browser;
mod changes;
mod conversation;
mod hands_free;
mod hotkeys;
mod instance;
mod intro;
mod keys_panel;
mod link;
mod mcp;
mod mini_orb;
mod motion;
mod orb;
mod phone;
mod pointer;
mod shell;
mod sidebar;
mod text;
mod theme;
mod update;
mod upgrade;
mod voice;
mod window;

use std::process::ExitCode;

use aureola_core::{ConfigStore, Paths};
use aureola_daemon::logging;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).is_some_and(|a| a == "mcp") {
        return mcp::run();
    }
    // The old Aureola watching over an upgrade of itself (see `upgrade`).
    if args.get(1).is_some_and(|a| a == "--upgrade-guard") {
        return upgrade::guard(&args[2..]);
    }
    // Restarting into an update: the old Aureola is still closing.
    if let Some(pid) = args.windows(2).find(|w| w[0] == "--after").and_then(|w| w[1].parse().ok()) {
        update::wait_for_exit(pid);
    }
    let headless = args.iter().any(|a| a == "--headless");
    match run(headless) {
        Ok(code) => code,
        Err(e) => {
            tracing::error!("{e:#}");
            fatal(&format!("A Auréola não conseguiu abrir.\n\n{e:#}"));
            ExitCode::FAILURE
        }
    }
}

fn run(headless: bool) -> anyhow::Result<ExitCode> {
    let paths = Paths::resolve()?;
    paths.ensure()?;

    // One window per Aureola home: opening Aureola again brings the open one forward.
    let listener = if headless {
        None
    } else {
        match instance::claim(&paths.data_dir().display().to_string()) {
            instance::Instance::First(listener) => Some(listener),
            instance::Instance::Handed => return Ok(ExitCode::SUCCESS),
        }
    };

    let (config, report) = ConfigStore::open(paths.config_file())?;
    let _log_guard = logging::init(&paths.log_dir(), &config.get().general.log_level, cfg!(debug_assertions))?;
    tracing::info!(version = aureola_core::VERSION, pid = std::process::id(), headless, "Aureola starting");
    if report.created {
        tracing::info!("created {}", config.path().display());
    }
    if let Some(backup) = &report.backed_up_to {
        tracing::warn!("config did not parse; saved it as {} and started from defaults", backup.display());
    }
    for fix in &report.fixes {
        tracing::warn!("config: {fix}");
    }
    let keys = hotkeys::Hotkeys::from_config(config.get());
    let voice = voice::Options::from_config(&config.get().voice);
    let gemini = &config.get().gemini;
    let gemini_models: Vec<String> = std::iter::once(gemini.model.clone())
        .chain(gemini.fallback_models.iter().cloned())
        .fold(Vec::new(), |mut all, m| {
            if !all.contains(&m) {
                all.push(m);
            }
            all
        });

    // Aureola's own browser lives in the window; without one, the brain has no browser tools.
    let (host, jobs) = browser::Host::new();
    let mut browser_tools = if headless { Vec::new() } else { browser::tools(&host) };
    // The phone app's link: its tools reach the phone through the window's phone server.
    let phone_link = phone::Link::new();
    if !headless {
        browser_tools.extend(phone::link::tools(&phone_link));
        // Upgrading itself: tested, built, swapped in, restarted, rolled back if it breaks.
        browser_tools.push(std::sync::Arc::new(upgrade::UpgradeSelf));
    }
    // Research helpers work in tabs of that browser, in the background.
    let workbench: Option<std::sync::Arc<dyn aureola_tools::Workbench>> =
        if headless { None } else { Some(std::sync::Arc::new(browser::Helpers(host.clone()))) };

    // The brain, unless one already runs for this home (Aureola started without a window).
    let brain = brain::Brain::start(&paths, config, browser_tools, workbench)?;

    if headless {
        let Some(brain) = brain else {
            eprintln!("Aureola is already running.");
            return Ok(ExitCode::SUCCESS);
        };
        brain.wait();
        brain.stop();
        tracing::info!("Aureola stopped");
        return Ok(ExitCode::SUCCESS);
    }

    // A preview of a new Aureola (see `upgrade`) leaves the Start menu and the copies alone.
    if !upgrade::is_preview() {
        shell::integrate();
        update::remove_old_copies();
    }
    let stop_all = brain.as_ref().map(brain::Brain::stopper);
    let browser = browser::Pane::new(host, jobs, paths.data_dir().join("browser"));
    let state_file = paths.data_dir().join("window.json");
    let result =
        app::run(app::Start { listener, browser, keys, stop_all, state_file, voice, phone_link, gemini_models });
    if let Some(brain) = brain {
        brain.stop();
    }
    tracing::info!("Aureola closed");
    result.map_err(|e| anyhow::anyhow!("the window failed: {e}"))?;
    Ok(ExitCode::SUCCESS)
}

/// Startup errors in release builds have no console to go to: show them in a message box.
fn fatal(message: &str) {
    eprintln!("{message}");
    #[cfg(all(windows, not(debug_assertions)))]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};
        let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
        let (text, title) = (wide(message), wide("Aureola"));
        // SAFETY: both strings are NUL-terminated and outlive the call; no owner window.
        unsafe { MessageBoxW(std::ptr::null_mut(), text.as_ptr(), title.as_ptr(), MB_OK | MB_ICONERROR) };
    }
}
