//! Other programs using Aureola's tools through its MCP server (Claude Code, for one): Aureola's browser,
//! desktop and screen, never its files or shell (the other agent has its own).
//!
//! Their calls show in Aureola's window as a conversation of their own ("Claude Code está usando o
//! Aureola"), one step per call, under the same rules as Aureola's own calls, a bit stricter: a risky
//! call ([`Tier::Danger`]) always asks the user. The stop button and the emergency stop end them.
//! A client's calls form one run until it is quiet for a minute or disconnects.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use aureola_gemini::FunctionCall;
use aureola_protocol::{Event, RunOutcome, TokenUsage};
use aureola_tools::{Decision, Tier, ToolError, ToolSpec, decide};
use serde_json::Value;

use crate::{Agent, Cancel, Settings, Stop, new_id, result_note};

/// What other programs may use.
pub const EXPOSED: &[&str] = &[
    "browser_open",
    "browser_read",
    "browser_click",
    "browser_type",
    "browser_press",
    "browser_scroll",
    "browser_back",
    "browser_tabs",
    "list_windows",
    "launch",
    "window",
    "screen",
    "click",
    "type_text",
    "press_keys",
    "set_value",
];

/// A client's run ends after this long without a call.
const IDLE: Duration = Duration::from_secs(60);

/// One client's current run.
pub(crate) struct ExternalRun {
    session_id: String,
    run_id: String,
    cancel: Cancel,
    last: Instant,
    /// Calls in progress.
    busy: u32,
    calls: u32,
}

/// Clients' runs and conversations, by client id.
#[derive(Default)]
pub(crate) struct Externals {
    runs: HashMap<u64, ExternalRun>,
    /// A client keeps its conversation across runs.
    sessions: HashMap<u64, String>,
}

impl Agent {
    /// The tools other programs may use, sorted by name.
    pub fn external_tools(&self) -> Vec<ToolSpec> {
        self.tools.specs().into_iter().filter(|spec| EXPOSED.contains(&spec.name)).collect()
    }

    /// Runs `name` for another program (`client` is its id on the gateway, `label` how the window
    /// names it). Errors are for the other program: refused, declined, stopped, or the tool's own.
    pub async fn call_external(
        self: &Arc<Self>,
        client: u64,
        label: &str,
        name: &str,
        args: Value,
        settings: &Settings,
    ) -> Result<Value, ToolError> {
        let tool = self
            .tools
            .get(name)
            .filter(|_| EXPOSED.contains(&name))
            .ok_or_else(|| ToolError(format!("Aureola does not offer a tool named {name:?}")))?;
        let args = if args.is_null() { Value::Object(Default::default()) } else { args };
        let (run_id, cancel) = self.external_run(client, label);
        let call_id = new_id("x");
        let summary = tool.describe(&args);
        self.emit(Event::ToolCallStarted {
            run_id: run_id.clone(),
            call_id: call_id.clone(),
            tool: name.to_string(),
            summary: summary.clone(),
            args: args.clone(),
        });

        let result = async {
            // Another program's risky steps always ask.
            let tier = tool.tier(&args);
            let decision = if tier == Tier::Danger { Decision::Ask } else { decide(tier, settings.ask) };
            match decision {
                Decision::Allow => {}
                Decision::Deny(reason) => return Err(ToolError(reason)),
                Decision::Ask => {
                    let call = FunctionCall {
                        name: name.to_string(),
                        args: args.clone(),
                        id: None,
                        other: Default::default(),
                    };
                    let approved = self
                        .ask(&run_id, &call_id, &call, &summary, &cancel)
                        .await
                        .map_err(|_| ToolError("the user stopped this in Aureola".into()))?;
                    if !approved {
                        return Err(ToolError("the user declined this action in Aureola; don't try it again".into()));
                    }
                }
            }
            tokio::select! {
                () = cancel.cancelled() => Err(ToolError("the user stopped this in Aureola".into())),
                result = tool.run(args.clone(), self.tool_cx.clone()) => result,
            }
        }
        .await;

        let (ok, note) = match &result {
            Ok(output) => (true, result_note(output)),
            Err(e) => (false, e.0.clone()),
        };
        self.emit(Event::ToolCallFinished {
            run_id: run_id.clone(),
            call_id,
            tool: name.to_string(),
            ok,
            summary: note,
        });
        self.external_call_done(client, &run_id);
        result
    }

    /// The client's run, started now if it has none (or the user stopped the last one).
    fn external_run(self: &Arc<Self>, client: u64, label: &str) -> (String, Cancel) {
        let mut externals = self.externals.lock().expect("externals lock");
        let stopped = externals.runs.get(&client).is_some_and(|run| run.cancel.is_cancelled());
        if stopped && let Some(run) = externals.runs.remove(&client) {
            self.finish_external(run, RunOutcome::Cancelled);
        }
        if let Some(run) = externals.runs.get_mut(&client) {
            run.busy += 1;
            run.calls += 1;
            run.last = Instant::now();
            return (run.run_id.clone(), run.cancel.clone());
        }
        let session_id = externals.sessions.entry(client).or_insert_with(|| new_id("s")).clone();
        let run = ExternalRun {
            session_id: session_id.clone(),
            run_id: new_id("r"),
            cancel: Cancel::default(),
            last: Instant::now(),
            busy: 1,
            calls: 1,
        };
        self.runs.lock().expect("runs lock").insert(run.run_id.clone(), run.cancel.clone());
        self.emit(Event::RunStarted {
            run_id: run.run_id.clone(),
            session_id,
            model: String::new(),
            text: format!("{label} está usando a Auréola"),
            client: Some(label.to_string()),
            files: Vec::new(),
        });
        tracing::info!(client, label, run_id = %run.run_id, "another program started using Aureola");
        let out = (run.run_id.clone(), run.cancel.clone());
        externals.runs.insert(client, run);
        out
    }

    /// A call ended: the run ends once the client has been quiet for [`IDLE`].
    fn external_call_done(self: &Arc<Self>, client: u64, run_id: &str) {
        {
            let mut externals = self.externals.lock().expect("externals lock");
            let Some(run) = externals.runs.get_mut(&client).filter(|run| run.run_id == run_id) else { return };
            run.busy = run.busy.saturating_sub(1);
            run.last = Instant::now();
        }
        let agent = Arc::downgrade(self);
        let run_id = run_id.to_string();
        tokio::spawn(async move {
            tokio::time::sleep(IDLE + Duration::from_millis(50)).await;
            let Some(agent) = agent.upgrade() else { return };
            let mut externals = agent.externals.lock().expect("externals lock");
            let quiet = externals
                .runs
                .get(&client)
                .is_some_and(|run| run.run_id == run_id && run.busy == 0 && run.last.elapsed() >= IDLE);
            if quiet && let Some(run) = externals.runs.remove(&client) {
                let outcome = if run.cancel.is_cancelled() { RunOutcome::Cancelled } else { RunOutcome::Done };
                agent.finish_external(run, outcome);
            }
        });
    }

    /// The client disconnected: its run ends and its conversation is forgotten.
    pub fn external_gone(&self, client: u64) {
        let mut externals = self.externals.lock().expect("externals lock");
        externals.sessions.remove(&client);
        if let Some(run) = externals.runs.remove(&client) {
            run.cancel.cancel();
            self.finish_external(run, RunOutcome::Done);
        }
    }

    fn finish_external(&self, run: ExternalRun, outcome: RunOutcome) {
        self.runs.lock().expect("runs lock").remove(&run.run_id);
        let message = (outcome == RunOutcome::Cancelled).then(|| Stop::cancelled().message);
        let today_usd = self.ledger.lock().expect("ledger lock").today().1.usd;
        tracing::info!(run_id = %run.run_id, calls = run.calls, ?outcome, "another program stopped using Aureola");
        self.emit(Event::RunFinished {
            run_id: run.run_id,
            session_id: run.session_id,
            outcome,
            message,
            steps: 0,
            usage: TokenUsage::default(),
            cost_usd: None,
            today_usd,
        });
    }
}
