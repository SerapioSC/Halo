//! Single instance: the running daemon keeps `run\daemon.lock` open with no sharing, so a second
//! daemon cannot open it. Windows releases the file when the process exits, even after a crash.

use std::fs::File;
use std::io::Write;
use std::path::Path;

pub struct InstanceLock {
    _file: File,
}

#[derive(Debug)]
pub enum LockError {
    AlreadyRunning,
    Io(std::io::Error),
}

impl std::fmt::Display for LockError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::AlreadyRunning => f.write_str("another Halo daemon is already running"),
            Self::Io(e) => write!(f, "could not open the instance lock: {e}"),
        }
    }
}

impl std::error::Error for LockError {}

/// Windows `ERROR_SHARING_VIOLATION`.
#[cfg(windows)]
const SHARING_VIOLATION: i32 = 32;

pub fn acquire(path: &Path) -> Result<InstanceLock, LockError> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.share_mode(0);
    }

    let mut file = match options.open(path) {
        Ok(file) => file,
        #[cfg(windows)]
        Err(e) if e.raw_os_error() == Some(SHARING_VIOLATION) => return Err(LockError::AlreadyRunning),
        Err(e) => return Err(LockError::Io(e)),
    };
    // Informational only: which process holds the lock.
    let _ = file.set_len(0).and_then(|()| write!(file, "{}", std::process::id()));
    Ok(InstanceLock { _file: file })
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn second_lock_is_refused_until_the_first_is_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("daemon.lock");

        let first = acquire(&path).unwrap();
        assert!(matches!(acquire(&path), Err(LockError::AlreadyRunning)));
        drop(first);
        assert!(acquire(&path).is_ok());
    }
}
