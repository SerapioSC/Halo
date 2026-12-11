//! Where Aureola keeps its files.
//!
//! | What | Default location |
//! |---|---|
//! | settings | `%APPDATA%\Aureola\config.toml` |
//! | logs | `%LOCALAPPDATA%\Aureola\logs\` |
//! | runtime files (gateway address, lock) | `%LOCALAPPDATA%\Aureola\run\` |
//!
//! Setting `AUREOLA_HOME` puts everything under one folder instead (tests, portable runs, a second
//! dev instance next to the real one).

use std::path::{Path, PathBuf};

use crate::{Error, Result};

/// Environment variable that moves every Aureola folder under one root.
pub const AUREOLA_HOME_ENV: &str = "AUREOLA_HOME";

const APP_DIR: &str = "Aureola";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paths {
    config_dir: PathBuf,
    data_dir: PathBuf,
}

impl Paths {
    /// The paths for this user: `AUREOLA_HOME` if set, otherwise the standard Windows folders.
    pub fn resolve() -> Result<Self> {
        if let Some(home) = std::env::var_os(AUREOLA_HOME_ENV).filter(|v| !v.is_empty()) {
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

    /// Creates every folder Aureola writes to.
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
        let p = Paths::under(r"C:\aureola-test");
        assert_eq!(p.config_file(), Path::new(r"C:\aureola-test\config\config.toml"));
        assert_eq!(p.log_dir(), Path::new(r"C:\aureola-test\data\logs"));
        assert_eq!(p.gateway_file(), Path::new(r"C:\aureola-test\data\run\gateway.json"));
        assert_eq!(p.lock_file(), Path::new(r"C:\aureola-test\data\run\daemon.lock"));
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
