//! The agent loop (docs/IMPLEMENTATION_PLAN.md §5).
//!
//! One run = one user message, worked on until the model answers without calling a tool:
//! 1. send the conversation, the stable system instruction and the sorted tool list to Gemini;
//! 2. stream the answer, forwarding text as it arrives and keeping every part (thought
//!    signatures included) exactly as received;
//! 3. for each function call: check the arguments, ask the policy, ask the user when the tool is
//!    risky, then run all approved calls **in parallel** and send all results back together;
//! 4. repeat, until the answer, a step/cost limit, an error or a cancel.
//!
//! Rate limits and overloads are retried with backoff (Gemini's suggested delay first). Every run
//! is written to the session log and its estimated cost to the day's ledger.

pub mod ledger;
pub mod prompt;
pub mod session;
pub mod support;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use halo_gemini::{
    Content, FunctionCall, FunctionCallingConfig, FunctionDeclaration, FunctionResponse, GeminiClient, GeminiError,
    GenerateContentRequest, GenerationConfig, Part, Price, ResponseStream, ThinkingConfig, ToolConfig, UsageMetadata,
    append_part, cost_usd, price_for,
};
use halo_protocol::methods::{CostSummary, PriceInfo};
use halo_protocol::{Event, RunOutcome, TokenUsage};
use halo_tools::{AskMode, Decision, Registry, ToolCx, ToolError, decide};
use serde_json::{Value, json};
use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard};

use crate::ledger::Ledger;
use crate::session::Session;
pub use crate::support::{Approvals, Cancel, new_id};

/// Tries after the first one when Gemini is rate-limited or busy.
const MAX_RETRIES: u32 = 4;
/// Longest wait between two tries.
const MAX_RETRY_DELAY: Duration = Duration::from_secs(60);
/// An approval nobody answers is a "no" after this long.
const APPROVAL_TIMEOUT: Duration = Duration::from_secs(10 * 60);

/// Where the Gemini API key comes from (Credential Manager in the daemon, a fixed value in tests).
pub type KeyProvider = Arc<dyn Fn() -> std::io::Result<Option<String>> + Send + Sync>;
/// Where events go (the daemon's event bus).
pub type EventSink = Arc<dyn Fn(Event) + Send + Sync>;

/// Settings for one run, read from the config when the message is sent.
#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    pub model: String,
    pub thinking_level: String,
    pub max_steps: u32,
    pub max_cost_per_run_usd: f64,
    pub max_cost_per_day_usd: f64,
    /// When to ask before a tool call (`safety.ask`).
    pub ask: AskMode,
}

impl Settings {
    pub fn from_config(config: &halo_core::Config) -> Self {
        Self {
            model: config.gemini.model.clone(),
            thinking_level: config.gemini.thinking_level.clone(),
            max_steps: config.agent.max_steps,
            max_cost_per_run_usd: config.agent.max_cost_per_run_usd,
            max_cost_per_day_usd: config.agent.max_cost_per_day_usd,
            ask: AskMode::parse(&config.safety.ask),
        }
    }
}

pub struct AgentOptions {
    /// [`halo_gemini::DEFAULT_BASE_URL`], or a fake server in tests.
    pub gemini_base_url: String,
    /// `costs.json` and `sessions\` live here.
    pub data_dir: PathBuf,
    pub tools: Registry,
    pub tool_cx: ToolCx,
    pub key: KeyProvider,
    pub events: EventSink,
}

#[derive(Debug, thiserror::Error)]
pub enum SendError {
    #[error("the message is empty")]
    Empty,
    #[error("unknown conversation {0:?} (the daemon may have restarted; start a new one)")]
    UnknownSession(String),
    #[error("Halo is still working on the previous message in this conversation")]
    Busy,
    #[error(
        "today's budget is used up (≈US${spent:.2} of US${limit:.2}); raise agent.max_cost_per_day_usd in the \
         config or wait for the next day (UTC)"
    )]
    DailyBudget { spent: f64, limit: f64 },
}

pub struct Agent {
    gemini: GeminiClient,
    tools: Registry,
    tool_cx: ToolCx,
    key: KeyProvider,
    sink: EventSink,
    system_instruction: String,
    sessions_dir: PathBuf,
    sessions: Mutex<HashMap<String, Arc<AsyncMutex<Session>>>>,
    runs: Mutex<HashMap<String, Cancel>>,
    approvals: Approvals,
    ledger: Mutex<Ledger>,
}

/// Why a run ended early.
struct Stop {
    outcome: RunOutcome,
    message: String,
}

impl Stop {
    fn failed(message: impl Into<String>) -> Self {
        Self { outcome: RunOutcome::Failed, message: message.into() }
    }

    fn limit(message: impl Into<String>) -> Self {
        Self { outcome: RunOutcome::Limit, message: message.into() }
    }

    fn cancelled() -> Self {
        Self { outcome: RunOutcome::Cancelled, message: "stopped by the user".into() }
    }
}

/// Running totals of one run.
struct Tally {
    steps: u32,
    usage: TokenUsage,
    cost: f64,
    price: Option<Price>,
}

impl Tally {
    fn add(&mut self, usage: &UsageMetadata) {
        self.usage.add(TokenUsage {
            input: usage.prompt_token_count + usage.tool_use_prompt_token_count,
            cached: usage.cached_content_token_count,
            output: usage.candidates_token_count,
            thoughts: usage.thoughts_token_count,
        });
        if let Some(price) = self.price {
            self.cost += cost_usd(price, usage);
        }
    }
}

enum Plan {
    Run(Arc<dyn halo_tools::Tool>),
    Refuse(String),
}

impl Agent {
    pub fn new(options: AgentOptions) -> Result<Arc<Self>, GeminiError> {
        let folders = prompt::known_folders(&options.tool_cx.home);
        Ok(Arc::new(Self {
            gemini: GeminiClient::new(options.gemini_base_url)?,
            tools: options.tools,
            tool_cx: options.tool_cx,
            key: options.key,
            sink: options.events,
            system_instruction: prompt::system_instruction(&folders),
            sessions_dir: options.data_dir.join("sessions"),
            sessions: Mutex::default(),
            runs: Mutex::default(),
            approvals: Approvals::default(),
            ledger: Mutex::new(Ledger::open(options.data_dir.join("costs.json"))),
        }))
    }

    /// Starts a run for `text`. Returns `(session_id, run_id)` at once; the work happens in the
    /// background and reports through events.
    pub fn send(
        self: &Arc<Self>,
        session_id: Option<String>,
        text: &str,
        settings: Settings,
    ) -> Result<(String, String), SendError> {
        let text = text.trim().to_string();
        if text.is_empty() {
            return Err(SendError::Empty);
        }
        let (_, today) = self.ledger.lock().expect("ledger lock").today();
        if today.usd >= settings.max_cost_per_day_usd {
            return Err(SendError::DailyBudget { spent: today.usd, limit: settings.max_cost_per_day_usd });
        }

        let session = {
            let mut sessions = self.sessions.lock().expect("sessions lock");
            match session_id {
                Some(id) => sessions.get(&id).cloned().ok_or(SendError::UnknownSession(id))?,
                None => {
                    let id = new_id("s");
                    let session = Arc::new(AsyncMutex::new(Session::new(id.clone(), Some(self.sessions_dir.clone()))));
                    sessions.insert(id, session.clone());
                    session
                }
            }
        };
        let session = session.try_lock_owned().map_err(|_| SendError::Busy)?;
        let session_id = session.id.clone();
        let run_id = new_id("r");
        let cancel = Cancel::default();
        self.runs.lock().expect("runs lock").insert(run_id.clone(), cancel.clone());

        let agent = self.clone();
        let id = run_id.clone();
        tokio::spawn(async move { agent.run(session, id, text, settings, cancel).await });
        Ok((session_id, run_id))
    }

    /// The user's answer to an approval. `false` when it was not waiting (already answered…).
    pub fn respond_approval(&self, approval_id: &str, approved: bool) -> bool {
        self.approvals.respond(approval_id, approved)
    }

    /// Stops a run. `false` when it is not running.
    pub fn cancel(&self, run_id: &str) -> bool {
        self.runs.lock().expect("runs lock").get(run_id).map(Cancel::cancel).is_some()
    }

    /// Stops every run (daemon shutdown).
    pub fn cancel_all(&self) {
        for cancel in self.runs.lock().expect("runs lock").values() {
            cancel.cancel();
        }
    }

    pub fn cost_summary(&self, settings: &Settings) -> CostSummary {
        let (day, today) = self.ledger.lock().expect("ledger lock").today();
        CostSummary {
            day,
            today_usd: today.usd,
            today_runs: today.runs,
            max_per_run_usd: settings.max_cost_per_run_usd,
            max_per_day_usd: settings.max_cost_per_day_usd,
            model: settings.model.clone(),
            price: price_for(&settings.model, SystemTime::now()).map(|p| PriceInfo {
                input: p.input,
                output: p.output,
                cached_input: p.cached_input,
            }),
        }
    }

    fn emit(&self, event: Event) {
        (self.sink)(event);
    }

    async fn run(
        self: Arc<Self>,
        mut session: OwnedMutexGuard<Session>,
        run_id: String,
        text: String,
        settings: Settings,
        cancel: Cancel,
    ) {
        let session_id = session.id.clone();
        self.emit(Event::RunStarted {
            run_id: run_id.clone(),
            session_id: session_id.clone(),
            model: settings.model.clone(),
            text: text.clone(),
        });
        tracing::info!(%run_id, %session_id, model = %settings.model, "run started");

        let len_before = session.history.len();
        let mut tally = Tally {
            steps: 0,
            usage: TokenUsage::default(),
            cost: 0.0,
            price: price_for(&settings.model, SystemTime::now()),
        };
        let result = self.steps(&mut session, &run_id, &text, &settings, &cancel, &mut tally).await;
        let (outcome, message) = match result {
            Ok(note) => (RunOutcome::Done, note),
            Err(stop) => {
                session.repair(len_before, &stop.message);
                (stop.outcome, Some(stop.message))
            }
        };

        let cost_usd = tally.price.map(|_| tally.cost);
        // Only runs that reached Gemini count as requests.
        let today_usd = {
            let mut ledger = self.ledger.lock().expect("ledger lock");
            if tally.steps > 0 { ledger.add_run(tally.cost) } else { ledger.today().1.usd }
        };
        session.record(
            "run",
            json!({"run_id": run_id, "outcome": outcome, "message": message, "steps": tally.steps,
                   "usage": tally.usage, "cost_usd": cost_usd, "model": settings.model}),
        );
        tracing::info!(%run_id, ?outcome, steps = tally.steps, cost_usd = tally.cost, message = message.as_deref().unwrap_or(""), "run finished");
        // Free the conversation before announcing the end, so the next message is never "busy".
        drop(session);
        self.runs.lock().expect("runs lock").remove(&run_id);
        self.emit(Event::RunFinished {
            run_id,
            session_id,
            outcome,
            message,
            steps: tally.steps,
            usage: tally.usage,
            cost_usd,
            today_usd,
        });
    }

    /// The loop. `Ok(note)` when the model answered (with an optional remark, e.g. a cut answer).
    async fn steps(
        &self,
        session: &mut Session,
        run_id: &str,
        text: &str,
        settings: &Settings,
        cancel: &Cancel,
        tally: &mut Tally,
    ) -> Result<Option<String>, Stop> {
        let key = match (self.key)() {
            Ok(Some(key)) => key,
            Ok(None) => {
                return Err(Stop::failed(
                    "no Gemini API key yet: get one at https://aistudio.google.com/apikey and run `halo key set`",
                ));
            }
            Err(e) => return Err(Stop::failed(format!("could not read the Gemini API key: {e}"))),
        };

        let now = halo_core::time::utc_datetime(SystemTime::now());
        session.push(Content::user(vec![Part::text(text), Part::text(format!("[current time: {now} UTC]"))]));

        loop {
            if tally.steps >= settings.max_steps {
                return Err(Stop::limit(format!(
                    "stopped after {} model calls (agent.max_steps in the config)",
                    settings.max_steps
                )));
            }
            if tally.cost >= settings.max_cost_per_run_usd {
                return Err(Stop::limit(format!(
                    "stopped at ≈US${:.4}, this request's budget (agent.max_cost_per_run_usd in the config)",
                    tally.cost
                )));
            }
            tally.steps += 1;

            let request = self.request(&session.history, settings);
            let mut stream = self.open_stream(&key, settings, &request, run_id, cancel).await?;

            let mut parts = Vec::new();
            let mut finish = None;
            let mut usage = None;
            let mut blocked = None;
            loop {
                let next = tokio::select! {
                    () = cancel.cancelled() => return Err(Stop::cancelled()),
                    next = stream.next() => next,
                };
                let chunk = match next {
                    None => break,
                    Some(Ok(chunk)) => chunk,
                    Some(Err(e)) => return Err(Stop::failed(format!("the answer from Gemini broke off: {e}"))),
                };
                if chunk.usage_metadata.is_some() {
                    usage = chunk.usage_metadata;
                }
                if let Some(reason) = chunk.prompt_feedback.and_then(|f| f.block_reason) {
                    blocked = Some(reason);
                }
                if let Some(candidate) = chunk.candidates.into_iter().next() {
                    for part in candidate.content.map(|c| c.parts).unwrap_or_default() {
                        if part.thought != Some(true)
                            && part.function_call.is_none()
                            && let Some(text) = part.text.as_deref().filter(|t| !t.is_empty())
                        {
                            self.emit(Event::TextDelta { run_id: run_id.to_string(), text: text.to_string() });
                        }
                        append_part(&mut parts, part);
                    }
                    if candidate.finish_reason.is_some() {
                        finish = candidate.finish_reason;
                    }
                }
            }
            if let Some(usage) = usage {
                tally.add(&usage);
            }
            if let Some(reason) = blocked {
                return Err(Stop::failed(format!("Gemini refused this request ({reason})")));
            }

            let reply = Content::model(parts);
            let calls: Vec<FunctionCall> = reply.function_calls().cloned().collect();
            if !reply.parts.is_empty() {
                session.push(reply);
            }
            if calls.is_empty() {
                return match finish.as_deref() {
                    None | Some("STOP") => Ok(None),
                    Some("MAX_TOKENS") => Ok(Some("the answer reached Gemini's length limit and was cut".into())),
                    Some(other) => Err(Stop::failed(format!("Gemini stopped without an answer ({other})"))),
                };
            }
            let responses = self.call_tools(session, run_id, tally.steps, calls, settings.ask, cancel).await?;
            session.push(Content::user(responses));
        }
    }

    fn request(&self, history: &[Content], settings: &Settings) -> GenerateContentRequest {
        let declarations = self
            .tools
            .specs()
            .into_iter()
            .map(|spec| FunctionDeclaration {
                name: spec.name.into(),
                description: spec.description.into(),
                parameters_json_schema: spec.schema,
            })
            .collect();
        GenerateContentRequest {
            contents: history.to_vec(),
            system_instruction: Some(Content::system(self.system_instruction.clone())),
            tools: vec![halo_gemini::Tool { function_declarations: declarations }],
            tool_config: Some(ToolConfig { function_calling_config: FunctionCallingConfig { mode: "AUTO".into() } }),
            generation_config: Some(GenerationConfig {
                max_output_tokens: None,
                thinking_config: Some(ThinkingConfig {
                    thinking_level: Some(settings.thinking_level.to_ascii_uppercase()),
                    include_thoughts: None,
                }),
            }),
        }
    }

    /// Opens the stream, waiting and retrying while Gemini is rate-limited or busy.
    async fn open_stream(
        &self,
        key: &str,
        settings: &Settings,
        request: &GenerateContentRequest,
        run_id: &str,
        cancel: &Cancel,
    ) -> Result<ResponseStream, Stop> {
        let mut attempt = 0;
        loop {
            let result = tokio::select! {
                () = cancel.cancelled() => return Err(Stop::cancelled()),
                result = self.gemini.stream(key, &settings.model, request) => result,
            };
            match result {
                Ok(stream) => return Ok(stream),
                // A quota that resets in hours (the free tier's daily limit): waiting will not help.
                Err(e) if e.retry_after().is_some_and(|after| after > MAX_RETRY_DELAY) => {
                    let after = e.retry_after().unwrap_or_default();
                    return Err(Stop::failed(format!(
                        "Gemini's quota for {} is used up; it takes requests again in {}. Wait, or pick another model \
                         (gemini.model in the config). Gemini said: {e}",
                        settings.model,
                        human_wait(after)
                    )));
                }
                Err(e) if e.is_retryable() && attempt < MAX_RETRIES => {
                    attempt += 1;
                    let delay = e.retry_after().unwrap_or(Duration::from_secs(2u64.pow(attempt))).min(MAX_RETRY_DELAY);
                    tracing::warn!(%run_id, attempt, ?delay, "Gemini is not available yet: {e}");
                    self.emit(Event::GeminiWaiting {
                        run_id: run_id.to_string(),
                        attempt,
                        delay_ms: delay.as_millis() as u64,
                        reason: e.to_string(),
                    });
                    tokio::select! {
                        () = cancel.cancelled() => return Err(Stop::cancelled()),
                        () = tokio::time::sleep(delay) => {}
                    }
                }
                Err(e) => return Err(Stop::failed(explain(&e))),
            }
        }
    }

    async fn call_tools(
        &self,
        session: &Session,
        run_id: &str,
        step: u32,
        calls: Vec<FunctionCall>,
        ask: AskMode,
        cancel: &Cancel,
    ) -> Result<Vec<Part>, Stop> {
        // Decide (and ask) one call at a time, so approvals come up in order…
        let mut planned = Vec::with_capacity(calls.len());
        for (index, call) in calls.into_iter().enumerate() {
            let call_id = call.id.clone().unwrap_or_else(|| format!("{run_id}.{step}.{index}"));
            let tool = self.tools.get(&call.name);
            let summary =
                tool.as_ref().map_or_else(|| format!("unknown tool {:?}", call.name), |t| t.describe(&call.args));
            self.emit(Event::ToolCallStarted {
                run_id: run_id.to_string(),
                call_id: call_id.clone(),
                tool: call.name.clone(),
                summary: summary.clone(),
                args: call.args.clone(),
            });
            let plan = match tool {
                None => Plan::Refuse(format!("there is no tool named {:?}", call.name)),
                Some(tool) => match decide(tool.tier(&call.args), ask) {
                    Decision::Allow => Plan::Run(tool),
                    Decision::Deny(reason) => Plan::Refuse(reason),
                    Decision::Ask => {
                        let approved = self.ask(run_id, &call_id, &call, &summary, cancel).await?;
                        session.record(
                            "approval",
                            json!({"call_id": call_id, "tool": call.name, "summary": summary, "approved": approved}),
                        );
                        if approved {
                            Plan::Run(tool)
                        } else {
                            Plan::Refuse(
                                "the user declined this action; do not try it again, ask what they want instead".into(),
                            )
                        }
                    }
                },
            };
            planned.push((call_id, call, plan));
        }

        // …then run everything that may run, in parallel.
        let jobs = planned.iter().map(|(_, call, plan)| {
            let cx = self.tool_cx.clone();
            async move {
                match plan {
                    Plan::Run(tool) => tool.run(call.args.clone(), cx).await,
                    Plan::Refuse(reason) => Err(ToolError(reason.clone())),
                }
            }
        });
        let results = tokio::select! {
            () = cancel.cancelled() => return Err(Stop::cancelled()),
            results = futures_util::future::join_all(jobs) => results,
        };

        let mut parts = Vec::with_capacity(planned.len());
        for ((call_id, call, _), result) in planned.into_iter().zip(results) {
            let (ok, summary, response) = match result {
                Ok(output) => (true, result_note(&output), json!({"output": output})),
                Err(e) => (false, e.0.clone(), json!({"error": e.0})),
            };
            session.record(
                "tool",
                json!({"call_id": call_id, "tool": call.name, "args": call.args, "ok": ok, "summary": summary}),
            );
            self.emit(Event::ToolCallFinished {
                run_id: run_id.to_string(),
                call_id,
                tool: call.name.clone(),
                ok,
                summary,
            });
            parts.push(Part::function_response(FunctionResponse { name: call.name, id: call.id, response }));
        }
        Ok(parts)
    }

    /// Asks the user about one call and waits for the answer (or a cancel, or the timeout = no).
    async fn ask(
        &self,
        run_id: &str,
        call_id: &str,
        call: &FunctionCall,
        summary: &str,
        cancel: &Cancel,
    ) -> Result<bool, Stop> {
        let approval_id = new_id("a");
        let answer = self.approvals.register(&approval_id);
        self.emit(Event::ApprovalRequested {
            run_id: run_id.to_string(),
            approval_id: approval_id.clone(),
            call_id: call_id.to_string(),
            tool: call.name.clone(),
            summary: summary.to_string(),
            args: call.args.clone(),
        });
        let answer = tokio::select! {
            () = cancel.cancelled() => {
                self.approvals.forget(&approval_id);
                return Err(Stop::cancelled());
            }
            answer = tokio::time::timeout(APPROVAL_TIMEOUT, answer) => answer,
        };
        self.approvals.forget(&approval_id);
        let approved = matches!(answer, Ok(Ok(true)));
        self.emit(Event::ApprovalResolved { run_id: run_id.to_string(), approval_id, approved });
        Ok(approved)
    }
}

/// A short note about a tool's result for the timeline.
fn result_note(output: &Value) -> String {
    if output.get("timed_out").is_some_and(|v| v == true) {
        return "timed out".into();
    }
    if let Some(code) = output.get("exit_code") {
        return format!("exit code {code}");
    }
    if let Some(matches) = output.get("matches").and_then(Value::as_array) {
        return format!("{} matches", matches.len());
    }
    if let Some(shown) = output.get("shown") {
        return format!("{shown} shown");
    }
    if let (Some(start), Some(end)) = (output.get("start_line"), output.get("end_line")) {
        return format!("lines {start}–{end}");
    }
    "ok".into()
}

/// A Gemini error in words the user can act on.
/// `50400 s` → `14 h 0 min`.
fn human_wait(wait: Duration) -> String {
    let minutes = wait.as_secs().div_ceil(60);
    match (minutes / 60, minutes % 60) {
        (0, m) => format!("{m} min"),
        (h, 0) => format!("{h} h"),
        (h, m) => format!("{h} h {m} min"),
    }
}

fn explain(error: &GeminiError) -> String {
    match error {
        GeminiError::Api { status: 400 | 401 | 403, message, .. }
            if message.contains("API key") || message.contains("API_KEY") =>
        {
            format!("Gemini refused the API key ({message}); set a new one with `halo key set`")
        }
        GeminiError::Api { status: 404, message, .. } => {
            format!("Gemini does not know this model ({message}); check gemini.model in the config")
        }
        other => other.to_string(),
    }
}
