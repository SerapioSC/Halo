//! Halo's Google Gemini client (Gemini is Halo's only AI provider; see docs/IMPLEMENTATION_PLAN.md §6).
//!
//! Google ships no official Rust SDK, so this is a small client of our own over the REST API
//! (`streamGenerateContent` with server-sent events). It knows how to:
//! - stream an answer chunk by chunk ([`GeminiClient::stream`]),
//! - declare tools and read function calls (with ids) from the answer,
//! - keep model parts byte-for-byte, thought signatures included ([`types::append_part`]),
//! - tell retryable errors (429, 503…) from fatal ones, with Gemini's suggested delay,
//! - estimate what each answer cost ([`pricing`]).

pub mod client;
pub mod pricing;
pub mod sse;
pub mod types;

pub use client::{DEFAULT_BASE_URL, GeminiClient, GeminiError, ResponseStream};
pub use pricing::{Price, cost_usd, price_for};
pub use types::*;
