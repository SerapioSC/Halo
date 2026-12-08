//! Where Halo keeps its files.
//!
//! | What | Default location |
//! |---|---|
//! | settings | `%APPDATA%\Halo\config.toml` |
//! | logs | `%LOCALAPPDATA%\Halo\logs\` |
//! | runtime files (gateway address, lock) | `%LOCALAPPDATA%\Halo\run\` |
//!
//! Setting `HALO_HOME` puts everything under one folder instead (tests, portable runs, a second
//! dev instance next to the real one).

use std::path::{Path, PathBuf};

use crate::{Error, Result};

/// Environment variable that moves every Halo folder under one root.
pub const HALO_HOME_ENV: &str = "HALO_HOME";

const APP_DIR: &str = "Halo";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paths {
    config_dir: PathBuf,
    data_dir: PathBuf,
}

impl Paths {
    /// The paths for this user: `HALO_HOME` if set, otherwise the standard Windows folders.
    pub fn resolve() -> Result<Self> {
        if let Some(home) = std::env::var_os(HALO_HOME_ENV).filter(|v| !v.is_empty()) {
            return Ok(Self::under(home));
        }
        let config = dirs::config_dir().ok_or(Error::MissingSystemDir("roaming app data"))?;
        let data = dirs::data_local_dir().ok_or(Error::MissingSystemDir("local app data"))?;
        Ok(Self { config_dir: config.join(APP_DIR), data_dir: data.join(APP_DIR) })
    }

    /// Every folder under a single root: `<root>\config` and `<root>\data`.
    pub fn under(root: impl AsRef<Path>) -> Self {
        let root = root.as_ref();
        Self { config_dir: root.join("config"), data_dir: root.join("data") }
    }

    /// Creates every folder Halo writes to.
    pub fn ensure(&self) -> Result<()> {
        for dir in [&self.config_dir, &self.data_dir, &self.log_dir(), &self.run_dir()] {
            std::fs::create_dir_all(dir).map_err(|e| Error::io("creating", dir.as_path(), e))?;
        }
        Ok(())
    }

    pub fn config_dir(&self) -> &Path {
        &self.config_dir
    }

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    pub fn config_file(&self) -> PathBuf {
        self.config_dir.join("config.toml")
    }

    pub fn log_dir(&self) -> PathBuf {
        self.data_dir.join("logs")
    }

    pub fn run_dir(&self) -> PathBuf {
        self.data_dir.join("run")
    }

    /// Written by the daemon while it runs: port, auth token, pid. Clients read it to connect.
    pub fn gateway_file(&self) -> PathBuf {
        self.run_dir().join("gateway.json")
    }

    /// Held open (exclusively) by the running daemon, so a second one refuses to start.
    pub fn lock_file(&self) -> PathBuf {
        self.run_dir().join("daemon.lock")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn under_root_layout() {
        let p = Paths::under(r"C:\halo-test");
        assert_eq!(p.config_file(), Path::new(r"C:\halo-test\config\config.toml"));
        assert_eq!(p.log_dir(), Path::new(r"C:\halo-test\data\logs"));
        assert_eq!(p.gateway_file(), Path::new(r"C:\halo-test\data\run\gateway.json"));
        assert_eq!(p.lock_file(), Path::new(r"C:\halo-test\data\run\daemon.lock"));
    }

    #[test]
    fn ensure_creates_every_folder() {
        let dir = tempfile::tempdir().unwrap();
        let p = Paths::under(dir.path());
        p.ensure().unwrap();
        for d in [p.config_dir().to_path_buf(), p.data_dir().to_path_buf(), p.log_dir(), p.run_dir()] {
            assert!(d.is_dir(), "{} missing", d.display());
        }
    }
}
