//! Updating Aureola while it is open. A new `Aureola.exe` is put where the running one started from (the
//! running file is renamed aside first: Windows never overwrites a running program). Aureola notices
//! the new file and offers to restart into it; the new process waits for the old one to exit.

use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime};

const CHECK_EVERY: Duration = Duration::from_secs(3);

pub struct Watcher {
    exe: Option<PathBuf>,
    stamp: Option<SystemTime>,
    checked: Instant,
    ready: bool,
}

impl Watcher {
    pub fn new() -> Self {
        let exe = std::env::current_exe().ok();
        let stamp = exe.as_ref().and_then(|exe| modified(exe));
        Self { exe, stamp, checked: Instant::now(), ready: false }
    }

    /// True once a different `Aureola.exe` sits where this one started from. Looks every few seconds.
    pub fn newer(&mut self) -> bool {
        if !self.ready && self.checked.elapsed() >= CHECK_EVERY {
            self.checked = Instant::now();
            let now = self.exe.as_ref().and_then(|exe| modified(exe));
            self.ready = self.stamp.is_some() && now.is_some() && now != self.stamp;
        }
        self.ready
    }

    /// Starts the new `Aureola.exe`, which waits for this process to exit. The caller then closes.
    pub fn restart(&self) -> std::io::Result<()> {
        let exe = self.exe.as_ref().ok_or_else(|| std::io::Error::other("no executable path"))?;
        let pid = std::process::id().to_string();
        aureola_client::launch::spawn_detached(exe, &["--after", &pid])
    }
}

fn modified(path: &std::path::Path) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

/// Copies left by an update (`Aureola.old*.exe` next to this one): deleted once they are not running.
pub fn remove_old_copies() {
    let Some(dir) = std::env::current_exe().ok().and_then(|exe| exe.parent().map(PathBuf::from)) else { return };
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
        if name.starts_with("aureola.old") && name.ends_with(".exe") {
            // Fails harmlessly while that copy still runs.
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// `--after <pid>`: waits (up to 15 s) for the Aureola being replaced to exit.
pub fn wait_for_exit(pid: u32) {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject};
        // SAFETY: plain calls; the handle is checked and closed.
        unsafe {
            let handle = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
            if !handle.is_null() {
                WaitForSingleObject(handle, 15_000);
                CloseHandle(handle);
            }
        }
    }
    #[cfg(not(windows))]
    let _ = pid;
}
