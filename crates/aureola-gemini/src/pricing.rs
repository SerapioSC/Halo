//! What a request costs, from Google's pricing page (paid tier, Standard, US$ per 1M tokens),
//! checked 2026-12-08. Prices carry the date they start, so the announced 2027-01-01 increase for
//! Gemini 3.8/3.6 Flash applies on its own. The free tier costs nothing; these are paid-tier
//! estimates.

use std::time::SystemTime;

use aureola_core::time::{days_from_civil, unix_secs};

use crate::types::UsageMetadata;

/// US$ per 1M tokens.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Price {
    pub input: f64,
    /// Output, thinking included.
    pub output: f64,
    /// Input served from the context cache.
    pub cached_input: f64,
}

struct Entry {
    model: &'static str,
    /// First day (UTC) this price applies, as `(year, month, day)`.
    from: (i64, u32, u32),
    price: Price,
}

const ALWAYS: (i64, u32, u32) = (1970, 1, 1);
const FLASH_2026: Price = Price { input: 0.75, output: 3.75, cached_input: 0.075 };
const FLASH_2027: Price = Price { input: 1.50, output: 7.50, cached_input: 0.15 };

const TABLE: &[Entry] = &[
    Entry { model: "gemini-3.8-flash", from: ALWAYS, price: FLASH_2026 },
    Entry { model: "gemini-3.8-flash", from: (2027, 1, 1), price: FLASH_2027 },
    Entry { model: "gemini-3.6-flash", from: ALWAYS, price: FLASH_2026 },
    Entry { model: "gemini-3.6-flash", from: (2027, 1, 1), price: FLASH_2027 },
    Entry {
        model: "gemini-3.5-flash-lite",
        from: ALWAYS,
        price: Price { input: 0.30, output: 2.50, cached_input: 0.03 },
    },
    Entry {
        model: "gemini-3.1-flash-lite",
        from: ALWAYS,
        price: Price { input: 0.25, output: 1.50, cached_input: 0.025 },
    },
    Entry { model: "gemini-4-hydrogen", from: ALWAYS, price: Price { input: 1.50, output: 7.50, cached_input: 0.075 } },
    Entry { model: "gemini-4-neon", from: ALWAYS, price: Price { input: 3.00, output: 15.00, cached_input: 0.15 } },
    Entry { model: "gemini-4-carbon", from: ALWAYS, price: Price { input: 4.00, output: 20.00, cached_input: 0.20 } },
    // Claude (Anthropic's pricing, checked 2026-11-03).
    Entry { model: "claude-fable-5-2", from: ALWAYS, price: Price { input: 8.00, output: 40.00, cached_input: 0.20 } },
    Entry { model: "claude-opus-5-5", from: ALWAYS, price: Price { input: 4.00, output: 20.00, cached_input: 0.20 } },
    Entry { model: "claude-opus-5", from: ALWAYS, price: Price { input: 5.00, output: 25.00, cached_input: 0.50 } },
    Entry { model: "claude-sonnet-5-5", from: ALWAYS, price: Price { input: 2.00, output: 10.00, cached_input: 0.10 } },
    Entry { model: "claude-sonnet-5", from: ALWAYS, price: Price { input: 2.00, output: 10.00, cached_input: 0.20 } },
    Entry { model: "claude-haiku-5-5", from: ALWAYS, price: Price { input: 0.10, output: 0.50, cached_input: 0.01 } },
];

/// The price of `model` on the day of `at`; `None` for a model Aureola has no price for.
pub fn price_for(model: &str, at: SystemTime) -> Option<Price> {
    let model = model.strip_prefix("models/").unwrap_or(model);
    // A key's model (`anthropic:claude-opus-5-5#2`): its own name.
    let model = aureola_core::keys::parse_model_id(model).map_or(model, |(_, name, _)| name);
    let today = unix_secs(at).div_euclid(86_400);
    TABLE
        .iter()
        .filter(|e| e.model == model)
        .map(|e| (days_from_civil(e.from.0, e.from.1, e.from.2), e.price))
        .filter(|(from, _)| *from <= today)
        .max_by_key(|(from, _)| *from)
        .map(|(_, price)| price)
}

/// Estimated cost in US$ of one answer.
pub fn cost_usd(price: Price, usage: &UsageMetadata) -> f64 {
    let cached = usage.cached_content_token_count.min(usage.prompt_token_count);
    let fresh_input = usage.prompt_token_count - cached + usage.tool_use_prompt_token_count;
    let output = usage.candidates_token_count + usage.thoughts_token_count;
    (fresh_input as f64 * price.input + cached as f64 * price.cached_input + output as f64 * price.output) / 1e6
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, UNIX_EPOCH};

    use super::*;

    fn day(y: i64, m: u32, d: u32) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(days_from_civil(y, m, d) as u64 * 86_400 + 3_600)
    }

    #[test]
    fn flash_doubles_on_new_year() {
        assert_eq!(price_for("gemini-3.8-flash", day(2026, 12, 31)), Some(FLASH_2026));
        assert_eq!(price_for("models/gemini-3.8-flash", day(2027, 1, 1)), Some(FLASH_2027));
        assert_eq!(price_for("gemini-3.8-flash-lite", day(2026, 12, 8)), None);
        assert_eq!(
            price_for("gemini-3.1-flash-lite", day(2026, 12, 8)),
            Some(Price { input: 0.25, output: 1.50, cached_input: 0.025 })
        );
        assert_eq!(price_for("unknown-model", day(2026, 12, 8)), None);
        assert_eq!(price_for("anthropic:claude-opus-5-5#3", day(2026, 12, 8)).map(|p| p.output), Some(20.00));
    }

    #[test]
    fn cost_counts_cache_and_thinking() {
        let usage = UsageMetadata {
            prompt_token_count: 1_000_000,
            cached_content_token_count: 400_000,
            candidates_token_count: 100_000,
            thoughts_token_count: 100_000,
            tool_use_prompt_token_count: 0,
            total_token_count: 0,
        };
        // 600k fresh × 0.75 + 400k cached × 0.075 + 200k out × 3.75 = 0.45 + 0.03 + 0.75
        let cost = cost_usd(FLASH_2026, &usage);
        assert!((cost - 1.23).abs() < 1e-9, "{cost}");
    }
}
