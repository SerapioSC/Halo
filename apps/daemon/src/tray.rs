//! The tray icon and the global hotkeys (open the HUD, stop everything). They need a thread with a
//! Win32 message loop: the main thread runs it; clicks and key presses are forwarded as
//! [`TrayCommand`]s to the async side.

use std::os::windows::process::CommandExt;
use std::process::Command;
use std::sync::Arc;

use halo_core::Paths;
use halo_core::hotkey::{self, Hotkey};
use tokio::sync::mpsc;
use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN, RegisterHotKey, UnregisterHotKey,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetMessageW, MSG, PostThreadMessageW, TranslateMessage, WM_HOTKEY, WM_QUIT,
};

use crate::Shutdown;

/// Ids of the hotkeys on this thread.
const HUD_HOTKEY_ID: i32 = 1;
const STOP_HOTKEY_ID: i32 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayCommand {
    /// Show the HUD; `toggle` hides it instead when it is already in front (the hotkey).
    OpenHud {
        toggle: bool,
    },
    /// Stop everything Halo is doing (the emergency stop hotkey or the menu).
    StopAll,
    OpenLogs,
    OpenConfig,
    ToggleAutostart,
    Quit,
}

pub struct TrayOptions {
    pub tooltip: String,
    pub autostart: bool,
    /// Global hotkey for the HUD; `None` for none.
    pub hotkey: Option<Hotkey>,
    /// Global hotkey that stops every run; `None` for none.
    pub stop_hotkey: Option<Hotkey>,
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

/// Shows the tray icon, registers the HUD hotkey and runs the message loop until [`request_quit`]
/// (or the Quit item, through the command handler) ends it.
pub fn run(options: TrayOptions, commands: mpsc::UnboundedSender<TrayCommand>) -> anyhow::Result<()> {
    let title = MenuItem::new(format!("Halo {}", halo_core::VERSION), false, None);
    let open_label = match &options.hotkey {
        Some(key) => format!("Open Halo\t{}", hotkey::format(key)),
        None => "Open Halo".to_string(),
    };
    let open_hud = MenuItem::new(open_label, true, None);
    let stop_label = match &options.stop_hotkey {
        Some(key) => format!("Stop everything\t{}", hotkey::format(key)),
        None => "Stop everything".to_string(),
    };
    let stop_all = MenuItem::new(stop_label, true, None);
    let open_logs = MenuItem::new("Open logs folder", true, None);
    let open_config = MenuItem::new("Show config file", true, None);
    let autostart = CheckMenuItem::new("Start with Windows", true, options.autostart, None);
    let quit = MenuItem::new("Quit Halo", true, None);

    let menu = Menu::new();
    menu.append_items(&[
        &title,
        &PredefinedMenuItem::separator(),
        &open_hud,
        &stop_all,
        &PredefinedMenuItem::separator(),
        &open_logs,
        &open_config,
        &autostart,
        &PredefinedMenuItem::separator(),
        &quit,
    ])?;

    let routes = [
        (open_hud.id().clone(), TrayCommand::OpenHud { toggle: false }),
        (stop_all.id().clone(), TrayCommand::StopAll),
        (open_logs.id().clone(), TrayCommand::OpenLogs),
        (open_config.id().clone(), TrayCommand::OpenConfig),
        (autostart.id().clone(), TrayCommand::ToggleAutostart),
        (quit.id().clone(), TrayCommand::Quit),
    ];
    let menu_commands = commands.clone();
    MenuEvent::set_event_handler(Some(Arc::new(move |event: MenuEvent| {
        if let Some((_, command)) = routes.iter().find(|(id, _)| *id == event.id) {
            let _ = menu_commands.send(*command);
        }
    })));
    // A left click opens the HUD; the menu stays on the right button.
    let click_commands = commands.clone();
    TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
        if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = event {
            let _ = click_commands.send(TrayCommand::OpenHud { toggle: false });
        }
    }));

    let _tray = TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_menu_on_left_click(false)
        .with_tooltip(options.tooltip)
        .with_icon(halo_icon()?)
        .build()?;

    let hotkey_registered = options.hotkey.as_ref().is_some_and(|key| register_hotkey(key, HUD_HOTKEY_ID, "HUD"));
    let stop_registered = options.stop_hotkey.as_ref().is_some_and(|key| register_hotkey(key, STOP_HOTKEY_ID, "stop"));

    // SAFETY: standard Win32 message loop on the thread that created the tray window.
    unsafe {
        let mut msg: MSG = std::mem::zeroed();
        loop {
            let status = GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0);
            if status == 0 || status == -1 {
                break;
            }
            if msg.message == WM_HOTKEY && msg.wParam == HUD_HOTKEY_ID as usize {
                let _ = commands.send(TrayCommand::OpenHud { toggle: true });
                continue;
            }
            if msg.message == WM_HOTKEY && msg.wParam == STOP_HOTKEY_ID as usize {
                let _ = commands.send(TrayCommand::StopAll);
                continue;
            }
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        if hotkey_registered {
            UnregisterHotKey(std::ptr::null_mut(), HUD_HOTKEY_ID);
        }
        if stop_registered {
            UnregisterHotKey(std::ptr::null_mut(), STOP_HOTKEY_ID);
        }
    }

    MenuEvent::set_event_handler(None);
    TrayIconEvent::set_event_handler(None::<fn(TrayIconEvent)>);
    Ok(())
}

/// Registers a hotkey for this thread. Another app may own the same keys (PowerToys Run also uses
/// Alt+Space): then Halo logs it and the tray menu still does the same thing.
fn register_hotkey(key: &Hotkey, id: i32, what: &str) -> bool {
    let mut modifiers = MOD_NOREPEAT;
    for (on, flag) in [(key.ctrl, MOD_CONTROL), (key.alt, MOD_ALT), (key.shift, MOD_SHIFT), (key.win, MOD_WIN)] {
        if on {
            modifiers |= flag;
        }
    }
    // SAFETY: a thread-level hotkey (no window); unregistered on this same thread in `run`.
    let ok = unsafe { RegisterHotKey(std::ptr::null_mut(), id, modifiers, key.vk) } != 0;
    let name = hotkey::format(key);
    if ok {
        tracing::info!(hotkey = %name, "{what} hotkey registered");
    } else {
        tracing::warn!(
            hotkey = %name,
            "could not register the {what} hotkey (another app uses it); change it in the config"
        );
    }
    ok
}

/// Handles tray clicks and hotkey presses until the channel closes.
pub async fn handle_commands(
    mut commands: mpsc::UnboundedReceiver<TrayCommand>,
    paths: Paths,
    shutdown: Shutdown,
    stop_all: Arc<dyn Fn() + Send + Sync>,
) {
    while let Some(command) = commands.recv().await {
        tracing::debug!(?command, "tray");
        match command {
            TrayCommand::OpenHud { toggle } => crate::hud::open(toggle),
            TrayCommand::StopAll => {
                tracing::info!("stop everything");
                stop_all();
            }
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
