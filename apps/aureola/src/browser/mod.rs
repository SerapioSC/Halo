//! Aureola's own browser: a web page in a panel beside the conversation (Microsoft Edge WebView2, the
//! engine Windows already has), which Aureola reads and uses like a person would, and you can use too
//! (to sign in, for one). It never drives Chrome or Edge themselves.
//!
//! - `host`: how the brain's tools (any thread) reach the page (the window's thread);
//! - `tools`: what the agent can do with it (open, read, click, type, keys, scroll, back), and the
//!   background tabs research helpers work in;
//! - `downloads`: the download guard (programs refused, Aureola's files in `Downloads\Aureola`);
//! - `pane`: the panel and its toolbar; `web`: the WebView2 control; `loader`: finding the engine.

mod downloads;
mod host;
#[cfg(windows)]
mod loader;
mod local;
mod pane;
mod tools;
mod web;

pub use host::Host;
pub use pane::{Pane, WIDTH};
pub use tools::{Helpers, tools};
