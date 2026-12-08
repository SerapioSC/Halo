//! Opening the HUD (`halo-hud.exe`, next to the daemon). The HUD runs only while it is in use, so
//! the always-on daemon owns the ways to open it: the hotkey, the tray icon and its menu.
//! A running HUD receives the request through its single-instance hand-off and just shows itself.

use std::os::windows::process::CommandExt;
use std::process::{Command, Stdio};

/// No console window for the debug build of the HUD (release builds have none anyway).
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Starts the HUD, or asks the running one to show itself (`toggle`: hide it if it is in front).
pub fn open(toggle: bool) {
    let exe = match std::env::current_exe() {
        Ok(exe) => exe.with_file_name("halo-hud.exe"),
        Err(e) => {
            tracing::error!("could not locate the HUD: {e}");
            return;
        }
    };
    if !exe.exists() {
        tracing::warn!("{} is missing; build it with `cargo build -p halo-hud`", exe.display());
        return;
    }
    let result = Command::new(&exe)
        .arg(if toggle { "--toggle" } else { "--show" })
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn();
    if let Err(e) = result {
        tracing::error!("could not start {}: {e}", exe.display());
    }
}
