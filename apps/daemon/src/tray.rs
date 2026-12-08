//! The tray icon. It must live on the main thread, which runs a plain Win32 message loop;
//! clicks are forwarded as [`TrayCommand`]s to the async side.

use std::os::windows::process::CommandExt;
use std::process::Command;
use std::sync::Arc;

use halo_core::Paths;
use tokio::sync::mpsc;
use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, TrayIconBuilder};
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetMessageW, MSG, PostThreadMessageW, TranslateMessage, WM_QUIT,
};

use crate::Shutdown;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayCommand {
    OpenLogs,
    OpenConfig,
    ToggleAutostart,
    Quit,
}

pub struct TrayOptions {
    pub tooltip: String,
    pub autostart: bool,
}

/// Id of the calling thread; pass it to [`request_quit`] from other threads.
pub fn current_thread_id() -> u32 {
    // SAFETY: no arguments, no preconditions.
    unsafe { GetCurrentThreadId() }
}

/// Ends [`run`] on `thread_id`. Returns false if that thread has no message queue yet.
pub fn request_quit(thread_id: u32) -> bool {
    // SAFETY: posting a message with no pointers in it.
    unsafe { PostThreadMessageW(thread_id, WM_QUIT, 0, 0) != 0 }
}

/// Shows the tray icon and runs the message loop until [`request_quit`] (or the Quit item, through
/// the command handler) ends it.
pub fn run(options: TrayOptions, commands: mpsc::UnboundedSender<TrayCommand>) -> anyhow::Result<()> {
    let title = MenuItem::new(format!("Halo {}", halo_core::VERSION), false, None);
    let open_logs = MenuItem::new("Open logs folder", true, None);
    let open_config = MenuItem::new("Show config file", true, None);
    let autostart = CheckMenuItem::new("Start with Windows", true, options.autostart, None);
    let quit = MenuItem::new("Quit Halo", true, None);

    let menu = Menu::new();
    menu.append_items(&[
        &title,
        &PredefinedMenuItem::separator(),
        &open_logs,
        &open_config,
        &autostart,
        &PredefinedMenuItem::separator(),
        &quit,
    ])?;

    let routes = [
        (open_logs.id().clone(), TrayCommand::OpenLogs),
        (open_config.id().clone(), TrayCommand::OpenConfig),
        (autostart.id().clone(), TrayCommand::ToggleAutostart),
        (quit.id().clone(), TrayCommand::Quit),
    ];
    MenuEvent::set_event_handler(Some(Arc::new(move |event: MenuEvent| {
        if let Some((_, command)) = routes.iter().find(|(id, _)| *id == event.id) {
            let _ = commands.send(*command);
        }
    })));

    let _tray = TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_tooltip(options.tooltip)
        .with_icon(halo_icon()?)
        .build()?;

    // SAFETY: standard Win32 message loop on the thread that created the tray window.
    unsafe {
        let mut msg: MSG = std::mem::zeroed();
        loop {
            let status = GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0);
            if status == 0 || status == -1 {
                break;
            }
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    MenuEvent::set_event_handler(None);
    Ok(())
}

/// Handles tray clicks until the channel closes.
pub async fn handle_commands(mut commands: mpsc::UnboundedReceiver<TrayCommand>, paths: Paths, shutdown: Shutdown) {
    while let Some(command) = commands.recv().await {
        tracing::debug!(?command, "tray");
        match command {
            TrayCommand::OpenLogs => open_explorer(&format!("\"{}\"", paths.log_dir().display())),
            TrayCommand::OpenConfig => open_explorer(&format!("/select,\"{}\"", paths.config_file().display())),
            TrayCommand::ToggleAutostart => {
                let result = crate::autostart::is_enabled().and_then(|on| {
                    crate::autostart::set_enabled(!on)?;
                    Ok(!on)
                });
                match result {
                    Ok(on) => tracing::info!(on, "start with Windows changed"),
                    Err(e) => tracing::error!("could not change start with Windows: {e}"),
                }
            }
            TrayCommand::Quit => {
                tracing::info!("quit from the tray");
                shutdown.trigger();
            }
        }
    }
}

fn open_explorer(raw_args: &str) {
    if let Err(e) = Command::new("explorer.exe").raw_arg(raw_args).spawn() {
        tracing::error!("could not open Explorer: {e}");
    }
}

/// A 32×32 glowing cyan ring, drawn in code so no icon file has to be embedded.
fn halo_icon() -> anyhow::Result<Icon> {
    const SIZE: u32 = 32;
    let center = (SIZE as f32 - 1.0) / 2.0;
    let mut rgba = Vec::with_capacity((SIZE * SIZE * 4) as usize);
    for y in 0..SIZE {
        for x in 0..SIZE {
            let d = ((x as f32 - center).powi(2) + (y as f32 - center).powi(2)).sqrt();
            let ring = (1.0 - ((d - 10.5).abs() / 2.2)).clamp(0.0, 1.0);
            let glow = (1.0 - ((d - 10.5).abs() / 5.5)).clamp(0.0, 1.0) * 0.35;
            let core = (1.0 - d / 3.0).clamp(0.0, 1.0);
            let alpha = ring.max(glow).max(core);
            let white = ring.powi(3).max(core) * 0.6;
            let mix = |base: f32| ((base + (255.0 - base) * white).round()) as u8;
            rgba.extend_from_slice(&[mix(59.0), mix(232.0), mix(255.0), (alpha * 255.0).round() as u8]);
        }
    }
    Ok(Icon::from_rgba(rgba, SIZE, SIZE)?)
}
