//! Aureola's platform-independent foundations.
//!
//! Everything here runs headless and is unit-tested without a UI: where files live ([`Paths`]),
//! the user's settings ([`ConfigStore`]), the shared error type and crash-safe file writes.

pub mod config;
pub mod error;
pub mod fs;
pub mod hotkey;
pub mod keys;
pub mod paths;
pub mod secrets;
pub mod time;

pub use config::{Config, ConfigStore, LoadReport};
pub use error::{Error, Result};
pub use paths::Paths;

/// Version of the Aureola workspace, shared by every binary.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
