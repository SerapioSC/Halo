//! One window per Aureola home. The first launch owns a named mutex and a named event; a later launch
//! (the shortcut, the Start menu) sets the event and exits, and the first window comes to the
//! front. The names include a hash of the data folder, so a test instance (`AUREOLA_HOME`) never
//! talks to the real one.

pub enum Instance {
    First(Listener),
    /// Another Aureola window is open; it was asked to come to the front.
    Handed,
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

#[cfg(windows)]
pub use windows_impl::{Listener, claim};

#[cfg(windows)]
mod windows_impl {
    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, WAIT_OBJECT_0};
    use windows_sys::Win32::System::Threading::{
        CreateEventW, CreateMutexW, EVENT_MODIFY_STATE, INFINITE, OpenEventW, SetEvent, WaitForSingleObject,
    };

    use super::{Instance, tag};

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain([0]).collect()
    }

    struct Handle(HANDLE);
    // SAFETY: kernel object handles may be used from any thread.
    unsafe impl Send for Handle {}

    pub struct Listener {
        _mutex: Handle,
        show: Handle,
    }

    /// Claims the window for `home`, or asks the window that already has it to come forward.
    pub fn claim(home: &str) -> Instance {
        let tag = tag(home);
        let event_name = wide(&format!("Local\\Aureola.App.{tag}.Show"));
        let mutex_name = wide(&format!("Local\\Aureola.App.{tag}"));
        // SAFETY: names are NUL-terminated and outlive the calls; null security attributes are allowed.
        unsafe {
            let mutex = CreateMutexW(std::ptr::null(), 0, mutex_name.as_ptr());
            if !mutex.is_null() && GetLastError() != ERROR_ALREADY_EXISTS {
                // Auto-reset, initially unset.
                let show = Handle(CreateEventW(std::ptr::null(), 0, 0, event_name.as_ptr()));
                return Instance::First(Listener { _mutex: Handle(mutex), show });
            }
            if !mutex.is_null() {
                CloseHandle(mutex);
            }
            // This launch is the user's click, so it may hand the foreground on.
            crate::window::allow_any_foreground();
            // The first instance may still be creating its event: give it a moment.
            for _ in 0..40 {
                let event = OpenEventW(EVENT_MODIFY_STATE, 0, event_name.as_ptr());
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
        /// Calls `on_show` (on a background thread) for every later launch.
        pub fn spawn(self, on_show: impl Fn() + Send + 'static) {
            std::thread::Builder::new()
                .name("aureola-instance".into())
                .spawn(move || {
                    let listener = self;
                    // SAFETY: the handle stays open for the life of `listener`, which this thread owns.
                    while unsafe { WaitForSingleObject(listener.show.0, INFINITE) } == WAIT_OBJECT_0 {
                        on_show();
                    }
                })
                .expect("could not start the instance thread");
        }
    }
}

#[cfg(not(windows))]
pub struct Listener;

#[cfg(not(windows))]
impl Listener {
    pub fn spawn(self, _on_show: impl Fn() + Send + 'static) {}
}

#[cfg(not(windows))]
pub fn claim(home: &str) -> Instance {
    let _ = tag(home);
    Instance::First(Listener)
}

#[cfg(test)]
mod tests {
    #[test]
    fn tags_are_stable_and_case_blind() {
        assert_eq!(super::tag(r"C:\Users\a\AppData"), super::tag(r"c:\users\A\appdata"));
        assert_ne!(super::tag("a"), super::tag("b"));
    }
}
