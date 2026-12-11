//! Estimated spend per UTC day, kept in `costs.json` so budgets survive restarts.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde::{Deserialize, Serialize};

/// Days of history kept in the file.
const KEEP_DAYS: usize = 120;

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct DayTotal {
    pub usd: f64,
    pub runs: u64,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct File {
    days: BTreeMap<String, DayTotal>,
}

pub struct Ledger {
    path: PathBuf,
    file: File,
}

impl Ledger {
    /// Loads the ledger; a missing or unreadable file starts empty (and is logged).
    pub fn open(path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        let file = match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_else(|e| {
                tracing::warn!("{} is not valid; starting a new cost ledger: {e}", path.display());
                File::default()
            }),
            Err(_) => File::default(),
        };
        Self { path, file }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn day(&self, day: &str) -> DayTotal {
        self.file.days.get(day).copied().unwrap_or_default()
    }

    pub fn today(&self) -> (String, DayTotal) {
        let day = aureola_core::time::utc_date(SystemTime::now());
        let total = self.day(&day);
        (day, total)
    }

    /// Adds one finished run to today and saves. Returns today's new total.
    pub fn add_run(&mut self, usd: f64) -> f64 {
        let day = aureola_core::time::utc_date(SystemTime::now());
        let entry = self.file.days.entry(day).or_default();
        entry.usd += usd.max(0.0);
        entry.runs += 1;
        let total = entry.usd;
        while self.file.days.len() > KEEP_DAYS {
            self.file.days.pop_first();
        }
        if let Err(e) = self.save() {
            tracing::warn!("could not save {}: {e}", self.path.display());
        }
        total
    }

    fn save(&self) -> aureola_core::Result<()> {
        let bytes = serde_json::to_vec_pretty(&self.file).expect("the ledger always serializes");
        aureola_core::fs::atomic_write(&self.path, &bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn totals_accumulate_and_persist() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("costs.json");
        let mut ledger = Ledger::open(&path);
        assert_eq!(ledger.today().1, DayTotal::default());
        ledger.add_run(0.25);
        let total = ledger.add_run(0.5);
        assert!((total - 0.75).abs() < 1e-12);

        let reopened = Ledger::open(&path);
        let (_, today) = reopened.today();
        assert_eq!(today.runs, 2);
        assert!((today.usd - 0.75).abs() < 1e-12);
    }

    #[test]
    fn a_broken_file_starts_over() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("costs.json");
        std::fs::write(&path, "not json").unwrap();
        assert_eq!(Ledger::open(&path).today().1, DayTotal::default());
    }
}
