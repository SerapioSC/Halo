//! What Aureola can do: the [`Tool`] trait, the [`Registry`] of tools, and the safety [`Tier`] of every
//! call, which the [`AskMode`] turns into a [`Decision`] (docs/IMPLEMENTATION_PLAN.md §13, §23).
//!
//! Every tool takes JSON arguments that are checked against a typed struct before anything runs
//! (unknown or missing fields are refused), and returns JSON that goes back to the model.

pub mod check;
pub mod code;
#[cfg(windows)]
pub mod desktop;
pub mod edit;
pub mod files;
pub mod git;
pub mod journal;
pub mod project;
#[cfg(windows)]
mod recycle;
pub mod safety;
pub mod shell;
#[cfg(windows)]
pub mod system;
pub mod util;

use std::collections::BTreeMap;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// How risky a call is. With the ask mode, decides whether Aureola asks first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Tier {
    /// Only looks (read files, list windows, read the screen).
    Read,
    /// Changes something that can be undone or is easy to redo (write a file, type, click).
    Write,
    /// Risky or reaches outside (run commands, delete, close apps, end processes, power).
    Danger,
    /// Done in the user's name (a message in a chat or mail app, a commit, a push): always asks.
    Message,
    /// Never (wipe disks, delete Windows' own folders, turn off security).
    Forbidden,
}

/// When Aureola asks before acting (`safety.ask` in the config).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AskMode {
    /// Acts without asking; only messages ask.
    #[default]
    Never,
    /// Asks before [`Tier::Danger`] steps too.
    Risky,
    /// Asks before anything that changes something.
    Always,
}

impl AskMode {
    /// `"never"`, `"risky"` or `"always"`; anything else is [`AskMode::Never`] (the config is
    /// already checked when it loads).
    pub fn parse(text: &str) -> Self {
        match text.trim().to_ascii_lowercase().as_str() {
            "risky" => Self::Risky,
            "always" => Self::Always,
            _ => Self::Never,
        }
    }
}

/// What the policy says about one call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    Allow,
    /// Ask the user first.
    Ask,
    Deny(String),
}

pub fn decide(tier: Tier, mode: AskMode) -> Decision {
    match (tier, mode) {
        (Tier::Read, _) | (Tier::Write, AskMode::Never | AskMode::Risky) | (Tier::Danger, AskMode::Never) => {
            Decision::Allow
        }
        (Tier::Write | Tier::Danger, _) | (Tier::Message, _) => Decision::Ask,
        (Tier::Forbidden, _) => Decision::Deny(
            "Aureola never does this (it could break Windows or lose data for good); tell the user to do it themselves \
             if they really mean it"
                .into(),
        ),
    }
}

/// What a tool gets besides its arguments.
#[derive(Debug, Clone)]
pub struct ToolCx {
    /// The user's profile folder; relative paths start here.
    pub home: PathBuf,
    /// Aureola's data folder: the undo journal and its backups live here.
    pub data_dir: PathBuf,
}

impl ToolCx {
    pub fn new(home: PathBuf, data_dir: PathBuf) -> Self {
        Self { home, data_dir }
    }

    /// The current user's profile folder, with Aureola's data in `data_dir`.
    pub fn for_current_user(data_dir: PathBuf) -> Self {
        Self::new(dirs::home_dir().unwrap_or_else(|| PathBuf::from(".")), data_dir)
    }

    pub fn journal(&self) -> journal::Journal {
        journal::Journal::new(&self.data_dir)
    }
}
/// A failed call. The message goes back to the model so it can correct itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolError(pub String);

impl std::fmt::Display for ToolError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ToolError {}

impl From<std::io::Error> for ToolError {
    fn from(e: std::io::Error) -> Self {
        Self(e.to_string())
    }
}

pub type ToolResult = Result<Value, ToolError>;

/// A tool's output may carry one picture under this key (see [`picture`]); the agent sends it to
/// the model with the result, as a picture, not as text.
pub const PICTURE: &str = "_picture";

/// The value for [`PICTURE`]: `data` is base64.
pub fn picture(mime_type: &str, data: String) -> Value {
    serde_json::json!({ "mime_type": mime_type, "data": data })
}

pub trait Tool: Send + Sync {
    /// `snake_case`, unique.
    fn name(&self) -> &'static str;
    /// What it does and when to use it, written for the model.
    fn description(&self) -> &'static str;
    /// JSON Schema of the arguments.
    fn schema(&self) -> Value;
    /// Risk of this particular call (may depend on the arguments).
    fn tier(&self, args: &Value) -> Tier;
    /// One short line saying what this call will do, for approvals and the timeline.
    fn describe(&self, args: &Value) -> String {
        args.to_string()
    }
    fn run(&self, args: Value, cx: ToolCx) -> BoxFuture<'_, ToolResult>;
}

/// Decodes arguments into the tool's own struct; mistakes become a message for the model.
pub fn parse_args<T: DeserializeOwned>(args: Value) -> Result<T, ToolError> {
    let args = if args.is_null() { Value::Object(Default::default()) } else { args };
    serde_json::from_value(args).map_err(|e| ToolError(format!("invalid arguments: {e}")))
}

/// Name, description and schema, for the model's tool list.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolSpec {
    pub name: &'static str,
    pub description: &'static str,
    pub schema: Value,
}

/// The tools the agent may call. Sorted by name, so the tool list sent to Gemini is identical from
/// one request to the next (which keeps the prompt cache warm).
#[derive(Clone, Default)]
pub struct Registry {
    tools: BTreeMap<&'static str, Arc<dyn Tool>>,
}

impl Registry {
    /// Everything Aureola can do: files (read, change, Recycle Bin, undo), PowerShell, and on Windows
    /// the desktop (windows, screen, mouse, keyboard) and the system (processes, power, volume,
    /// clipboard).
    pub fn builtin() -> Self {
        let mut registry = Self::default();
        registry.add(files::ListDir);
        registry.add(files::FindFiles);
        registry.add(files::ReadFile);
        registry.add(files::SearchText);
        registry.add(edit::WriteFile);
        registry.add(edit::MakeDir);
        registry.add(edit::CopyPath);
        registry.add(edit::MovePath);
        registry.add(edit::DeletePath);
        registry.add(edit::Undo);
        registry.add(code::EditFile);
        registry.add(git::Git);
        registry.add(check::RunCheck);
        registry.add(project::Project);
        registry.add(shell::RunShell);
        #[cfg(windows)]
        {
            registry.add(desktop::ListWindows);
            registry.add(desktop::Launch);
            registry.add(desktop::Window);
            registry.add(desktop::Screen);
            registry.add(desktop::Click);
            registry.add(desktop::TypeText);
            registry.add(desktop::PressKeys);
            registry.add(desktop::SetValue);
            registry.add(system::Processes);
            registry.add(system::Power);
            registry.add(system::Volume);
            registry.add(system::Media);
            registry.add(system::Clipboard);
        }
        registry
    }

    pub fn add(&mut self, tool: impl Tool + 'static) {
        self.add_shared(Arc::new(tool));
    }

    /// Adds a tool that lives outside this crate (the app's own browser, for one).
    pub fn add_shared(&mut self, tool: Arc<dyn Tool>) {
        self.tools.insert(tool.name(), tool);
    }

    pub fn get(&self, name: &str) -> Option<Arc<dyn Tool>> {
        self.tools.get(name).cloned()
    }

    pub fn specs(&self) -> Vec<ToolSpec> {
        self.tools
            .values()
            .map(|t| ToolSpec { name: t.name(), description: t.description(), schema: t.schema() })
            .collect()
    }

    pub fn names(&self) -> Vec<&'static str> {
        self.tools.keys().copied().collect()
    }
}

/// Where a helper agent works on its own (`research`): Aureola's browser gives each helper a tab of
/// its own in the background, with tools that act only there.
pub trait Workbench: Send + Sync {
    /// A fresh place for one helper.
    fn open(&self) -> BoxFuture<'_, Result<Bench, ToolError>>;
}

/// One helper's place: its tools, and what puts the place away when the helper is done.
pub struct Bench {
    pub tools: Registry,
    pub close: BoxFuture<'static, ()>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(windows)]
    fn builtin_tools_are_sorted_and_described() {
        let registry = Registry::builtin();
        assert_eq!(
            registry.names(),
            [
                "click",
                "clipboard",
                "copy_path",
                "delete_path",
                "edit_file",
                "find_files",
                "git",
                "launch",
                "list_dir",
                "list_windows",
                "make_dir",
                "media",
                "move_path",
                "power",
                "press_keys",
                "processes",
                "project",
                "read_file",
                "run_check",
                "run_shell",
                "screen",
                "search_text",
                "set_value",
                "type_text",
                "undo",
                "volume",
                "window",
                "write_file",
            ]
        );
        for spec in registry.specs() {
            assert!(!spec.description.is_empty());
            assert_eq!(spec.schema["type"], "object", "{}", spec.name);
        }
    }

    #[test]
    fn policy_by_tier_and_mode() {
        use AskMode::{Always, Never, Risky};
        for mode in [Never, Risky, Always] {
            assert_eq!(decide(Tier::Read, mode), Decision::Allow);
            assert_eq!(decide(Tier::Message, mode), Decision::Ask);
            assert!(matches!(decide(Tier::Forbidden, mode), Decision::Deny(_)));
        }
        assert_eq!(decide(Tier::Write, Never), Decision::Allow);
        assert_eq!(decide(Tier::Danger, Never), Decision::Allow);
        assert_eq!(decide(Tier::Write, Risky), Decision::Allow);
        assert_eq!(decide(Tier::Danger, Risky), Decision::Ask);
        assert_eq!(decide(Tier::Write, Always), Decision::Ask);
        assert_eq!(AskMode::parse(" Risky "), Risky);
        assert_eq!(AskMode::parse("whatever"), Never);
    }

    #[test]
    fn unknown_arguments_are_refused() {
        #[derive(Debug, Deserialize)]
        #[serde(deny_unknown_fields)]
        #[allow(dead_code)]
        struct Args {
            path: String,
        }
        let err = parse_args::<Args>(serde_json::json!({"path": "x", "rm": true})).unwrap_err();
        assert!(err.0.contains("unknown field"), "{err}");
        assert!(parse_args::<Args>(Value::Null).is_err());
    }
}
