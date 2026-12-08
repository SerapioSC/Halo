//! One HUD per Halo home. The first launch owns a named mutex and two named events; a later
//! launch (the hotkey, the tray, the shortcut) sets one of the events and exits, and the first
//! instance reacts. The names include a hash of the data folder, so a test instance
//! (`HALO_HOME`) never talks to the real one.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Signal {
    /// The hotkey: open, or dismiss when already in front.
    Toggle,
    /// The shortcut or a click on the tray icon: open.
    Show,
}

pub enum Instance {
    First(Listener),
    /// Another HUD is running; the signal was handed to it.
    Handed,
}

#[cfg(windows)]
pub use windows_impl::{Listener, claim};

#[cfg(windows)]
mod windows_impl {
    use super::{Instance, Signal};
    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, WAIT_OBJECT_0};
    use windows_sys::Win32::System::Threading::{
        CreateEventW, CreateMutexW, EVENT_MODIFY_STATE, INFINITE, OpenEventW, SetEvent, WaitForMultipleObjects,
    };

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain([0]).collect()
    }

    /// FNV-1a: stable across runs (unlike std's hasher), good enough to tell homes apart.
    fn tag(home: &str) -> String {
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        for byte in home.to_lowercase().bytes() {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
        format!("{hash:016x}")
    }

    struct Handle(HANDLE);
    // SAFETY: kernel object handles may be used from any thread.
    unsafe impl Send for Handle {}

    pub struct Listener {
        _mutex: Handle,
        events: [Handle; 2],
    }

    /// Claims the HUD for `home`, or hands `signal` to the HUD that already has it.
    pub fn claim(home: &str, signal: Signal) -> Instance {
        let tag = tag(home);
        let names = [wide(&format!("Local\\Halo.Hud.{tag}.Toggle")), wide(&format!("Local\\Halo.Hud.{tag}.Show"))];
        let mutex_name = wide(&format!("Local\\Halo.Hud.{tag}"));
        // SAFETY: names are NUL-terminated and outlive the calls; null security attributes are allowed.
        unsafe {
            let mutex = CreateMutexW(std::ptr::null(), 0, mutex_name.as_ptr());
            if !mutex.is_null() && GetLastError() != ERROR_ALREADY_EXISTS {
                // Auto-reset events, initially unset.
                let events = names.map(|name| Handle(CreateEventW(std::ptr::null(), 0, 0, name.as_ptr())));
                return Instance::First(Listener { _mutex: Handle(mutex), events });
            }
            if !mutex.is_null() {
                CloseHandle(mutex);
            }
            // The first instance may still be creating its events: give it a moment.
            let name = &names[usize::from(signal == Signal::Show)];
            for _ in 0..40 {
                let event = OpenEventW(EVENT_MODIFY_STATE, 0, name.as_ptr());
                if !event.is_null() {
                    SetEvent(event);
                    CloseHandle(event);
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
        }
        Instance::Handed
    }

    impl Listener {
        /// Calls `on_signal` (on a background thread) for every later launch.
        pub fn spawn(self, on_signal: impl Fn(Signal) + Send + 'static) {
            std::thread::Builder::new()
                .name("halo-hud-signals".into())
                .spawn(move || {
                    let handles = [self.events[0].0, self.events[1].0];
                    loop {
                        // SAFETY: both handles stay open for the life of `self`, which this thread owns.
                        let result = unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, INFINITE) };
                        match result.wrapping_sub(WAIT_OBJECT_0) {
                            0 => on_signal(Signal::Toggle),
                            1 => on_signal(Signal::Show),
                            _ => return,
                        }
                    }
                })
                .expect("could not start the HUD's signal thread");
        }
    }

    #[cfg(test)]
    mod tests {
        #[test]
        fn tags_are_stable_and_case_blind() {
            assert_eq!(super::tag(r"C:\Users\a\AppData"), super::tag(r"c:\users\A\appdata"));
            assert_ne!(super::tag("a"), super::tag("b"));
        }
    }
}

#[cfg(not(windows))]
pub struct Listener;

#[cfg(not(windows))]
impl Listener {
    pub fn spawn(self, _on_signal: impl Fn(Signal) + Send + 'static) {}
}

#[cfg(not(windows))]
pub fn claim(_home: &str, _signal: Signal) -> Instance {
    Instance::First(Listener)
}
