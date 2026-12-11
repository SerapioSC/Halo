//! Habits learned from what the user does, kept on the PC. For now the volume by time of day: each
//! "volume 30" is remembered for its hour, and "volume no máximo" at night gives the level the user
//! keeps at that hour (or a gentle default: full by day, quieter in the evening, low late at night).
//!
//! `habits.json` (data folder) keeps one learned level per local hour.

use std::path::PathBuf;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

/// Sets needed at an hour before what was learned replaces the default.
pub const LEARN_AFTER: u32 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
struct Slot {
    level: f32,
    count: u32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct State {
    /// One per local hour (0..24); `None` where nothing was learned.
    #[serde(default)]
    volume: Vec<Option<Slot>>,
}

/// Where a level came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Learned,
    Default,
}

/// The gentle default for the top volume at a local hour.
pub fn default_max(hour: u32) -> u32 {
    match hour {
        7..=18 => 100,
        19 => 85,
        20 => 75,
        21 => 65,
        22 => 50,
        _ => 35,
    }
}

pub struct Habits {
    path: PathBuf,
    state: Mutex<State>,
}

impl Habits {
    pub fn open(path: PathBuf) -> Self {
        let state = std::fs::read_to_string(&path).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        Self { path, state: Mutex::new(state) }
    }

    fn save(&self, state: &State) {
        if let Ok(text) = serde_json::to_string_pretty(state)
            && let Err(e) = aureola_core::fs::atomic_write(&self.path, text.as_bytes())
        {
            tracing::warn!("could not save {}: {e}", self.path.display());
        }
    }

    /// The user set the volume to `level` at local `hour`: learned (a moving average, recent sets count
    /// more).
    pub fn record_volume(&self, hour: u32, level: u32) {
        let hour = (hour % 24) as usize;
        let mut state = self.state.lock().expect("habits lock");
        state.volume.resize(24, None);
        let level = level.min(100) as f32;
        state.volume[hour] = Some(match state.volume[hour] {
            Some(slot) => Slot { level: slot.level * 0.6 + level * 0.4, count: slot.count.saturating_add(1) },
            None => Slot { level, count: 1 },
        });
        self.save(&state);
    }

    /// The level "volume no máximo" means at local `hour`.
    pub fn max_volume(&self, hour: u32) -> (u32, Source) {
        let state = self.state.lock().expect("habits lock");
        match state.volume.get((hour % 24) as usize).copied().flatten() {
            Some(slot) if slot.count >= LEARN_AFTER => (slot.level.round().clamp(0.0, 100.0) as u32, Source::Learned),
            _ => (default_max(hour % 24), Source::Default),
        }
    }
}

/// What to say after "volume no máximo".
pub fn max_answer(level: u32, source: Source) -> String {
    match (level, source) {
        (100, _) => "Volume no máximo!".to_string(),
        (level, Source::Learned) => format!("Volume em {level}, do jeito que você costuma deixar a essa hora."),
        (level, Source::Default) => format!(
            "Volume em {level}: já está tarde, deixei num nível mais tranquilo. Se quiser mais alto, diga \"volume 100\" \
             que eu aprendo."
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_is_full_by_day_and_quieter_at_night() {
        assert_eq!(default_max(12), 100);
        assert_eq!(default_max(20), 75);
        assert_eq!(default_max(23), 35);
        assert_eq!(default_max(3), 35);
    }

    #[test]
    fn learns_the_level_kept_at_an_hour() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("habits.json");
        let habits = Habits::open(path.clone());
        assert_eq!(habits.max_volume(22), (50, Source::Default));
        habits.record_volume(22, 90);
        assert_eq!(habits.max_volume(22), (50, Source::Default), "once is not a habit yet");
        habits.record_volume(22, 90);
        assert_eq!(habits.max_volume(22), (90, Source::Learned));
        assert_eq!(Habits::open(path).max_volume(22), (90, Source::Learned), "kept across launches");
        assert_eq!(habits.max_volume(12), (100, Source::Default), "other hours keep the default");
    }

    #[test]
    fn answers() {
        assert_eq!(max_answer(100, Source::Default), "Volume no máximo!");
        assert!(max_answer(65, Source::Default).contains("mais tranquilo"));
        assert!(max_answer(80, Source::Learned).contains("costuma"));
    }
}
