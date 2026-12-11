//! The AI keys Aureola may use besides Gemini's: Claude (Anthropic), OpenAI and DeepSeek. Each key
//! lives in Windows Credential Manager (`Aureola/Key/<id>`), like Gemini's; `keys.json` in the data
//! folder keeps only what is not secret: which provider, which model, the monthly budget, what was
//! spent this month, and how many Gemini requests went out today (Gemini's free tier counts them).
//!
//! The brain tries Gemini's models first, then each key in the order it was added: when one runs
//! out (no quota, no credit, a bad key), the next one answers.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;

use serde::{Deserialize, Serialize};

use crate::secrets;
use crate::time::utc_date;

const FILE: &str = "keys.json";
/// Gemini's free tier for most models: requests a day for one model (what Aureola shows until
/// Google says "no more"). The Flash-Lites are the exception (see [`gemini_free_per_day`]).
pub const GEMINI_FREE_PER_DAY: u32 = 20;

/// How many free requests a day one Gemini model allows, checked 2026-12-11 against Google's
/// rate-limit page: the Flash models sit at 20, each Flash-Lite at 500. Display only — Google's
/// real 429 is what pauses a model; this never gates routing.
pub fn gemini_free_per_day(model: &str) -> u32 {
    let bare = model.strip_prefix("models/").unwrap_or(model);
    match bare {
        "gemini-3.5-flash-lite" | "gemini-3.1-flash-lite" => 500,
        _ => GEMINI_FREE_PER_DAY,
    }
}
/// The budget a new paid key starts with (the user changes it in the keys panel).
pub const DEFAULT_BUDGET_USD: f64 = 10.0;

/// Only one read-change-write of `keys.json` at a time (the brain and the window both write).
static LOCK: Mutex<()> = Mutex::new(());

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Provider {
    Anthropic,
    Openai,
    Deepseek,
}

impl Provider {
    pub fn tag(self) -> &'static str {
        match self {
            Self::Anthropic => "anthropic",
            Self::Openai => "openai",
            Self::Deepseek => "deepseek",
        }
    }

    pub fn from_tag(tag: &str) -> Option<Self> {
        match tag {
            "anthropic" => Some(Self::Anthropic),
            "openai" => Some(Self::Openai),
            "deepseek" => Some(Self::Deepseek),
            _ => None,
        }
    }

    /// Its name for people.
    pub fn name(self) -> &'static str {
        match self {
            Self::Anthropic => "Claude",
            Self::Openai => "OpenAI",
            Self::Deepseek => "DeepSeek",
        }
    }
}

/// What a key spent in one month (UTC).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Spent {
    /// `YYYY-MM`.
    pub month: String,
    pub usd: f64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub requests: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KeyEntry {
    pub id: u32,
    pub provider: Provider,
    pub model: String,
    /// The key with its middle hidden, to tell keys apart.
    pub masked: String,
    /// US$ a month Aureola may spend with it; `None`: no limit of Aureola's own.
    #[serde(default)]
    pub budget_usd: Option<f64>,
    #[serde(default)]
    pub spent: Spent,
    /// The most the account's balance has shown (DeepSeek tells its balance): the 100 % mark.
    #[serde(default)]
    pub peak_balance: Option<f64>,
}

impl KeyEntry {
    /// How the brain names this key's model: `anthropic:claude-opus-5-5#2`.
    pub fn model_id(&self) -> String {
        format!("{}:{}#{}", self.provider.tag(), self.model, self.id)
    }

    /// What it spent this month (zero once the month changed).
    pub fn spent_now(&self, now: SystemTime) -> Spent {
        if self.spent.month == month(now) {
            self.spent.clone()
        } else {
            Spent { month: month(now), ..Spent::default() }
        }
    }
}

/// A model name of the brain that belongs to a key: `(provider, model, key id)`.
pub fn parse_model_id(model: &str) -> Option<(Provider, &str, u32)> {
    let (provider, rest) = model.split_once(':')?;
    let (model, id) = rest.rsplit_once('#')?;
    Some((Provider::from_tag(provider)?, model, id.parse().ok()?))
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct GeminiDay {
    /// `YYYY-MM-DD` (UTC; Google resets the free tier at midnight Pacific, close enough).
    pub day: String,
    /// Requests per model today.
    pub requests: std::collections::BTreeMap<String, u32>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Keys {
    #[serde(default)]
    pub keys: Vec<KeyEntry>,
    #[serde(default)]
    pub gemini: GeminiDay,
    #[serde(default)]
    next_id: u32,
    /// This store's own name in Credential Manager (`Aureola/Key/<space>/<id>`), so that two stores
    /// (a test's, the real one) never share secrets.
    #[serde(default)]
    space: String,
}

fn month(now: SystemTime) -> String {
    utc_date(now)[..7].to_string()
}

fn path(data_dir: &Path) -> PathBuf {
    data_dir.join(FILE)
}

fn target(space: &str, id: u32) -> String {
    format!("Aureola/Key/{space}/{id}")
}

fn new_space() -> String {
    let nanos = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    format!("{:x}", (nanos ^ (u128::from(std::process::id()) << 64)) & 0xffff_ffff_ffff)
}

/// What `keys.json` says (empty when there is none).
pub fn load(data_dir: &Path) -> Keys {
    std::fs::read(path(data_dir)).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default()
}

fn save(data_dir: &Path, keys: &Keys) -> std::io::Result<()> {
    let bytes = serde_json::to_vec_pretty(keys).map_err(std::io::Error::other)?;
    crate::fs::atomic_write(&path(data_dir), &bytes).map_err(std::io::Error::other)
}

fn change<T>(data_dir: &Path, f: impl FnOnce(&mut Keys) -> T) -> std::io::Result<T> {
    let _guard = LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut keys = load(data_dir);
    let out = f(&mut keys);
    save(data_dir, &keys)?;
    Ok(out)
}

/// Keeps a new key (the secret in Credential Manager) and returns its entry.
pub fn add(data_dir: &Path, provider: Provider, model: &str, secret: &str) -> std::io::Result<KeyEntry> {
    let secret = secret.trim();
    let _guard = LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut keys = load(data_dir);
    if let Some(same) =
        keys.keys.iter().find(|k| secrets::read(&target(&keys.space, k.id)).ok().flatten().as_deref() == Some(secret))
    {
        return Ok(same.clone());
    }
    if keys.space.is_empty() {
        keys.space = new_space();
    }
    keys.next_id = keys.next_id.max(keys.keys.iter().map(|k| k.id).max().unwrap_or(0)) + 1;
    let entry = KeyEntry {
        id: keys.next_id,
        provider,
        model: model.to_string(),
        masked: secrets::mask(secret),
        budget_usd: Some(DEFAULT_BUDGET_USD),
        spent: Spent::default(),
        peak_balance: None,
    };
    secrets::write(&target(&keys.space, entry.id), secret)?;
    keys.keys.push(entry.clone());
    save(data_dir, &keys)?;
    Ok(entry)
}

/// Forgets a key (and its secret).
pub fn remove(data_dir: &Path, id: u32) -> std::io::Result<()> {
    let space = change(data_dir, |keys| {
        keys.keys.retain(|k| k.id != id);
        keys.space.clone()
    })?;
    secrets::delete(&target(&space, id)).map(|_| ())
}

/// The secret of a key.
pub fn secret(data_dir: &Path, id: u32) -> std::io::Result<Option<String>> {
    let space = load(data_dir).space;
    if space.is_empty() {
        return Ok(None);
    }
    secrets::read(&target(&space, id))
}

pub fn set_budget(data_dir: &Path, id: u32, budget_usd: Option<f64>) -> std::io::Result<()> {
    change(data_dir, |keys| {
        if let Some(k) = keys.keys.iter_mut().find(|k| k.id == id) {
            k.budget_usd = budget_usd.filter(|b| *b > 0.0);
        }
    })
}

pub fn set_model(data_dir: &Path, id: u32, model: &str) -> std::io::Result<()> {
    change(data_dir, |keys| {
        if let Some(k) = keys.keys.iter_mut().find(|k| k.id == id) {
            k.model = model.trim().to_string();
        }
    })
}

/// Moves a key one place up the order (it is tried earlier).
pub fn move_up(data_dir: &Path, id: u32) -> std::io::Result<()> {
    change(data_dir, |keys| {
        if let Some(i) = keys.keys.iter().position(|k| k.id == id)
            && i > 0
        {
            keys.keys.swap(i, i - 1);
        }
    })
}

/// Adds one answer's cost to its key's month.
pub fn add_spent(data_dir: &Path, id: u32, usd: f64, input_tokens: u64, output_tokens: u64) {
    let now = SystemTime::now();
    let _ = change(data_dir, |keys| {
        if let Some(k) = keys.keys.iter_mut().find(|k| k.id == id) {
            let mut spent = k.spent_now(now);
            spent.usd += usd;
            spent.input_tokens += input_tokens;
            spent.output_tokens += output_tokens;
            spent.requests += 1;
            k.spent = spent;
        }
    });
}

/// Keeps the balance an account showed; the highest one is its full mark.
pub fn saw_balance(data_dir: &Path, id: u32, balance: f64) {
    let _ = change(data_dir, |keys| {
        if let Some(k) = keys.keys.iter_mut().find(|k| k.id == id) {
            k.peak_balance = Some(k.peak_balance.map_or(balance, |p| p.max(balance)));
        }
    });
}

/// Counts one Gemini request today.
pub fn count_gemini(data_dir: &Path, model: &str) {
    let today = utc_date(SystemTime::now());
    let _ = change(data_dir, |keys| {
        if keys.gemini.day != today {
            keys.gemini = GeminiDay { day: today, requests: Default::default() };
        }
        *keys.gemini.requests.entry(model.to_string()).or_default() += 1;
    });
}

/// Gemini requests today for `model`.
pub fn gemini_today(keys: &Keys, model: &str, now: SystemTime) -> u32 {
    if keys.gemini.day == utc_date(now) { keys.gemini.requests.get(model).copied().unwrap_or(0) } else { 0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_ids_name_the_key() {
        let entry = KeyEntry {
            id: 7,
            provider: Provider::Anthropic,
            model: "claude-opus-5-5".into(),
            masked: String::new(),
            budget_usd: None,
            spent: Spent::default(),
            peak_balance: None,
        };
        assert_eq!(entry.model_id(), "anthropic:claude-opus-5-5#7");
        assert_eq!(parse_model_id(&entry.model_id()), Some((Provider::Anthropic, "claude-opus-5-5", 7)));
        assert_eq!(parse_model_id("gemini-3.8-flash"), None);
        assert_eq!(parse_model_id("deepseek:deepseek-chat#x"), None);
    }

    #[test]
    fn free_quota_depends_on_the_model() {
        assert_eq!(gemini_free_per_day("gemini-3.5-flash-lite"), 500);
        assert_eq!(gemini_free_per_day("gemini-3.1-flash-lite"), 500);
        assert_eq!(gemini_free_per_day("models/gemini-3.5-flash-lite"), 500);
        assert_eq!(gemini_free_per_day("gemini-3.8-flash"), GEMINI_FREE_PER_DAY);
        assert_eq!(gemini_free_per_day("gemini-4-hydrogen"), GEMINI_FREE_PER_DAY);
        assert_eq!(gemini_free_per_day("some-future-model"), GEMINI_FREE_PER_DAY);
    }

    #[test]
    fn spending_and_gemini_counts_are_kept() {
        let dir = tempfile::tempdir().unwrap();
        let entry = KeyEntry {
            id: 1,
            provider: Provider::Deepseek,
            model: "deepseek-chat".into(),
            masked: "sk-1…abcd".into(),
            budget_usd: Some(5.0),
            spent: Spent::default(),
            peak_balance: None,
        };
        change(dir.path(), |k| k.keys.push(entry)).unwrap();
        add_spent(dir.path(), 1, 0.25, 1000, 200);
        add_spent(dir.path(), 1, 0.25, 1000, 200);
        saw_balance(dir.path(), 1, 9.0);
        saw_balance(dir.path(), 1, 7.5);
        count_gemini(dir.path(), "gemini-3.8-flash");
        count_gemini(dir.path(), "gemini-3.8-flash");
        let keys = load(dir.path());
        let now = SystemTime::now();
        assert!((keys.keys[0].spent_now(now).usd - 0.5).abs() < 1e-9);
        assert_eq!(keys.keys[0].spent.requests, 2);
        assert_eq!(keys.keys[0].peak_balance, Some(9.0));
        assert_eq!(gemini_today(&keys, "gemini-3.8-flash", now), 2);
        set_budget(dir.path(), 1, Some(0.0)).unwrap();
        assert_eq!(load(dir.path()).keys[0].budget_usd, None, "zero means no limit");
    }
}
