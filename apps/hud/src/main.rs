//! `halo-hud`: Halo's face. A Tauri window whose page (Svelte, in `ui\`) draws the daemon's events;
//! everything else happens in Rust (`bridge`: the daemon link, `window`: modes and placement).
//! One instance at a time: a second launch (the hotkey, the tray, the shortcut) hands its
//! arguments to the running one and exits.

// Release builds have no console window.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod bridge;
mod window;

fn main() {
    let state_file = halo_core::Paths::resolve().ok().map(|paths| paths.data_dir().join("hud.json"));
    let result = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, args, _cwd| window::handle_args(app, &args)))
        .manage(bridge::Bridge::default())
        .manage(window::Hud::new(state_file))
        .invoke_handler(tauri::generate_handler![
            bridge::status,
            bridge::start_daemon,
            bridge::send,
            bridge::respond_approval,
            bridge::cancel,
            bridge::cost_summary,
            bridge::key_status,
            bridge::save_key,
            bridge::sessions,
            bridge::transcript,
            bridge::open_url,
            window::hud_panel,
            window::hud_mini,
            window::hud_hide,
            window::hud_fit,
            window::hud_mini_moved,
            window::hud_busy,
            window::hud_mode,
            window::hud_quit,
        ])
        .setup(|app| {
            bridge::spawn(app.handle().clone());
            let args: Vec<String> = std::env::args().collect();
            window::handle_args(app.handle(), &args);
            Ok(())
        })
        .run(tauri::generate_context!());
    if let Err(e) = result {
        eprintln!("halo-hud: {e}");
        std::process::exit(1);
    }
}
