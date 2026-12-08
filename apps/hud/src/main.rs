//! `halo-hud`: Halo's face, a native window (egui on OpenGL). A compact command bar with the orb
//! that opens near the top of the screen (Alt+Space), the latest answer under it, and a mini orb
//! for the corner while Halo works.
//!
//! - `app`: the window and what it draws;
//! - `link`: the connection to the daemon, on its own thread;
//! - `conversation`: the conversation folded from the daemon's events;
//! - `orb`: the shader;
//! - `instance`, `place`: one HUD per Halo home, and window placement (Win32).

// Release builds have no console window.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod conversation;
mod instance;
mod link;
mod orb;
mod place;
mod text;

use instance::{Instance, Signal};

fn main() {
    let signal = if std::env::args().any(|a| a == "--toggle") { Signal::Toggle } else { Signal::Show };
    let paths = halo_core::Paths::resolve().ok();
    let home = paths.as_ref().map_or_else(String::new, |p| p.data_dir().display().to_string());
    let listener = match instance::claim(&home, signal) {
        Instance::First(listener) => listener,
        Instance::Handed => return,
    };
    let state_file = paths.map(|p| p.data_dir().join("hud.json"));
    if let Err(e) = app::run(listener, state_file) {
        eprintln!("halo-hud: {e}");
        std::process::exit(1);
    }
}
