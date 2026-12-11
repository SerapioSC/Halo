use std::path::PathBuf;

/// Errors from `aureola-core`.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("could not find the {0} folder for this user")]
    MissingSystemDir(&'static str),

    #[error("{action} {path}: {source}")]
    Io {
        action: &'static str,
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("could not write the config: {0}")]
    SerializeConfig(#[from] toml::ser::Error),
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

impl Error {
    pub(crate) fn io(action: &'static str, path: impl Into<PathBuf>, source: std::io::Error) -> Self {
        Self::Io { action, path: path.into(), source }
    }
}
