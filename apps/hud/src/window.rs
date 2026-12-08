//! The HUD's single window and its three modes:
//! - **panel**: the conversation, centered near the top of the screen under the mouse, as tall as
//!   its content (the page reports its height);
//! - **mini**: the orb alone, a small always-on-top dot in a corner, draggable;
//! - **hidden**: nothing on screen. After a while hidden (and idle) the process exits, so the HUD
//!   costs nothing at rest; the daemon starts it again on the hotkey.

use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, LogicalSize, Manager, PhysicalPosition, State, WebviewWindow};

/// Window width in panel mode (the page keeps a transparent margin inside it for the glow).
const PANEL_WIDTH: f64 = 700.0;
const PANEL_MIN_HEIGHT: f64 = 120.0;
/// Share of the screen's work area the panel may use.
const PANEL_MAX_SHARE: f64 = 0.8;
/// The panel's top edge, as a share of the work area's height.
const PANEL_TOP_SHARE: f64 = 0.12;
const MINI_SIZE: f64 = 96.0;
/// Distance of the default mini position from the work area's corner.
const MINI_MARGIN: f64 = 20.0;
/// Hidden and idle this long, the HUD exits.
const IDLE_EXIT: Duration = Duration::from_secs(10 * 60);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    Panel,
    Mini,
    Hidden,
}

pub struct Hud {
    mode: Mutex<Mode>,
    /// Changes every time the window is shown; an idle-exit timer only fires if it did not.
    shown: AtomicU64,
    /// A run of the current conversation is in progress (reported by the page).
    busy: AtomicBool,
    /// Where the mini orb was left (`hud.json` in Halo's data folder).
    state_file: Option<PathBuf>,
}

#[derive(Default, Serialize, Deserialize)]
struct Saved {
    mini: Option<(i32, i32)>,
}

impl Hud {
    pub fn new(state_file: Option<PathBuf>) -> Self {
        Self { mode: Mutex::new(Mode::Hidden), shown: AtomicU64::new(0), busy: AtomicBool::new(false), state_file }
    }

    fn mode(&self) -> Mode {
        *self.mode.lock().expect("mode lock")
    }

    fn saved(&self) -> Saved {
        self.state_file
            .as_ref()
            .and_then(|path| std::fs::read(path).ok())
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    fn save(&self, saved: &Saved) {
        if let (Some(path), Ok(bytes)) = (&self.state_file, serde_json::to_vec(saved)) {
            let _ = halo_core::fs::atomic_write(path, &bytes);
        }
    }
}

fn main_window(app: &AppHandle) -> Result<WebviewWindow, String> {
    app.get_webview_window("main").ok_or_else(|| "the HUD window is gone".to_string())
}

fn set_mode(app: &AppHandle, mode: Mode) {
    let hud = app.state::<Hud>();
    *hud.mode.lock().expect("mode lock") = mode;
    let _ = app.emit("hud-mode", mode);
}

/// The monitor under the mouse (falls back to the window's, then the primary one).
fn target_monitor(app: &AppHandle, window: &WebviewWindow) -> Option<tauri::Monitor> {
    app.cursor_position()
        .ok()
        .and_then(|p| app.monitor_from_point(p.x, p.y).ok().flatten())
        .or_else(|| window.current_monitor().ok().flatten())
        .or_else(|| app.primary_monitor().ok().flatten())
}

/// Shows the conversation panel and gives it the keyboard.
pub fn show_panel(app: &AppHandle) -> Result<(), String> {
    let window = main_window(app)?;
    let hud = app.state::<Hud>();
    let was = hud.mode();
    if was != Mode::Panel {
        let _ = window.set_always_on_top(false);
        let height = window
            .inner_size()
            .ok()
            .zip(window.scale_factor().ok())
            .map(|(size, scale)| size.to_logical::<f64>(scale).height)
            .filter(|_| was == Mode::Hidden)
            .unwrap_or(PANEL_MIN_HEIGHT)
            .max(PANEL_MIN_HEIGHT);
        let _ = window.set_size(LogicalSize::new(PANEL_WIDTH, height));
        if let Some(monitor) = target_monitor(app, &window) {
            let area = monitor.work_area();
            let width = PANEL_WIDTH * monitor.scale_factor();
            let x = area.position.x + ((area.size.width as f64 - width) / 2.0).round() as i32;
            let y = area.position.y + (area.size.height as f64 * PANEL_TOP_SHARE).round() as i32;
            let _ = window.set_position(PhysicalPosition::new(x, y));
        }
    }
    hud.shown.fetch_add(1, Ordering::SeqCst);
    window.show().map_err(|e| e.to_string())?;
    let _ = window.unminimize();
    let _ = window.set_focus();
    set_mode(app, Mode::Panel);
    let _ = app.emit("hud-shown", ());
    Ok(())
}

/// Shrinks to the mini orb in a corner.
pub fn show_mini(app: &AppHandle) -> Result<(), String> {
    let window = main_window(app)?;
    let hud = app.state::<Hud>();
    let monitor = target_monitor(app, &window);
    let scale = monitor.as_ref().map_or(1.0, |m| m.scale_factor());
    let _ = window.set_size(LogicalSize::new(MINI_SIZE, MINI_SIZE));
    let saved = hud.saved().mini.filter(|&(x, y)| {
        // Only if that spot is still on a screen (monitors change).
        app.monitor_from_point(f64::from(x) + 8.0, f64::from(y) + 8.0).ok().flatten().is_some()
    });
    let position = match (saved, &monitor) {
        (Some((x, y)), _) => Some(PhysicalPosition::new(x, y)),
        (None, Some(monitor)) => {
            let area = monitor.work_area();
            let edge = ((MINI_SIZE + MINI_MARGIN) * scale).round() as i32;
            Some(PhysicalPosition::new(
                area.position.x + area.size.width as i32 - edge,
                area.position.y + area.size.height as i32 - edge,
            ))
        }
        (None, None) => None,
    };
    if let Some(position) = position {
        let _ = window.set_position(position);
    }
    let _ = window.set_always_on_top(true);
    hud.shown.fetch_add(1, Ordering::SeqCst);
    window.show().map_err(|e| e.to_string())?;
    set_mode(app, Mode::Mini);
    Ok(())
}

/// Hides the window; exits later if it stays hidden and idle.
pub fn hide(app: &AppHandle) -> Result<(), String> {
    let window = main_window(app)?;
    window.hide().map_err(|e| e.to_string())?;
    set_mode(app, Mode::Hidden);
    let hud = app.state::<Hud>();
    let generation = hud.shown.load(Ordering::SeqCst);
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(IDLE_EXIT).await;
        let hud = app.state::<Hud>();
        if hud.shown.load(Ordering::SeqCst) == generation
            && hud.mode() == Mode::Hidden
            && !hud.busy.load(Ordering::SeqCst)
        {
            app.exit(0);
        }
    });
    Ok(())
}

/// What a launch of `halo-hud.exe` asks for: the first one, or a later one handed over by the
/// single-instance plugin. `--toggle` (the hotkey) dismisses a panel that is already in front.
pub fn handle_args(app: &AppHandle, args: &[String]) {
    let toggle = args.iter().any(|a| a == "--toggle");
    let in_front = app.state::<Hud>().mode() == Mode::Panel
        && main_window(app).ok().and_then(|w| w.is_focused().ok()).unwrap_or(false);
    let result = if toggle && in_front {
        // The page decides: to the corner while Halo works, otherwise away.
        app.emit("hud-dismiss", ()).map_err(|e| e.to_string())
    } else {
        show_panel(app)
    };
    if let Err(e) = result {
        eprintln!("halo-hud: {e}");
    }
}

#[tauri::command]
pub fn hud_panel(app: AppHandle) -> Result<(), String> {
    show_panel(&app)
}

#[tauri::command]
pub fn hud_mini(app: AppHandle) -> Result<(), String> {
    show_mini(&app)
}

#[tauri::command]
pub fn hud_hide(app: AppHandle) -> Result<(), String> {
    hide(&app)
}

/// The page's panel is `height` (logical px) tall; fit the window to it.
#[tauri::command]
pub fn hud_fit(app: AppHandle, hud: State<'_, Hud>, height: f64) -> Result<(), String> {
    if hud.mode() != Mode::Panel || !height.is_finite() {
        return Ok(());
    }
    let window = main_window(&app)?;
    let max = target_monitor(&app, &window)
        .map(|m| m.work_area().size.to_logical::<f64>(m.scale_factor()).height * PANEL_MAX_SHARE)
        .unwrap_or(720.0);
    let height = height.clamp(PANEL_MIN_HEIGHT, max.max(PANEL_MIN_HEIGHT)).round();
    window.set_size(LogicalSize::new(PANEL_WIDTH, height)).map_err(|e| e.to_string())
}

/// The mini orb was dragged: remember where.
#[tauri::command]
pub fn hud_mini_moved(app: AppHandle, hud: State<'_, Hud>) -> Result<(), String> {
    if hud.mode() != Mode::Mini {
        return Ok(());
    }
    let position = main_window(&app)?.outer_position().map_err(|e| e.to_string())?;
    hud.save(&Saved { mini: Some((position.x, position.y)) });
    Ok(())
}

#[tauri::command]
pub fn hud_busy(hud: State<'_, Hud>, busy: bool) {
    hud.busy.store(busy, Ordering::SeqCst);
}

#[tauri::command]
pub fn hud_mode(hud: State<'_, Hud>) -> Mode {
    hud.mode()
}

/// Closes the HUD process (Halo itself keeps running).
#[tauri::command]
pub fn hud_quit(app: AppHandle) {
    app.exit(0);
}
