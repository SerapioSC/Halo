//! The user's settings: one TOML file, loaded once, sanitized, saved atomically.
//!
//! The config never crashes Aureola: a missing file is created with defaults, missing keys get their
//! defaults, invalid values are replaced (and reported), and a file that does not parse is backed up
//! next to the original and replaced by defaults.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::fs::atomic_write;
use crate::{Error, Result};

pub const LOG_LEVELS: [&str; 5] = ["trace", "debug", "info", "warn", "error"];
pub const DEFAULT_GEMINI_MODEL: &str = "gemini-3.5-flash-lite";
/// Tried in this order when the main model is busy or out of quota. Each model has its own
/// free-tier quota (checked 2026-12-11: the Flash-Lites allow 500 requests a day, Flash 20),
/// and all of them accept `thinking_level = "minimal"` — models that do not are never put in
/// the default chain, because Aureola sends one thinking level to every model of a run.
pub const DEFAULT_FALLBACK_MODELS: [&str; 2] = ["gemini-3.6-flash", "gemini-3.1-flash-lite"];
/// Gemini `thinkingLevel` values. Which ones a model accepts varies (3.8 Flash: low, medium, high).
pub const THINKING_LEVELS: [&str; 5] = ["minimal", "low", "medium", "high", "xhigh"];

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub general: General,
    pub gateway: Gateway,
    pub gemini: Gemini,
    pub agent: Agent,
    pub hud: Hud,
    pub safety: Safety,
    pub voice: Voice,
    pub memory: Memory,
}

/// Dictation: you speak, and the words appear in the message box (the microphone button).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Voice {
    /// The language you speak, as a BCP-47 code ("pt-BR", "en-US"); empty: detected.
    pub language: String,
    /// One of [`VOICE_MODES`]:
    /// - "smart": punctuation, capitals and small fixes, and spoken edits ("apaga a última frase");
    /// - "verbatim": exactly the words said.
    pub mode: String,
    /// Your own words (names, slang, jargon) so they come out right. Added to Aureola's own list.
    pub vocabulary: Vec<String>,
    /// When Aureola says its answers out loud: one of [`SPEAK_MODES`].
    /// - "spoken": when you spoke your message (the microphone);
    /// - "always": every answer;
    /// - "off": never.
    pub speak: String,
    /// Gemini's voice for Aureola (female: "Kore", "Aoede", "Leda"…). If Gemini can't speak (no quota, no
    /// internet), Windows' own Portuguese voice does.
    pub speaker: String,
    /// The Gemini model that speaks.
    pub speech_model: String,
    /// Saying "Aureola" starts listening, without a click (heard on this PC by Windows' own speech
    /// recognition; nothing leaves it until Aureola hears its name). Also a button in the title bar.
    pub wake: bool,
    /// After a spoken answer, Aureola listens a few seconds more for what you say next.
    pub follow_up: bool,
}

pub const VOICE_MODES: [&str; 2] = ["smart", "verbatim"];
pub const SPEAK_MODES: [&str; 3] = ["spoken", "always", "off"];
pub const DEFAULT_SPEAKER: &str = "Kore";
pub const DEFAULT_SPEECH_MODEL: &str = "gemini-3.8-flash-tts";

impl Default for Voice {
    fn default() -> Self {
        Self {
            language: "pt-BR".into(),
            mode: "smart".into(),
            vocabulary: Vec::new(),
            speak: "spoken".into(),
            speaker: DEFAULT_SPEAKER.into(),
            speech_model: DEFAULT_SPEECH_MODEL.into(),
            wake: true,
            follow_up: true,
        }
    }
}

/// Aureola's long memory: an Obsidian vault (a folder of Markdown notes).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Memory {
    /// The vault's folder. Empty: the vault named "Aureola Vault" that Obsidian knows, else
    /// Documents\Aureola Vault (created).
    pub vault: String,
    /// Every message and answer goes into the vault's diary (`Conversas\`).
    pub diary: bool,
}

impl Default for Memory {
    fn default() -> Self {
        Self { vault: String::new(), diary: true }
    }
}

/// Aureola's window.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Hud {
    /// Global hotkey that brings Aureola's window to the front while Aureola is open (and minimizes it
    /// when it is already in front), e.g. "Alt+Shift+Space" or "Ctrl+Shift+H"; "off" for none. Read when
    /// Aureola starts.
    pub hotkey: String,
    /// Global hotkey "olha minha tela": a picture of the screen goes into the message box and Aureola
    /// comes to the front; "off" for none. Read when Aureola starts.
    pub look_hotkey: String,
}

/// The "olha minha tela" hotkey unless set.
pub const DEFAULT_LOOK_HOTKEY: &str = "Ctrl+Alt+S";

impl Default for Hud {
    fn default() -> Self {
        Self { hotkey: crate::hotkey::DEFAULT_HUD_HOTKEY.into(), look_hotkey: DEFAULT_LOOK_HOTKEY.into() }
    }
}

/// How freely Aureola acts on the PC.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Safety {
    /// When Aureola asks before a tool call: one of [`ASK_MODES`].
    /// - "never": it acts without asking (deletions still go to the Recycle Bin and can be undone);
    /// - "risky": it asks before risky steps (run commands, delete, close apps, power);
    /// - "always": it asks before anything that changes something.
    ///
    /// Whatever the mode, sending a message in a chat or mail app asks first, and a few things are
    /// never done (wiping disks, deleting Windows' own folders).
    pub ask: String,
    /// Global hotkey that stops everything Aureola is doing; "off" for none. Read when Aureola starts.
    pub stop_hotkey: String,
}

pub const ASK_MODES: [&str; 3] = ["never", "risky", "always"];
pub const DEFAULT_STOP_HOTKEY: &str = "Ctrl+Alt+Backspace";

impl Default for Safety {
    fn default() -> Self {
        Self { ask: "never".into(), stop_hotkey: DEFAULT_STOP_HOTKEY.into() }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct General {
    /// One of [`LOG_LEVELS`]. The `AUREOLA_LOG` environment variable overrides it.
    pub log_level: String,
}

impl Default for General {
    fn default() -> Self {
        Self { log_level: "info".into() }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Gateway {
    /// Local port for clients (HUD, CLI, voice). `0` lets Windows pick a free one; clients find it
    /// in `run\gateway.json` either way.
    pub port: u16,
}

/// Aureola uses Google Gemini only (see docs/IMPLEMENTATION_PLAN.md §6). The API key is not stored
/// here: it lives in Windows Credential Manager.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Gemini {
    /// The model Aureola uses when it can.
    pub model: String,
    /// Models Aureola switches to, in order, while `model` is busy (503) or out of quota (429).
    /// Empty: `model` only.
    pub fallback_models: Vec<String>,
    /// How hard the model thinks: one of [`THINKING_LEVELS`]. Higher costs more (thinking tokens
    /// are billed as output) and answers later.
    pub thinking_level: String,
}

impl Default for Gemini {
    fn default() -> Self {
        Self {
            model: DEFAULT_GEMINI_MODEL.into(),
            fallback_models: DEFAULT_FALLBACK_MODELS.map(String::from).to_vec(),
            thinking_level: "minimal".into(),
        }
    }
}

/// Limits for the agent loop.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Agent {
    /// Model calls one request may make before Aureola stops it.
    pub max_steps: u32,
    /// A request stops once its estimated cost passes this (US$).
    pub max_cost_per_run_usd: f64,
    /// No new request starts once today's estimated cost passes this (US$).
    pub max_cost_per_day_usd: f64,
}

impl Default for Agent {
    fn default() -> Self {
        Self { max_steps: 60, max_cost_per_run_usd: 0.50, max_cost_per_day_usd: 3.00 }
    }
}

impl Config {
    /// Replaces invalid values with defaults and describes each fix.
    pub fn sanitize(&mut self) -> Vec<String> {
        let mut fixes = Vec::new();

        let level = self.general.log_level.trim().to_ascii_lowercase();
        if LOG_LEVELS.contains(&level.as_str()) {
            self.general.log_level = level;
        } else {
            fixes.push(format!(
                "general.log_level {:?} is not one of {LOG_LEVELS:?}; using \"info\"",
                self.general.log_level
            ));
            self.general.log_level = General::default().log_level;
        }

        let model = self.gemini.model.trim();
        if model.is_empty() {
            fixes.push(format!("gemini.model is empty; using {DEFAULT_GEMINI_MODEL:?}"));
            self.gemini.model = DEFAULT_GEMINI_MODEL.into();
        } else if model.len() != self.gemini.model.len() {
            self.gemini.model = model.to_string();
        }
        // Fallbacks: trimmed, no blanks, no repeats, never the main model again.
        let mut fallbacks: Vec<String> = Vec::new();
        for name in &self.gemini.fallback_models {
            let name = name.trim();
            if !name.is_empty() && name != self.gemini.model && !fallbacks.iter().any(|f| f == name) {
                fallbacks.push(name.to_string());
            }
        }
        self.gemini.fallback_models = fallbacks;

        let thinking = self.gemini.thinking_level.trim().to_ascii_lowercase();
        if THINKING_LEVELS.contains(&thinking.as_str()) {
            self.gemini.thinking_level = thinking;
        } else {
            fixes.push(format!(
                "gemini.thinking_level {:?} is not one of {THINKING_LEVELS:?}; using {:?}",
                self.gemini.thinking_level,
                Gemini::default().thinking_level
            ));
            self.gemini.thinking_level = Gemini::default().thinking_level;
        }

        let defaults = Agent::default();
        if self.agent.max_steps == 0 || self.agent.max_steps > 200 {
            fixes.push(format!(
                "agent.max_steps {} is not in 1..=200; using {}",
                self.agent.max_steps, defaults.max_steps
            ));
            self.agent.max_steps = defaults.max_steps;
        }
        for (name, value, default) in [
            ("max_cost_per_run_usd", &mut self.agent.max_cost_per_run_usd, defaults.max_cost_per_run_usd),
            ("max_cost_per_day_usd", &mut self.agent.max_cost_per_day_usd, defaults.max_cost_per_day_usd),
        ] {
            if !value.is_finite() || *value <= 0.0 {
                fixes.push(format!("agent.{name} {value} must be a positive number; using {default}"));
                *value = default;
            }
        }

        let ask = self.safety.ask.trim().to_ascii_lowercase();
        if ASK_MODES.contains(&ask.as_str()) {
            self.safety.ask = ask;
        } else {
            fixes.push(format!("safety.ask {:?} is not one of {ASK_MODES:?}; using \"never\"", self.safety.ask));
            self.safety.ask = Safety::default().ask;
        }
        match crate::hotkey::parse(&self.safety.stop_hotkey) {
            Ok(Some(hotkey)) => self.safety.stop_hotkey = crate::hotkey::format(&hotkey),
            Ok(None) => self.safety.stop_hotkey = "off".into(),
            Err(e) => {
                fixes.push(format!("safety.stop_hotkey: {e}; using {DEFAULT_STOP_HOTKEY:?}"));
                self.safety.stop_hotkey = DEFAULT_STOP_HOTKEY.into();
            }
        }

        let mode = self.voice.mode.trim().to_ascii_lowercase();
        if VOICE_MODES.contains(&mode.as_str()) {
            self.voice.mode = mode;
        } else {
            fixes.push(format!("voice.mode {:?} is not one of {VOICE_MODES:?}; using \"smart\"", self.voice.mode));
            self.voice.mode = Voice::default().mode;
        }
        self.voice.language = self.voice.language.trim().to_string();
        let mut words: Vec<String> = Vec::new();
        for word in &self.voice.vocabulary {
            let word = word.trim();
            if !word.is_empty() && !words.iter().any(|w| w.eq_ignore_ascii_case(word)) {
                words.push(word.to_string());
            }
        }
        self.voice.vocabulary = words;
        let speak = self.voice.speak.trim().to_ascii_lowercase();
        if SPEAK_MODES.contains(&speak.as_str()) {
            self.voice.speak = speak;
        } else {
            fixes.push(format!("voice.speak {:?} is not one of {SPEAK_MODES:?}; using \"spoken\"", self.voice.speak));
            self.voice.speak = Voice::default().speak;
        }
        for (name, value, default) in [
            ("speaker", &mut self.voice.speaker, DEFAULT_SPEAKER),
            ("speech_model", &mut self.voice.speech_model, DEFAULT_SPEECH_MODEL),
        ] {
            let trimmed = value.trim();
            if trimmed.is_empty() || !trimmed.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_'))
            {
                fixes.push(format!("voice.{name} {value:?} is not a name; using {default:?}"));
                *value = default.into();
            } else if trimmed.len() != value.len() {
                *value = trimmed.to_string();
            }
        }
        self.memory.vault = self.memory.vault.trim().to_string();

        match crate::hotkey::parse(&self.hud.hotkey) {
            Ok(Some(hotkey)) => self.hud.hotkey = crate::hotkey::format(&hotkey),
            Ok(None) => self.hud.hotkey = "off".into(),
            Err(e) => {
                fixes.push(format!("hud.hotkey: {e}; using {:?}", crate::hotkey::DEFAULT_HUD_HOTKEY));
                self.hud.hotkey = Hud::default().hotkey;
            }
        }
        match crate::hotkey::parse(&self.hud.look_hotkey) {
            Ok(Some(hotkey)) => self.hud.look_hotkey = crate::hotkey::format(&hotkey),
            Ok(None) => self.hud.look_hotkey = "off".into(),
            Err(e) => {
                fixes.push(format!("hud.look_hotkey: {e}; using {DEFAULT_LOOK_HOTKEY:?}"));
                self.hud.look_hotkey = DEFAULT_LOOK_HOTKEY.into();
            }
        }

        fixes
    }
}

/// What happened while loading the config, for the log.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct LoadReport {
    /// The file did not exist and was created with defaults.
    pub created: bool,
    /// The file did not parse; it was moved here and replaced by defaults.
    pub backed_up_to: Option<PathBuf>,
    /// Values that were invalid and replaced.
    pub fixes: Vec<String>,
}

/// Owns the config file. Load once with [`ConfigStore::open`], change with [`ConfigStore::update`].
#[derive(Debug)]
pub struct ConfigStore {
    path: PathBuf,
    config: Config,
}

impl ConfigStore {
    pub fn open(path: impl Into<PathBuf>) -> Result<(Self, LoadReport)> {
        let path = path.into();
        let mut report = LoadReport::default();

        let mut config = match std::fs::read_to_string(&path) {
            Ok(text) => match toml::from_str::<Config>(&text) {
                Ok(config) => config,
                Err(_) => {
                    report.backed_up_to = Some(back_up_corrupt(&path)?);
                    Config::default()
                }
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                report.created = true;
                Config::default()
            }
            Err(e) => return Err(Error::io("reading", path, e)),
        };

        report.fixes = config.sanitize();
        let store = Self { path, config };
        if report.created || report.backed_up_to.is_some() || !report.fixes.is_empty() {
            store.save()?;
        }
        Ok((store, report))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn get(&self) -> &Config {
        &self.config
    }

    /// Applies `change`, sanitizes and saves. Returns the fixes sanitizing had to make.
    pub fn update(&mut self, change: impl FnOnce(&mut Config)) -> Result<Vec<String>> {
        let mut next = self.config.clone();
        change(&mut next);
        let fixes = next.sanitize();
        self.config = next;
        self.save()?;
        Ok(fixes)
    }

    pub fn save(&self) -> Result<()> {
        let text = toml::to_string_pretty(&self.config)?;
        atomic_write(&self.path, text.as_bytes())
    }
}

fn back_up_corrupt(path: &Path) -> Result<PathBuf> {
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(format!(".corrupt-{stamp}"));
    let backup = path.with_file_name(name);
    std::fs::rename(path, &backup).map_err(|e| Error::io("backing up", path, e))?;
    Ok(backup)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_config() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        (dir, path)
    }

    #[test]
    fn missing_file_is_created_with_defaults() {
        let (_dir, path) = temp_config();
        let (store, report) = ConfigStore::open(&path).unwrap();
        assert!(report.created);
        assert_eq!(store.get(), &Config::default());
        assert_eq!(store.get().gemini.model, DEFAULT_GEMINI_MODEL);
        assert!(path.exists());
    }

    #[test]
    fn saved_values_survive_a_reload() {
        let (_dir, path) = temp_config();
        let (mut store, _) = ConfigStore::open(&path).unwrap();
        store
            .update(|c| {
                c.gateway.port = 47_610;
                c.general.log_level = "debug".into();
            })
            .unwrap();

        let (reloaded, report) = ConfigStore::open(&path).unwrap();
        assert_eq!(report, LoadReport::default());
        assert_eq!(reloaded.get().gateway.port, 47_610);
        assert_eq!(reloaded.get().general.log_level, "debug");
    }

    #[test]
    fn missing_keys_get_defaults() {
        let (_dir, path) = temp_config();
        std::fs::write(&path, "[gateway]\nport = 5000\n").unwrap();
        let (store, report) = ConfigStore::open(&path).unwrap();
        assert!(!report.created);
        assert_eq!(store.get().gateway.port, 5000);
        assert_eq!(store.get().general.log_level, "info");
        assert_eq!(store.get().gemini.model, DEFAULT_GEMINI_MODEL);
    }

    #[test]
    fn corrupt_file_is_backed_up_and_replaced() {
        let (dir, path) = temp_config();
        std::fs::write(&path, "this is = = not toml [").unwrap();

        let (store, report) = ConfigStore::open(&path).unwrap();
        let backup = report.backed_up_to.expect("backup path");
        assert!(backup.starts_with(dir.path()));
        assert_eq!(std::fs::read_to_string(&backup).unwrap(), "this is = = not toml [");
        assert_eq!(store.get(), &Config::default());
        // The replacement on disk parses again.
        assert!(toml::from_str::<Config>(&std::fs::read_to_string(&path).unwrap()).is_ok());
    }

    #[test]
    fn invalid_values_are_fixed_and_reported() {
        let (_dir, path) = temp_config();
        std::fs::write(&path, "[general]\nlog_level = \"LOUD\"\n[gemini]\nmodel = \"  \"\n").unwrap();

        let (store, report) = ConfigStore::open(&path).unwrap();
        assert_eq!(report.fixes.len(), 2, "{:?}", report.fixes);
        assert_eq!(store.get().general.log_level, "info");
        assert_eq!(store.get().gemini.model, DEFAULT_GEMINI_MODEL);
    }

    #[test]
    fn agent_limits_are_checked() {
        let (_dir, path) = temp_config();
        std::fs::write(
            &path,
            "[gemini]\nthinking_level = \"HIGH\"\n[agent]\nmax_steps = 0\nmax_cost_per_run_usd = -1.0\n",
        )
        .unwrap();
        let (store, report) = ConfigStore::open(&path).unwrap();
        assert_eq!(report.fixes.len(), 2, "{:?}", report.fixes);
        assert_eq!(store.get().gemini.thinking_level, "high");
        assert_eq!(store.get().agent, Agent::default());
    }

    #[test]
    fn hud_hotkey_is_normalized_or_replaced() {
        let mut c = Config::default();
        assert_eq!(c.hud.hotkey, "Alt+Shift+Space");
        c.hud.hotkey = "shift+ctrl+h".into();
        assert!(c.sanitize().is_empty());
        assert_eq!(c.hud.hotkey, "Ctrl+Shift+H");
        c.hud.hotkey = "OFF".into();
        assert!(c.sanitize().is_empty());
        assert_eq!(c.hud.hotkey, "off");
        c.hud.hotkey = "Space".into();
        assert_eq!(c.sanitize().len(), 1);
        assert_eq!(c.hud.hotkey, "Alt+Shift+Space");
    }

    #[test]
    fn fallback_models_default_and_are_cleaned() {
        let (_dir, path) = temp_config();
        // An older config without the key gets the default fallbacks.
        std::fs::write(&path, "[gemini]\nmodel = \"gemini-3.8-flash\"\n").unwrap();
        let (store, _) = ConfigStore::open(&path).unwrap();
        assert_eq!(store.get().gemini.fallback_models, DEFAULT_FALLBACK_MODELS);

        let mut c = Config::default();
        c.gemini.fallback_models =
            vec![" gemini-3.6-flash ".into(), String::new(), "gemini-3.5-flash-lite".into(), "gemini-3.6-flash".into()];
        assert!(c.sanitize().is_empty());
        assert_eq!(c.gemini.fallback_models, ["gemini-3.6-flash"]);
    }

    #[test]
    fn log_level_is_normalized() {
        let mut c = Config::default();
        c.general.log_level = " WARN ".into();
        assert!(c.sanitize().is_empty());
        assert_eq!(c.general.log_level, "warn");
    }
}
