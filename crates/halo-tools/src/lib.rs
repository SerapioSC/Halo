//! What Halo can do: the [`Tool`] trait, the [`Registry`] of tools, and the safety [`Tier`] of every
//! call (docs/IMPLEMENTATION_PLAN.md §13).
//!
//! Every tool takes JSON arguments that are checked against a typed struct before anything runs
//! (unknown or missing fields are refused), and returns JSON that goes back to the model.

pub mod files;
pub mod shell;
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

/// How risky a call is. Decides whether Halo asks first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Tier {
    /// T0: only looks (read files, list folders, search).
    Read,
    /// T1: changes something that can be undone.
    Write,
    /// T2: destructive or reaches outside (run commands, delete, send, install).
    Danger,
    /// T3: never (passwords, payments, disabling security).
    Forbidden,
}

/// What the policy says about one call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    Allow,
    /// Ask the user first.
    Ask,
    Deny(String),
}

/// Ask mode (the default): reads run freely; anything that changes or reaches outside asks.
pub fn decide(tier: Tier) -> Decision {
    match tier {
        Tier::Read => Decision::Allow,
        Tier::Write | Tier::Danger => Decision::Ask,
        Tier::Forbidden => Decision::Deny("Halo never does this; do it yourself".into()),
    }
}

/// What a tool gets besides its arguments.
#[derive(Debug, Clone)]
pub struct ToolCx {
    /// The user's profile folder; relative paths start here.
    pub home: PathBuf,
}

impl ToolCx {
    pub fn for_current_user() -> Self {
        Self { home: dirs::home_dir().unwrap_or_else(|| PathBuf::from(".")) }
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
    /// Phase 1 set: files (list, find, read, search) and PowerShell (asks first).
    pub fn builtin() -> Self {
        let mut registry = Self::default();
        registry.add(files::ListDir);
        registry.add(files::FindFiles);
        registry.add(files::ReadFile);
        registry.add(files::SearchText);
        registry.add(shell::RunShell);
        registry
    }

    pub fn add(&mut self, tool: impl Tool + 'static) {
        self.tools.insert(tool.name(), Arc::new(tool));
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_tools_are_sorted_and_described() {
        let registry = Registry::builtin();
        assert_eq!(registry.names(), ["find_files", "list_dir", "read_file", "run_shell", "search_text"]);
        for spec in registry.specs() {
            assert!(!spec.description.is_empty());
            assert_eq!(spec.schema["type"], "object", "{}", spec.name);
        }
    }

    #[test]
    fn policy_by_tier() {
        assert_eq!(decide(Tier::Read), Decision::Allow);
        assert_eq!(decide(Tier::Write), Decision::Ask);
        assert_eq!(decide(Tier::Danger), Decision::Ask);
        assert!(matches!(decide(Tier::Forbidden), Decision::Deny(_)));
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
