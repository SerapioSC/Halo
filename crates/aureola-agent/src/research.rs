//! `research`: Aureola splits a piece of web research into independent tasks and hands each to a
//! helper, a small agent of its own (its own conversation with Gemini, low thinking, a few steps)
//! that works in its own background tab of Aureola's browser. The helpers run at the same time; only
//! their reports come back. The agent answers this call itself (it needs Gemini, the run's events
//! and its stop button); the tool here only gives the model its description.

use aureola_tools::{BoxFuture, Tier, Tool, ToolCx, ToolError, ToolResult, parse_args};
use serde::Deserialize;
use serde_json::{Value, json};

pub const NAME: &str = "research";
/// Helpers at most, for one call.
pub const MAX_TASKS: usize = 4;
/// Requests to Gemini one helper may make (the last one must be its report).
pub const HELPER_STEPS: u32 = 10;
/// How much of a report goes back (a report is meant to be short).
pub const REPORT_CHARS: usize = 4_000;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Args {
    pub tasks: Vec<String>,
}

impl Args {
    /// Checks and tidies the arguments: 1 to [`MAX_TASKS`] distinct, non-empty tasks.
    pub fn parse(args: Value) -> Result<Self, ToolError> {
        let args: Self = parse_args(args)?;
        let mut tasks: Vec<String> = Vec::new();
        for task in args.tasks {
            let task = task.trim().to_string();
            if !task.is_empty() && !tasks.contains(&task) {
                tasks.push(task);
            }
        }
        if tasks.is_empty() {
            return Err(ToolError("give at least one task".into()));
        }
        if tasks.len() > MAX_TASKS {
            return Err(ToolError(format!("give at most {MAX_TASKS} tasks; put related questions in the same task")));
        }
        Ok(Self { tasks })
    }
}

pub struct Research;

impl Tool for Research {
    fn name(&self) -> &'static str {
        NAME
    }

    fn description(&self) -> &'static str {
        "Web research by helpers working at the same time. Give 1-4 independent tasks; each goes to a helper with \
         its own tab of Aureola's browser (in the background; the user sees the tabs), which searches, reads a few \
         pages and comes back with a short report of the facts found, each with its source address. Write each task \
         so it stands on its own: what to find, where to look if a site matters, and what to report (e.g. \"Find \
         the current price of the iPhone 16 128 GB on amazon.com.br; report the price and the page address\"). Use \
         it to compare sites, gather facts from several sources or check something in more than one place; then \
         answer from the reports, with the sources. Helpers only read: they never sign in, fill forms, buy or send \
         anything."
    }

    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "tasks": {
                    "type": "array",
                    "items": {"type": "string"},
                    "minItems": 1,
                    "maxItems": MAX_TASKS,
                    "description": "One self-contained task per helper, in the user's language."
                }
            },
            "required": ["tasks"],
            "additionalProperties": false
        })
    }

    fn tier(&self, _args: &Value) -> Tier {
        Tier::Read
    }

    fn describe(&self, args: &Value) -> String {
        let count = args["tasks"].as_array().map_or(0, Vec::len);
        format!("research with {count} helper(s)")
    }

    fn run(&self, _args: Value, _cx: ToolCx) -> BoxFuture<'_, ToolResult> {
        Box::pin(async { Err(ToolError("research is answered by the agent".into())) })
    }
}

/// The helper's last words, trimmed to [`REPORT_CHARS`].
pub fn clip_report(text: &str) -> String {
    let text = text.trim();
    if text.chars().count() <= REPORT_CHARS {
        return text.to_string();
    }
    let mut clipped: String = text.chars().take(REPORT_CHARS).collect();
    clipped.push('…');
    clipped
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tasks_are_trimmed_deduplicated_and_capped() {
        let args = Args::parse(json!({"tasks": [" a ", "a", "", "b"]})).unwrap();
        assert_eq!(args.tasks, ["a", "b"]);
        assert!(Args::parse(json!({"tasks": []})).is_err());
        assert!(Args::parse(json!({"tasks": ["  "]})).is_err());
        assert!(Args::parse(json!({"tasks": ["1", "2", "3", "4", "5"]})).is_err());
        assert!(Args::parse(json!({"tasks": ["a"], "more": 1})).is_err());
    }

    #[test]
    fn long_reports_are_clipped() {
        assert_eq!(clip_report("  ok \n"), "ok");
        let long = "x".repeat(REPORT_CHARS + 10);
        assert_eq!(clip_report(&long).chars().count(), REPORT_CHARS + 1);
    }
}
