//! Global hotkeys, while Aureola is open: one brings the window to the front (or minimizes it), one
//! stops everything Aureola is doing. They live on a thread of their own with a Win32 message loop.

use aureola_core::hotkey::{self, Hotkey};

pub struct Hotkeys {
    /// Front / minimize (`hud.hotkey`, Alt+Shift+Space by default).
    pub window: Option<Hotkey>,
    /// Stop every run (`safety.stop_hotkey`, Ctrl+Alt+Backspace by default).
    pub stop: Option<Hotkey>,
    /// "Olha minha tela" (`hud.look_hotkey`, Ctrl+Alt+S by default).
    pub look: Option<Hotkey>,
}

impl Hotkeys {
    pub fn from_config(config: &aureola_core::Config) -> Self {
        // Valid after `ConfigStore::open` sanitized them; "off" means none.
        Self {
            window: hotkey::parse(&config.hud.hotkey).ok().flatten(),
            stop: hotkey::parse(&config.safety.stop_hotkey).ok().flatten(),
            look: hotkey::parse(&config.hud.look_hotkey).ok().flatten(),
        }
    }
}

#[cfg(windows)]
pub fn spawn(
    keys: Hotkeys,
    on_window: impl Fn() + Send + 'static,
    on_stop: impl Fn() + Send + 'static,
    on_look: impl Fn() + Send + 'static,
) {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN, RegisterHotKey,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, GetMessageW, MSG, TranslateMessage, WM_HOTKEY,
    };

    const WINDOW_ID: i32 = 1;
    const STOP_ID: i32 = 2;
    const LOOK_ID: i32 = 3;

    fn register(key: &Hotkey, id: i32, what: &str) {
        let mut modifiers = MOD_NOREPEAT;
        for (on, flag) in [(key.ctrl, MOD_CONTROL), (key.alt, MOD_ALT), (key.shift, MOD_SHIFT), (key.win, MOD_WIN)] {
            if on {
                modifiers |= flag;
            }
        }
        // SAFETY: a thread-level hotkey (no window); Windows drops it when the process ends.
        let ok = unsafe { RegisterHotKey(std::ptr::null_mut(), id, modifiers, key.vk) } != 0;
        let name = hotkey::format(key);
        if ok {
            tracing::info!(hotkey = %name, "{what} hotkey registered");
        } else {
            tracing::warn!(hotkey = %name, "could not register the {what} hotkey (another app uses it)");
        }
    }

    let spawned = std::thread::Builder::new().name("aureola-hotkeys".into()).spawn(move || {
        if let Some(key) = &keys.window {
            register(key, WINDOW_ID, "window");
        }
        if let Some(key) = &keys.stop {
            register(key, STOP_ID, "stop");
        }
        if let Some(key) = &keys.look {
            register(key, LOOK_ID, "look");
        }
        // SAFETY: standard message loop on the thread that registered the hotkeys.
        unsafe {
            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                if msg.message == WM_HOTKEY {
                    match msg.wParam as i32 {
                        WINDOW_ID => on_window(),
                        STOP_ID => on_stop(),
                        LOOK_ID => on_look(),
                        _ => {}
                    }
                    continue;
                }
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    });
    if let Err(e) = spawned {
        tracing::error!("could not start the hotkey thread: {e}");
    }
}

#[cfg(not(windows))]
pub fn spawn(
    _keys: Hotkeys,
    _on_window: impl Fn() + Send + 'static,
    _on_stop: impl Fn() + Send + 'static,
    _on_look: impl Fn() + Send + 'static,
) {
}
