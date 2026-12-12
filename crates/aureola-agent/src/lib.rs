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
//! A model that is busy (5xx) or out of quota (429) is set aside for a while and the next model in
//! `gemini.fallback_models` answers at once: no waiting while another model can answer. Network
//! trouble is retried with backoff. Every run is written to the session log and its estimated
//! cost to the day's ledger.

pub mod ask;
pub mod attach;
pub mod commands;
pub mod context;
pub mod devotional;
pub mod external;
pub mod habits;
pub mod health;
pub mod instant;
pub mod ledger;
pub mod memory;
pub mod morning;
pub mod prompt;
pub mod reminders;
pub mod repeats;
pub mod research;
pub mod session;
pub mod snippets;
pub mod support;
pub mod watch;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use aureola_gemini::{
    Content, FunctionCall, FunctionCallingConfig, FunctionDeclaration, FunctionResponse, GeminiClient, GeminiError,
    GenerateContentRequest, GenerationConfig, Part, Price, ResponseStream, ThinkingConfig, ToolConfig, UsageMetadata,
    append_part, cost_usd, price_for, providers::meter,
};
use aureola_protocol::methods::{CostSummary, PriceInfo};
use aureola_protocol::{Event, RunOutcome, TokenUsage};
use aureola_tools::{AskMode, BoxFuture, Decision, Registry, ToolCx, ToolError, Workbench, decide};
use serde_json::{Value, json};
use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard};

use crate::ledger::Ledger;
use crate::session::Session;
pub use crate::support::{Approvals, Cancel, Questions, new_id};

/// Tries after the first one when Gemini can't be reached (network trouble, no answer).
const MAX_RETRIES: u32 = 4;
/// Longest wait between two tries.
const MAX_RETRY_DELAY: Duration = Duration::from_secs(60);
/// A model that answered "overloaded" (5xx) is left alone this long; the next model answers
/// meanwhile. Each of those answers takes seconds, so trying it again on every message is slow.
const BUSY_PAUSE: Duration = Duration::from_secs(30 * 60);
/// A model rate-limited (429) without a suggested delay is left alone this long.
const LIMIT_PAUSE: Duration = Duration::from_secs(60);
/// The longest a model is set aside (a daily quota resets within a day).
const MAX_PAUSE: Duration = Duration::from_secs(26 * 60 * 60);
/// How long a key whose credit or spending limit ran out is left alone (adding credit takes a while).
const SPENT_PAUSE: Duration = Duration::from_secs(6 * 60 * 60);
/// When every model is overloaded at once: how many short waits before giving up.
const BUSY_ROUNDS: u32 = 2;
/// An approval nobody answers is a "no" after this long.
const APPROVAL_TIMEOUT: Duration = Duration::from_secs(10 * 60);
/// A question nobody answers ends with `no answer` after this long (signing in can take a while).
const QUESTION_TIMEOUT: Duration = Duration::from_secs(30 * 60);

/// Where the Gemini API key comes from (Credential Manager in the daemon, a fixed value in tests).
pub type KeyProvider = Arc<dyn Fn() -> std::io::Result<Option<String>> + Send + Sync>;
/// Where events go (the daemon's event bus).
pub type EventSink = Arc<dyn Fn(Event) + Send + Sync>;

/// Settings for one run, read from the config when the message is sent.
#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    /// The model used when it can answer.
    pub model: String,
    /// Used in order while the models before are busy or out of quota.
    pub fallback_models: Vec<String>,
    pub thinking_level: String,
    pub max_steps: u32,
    pub max_cost_per_run_usd: f64,
    pub max_cost_per_day_usd: f64,
    /// When to ask before a tool call (`safety.ask`).
    pub ask: AskMode,
    /// The message was spoken (the microphone), not typed: so says the diary.
    pub spoken: bool,
    /// Messages and answers go into the vault's diary (`memory.diary`).
    pub diary: bool,
}

impl Settings {
    pub fn from_config(config: &aureola_core::Config) -> Self {
        Self {
            model: config.gemini.model.clone(),
            fallback_models: config.gemini.fallback_models.clone(),
            thinking_level: config.gemini.thinking_level.clone(),
            max_steps: config.agent.max_steps,
            max_cost_per_run_usd: config.agent.max_cost_per_run_usd,
            max_cost_per_day_usd: config.agent.max_cost_per_day_usd,
            ask: AskMode::parse(&config.safety.ask),
            spoken: false,
            diary: config.memory.diary,
        }
    }

    /// Every model to try, in order, each once.
    pub fn models(&self) -> Vec<&str> {
        let mut models = vec![self.model.as_str()];
        for model in &self.fallback_models {
            if !models.contains(&model.as_str()) {
                models.push(model);
            }
        }
        models
    }
}

/// Why a model is set aside for now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Why {
    /// Overloaded (5xx).
    Busy,
    /// Rate limit or quota (429).
    Limit,
    /// Gemini does not know it, or this key may not use it (404); or the key was refused.
    Missing,
    /// The key's credit or spending limit ran out.
    Spent,
}

impl Why {
    /// For the keys panel.
    fn words(self, error: &GeminiError) -> &'static str {
        match self {
            Why::Busy => "sobrecarregado",
            Why::Limit => "limite atingido",
            Why::Spent => "crédito acabou",
            Why::Missing if matches!(error, GeminiError::Api { status: 401 | 403, .. }) => "chave recusada",
            Why::Missing => "modelo indisponível",
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct Pause {
    until: Instant,
    why: Why,
}

/// The model the next request goes to.
enum Pick {
    Ready(String),
    /// Every model is set aside; this one is worth another try after the wait.
    After(String, Duration),
    /// No model will answer soon.
    Stop(String),
}

pub struct AgentOptions {
    /// [`aureola_gemini::DEFAULT_BASE_URL`], or a fake server in tests.
    pub gemini_base_url: String,
    /// `costs.json` and `sessions\` live here.
    pub data_dir: PathBuf,
    pub tools: Registry,
    pub tool_cx: ToolCx,
    pub key: KeyProvider,
    pub events: EventSink,
    /// Where research helpers work (Aureola's browser); without one there is no `research` tool.
    pub workbench: Option<Arc<dyn Workbench>>,
    /// Aureola's long memory (the Obsidian vault); without one, no diary and no memory tools.
    pub vault: Option<Arc<memory::Vault>>,
    /// Starts Aureola at a reminder's time when it is closed (the installed app's); `None`: no wake-ups.
    pub waker: Option<Arc<dyn reminders::Waker>>,
}

/// Why a message was not accepted (shown to the user as is, in Portuguese like the rest of Aureola).
#[derive(Debug, thiserror::Error)]
pub enum SendError {
    #[error("A mensagem está vazia.")]
    Empty,
    // Clients match on "unknown conversation" to start a new one.
    #[error("unknown conversation {0:?}: a Auréola foi reiniciado; comece uma nova conversa")]
    UnknownSession(String),
    #[error("A Auréola ainda está trabalhando na mensagem anterior desta conversa.")]
    Busy,
    #[error(
        "O limite de gasto de hoje acabou (≈US${spent:.2} de US${limit:.2}). Aumente agent.max_cost_per_day_usd \
         no config ou espere o próximo dia (UTC)."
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
    helper_instruction: String,
    workbench: Option<Arc<dyn Workbench>>,
    vault: Option<Arc<memory::Vault>>,
    /// Commands learned from the model (`Comandos.md`).
    commands: commands::Commands,
    /// Reminders and scheduled tasks.
    reminders: Arc<reminders::Reminders>,
    /// "Bom dia" once a day.
    morning: morning::Morning,
    /// The Bible reading plan and the evening nudge.
    devotional: devotional::Devotional,
    /// Habits learned from the user (the volume by time of day).
    habits: habits::Habits,
    /// What Aureola watches for the user ("me avisa quando…").
    watches: Arc<watch::Watches>,
    /// Text snippets (`Atalhos.md`).
    snippets: snippets::Snippets,
    /// The PC health alerts (`health.json`).
    alerts: health::Alerts,
    sessions_dir: PathBuf,
    sessions: Mutex<HashMap<String, Arc<AsyncMutex<Session>>>>,
    runs: Mutex<HashMap<String, Cancel>>,
    approvals: Approvals,
    questions: Questions,
    ledger: Mutex<Ledger>,
    /// Models set aside for now (busy, out of quota), for every run.
    paused: Mutex<HashMap<String, Pause>>,
    /// Where the other providers' keys (and what they spent) are kept.
    data_dir: PathBuf,
    /// Other programs' runs (through the MCP server).
    externals: Mutex<external::Externals>,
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

/// Running totals of one run, and the model it uses now.
#[derive(Default)]
struct Tally {
    model: String,
    steps: u32,
    usage: TokenUsage,
    cost: f64,
    /// Some answer came from a model Aureola has no price for: the total is unknown.
    unpriced: bool,
}

impl Tally {
    /// Counts one answer, priced as the model that gave it.
    fn add(&mut self, usage: &UsageMetadata, price: Option<Price>) {
        self.usage.add(TokenUsage {
            input: usage.prompt_token_count + usage.tool_use_prompt_token_count,
            cached: usage.cached_content_token_count,
            output: usage.candidates_token_count,
            thoughts: usage.thoughts_token_count,
        });
        match price {
            Some(price) => self.cost += cost_usd(price, usage),
            None => self.unpriced = true,
        }
    }

    fn cost_usd(&self) -> Option<f64> {
        (!self.unpriced).then_some(self.cost)
    }

    /// Adds what research helpers spent (their requests are not the run's steps).
    fn merge(&mut self, spent: &Spent) {
        self.usage.add(spent.usage);
        self.cost += spent.cost;
        self.unpriced |= spent.unpriced;
    }
}

/// What research helpers spend, shared by the helpers of one call.
#[derive(Default)]
struct Spent {
    usage: TokenUsage,
    cost: f64,
    unpriced: bool,
}

impl Spent {
    fn add(&mut self, usage: &UsageMetadata, price: Option<Price>) {
        let mut tally = Tally::default();
        tally.add(usage, price);
        self.usage.add(tally.usage);
        self.cost += tally.cost;
        self.unpriced |= tally.unpriced;
    }
}

/// One answer of Gemini, read to the end.
struct Answer {
    parts: Vec<Part>,
    finish: Option<String>,
}

/// Whose tool calls these are: the run's own, or one research helper's (its own tools, and its
/// number for the timeline).
#[derive(Clone, Copy)]
enum Caller<'a> {
    Run,
    Helper { number: usize, tools: &'a Registry },
}

enum Plan {
    Run(Arc<dyn aureola_tools::Tool>),
    Refuse(String),
    /// Already done before the parallel part (the user's answer to `ask_user`).
    Done(Value),
    /// Helpers do it (`research`).
    Research(Vec<String>),
}

/// Puts a helper's place away even when the run is stopped in the middle (the future is dropped).
struct Closer(Option<BoxFuture<'static, ()>>);

impl Closer {
    async fn close(mut self) {
        if let Some(close) = self.0.take() {
            close.await;
        }
    }
}

impl Drop for Closer {
    fn drop(&mut self) {
        if let Some(close) = self.0.take()
            && let Ok(runtime) = tokio::runtime::Handle::try_current()
        {
            runtime.spawn(close);
        }
    }
}

impl Agent {
    pub fn new(options: AgentOptions) -> Result<Arc<Self>, GeminiError> {
        let folders = prompt::known_folders(&options.tool_cx.home);
        let mut tools = options.tools;
        tools.add(ask::AskUser);
        if options.workbench.is_some() {
            tools.add(research::Research);
        }
        if let Some(vault) = &options.vault {
            for tool in memory::tools(vault) {
                tools.add_shared(tool);
            }
        }
        let reminders = Arc::new(reminders::Reminders::open(
            options.data_dir.join("reminders.json"),
            options.vault.as_ref().map(|vault| vault.root().join("Lembretes.md")),
            options.waker.clone(),
            Arc::new(aureola_core::time::local_offset_secs),
        ));
        tools.add(reminders::RemindersTool(reminders.clone()));
        let watches = Arc::new(watch::Watches::open(options.data_dir.join("watches.json")));
        tools.add(watch::WatchTool(watches.clone()));
        let morning = morning::Morning::open(options.data_dir.join("morning.json"));
        let devotional = devotional::Devotional::open(options.data_dir.join("devotional.json"));
        let habits = habits::Habits::open(options.data_dir.join("habits.json"));
        tools.add(health::HealthTool);
        let vault_root =
            options.vault.as_ref().map_or_else(|| options.data_dir.clone(), |vault| vault.root().to_path_buf());
        let snippets = snippets::Snippets::new(vault_root.join("Atalhos.md"));
        let alerts = health::Alerts::open(options.data_dir.join("health.json"));
        Ok(Arc::new(Self {
            gemini: GeminiClient::new(options.gemini_base_url)?,
            tools,
            tool_cx: options.tool_cx,
            key: options.key,
            sink: options.events,
            system_instruction: prompt::system_instruction(&folders),
            helper_instruction: prompt::helper_instruction(),
            workbench: options.workbench,
            commands: commands::Commands::new(
                options
                    .vault
                    .as_ref()
                    .map_or_else(|| options.data_dir.clone(), |vault| vault.root().to_path_buf())
                    .join("Comandos.md"),
                options.data_dir.join("commands-seen.json"),
            ),
            reminders,
            morning,
            devotional,
            habits,
            watches,
            snippets,
            alerts,
            vault: options.vault,
            sessions_dir: options.data_dir.join("sessions"),
            sessions: Mutex::default(),
            runs: Mutex::default(),
            approvals: Approvals::default(),
            questions: Questions::default(),
            ledger: Mutex::new(Ledger::open(options.data_dir.join("costs.json"))),
            data_dir: options.data_dir.clone(),
            paused: Mutex::default(),
            externals: Mutex::default(),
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
        self.start(session_id, text, Vec::new(), settings, None)
    }

    /// [`Agent::send`] with files attached (full paths): they go to the model with the message.
    pub fn send_with(
        self: &Arc<Self>,
        session_id: Option<String>,
        text: &str,
        files: Vec<String>,
        settings: Settings,
    ) -> Result<(String, String), SendError> {
        self.start(session_id, text, files, settings, None)
    }

    /// [`Agent::send`] for something that is not the user typing or talking (a reminder): `client`
    /// labels the run, so the window shows it.
    pub fn send_as(
        self: &Arc<Self>,
        session_id: Option<String>,
        text: &str,
        settings: Settings,
        client: Option<String>,
    ) -> Result<(String, String), SendError> {
        self.start(session_id, text, Vec::new(), settings, client)
    }

    /// Searches old conversations by what was said in them, newest first. Reads the session
    /// logs on disk; no model involved.
    pub fn search_sessions(&self, query: &str) -> Vec<session::SearchHit> {
        session::search(&self.sessions_dir, query)
    }

    fn start(
        self: &Arc<Self>,
        session_id: Option<String>,
        text: &str,
        files: Vec<String>,
        settings: Settings,
        client: Option<String>,
    ) -> Result<(String, String), SendError> {
        let mut text = text.trim().to_string();
        if text.is_empty() && !files.is_empty() {
            text = "Veja o que anexei.".to_string();
        }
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
                Some(id) => match sessions.get(&id) {
                    Some(session) => session.clone(),
                    // An older conversation (Aureola restarted since): it goes on from its log.
                    None => {
                        let Some(loaded) = Session::load(&id, &self.sessions_dir) else {
                            return Err(SendError::UnknownSession(id));
                        };
                        let session = Arc::new(AsyncMutex::new(loaded));
                        sessions.insert(id, session.clone());
                        session
                    }
                },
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
        tokio::spawn(async move { agent.run(session, id, (text, files), settings, cancel, client).await });
        Ok((session_id, run_id))
    }

    /// The user's answer to an approval. `false` when it was not waiting (already answered…).
    pub fn respond_approval(&self, approval_id: &str, approved: bool) -> bool {
        self.approvals.respond(approval_id, approved)
    }

    /// The user's answer to a question (`ask_user`). `false` when it was not waiting.
    pub fn answer_question(&self, question_id: &str, answer: &str) -> bool {
        self.questions.respond(question_id, answer.trim().to_string())
    }

    /// Stops a run. `false` when it is not running.
    pub fn cancel(&self, run_id: &str) -> bool {
        self.runs.lock().expect("runs lock").get(run_id).map(Cancel::cancel).is_some()
    }

    /// Stops every run (daemon shutdown).
    /// Forgets a conversation (deleted from the list): it is no longer kept in memory. Its log on
    /// disk stays, as the audit trail.
    pub fn forget(&self, session_id: &str) {
        let mut sessions = self.sessions.lock().expect("sessions lock");
        if sessions.get(session_id).is_some_and(|s| s.try_lock().is_ok()) {
            sessions.remove(session_id);
        }
    }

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

    /// The message and Aureola's answer go into the vault's diary, with the tools used.
    fn write_diary(&self, added: &[Content], said: &str, settings: &Settings, result: &Result<Option<String>, Stop>) {
        let Some(vault) = self.vault.as_ref().filter(|_| settings.diary) else { return };
        let tools: Vec<String> = added.iter().flat_map(Content::function_calls).map(|c| c.name.clone()).collect();
        let words = added.iter().rev().filter(|c| c.role == "model").map(Content::text).find(|t| !t.trim().is_empty());
        let answer = match (result, words) {
            (Ok(_), Some(words)) => words,
            (Ok(_), None) => "(sem palavras)".to_string(),
            (Err(stop), words) => {
                let words = words.map(|w| format!("{} ", w.trim())).unwrap_or_default();
                format!("{words}_(parou: {})_", stop.message)
            }
        };
        let channel = if settings.spoken { "voz" } else { "digitado" };
        let exchange = memory::Exchange { channel, tools: &tools, said, answer: &answer };
        if let Err(e) = vault.log(&exchange) {
            tracing::warn!(error = %e, "could not write the diary");
        }
    }

    async fn run(
        self: Arc<Self>,
        mut session: OwnedMutexGuard<Session>,
        run_id: String,
        (text, files): (String, Vec<String>),
        settings: Settings,
        cancel: Cancel,
        client: Option<String>,
    ) {
        let session_id = session.id.clone();
        // A short everyday order ("volume 30") is done at once, without the model; so is a command
        // Aureola learned, and "grava esse comando".
        // With files attached, the message always goes to the model.
        let plain = files.is_empty();
        let instant = instant::parse(&text)
            .filter(|command| plain && self.tools.get(command.tool).is_some() && devotional::parse(&text).is_none());
        // "me lembra às 18h de…", "quais são meus lembretes", "cancela o lembrete do…" (one match only).
        // So are "me avisa quando…" (watching) and "desliga o bom dia", "minha cidade é…".
        let order = (instant.is_none() && plain).then(|| self.order_of(&text)).flatten();
        let instant = instant.filter(|_| order.is_none());
        let save = plain && instant.is_none() && order.is_none() && commands::asks_to_save(&text);
        let learned = (plain && instant.is_none() && order.is_none() && !save)
            .then(|| self.commands.find(&text))
            .flatten()
            .filter(|command| command.steps.iter().all(|step| self.tools.get(&step.tool).is_some()));
        // Else start with the first model that is not set aside (busy or out of quota) right now.
        let model = match (&instant, save || learned.is_some()) {
            (Some(_), _) => instant::MODEL.to_string(),
            (None, _) if order.is_some() => order.as_ref().map_or("", Order::label).to_string(),
            (None, true) => commands::MODEL.to_string(),
            (None, false) => self.first_ready(&settings),
        };
        let mut tally = Tally { model, ..Tally::default() };
        self.emit(Event::RunStarted {
            run_id: run_id.clone(),
            session_id: session_id.clone(),
            model: tally.model.clone(),
            text: text.clone(),
            client,
            files: attach::names(&files),
        });
        tracing::info!(%run_id, %session_id, model = %tally.model, files = files.len(), "run started");

        let len_before = session.history.len();
        let done_at_once = match (&instant, order, &learned) {
            (Some(command), _, _) => self.instant(&mut session, &run_id, &text, &settings, &cancel, command).await,
            (None, Some(order), _) => Some(Ok(self.do_order(&mut session, &run_id, &text, order).await)),
            (None, None, Some(command)) => self.replay(&mut session, &run_id, &text, &settings, &cancel, command).await,
            (None, None, None) if save => Some(Ok(self.save_last(&mut session, &run_id, &text))),
            (None, None, None) => None,
        };
        let by_model = done_at_once.is_none();
        let result = match done_at_once {
            Some(result) => result,
            None => {
                if instant.is_some() || learned.is_some() {
                    tally.model = self.first_ready(&settings);
                }
                self.steps(&mut session, &run_id, (&text, &files), &settings, &cancel, &mut tally).await
            }
        };
        // What the model did, if it can be done again without it, counts towards learning it.
        if by_model && plain && result.is_ok() {
            let added = &session.history[len_before.min(session.history.len())..];
            if let Some((steps, answer)) = self.recordable(added) {
                match self.commands.saw(&text, steps, &answer) {
                    Ok(true) => tracing::info!(said = %text, "command learned"),
                    Ok(false) => {}
                    Err(e) => tracing::warn!(error = %e, "could not write the commands"),
                }
            }
        }
        self.write_diary(&session.history[len_before.min(session.history.len())..], &text, &settings, &result);
        let (outcome, message) = match result {
            Ok(note) => (RunOutcome::Done, note),
            Err(stop) => {
                session.repair(len_before, &stop.message);
                (stop.outcome, Some(stop.message))
            }
        };

        let cost_usd = tally.cost_usd();
        // Only runs that reached Gemini count as requests.
        let today_usd = {
            let mut ledger = self.ledger.lock().expect("ledger lock");
            if tally.steps > 0 { ledger.add_run(tally.cost) } else { ledger.today().1.usd }
        };
        session.record(
            "run",
            json!({"run_id": run_id, "outcome": outcome, "message": message, "steps": tally.steps,
                   "usage": tally.usage, "cost_usd": cost_usd, "model": tally.model}),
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

    /// An instant command: its one tool call (same events, tiers and approvals as any step), then a
    /// ready answer. The history gets plain text only. `None` when an app would not open: the
    /// model gets the sentence instead.
    async fn instant(
        &self,
        session: &mut Session,
        run_id: &str,
        text: &str,
        settings: &Settings,
        cancel: &Cancel,
        command: &instant::Command,
    ) -> Option<Result<Option<String>, Stop>> {
        // The volume by time of day: "no máximo" is the level for this hour, and each level set is learned.
        let hour = u32::try_from((now_secs() + self.reminders.offset()).rem_euclid(86_400) / 3600).unwrap_or(12);
        let mut command = command.clone();
        let (mut learn, mut custom) = (None, None);
        if command.tool == "volume" {
            match command.args["action"].as_str() {
                Some("max") => {
                    let (level, source) = self.habits.max_volume(hour);
                    command.args = json!({"action": "set", "level": level});
                    custom = Some(habits::max_answer(level, source));
                }
                Some("set") => learn = command.args["level"].as_u64().and_then(|l| u32::try_from(l).ok()),
                _ => {}
            }
        }
        let command = &command;
        let call = FunctionCall { name: command.tool.into(), args: command.args.clone(), ..FunctionCall::default() };
        let spent = Mutex::new(Spent::default());
        let parts = match self
            .call_tools(session, run_id, 0, vec![call], vec![None], settings, 0.0, &spent, cancel, Caller::Run)
            .await
        {
            Ok(parts) => parts,
            Err(stop) => return Some(Err(stop)),
        };
        let response = parts.first().and_then(|part| part.function_response.as_ref()).map(|r| &r.response);
        let answer = match response.and_then(|r| r.get("output")) {
            Some(output) => {
                if let Some(level) = learn {
                    self.habits.record_volume(hour, level);
                }
                custom.clone().unwrap_or_else(|| instant::answer(command, output))
            }
            None if command.opens => return None,
            None if command.tool == "media" => "Não achei nenhum player de música ou vídeo aberto.".to_string(),
            None => {
                let why = response.and_then(|r| r["error"].as_str()).unwrap_or("deu erro");
                format!("Não consegui: {why}.")
            }
        };
        Some(Ok(self.answer_at_once(session, run_id, text, answer)))
    }

    /// A learned command: its steps one at a time, in order (same events, tiers and approvals as any
    /// step), then its stored answer. `None` when a step fails: the model gets the sentence.
    async fn replay(
        &self,
        session: &mut Session,
        run_id: &str,
        text: &str,
        settings: &Settings,
        cancel: &Cancel,
        command: &commands::Learned,
    ) -> Option<Result<Option<String>, Stop>> {
        for (index, step) in command.steps.iter().enumerate() {
            let call = FunctionCall { name: step.tool.clone(), args: step.args.clone(), ..FunctionCall::default() };
            let spent = Mutex::new(Spent::default());
            let step_number = u32::try_from(index).unwrap_or(u32::MAX);
            let parts = match self
                .call_tools(
                    session,
                    run_id,
                    step_number,
                    vec![call],
                    vec![None],
                    settings,
                    0.0,
                    &spent,
                    cancel,
                    Caller::Run,
                )
                .await
            {
                Ok(parts) => parts,
                Err(stop) => return Some(Err(stop)),
            };
            let ok = parts
                .first()
                .and_then(|part| part.function_response.as_ref())
                .is_some_and(|r| r.response.get("output").is_some());
            if !ok {
                tracing::info!(said = %command.said, step = %step.tool, "a learned command failed; the model takes it");
                return None;
            }
        }
        let answer = if command.answer.is_empty() { "Feito.".to_string() } else { command.answer.clone() };
        Some(Ok(self.answer_at_once(session, run_id, text, answer)))
    }

    /// "grava esse comando": the conversation's last exchange is learned now, or Aureola says why not.
    fn save_last(&self, session: &mut Session, run_id: &str, text: &str) -> Option<String> {
        // The last message the user wrote (a turn with their words, not tool results).
        let start = session.history.iter().rposition(|content| {
            content.role == "user"
                && content.parts.first().is_some_and(|p| p.text.is_some())
                && content.parts.iter().all(|p| p.function_response.is_none())
        });
        let answer = match start {
            None => "Ainda não tem nada para gravar nesta conversa.".to_string(),
            Some(start) => {
                let said = session.history[start].parts[0].text.clone().unwrap_or_default();
                match self.recordable(&session.history[start..]) {
                    None => format!(
                        "Não dá para gravar “{}”: só gravo pedidos que deram certo e que eu consigo repetir sem olhar a \
                         tela (abrir app ou site, volume, música, teclas, digitar, janelas).",
                        said.trim()
                    ),
                    Some((steps, answer)) => match self.commands.learn(&said, steps, &answer) {
                        Ok(()) => format!("Gravei “{}”. Da próxima vez faço na hora.", instant::normalize(&said)),
                        Err(e) => format!("Não consegui gravar o comando: {e}."),
                    },
                }
            }
        };
        self.answer_at_once(session, run_id, text, answer)
    }

    /// The steps of a stretch of history that can be done again without the model, and its last
    /// answer; `None` when something in it cannot.
    fn recordable(&self, history: &[Content]) -> Option<(Vec<commands::Step>, String)> {
        let calls: Vec<&FunctionCall> =
            history.iter().filter(|c| c.role == "model").flat_map(Content::function_calls).collect();
        let results: Vec<bool> = history
            .iter()
            .filter(|c| c.role == "user")
            .flat_map(|c| c.parts.iter().filter_map(|p| p.function_response.as_ref()))
            .map(|r| r.response.get("output").is_some())
            .collect();
        if calls.len() != results.len() {
            return None;
        }
        let mut seen = Vec::with_capacity(calls.len());
        for (call, ok) in calls.into_iter().zip(results) {
            let tier = self.tools.get(&call.name).map_or(aureola_tools::Tier::Forbidden, |tool| tool.tier(&call.args));
            seen.push((call.name.clone(), call.args.clone(), tier, ok));
        }
        let steps = commands::steps_of(seen)?;
        let answer =
            history.iter().rev().filter(|c| c.role == "model").map(Content::text).find(|t| !t.trim().is_empty());
        Some((steps, answer.unwrap_or_default()))
    }

    /// An order the PC understands (reminders, watching, the morning brief); `None`: the model's.
    fn order_of(&self, text: &str) -> Option<Order> {
        if let Some(order) = devotional::parse(text) {
            return Some(Order::Devotional(order));
        }
        if let Some(order) = snippets::parse(text, &self.snippets.names()) {
            return Some(Order::Snippet(order));
        }
        if let Some(order) = health::parse(text) {
            return Some(Order::Health(order));
        }
        if let Some(order) = morning::parse(text) {
            return Some(Order::Morning(order));
        }
        let running = aureola_tools::system::running_names();
        if let Some(order) = watch::parse(text, &running).filter(|order| match order {
            watch::Order::Cancel(words) => self.watches.matching(words).len() == 1,
            _ => true,
        }) {
            return Some(Order::Watch(order));
        }
        reminders::parse(text, now_secs(), self.reminders.offset())
            .filter(|order| match order {
                reminders::Order::Cancel(words) => self.reminders.matching(words).len() == 1,
                _ => true,
            })
            .map(Order::Reminder)
    }

    /// An order understood on the PC, done, then the answer.
    async fn do_order(&self, session: &mut Session, run_id: &str, text: &str, order: Order) -> Option<String> {
        let (now, offset) = (now_secs(), self.reminders.offset());
        let answer = match order {
            Order::Snippet(order) => self.snippet(order).await,
            Order::Health(health::Order::Report) => {
                match tokio::task::spawn_blocking(aureola_tools::system::health).await {
                    Ok(found) => health::report(&found),
                    Err(e) => format!("Não consegui ver: {e}."),
                }
            }
            Order::Health(health::Order::CleanTemp) => {
                match tokio::task::spawn_blocking(aureola_tools::system::clean_temp).await {
                    Ok(out) => health::cleaned(&out),
                    Err(e) => format!("Não consegui limpar: {e}."),
                }
            }
            Order::Morning(order) => self.morning.apply(&order),
            Order::Devotional(order) => match self.devotional.apply(&order) {
                Some(answer) => answer,
                None => match order {
                    devotional::Order::Read => self.devotional.mark_read(now, offset),
                    devotional::Order::Verse => self.devotional.verse((now + offset).div_euclid(86_400)).await,
                    devotional::Order::Where => self.devotional.describe(),
                    _ => self.devotional.today(now, offset).await,
                },
            },
            Order::Watch(watch::Order::Add(draft)) => match self.watches.add(draft, now) {
                Ok(watch) => format!("Combinado: fico de olho em {} e te aviso.", watch::describe(&watch)),
                Err(e) => format!("Não deu para vigiar isso: {e}."),
            },
            Order::Watch(watch::Order::List) => self.watches.describe_all(),
            Order::Watch(watch::Order::Cancel(words)) => match self.watches.matching(&words).first() {
                Some(found) => {
                    self.watches.cancel(&found.id);
                    format!("Pronto, parei de vigiar {}.", watch::describe(found))
                }
                None => "Não achei esse aviso.".to_string(),
            },
            Order::Reminder(reminders::Order::Add(draft)) => {
                let reminder = self.reminders.add(draft);
                reminders::confirm(&reminder, now, offset)
            }
            Order::Reminder(reminders::Order::List) => self.reminders.describe_all(now),
            Order::Reminder(reminders::Order::Cancel(words)) => match self.reminders.matching(&words).first() {
                Some(found) => {
                    self.reminders.cancel(&found.id);
                    format!("Pronto, cancelei o lembrete: {}.", found.text)
                }
                None => "Não achei esse lembrete.".to_string(),
            },
        };
        self.answer_at_once(session, run_id, text, answer)
    }

    /// A snippet order, done; the answer.
    async fn snippet(&self, order: snippets::Order) -> String {
        match order {
            snippets::Order::Save { name, text } => {
                let text = match text {
                    Some(text) => text,
                    None => match tokio::task::spawn_blocking(aureola_tools::system::clipboard_text).await {
                        Ok(Ok(text)) if !text.trim().is_empty() => text,
                        _ => return "A área de transferência não tem texto para salvar.".into(),
                    },
                };
                match self.snippets.save(&name, &text) {
                    Ok(()) => format!("Salvei o atalho “{name}”. Para usar, diga \"cola meu {name}\"."),
                    Err(why) => format!("Não salvei: {why}."),
                }
            }
            snippets::Order::Paste(name) => {
                let Some(text) = self.snippets.get(&name) else { return "Não achei esse atalho.".into() };
                let typed = text.clone();
                match tokio::task::spawn_blocking(move || aureola_tools::system::paste(&typed)).await {
                    Ok(Ok(window)) if window.is_empty() => "Colei.".into(),
                    Ok(Ok(window)) => format!("Colei em “{window}”."),
                    Ok(Err(e)) => format!("Não consegui colar ({e}). O texto ficou copiado: é só apertar Ctrl+V."),
                    Err(e) => format!("Não consegui colar: {e}."),
                }
            }
            snippets::Order::List => self.snippets.describe_all(),
            snippets::Order::Delete(name) => match self.snippets.delete(&name) {
                true => format!("Apaguei o atalho “{name}”."),
                false => "Não achei esse atalho.".into(),
            },
        }
    }

    /// Sets the wake-ups of every reminder again (on start).
    pub fn resync_reminders(&self) {
        self.reminders.resync();
    }

    /// Fires the reminders that are due (the daemon calls it every few seconds): a `say` one is a
    /// short conversation of its own, an `ask` one a message to the model; those missed while Aureola
    /// was closed are said together.
    pub fn fire_due(self: &Arc<Self>, settings: &Settings) {
        let now = now_secs();
        let (on_time, missed) = self.reminders.take_due(now);
        for reminder in on_time {
            tracing::info!(id = %reminder.id, kind = ?reminder.kind, "a reminder fired");
            let when = format!("{} das {:02}:{:02}", reminders::CLIENT, reminder.hour, reminder.minute);
            match reminder.kind {
                reminders::Kind::Say => self.announce(reminders::CLIENT, &when, reminders::said(&reminder)),
                reminders::Kind::Ask => {
                    let sent = self.send_as(None, &reminder.text, settings.clone(), Some(reminders::CLIENT.into()));
                    if let Err(e) = sent {
                        self.announce(
                            reminders::CLIENT,
                            &when,
                            format!("Era hora de fazer \"{}\", mas não deu: {e}.", reminder.text),
                        );
                    }
                }
            }
        }
        if !missed.is_empty() {
            let offset = self.reminders.offset();
            let lines: Vec<String> = missed
                .iter()
                .map(|r| {
                    let iso = reminders::local_iso(r.next, offset);
                    format!("- {}/{} às {}: {}", &iso[8..10], &iso[5..7], &iso[11..16], r.text)
                })
                .collect();
            let answer = format!("Enquanto eu estava fechado, você tinha:\n{}", lines.join("\n"));
            self.announce(reminders::CLIENT, "Lembretes perdidos", answer);
        }
    }

    /// What the daemon calls every few seconds: due reminders, what is watched, the morning brief.
    /// `idle`: seconds since the user last touched the PC.
    pub async fn tick(self: &Arc<Self>, settings: &Settings, idle: Option<u64>) {
        self.fire_due(settings);
        self.check_watches(settings);
        self.good_morning(idle).await;
        self.devotional_nudge(idle).await;
        self.check_health().await;
    }

    /// A full disk, memory high for a while: said once a day each.
    async fn check_health(self: &Arc<Self>) {
        let now = now_secs();
        if !self.alerts.due(now) {
            return;
        }
        let Ok(quick) = tokio::task::spawn_blocking(aureola_tools::system::quick_health).await else { return };
        for alert in self.alerts.check(now, self.reminders.offset(), &quick) {
            tracing::info!(%alert, "a PC health alert");
            self.announce(watch::CLIENT, "Saúde do PC", alert);
        }
    }

    fn tell(self: &Arc<Self>, fired: watch::Fired, settings: &Settings) {
        tracing::info!(message = %fired.message, "a watch fired");
        match fired.ask {
            Some(ask) => {
                if let Err(e) = self.send_as(None, &ask, settings.clone(), Some(watch::CLIENT.into())) {
                    self.announce(
                        watch::CLIENT,
                        &fired.title,
                        format!("{} (não consegui ver mais: {e})", fired.message),
                    );
                }
            }
            None => self.announce(watch::CLIENT, &fired.title, fired.message),
        }
    }

    /// Downloads, folders and programs now; sites (every half hour) in the background.
    fn check_watches(self: &Arc<Self>, settings: &Settings) {
        let now = now_secs();
        for fired in self.watches.check(now, &aureola_tools::system::is_running) {
            self.tell(fired, settings);
        }
        for (id, url) in self.watches.sites_due(now) {
            let agent = self.clone();
            let settings = settings.clone();
            tokio::spawn(async move {
                match agent.read_site(&url).await {
                    Some(text) => {
                        if let Some(fired) = agent.watches.site_read(&id, &text) {
                            agent.tell(fired, &settings);
                        }
                    }
                    None => tracing::warn!(%url, "could not read a watched site"),
                }
            });
        }
    }

    /// A page's text: in a tab of Aureola's own browser (sites that need a browser), else downloaded.
    async fn read_site(&self, url: &str) -> Option<String> {
        if let Some(workbench) = &self.workbench
            && let Ok(bench) = workbench.open().await
        {
            let cx = || self.tool_cx.clone();
            let mut text = None;
            if let Some(open) = bench.tools.get("browser_open")
                && open.run(serde_json::json!({"url": url}), cx()).await.is_ok()
            {
                tokio::time::sleep(std::time::Duration::from_secs(3)).await;
                if let Some(read) = bench.tools.get("browser_read")
                    && let Ok(page) = read.run(serde_json::json!({"whole": true}), cx()).await
                {
                    text = Some(page["text"].as_str().map_or_else(|| page.to_string(), str::to_string));
                }
            }
            bench.close.await;
            if text.is_some() {
                return text;
            }
        }
        let http = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(20))
            .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0 Safari/537.36")
            .build()
            .ok()?;
        let html = http.get(url).send().await.ok()?.text().await.ok()?;
        Some(strip_html(&html))
    }

    /// "Bom dia" once a day, the first time the user is at the PC.
    pub async fn good_morning(self: &Arc<Self>, idle: Option<u64>) -> bool {
        let (now, offset) = (now_secs(), self.reminders.offset());
        if !self.morning.due(now, offset, idle) {
            return false;
        }
        self.morning.mark(now, offset);
        let weather = self.morning.weather().await;
        let today_day = (now + offset).div_euclid(86_400);
        let mut today: Vec<_> = self
            .reminders
            .list()
            .into_iter()
            .filter(|r| r.next >= now && (r.next + offset).div_euclid(86_400) == today_day)
            .collect();
        today.sort_by_key(|r| r.next);
        let today: Vec<(u8, u8, String)> = today.into_iter().map(|r| (r.hour as u8, r.minute as u8, r.text)).collect();
        let watching: Vec<String> = self.watches.list().iter().map(watch::describe).collect();
        let mut text = morning::brief(now, offset, weather.as_ref(), self.morning.city().as_deref(), &today, &watching);
        // On Sundays, a verse to start the week.
        if (today_day + 4).rem_euclid(7) == 0 {
            text.push_str(&format!("\n\n{}", self.devotional.verse(today_day).await));
        }
        tracing::info!("good morning said");
        self.announce(morning::CLIENT, morning::greeting(now, offset), text);
        true
    }

    /// The evening nudge: the day's chapter opened on screen when the user has not read yet.
    pub async fn devotional_nudge(self: &Arc<Self>, idle: Option<u64>) -> bool {
        let (now, offset) = (now_secs(), self.reminders.offset());
        if !self.devotional.due(now, offset, idle) {
            return false;
        }
        self.devotional.mark_shown(now, offset);
        let text = self.devotional.nudge();
        tracing::info!("devotional nudge said");
        self.announce(devotional::CLIENT, "Leitura da Bíblia", text);
        true
    }

    /// A short conversation Aureola starts by itself (a reminder, a notice, the morning brief), with
    /// `label` as who started it: `said` as the line on top, then `answer`. The user can reply in it.
    fn announce(self: &Arc<Self>, label: &str, said: &str, answer: String) {
        let session_id = new_id("s");
        let run_id = new_id("r");
        let mut session = Session::new(session_id.clone(), Some(self.sessions_dir.clone()));
        self.emit(Event::RunStarted {
            run_id: run_id.clone(),
            session_id: session_id.clone(),
            model: label.to_lowercase(),
            text: said.to_string(),
            client: Some(label.to_string()),
            files: Vec::new(),
        });
        session.push(Content::user(vec![Part::text(said)]));
        session.push(Content::model(vec![Part::text(answer.clone())]));
        self.emit(Event::TextDelta { run_id: run_id.clone(), text: answer });
        self.sessions.lock().expect("sessions lock").insert(session_id.clone(), Arc::new(AsyncMutex::new(session)));
        let today_usd = self.ledger.lock().expect("ledger lock").today().1.usd;
        self.emit(Event::RunFinished {
            run_id,
            session_id,
            outcome: RunOutcome::Done,
            message: None,
            steps: 0,
            usage: TokenUsage::default(),
            cost_usd: Some(0.0),
            today_usd,
        });
    }

    /// Ends a run done without the model: the history gets the words only, the window the answer.
    fn answer_at_once(&self, session: &mut Session, run_id: &str, text: &str, answer: String) -> Option<String> {
        session.push(Content::user(vec![Part::text(text)]));
        session.push(Content::model(vec![Part::text(answer.clone())]));
        self.emit(Event::TextDelta { run_id: run_id.to_string(), text: answer });
        None
    }

    /// The loop. `Ok(note)` when the model answered (with an optional remark, e.g. a cut answer).
    async fn steps(
        &self,
        session: &mut Session,
        run_id: &str,
        (text, files): (&str, &[String]),
        settings: &Settings,
        cancel: &Cancel,
        tally: &mut Tally,
    ) -> Result<Option<String>, Stop> {
        // No Gemini key is fine while another provider's key is there (an empty key: Gemini is skipped).
        let has_keys = !aureola_core::keys::load(&self.data_dir).keys.is_empty();
        let key = match (self.key)() {
            Ok(Some(key)) => key,
            Ok(None) if has_keys => String::new(),
            Ok(None) => {
                return Err(Stop::failed(
                    "Falta a chave da API do Gemini. Crie uma em https://aistudio.google.com/apikey e cole na Auréola.",
                ));
            }
            Err(_) if has_keys => String::new(),
            Err(e) => return Err(Stop::failed(format!("Não consegui ler a chave da API do Gemini: {e}"))),
        };

        let now = aureola_core::time::utc_datetime(SystemTime::now());
        // Read the vault's notes once per message: what the user changed in Obsidian counts at once.
        let system_instruction = match &self.vault {
            Some(vault) => format!("{}{}", self.system_instruction, vault.brief()),
            None => self.system_instruction.clone(),
        };
        let mut parts = vec![Part::text(text)];
        parts.extend(attach::parts(files));
        parts.push(Part::text(format!("[current time: {now} UTC]")));
        if settings.spoken {
            parts.push(Part::text(
                "[spoken: the user said this out loud (transcribed: a word may be off) and hears your answer read out loud]",
            ));
        }
        session.push(Content::user(parts));

        let mut repeats = repeats::Repeats::default();
        loop {
            if tally.steps >= settings.max_steps {
                return Err(Stop::limit(format!(
                    "Parei depois de {} passos (agent.max_steps no config).",
                    settings.max_steps
                )));
            }
            if tally.cost >= settings.max_cost_per_run_usd {
                return Err(Stop::limit(format!(
                    "Parei em ≈US${:.4}, o limite deste pedido (agent.max_cost_per_run_usd no config).",
                    tally.cost
                )));
            }
            tally.steps += 1;

            let request = self.request(&session.history, settings, &system_instruction, &self.tools, "AUTO");
            let stream = self.open_stream(&key, settings, &request, run_id, cancel, &mut tally.model).await?;
            let model = tally.model.clone();
            let mut usage = None;
            let answer = self.read_answer(stream, Some(run_id), cancel, &mut usage).await;
            if let Some(usage) = usage {
                tally.add(&usage, price_for(&model, SystemTime::now()));
                self.record(&model, &usage);
            }
            let Answer { parts, finish } = answer?;

            let reply = Content::model(parts);
            let calls: Vec<FunctionCall> = reply.function_calls().cloned().collect();
            if !reply.parts.is_empty() {
                session.push(reply);
            }
            if calls.is_empty() {
                return match finish.as_deref() {
                    None | Some("STOP") => Ok(None),
                    Some("MAX_TOKENS") => {
                        Ok(Some("A resposta chegou ao limite de tamanho do Gemini e foi cortada.".into()))
                    }
                    Some(other) => Err(Stop::failed(format!("O Gemini parou sem responder ({other})."))),
                };
            }
            let spent = Mutex::new(Spent::default());
            let budget = settings.max_cost_per_run_usd - tally.cost;
            // A call that keeps giving the same result is not run again (the model is told why).
            let refuse = repeats.check(&calls);
            let ran: Vec<(FunctionCall, bool)> =
                calls.iter().cloned().zip(refuse.iter().map(Option::is_none)).collect();
            let responses = self
                .call_tools(session, run_id, tally.steps, calls, refuse, settings, budget, &spent, cancel, Caller::Run)
                .await;
            tally.merge(&spent.lock().expect("spent lock"));
            let responses = responses?;
            let results = responses.iter().filter_map(|part| part.function_response.as_ref());
            for ((call, ran), result) in ran.iter().zip(results) {
                if *ran {
                    repeats.saw(call, &result.response);
                }
            }
            session.push(Content::user(responses));
        }
    }

    /// Reads one answer to the end. With `show`, its text goes to the window as it comes (the run's
    /// own answer; a helper's report does not). `usage` gets the tokens even when it fails midway.
    async fn read_answer(
        &self,
        mut stream: ResponseStream,
        show: Option<&str>,
        cancel: &Cancel,
        usage: &mut Option<UsageMetadata>,
    ) -> Result<Answer, Stop> {
        let mut parts = Vec::new();
        let mut finish = None;
        let mut blocked = None;
        loop {
            let next = tokio::select! {
                () = cancel.cancelled() => return Err(Stop::cancelled()),
                next = stream.next() => next,
            };
            let chunk = match next {
                None => break,
                Some(Ok(chunk)) => chunk,
                Some(Err(e)) => return Err(Stop::failed(format!("A resposta do Gemini parou no meio: {e}"))),
            };
            if chunk.usage_metadata.is_some() {
                *usage = chunk.usage_metadata;
            }
            if let Some(reason) = chunk.prompt_feedback.and_then(|f| f.block_reason) {
                blocked = Some(reason);
            }
            if let Some(candidate) = chunk.candidates.into_iter().next() {
                for part in candidate.content.map(|c| c.parts).unwrap_or_default() {
                    if let Some(run_id) = show
                        && part.thought != Some(true)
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
        if let Some(reason) = blocked {
            return Err(Stop::failed(format!("O Gemini recusou este pedido ({reason}).")));
        }
        Ok(Answer { parts, finish })
    }

    /// One request: the conversation, an instruction and tools. `mode` "NONE" forbids tool calls
    /// (a helper that must write its report now).
    fn request(
        &self,
        history: &[Content],
        settings: &Settings,
        instruction: &str,
        tools: &Registry,
        mode: &str,
    ) -> GenerateContentRequest {
        let declarations = tools
            .specs()
            .into_iter()
            .map(|spec| FunctionDeclaration {
                name: spec.name.into(),
                description: spec.description.into(),
                parameters_json_schema: spec.schema,
            })
            .collect();
        GenerateContentRequest {
            contents: context::for_request(history),
            system_instruction: Some(Content::system(instruction.to_string())),
            tools: vec![aureola_gemini::Tool { function_declarations: declarations }],
            tool_config: Some(ToolConfig { function_calling_config: FunctionCallingConfig { mode: mode.into() } }),
            generation_config: Some(GenerationConfig {
                max_output_tokens: None,
                thinking_config: Some(ThinkingConfig {
                    thinking_level: Some(settings.thinking_level.to_ascii_uppercase()),
                    include_thoughts: None,
                }),
            }),
        }
    }

    /// Opens the stream on `model`, or on the next model of the list while it is busy or out of
    /// quota (updating `model`). Waits only when no model can answer right now.
    async fn open_stream(
        &self,
        key: &str,
        settings: &Settings,
        request: &GenerateContentRequest,
        run_id: &str,
        cancel: &Cancel,
        model: &mut String,
    ) -> Result<ResponseStream, Stop> {
        let models = self.models(settings, key);
        let models: Vec<&str> = models.iter().map(String::as_str).collect();
        let mut network_tries = 0;
        let mut busy_rounds = 0;
        let mut last_error = String::new();
        loop {
            let next = match self.pick(&models, busy_rounds) {
                Pick::Ready(next) => next,
                Pick::After(next, wait) => {
                    busy_rounds += 1;
                    tracing::warn!(%run_id, model = %next, ?wait, "no Gemini model can answer now; waiting");
                    self.emit(Event::GeminiWaiting {
                        run_id: run_id.to_string(),
                        attempt: busy_rounds,
                        delay_ms: wait.as_millis() as u64,
                        reason: last_error.clone(),
                    });
                    tokio::select! {
                        () = cancel.cancelled() => return Err(Stop::cancelled()),
                        () = tokio::time::sleep(wait) => {}
                    }
                    self.paused.lock().expect("paused lock").remove(&next);
                    continue;
                }
                Pick::Stop(message) => return Err(Stop::failed(message)),
            };
            if next != *model {
                tracing::info!(%run_id, from = %model, to = %next, "switching Gemini model");
                self.emit(Event::ModelChanged {
                    run_id: run_id.to_string(),
                    model: next.clone(),
                    reason: last_error.clone(),
                });
                *model = next;
            }

            // `minimal` thinking is a hard 400 (no fallback) on models that floor at `low`:
            // ask for the level this model accepts, cloning the request only when it differs.
            let level = aureola_gemini::thinking_level_for(model, &settings.thinking_level);
            let mut adjusted;
            let request = if level.eq_ignore_ascii_case(&settings.thinking_level) {
                request
            } else {
                adjusted = request.clone();
                if let Some(config) = adjusted.generation_config.as_mut() {
                    config.thinking_config = Some(ThinkingConfig {
                        thinking_level: Some(level.to_ascii_uppercase()),
                        include_thoughts: None,
                    });
                }
                &adjusted
            };
            let result = tokio::select! {
                () = cancel.cancelled() => return Err(Stop::cancelled()),
                result = self.answer(key, model, request) => result,
            };
            let foreign = aureola_core::keys::parse_model_id(model).is_some();
            match result {
                Ok(stream) => {
                    meter::clear_out(model);
                    return Ok(stream);
                }
                Err(e) => {
                    if let Some(pause) = pause_for(&e, foreign) {
                        tracing::warn!(%run_id, %model, why = ?pause.why, "setting this model aside: {e}");
                        meter::set_out(model, pause.why.words(&e), SystemTime::now() + (pause.until - Instant::now()));
                        self.paused.lock().expect("paused lock").insert(model.clone(), pause);
                        last_error = e.to_string();
                        continue;
                    }
                    if e.is_retryable() && network_tries < MAX_RETRIES {
                        network_tries += 1;
                        let delay = Duration::from_secs(1u64 << network_tries).min(MAX_RETRY_DELAY);
                        tracing::warn!(%run_id, attempt = network_tries, ?delay, "Gemini did not answer: {e}");
                        self.emit(Event::GeminiWaiting {
                            run_id: run_id.to_string(),
                            attempt: network_tries,
                            delay_ms: delay.as_millis() as u64,
                            reason: e.to_string(),
                        });
                        tokio::select! {
                            () = cancel.cancelled() => return Err(Stop::cancelled()),
                            () = tokio::time::sleep(delay) => {}
                        }
                        continue;
                    }
                    return Err(Stop::failed(explain(&e)));
                }
            }
        }
    }

    /// Every model to try, in order: Gemini's (when there is a Gemini key), then each other key's
    /// model in the order the keys panel shows.
    fn models(&self, settings: &Settings, gemini_key: &str) -> Vec<String> {
        let mut models: Vec<String> = Vec::new();
        if !gemini_key.is_empty() {
            models.extend(settings.models().into_iter().map(str::to_string));
        }
        models.extend(aureola_core::keys::load(&self.data_dir).keys.iter().map(aureola_core::keys::KeyEntry::model_id));
        if models.is_empty() {
            models.extend(settings.models().into_iter().map(str::to_string));
        }
        models
    }

    /// One answer from `model`: Gemini, or the provider of the key the model names.
    async fn answer(
        &self,
        gemini_key: &str,
        model: &str,
        request: &GenerateContentRequest,
    ) -> Result<ResponseStream, GeminiError> {
        let refused = |code: &str, message: String| GeminiError::Api {
            status: 401,
            code: code.into(),
            message,
            retry_after: None,
        };
        match aureola_core::keys::parse_model_id(model) {
            Some((provider, name, id)) => match aureola_core::keys::secret(&self.data_dir, id) {
                Ok(Some(secret)) => self.gemini.stream_other(provider, &secret, model, name, request).await,
                _ => Err(refused(
                    "missing_key",
                    format!("{}: a chave sumiu do Gerenciador de Credenciais", provider.name()),
                )),
            },
            None if gemini_key.is_empty() => Err(refused("no_key", "Gemini: não há chave do Gemini".into())),
            None => self.gemini.stream(gemini_key, model, request).await,
        }
    }

    /// Notes what one answer spent on its key (for the keys panel's bars).
    fn record(&self, model: &str, usage: &UsageMetadata) {
        match aureola_core::keys::parse_model_id(model) {
            Some((provider, _, id)) => {
                let cost = price_for(model, SystemTime::now()).map_or(0.0, |price| cost_usd(price, usage));
                aureola_core::keys::add_spent(
                    &self.data_dir,
                    id,
                    cost,
                    usage.prompt_token_count,
                    usage.candidates_token_count + usage.thoughts_token_count,
                );
                if provider == aureola_core::keys::Provider::Deepseek
                    && let Some((balance, _)) = meter::get(model).balance
                {
                    aureola_core::keys::saw_balance(&self.data_dir, id, balance);
                }
            }
            None => aureola_core::keys::count_gemini(&self.data_dir, model),
        }
    }

    /// The first model of the list that is not set aside right now (the main model if all are).
    fn first_ready(&self, settings: &Settings) -> String {
        let now = Instant::now();
        let paused = self.paused.lock().expect("paused lock");
        let key = (self.key)().ok().flatten().unwrap_or_default();
        let models = self.models(settings, &key);
        models.iter().find(|m| paused.get(*m).is_none_or(|p| p.until <= now)).unwrap_or(&models[0]).clone()
    }

    /// Where the next request goes: the first model not set aside; when all are, a short wait for
    /// one that is only busy or whose rate limit ends soon; else a message saying why not.
    fn pick(&self, models: &[&str], busy_rounds: u32) -> Pick {
        let now = Instant::now();
        let mut paused = self.paused.lock().expect("paused lock");
        paused.retain(|_, p| p.until > now);
        if let Some(model) = models.iter().find(|m| !paused.contains_key(**m)) {
            return Pick::Ready(model.to_string());
        }
        let why = |model: &str| paused.get(model).map(|p| p.why);
        if busy_rounds < BUSY_ROUNDS
            && let Some(model) = models.iter().find(|m| why(m) == Some(Why::Busy))
        {
            return Pick::After(model.to_string(), Duration::from_secs(2u64 << busy_rounds));
        }
        let limited = models
            .iter()
            .filter_map(|m| {
                paused.get(*m).filter(|p| matches!(p.why, Why::Limit | Why::Spent)).map(|p| (*m, p.until - now))
            })
            .min_by_key(|(_, wait)| *wait);
        let list = models.join(", ");
        match limited {
            Some((model, wait)) if wait <= MAX_RETRY_DELAY => Pick::After(model.to_string(), wait),
            Some((_, wait)) => Pick::Stop(format!(
                "Acabou a cota ou o crédito em todos os modelos que a Auréola usa ({list}). Volta em {}. Para seguir \
                 antes disso, ponha outra chave (Gemini, Claude, OpenAI ou DeepSeek) em \"Chaves e limites\", na \
                 barra lateral, ou ponha crédito na conta da chave.",
                human_wait(wait)
            )),
            None if models.iter().any(|m| why(m) == Some(Why::Busy)) => {
                Pick::Stop(format!("Os modelos estão sobrecarregados agora ({list}). Tente de novo daqui a pouco."))
            }
            None => Pick::Stop(format!(
                "Nenhum modelo aceitou as chaves da Auréola ({list}). Confira as chaves em \"Chaves e limites\", na \
                 barra lateral, e gemini.model no config."
            )),
        }
    }

    /// Runs one turn's tool calls. `budget` is what the run may still spend (research helpers stop
    /// there); what helpers spend is added to `spent`.
    #[allow(clippy::too_many_arguments)]
    async fn call_tools(
        &self,
        session: &Session,
        run_id: &str,
        step: u32,
        calls: Vec<FunctionCall>,
        refuse: Vec<Option<String>>,
        settings: &Settings,
        budget: f64,
        spent: &Mutex<Spent>,
        cancel: &Cancel,
        caller: Caller<'_>,
    ) -> Result<Vec<Part>, Stop> {
        let (tools, helper) = match caller {
            Caller::Run => (&self.tools, None),
            Caller::Helper { number, tools } => (tools, Some(number)),
        };
        // Decide (and ask) one call at a time, so approvals come up in order…
        let mut planned = Vec::with_capacity(calls.len());
        for (index, call) in calls.into_iter().enumerate() {
            let own_id = call.id.clone().unwrap_or_else(|| format!("{run_id}.{step}.{index}"));
            let call_id = match helper {
                Some(number) => format!("h{number}.{step}.{index}.{own_id}"),
                None => own_id,
            };
            let tool = tools.get(&call.name);
            let summary =
                tool.as_ref().map_or_else(|| format!("unknown tool {:?}", call.name), |t| t.describe(&call.args));
            // A helper's steps carry its number, so the timeline can say whose they are.
            let mut shown_args = call.args.clone();
            if let (Some(number), Value::Object(map)) = (helper, &mut shown_args) {
                map.insert("_helper".into(), json!(number));
            }
            self.emit(Event::ToolCallStarted {
                run_id: run_id.to_string(),
                call_id: call_id.clone(),
                tool: call.name.clone(),
                summary: summary.clone(),
                args: shown_args,
            });
            let refused = refuse.get(index).cloned().flatten();
            let plan = match tool {
                _ if refused.is_some() => Plan::Refuse(refused.unwrap_or_default()),
                None => Plan::Refuse(format!("there is no tool named {:?}", call.name)),
                Some(_) if call.name == ask::NAME => match ask::Args::parse(call.args.clone()) {
                    Ok(args) => {
                        let answer = self.question(run_id, &call_id, args, cancel).await?;
                        session.record("question", json!({"call_id": call_id, "answer": answer}));
                        match answer {
                            Some(answer) => Plan::Done(json!({"answer": answer})),
                            None => Plan::Refuse("the user did not answer; ask again later or go on without it".into()),
                        }
                    }
                    Err(e) => Plan::Refuse(e.0),
                },
                Some(_) if call.name == research::NAME => match research::Args::parse(call.args.clone()) {
                    Ok(args) => Plan::Research(args.tasks),
                    Err(e) => Plan::Refuse(e.0),
                },
                Some(tool) => match decide(tool.tier(&call.args), settings.ask) {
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
                    Plan::Done(output) => Ok(output.clone()),
                    Plan::Research(tasks) => {
                        self.research(session, run_id, tasks, settings, budget, spent, cancel).await
                    }
                }
            }
        });
        let results = tokio::select! {
            () = cancel.cancelled() => return Err(Stop::cancelled()),
            results = futures_util::future::join_all(jobs) => results,
        };

        let mut parts = Vec::with_capacity(planned.len());
        for ((call_id, call, _), result) in planned.into_iter().zip(results) {
            let mut pictures = Vec::new();
            let (ok, summary, response) = match result {
                Ok(mut output) => {
                    // A picture goes to the model as a picture, beside the result.
                    let picture = output.as_object_mut().and_then(|o| o.remove(aureola_tools::PICTURE));
                    if let Some(picture) = picture
                        && let (Some(mime), Some(data)) = (picture["mime_type"].as_str(), picture["data"].as_str())
                    {
                        let extension = mime.rsplit('/').next().unwrap_or("img");
                        pictures.push(aureola_gemini::picture_part(mime, data, &format!("{call_id}.{extension}")));
                    }
                    (true, result_note(&output), json!({"output": output}))
                }
                Err(e) => (false, e.0.clone(), json!({"error": e.0})),
            };
            session.record(
                "tool",
                json!({"call_id": call_id, "tool": call.name, "args": call.args, "ok": ok, "summary": summary,
                       "helper": helper}),
            );
            self.emit(Event::ToolCallFinished {
                run_id: run_id.to_string(),
                call_id,
                tool: call.name.clone(),
                ok,
                summary,
            });
            parts.push(Part::function_response(FunctionResponse {
                name: call.name,
                id: call.id,
                response,
                parts: pictures,
            }));
        }
        Ok(parts)
    }

    /// `research`: one helper per task, all at once; their reports, in the order of the tasks.
    #[allow(clippy::too_many_arguments)]
    async fn research(
        &self,
        session: &Session,
        run_id: &str,
        tasks: &[String],
        settings: &Settings,
        budget: f64,
        spent: &Mutex<Spent>,
        cancel: &Cancel,
    ) -> Result<Value, ToolError> {
        let Some(workbench) = &self.workbench else {
            return Err(ToolError("research needs Aureola's window (its browser)".into()));
        };
        let key = match (self.key)() {
            Ok(Some(key)) => key,
            _ if !aureola_core::keys::load(&self.data_dir).keys.is_empty() => String::new(),
            _ => return Err(ToolError("no Gemini key".into())),
        };
        let helpers = tasks.iter().enumerate().map(|(index, task)| {
            let (key, number) = (key.as_str(), index + 1);
            async move {
                let report = self.helper(
                    workbench.as_ref(),
                    session,
                    run_id,
                    number,
                    task,
                    key,
                    settings,
                    budget,
                    spent,
                    cancel,
                );
                let mut entry = json!({"helper": number, "task": task});
                match report.await {
                    Ok(report) => entry["report"] = json!(report),
                    Err(error) => entry["error"] = json!(error),
                }
                entry
            }
        });
        let reports = futures_util::future::join_all(helpers).await;
        let found = reports.iter().filter(|r| r.get("report").is_some()).count();
        if found == 0 && !reports.is_empty() {
            let first = reports[0]["error"].as_str().unwrap_or("no report").to_string();
            return Err(ToolError(format!("no helper could finish: {first}")));
        }
        Ok(json!({"reports": reports}))
    }

    /// One helper, start to end: a tab of its own, a short conversation with Gemini using only
    /// that tab's tools, and its report. Boxed: its tool calls go through [`Agent::call_tools`]
    /// again.
    #[allow(clippy::too_many_arguments)]
    fn helper<'a>(
        &'a self,
        workbench: &'a dyn Workbench,
        session: &'a Session,
        run_id: &'a str,
        number: usize,
        task: &'a str,
        key: &'a str,
        settings: &'a Settings,
        budget: f64,
        spent: &'a Mutex<Spent>,
        cancel: &'a Cancel,
    ) -> BoxFuture<'a, Result<String, String>> {
        Box::pin(async move {
            let bench = workbench.open().await.map_err(|e| format!("could not open a tab: {e}"))?;
            let closer = Closer(Some(bench.close));
            let tools = bench.tools;
            let settings = Settings { thinking_level: "low".into(), ..settings.clone() };
            let now = aureola_core::time::utc_datetime(SystemTime::now());
            let mut history =
                vec![Content::user(vec![Part::text(task), Part::text(format!("[current time: {now} UTC]"))])];
            let mut model = self.first_ready(&settings);
            let mut result = Err("the helper did not finish".to_string());
            for step in 1..=research::HELPER_STEPS {
                if spent.lock().expect("spent lock").cost >= budget {
                    result = Err("the run's spending limit was reached".into());
                    break;
                }
                let last = step == research::HELPER_STEPS;
                if last && let Some(turn) = history.last_mut().filter(|c| c.role == "user") {
                    turn.parts.push(Part::text(
                        "[No more steps: write your report now, from what you found, without calling tools.]",
                    ));
                }
                let mode = if last { "NONE" } else { "AUTO" };
                let request = self.request(&history, &settings, &self.helper_instruction, &tools, mode);
                let stream = match self.open_stream(key, &settings, &request, run_id, cancel, &mut model).await {
                    Ok(stream) => stream,
                    Err(stop) => {
                        result = Err(stop.message);
                        break;
                    }
                };
                let mut usage = None;
                let answer = self.read_answer(stream, None, cancel, &mut usage).await;
                if let Some(usage) = usage {
                    spent.lock().expect("spent lock").add(&usage, price_for(&model, SystemTime::now()));
                    self.record(&model, &usage);
                }
                let answer = match answer {
                    Ok(answer) => answer,
                    Err(stop) => {
                        result = Err(stop.message);
                        break;
                    }
                };
                let reply = Content::model(answer.parts);
                let calls: Vec<FunctionCall> = reply.function_calls().cloned().collect();
                if calls.is_empty() {
                    let text: String = reply
                        .parts
                        .iter()
                        .filter(|p| p.thought != Some(true))
                        .filter_map(|p| p.text.as_deref())
                        .collect();
                    result = if text.trim().is_empty() {
                        Err("the helper gave no report".into())
                    } else {
                        Ok(research::clip_report(&text))
                    };
                    break;
                }
                history.push(reply);
                let caller = Caller::Helper { number, tools: &tools };
                let calls = Box::pin(self.call_tools(
                    session,
                    run_id,
                    step,
                    calls,
                    Vec::new(),
                    &settings,
                    budget,
                    spent,
                    cancel,
                    caller,
                ));
                match calls.await {
                    Ok(responses) => history.push(Content::user(responses)),
                    Err(stop) => {
                        result = Err(stop.message);
                        break;
                    }
                }
            }
            closer.close().await;
            session.record("helper", json!({"helper": number, "task": task, "ok": result.is_ok()}));
            result
        })
    }

    /// Shows the user a question (`ask_user`) and waits for the answer; `None` after the timeout.
    async fn question(
        &self,
        run_id: &str,
        call_id: &str,
        args: ask::Args,
        cancel: &Cancel,
    ) -> Result<Option<String>, Stop> {
        let question_id = new_id("q");
        let answer = self.questions.register(&question_id);
        self.emit(Event::QuestionAsked {
            run_id: run_id.to_string(),
            question_id: question_id.clone(),
            call_id: call_id.to_string(),
            question: args.question,
            options: args.options,
        });
        let answer = tokio::select! {
            () = cancel.cancelled() => {
                self.questions.forget(&question_id);
                self.emit(Event::QuestionAnswered { run_id: run_id.to_string(), question_id, answer: None });
                return Err(Stop::cancelled());
            }
            answer = tokio::time::timeout(QUESTION_TIMEOUT, answer) => answer,
        };
        self.questions.forget(&question_id);
        let answer = answer.ok().and_then(Result::ok).filter(|a| !a.is_empty());
        self.emit(Event::QuestionAnswered { run_id: run_id.to_string(), question_id, answer: answer.clone() });
        Ok(answer)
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

/// Whether an error means "this model can't answer now" (another one may), and for how long to
/// leave it alone. `None` for errors no other model would fix (a bad key, a bad request, no network).
/// `foreign`: the model is another provider's key (a refused key then sets only that key aside).
fn pause_for(error: &GeminiError, foreign: bool) -> Option<Pause> {
    let GeminiError::Api { status, code, retry_after, .. } = error else { return None };
    let spent = *status == 402
        || matches!(
            code.as_str(),
            "enforced_spend_limit_reached" | "insufficient_quota" | "billing_error" | "insufficient_balance"
        );
    let (why, wait) = match status {
        _ if spent => (Why::Spent, SPENT_PAUSE),
        429 => (Why::Limit, retry_after.unwrap_or(LIMIT_PAUSE)),
        500 | 502 | 503 | 504 | 529 => (Why::Busy, BUSY_PAUSE),
        404 => (Why::Missing, MAX_PAUSE),
        401 | 403 if foreign || code == "no_key" => (Why::Missing, MAX_PAUSE),
        _ => return None,
    };
    Some(Pause { until: Instant::now() + wait.min(MAX_PAUSE), why })
}

/// `50400 s` → `14 h`; `3000 s` → `50 min`.
fn human_wait(wait: Duration) -> String {
    let minutes = wait.as_secs().div_ceil(60);
    match (minutes / 60, minutes % 60) {
        (0, m) => format!("{m} min"),
        (h, 0) => format!("{h} h"),
        (h, m) => format!("{h} h {m} min"),
    }
}

/// A Gemini error in words the user can act on.
fn explain(error: &GeminiError) -> String {
    match error {
        GeminiError::Api { status: 400 | 401 | 403, message, .. }
            if message.contains("API key") || message.contains("API_KEY") =>
        {
            format!("O Gemini recusou a chave da API ({message}). Cole uma chave nova na Auréola.")
        }
        GeminiError::Network(_) | GeminiError::Idle(_) => {
            format!("Não consegui falar com o Gemini. Confira a internet e tente de novo. ({error})")
        }
        other => other.to_string(),
    }
}

/// Now, in unix seconds.
/// A web page as plain text (scripts and styles left out).
fn strip_html(html: &str) -> String {
    let mut text = String::with_capacity(html.len() / 3);
    let mut rest = html;
    while let Some(start) = rest.find('<') {
        text.push_str(&rest[..start]);
        text.push(' ');
        let lower = String::from_utf8_lossy(&rest.as_bytes()[start..(start + 8).min(rest.len())]).to_ascii_lowercase();
        let close = if lower.starts_with("<script") {
            "</script>"
        } else if lower.starts_with("<style") {
            "</style>"
        } else {
            ">"
        };
        match rest[start..].to_ascii_lowercase().find(close) {
            Some(end) => rest = &rest[start + end + close.len()..],
            None => {
                rest = "";
                break;
            }
        }
    }
    text.push_str(rest);
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Whether a run started by Aureola itself is a notice for the user (said out loud, the window
/// flashes, phones are told): a reminder, the morning brief, something watched.
pub fn is_notice(client: &str) -> bool {
    [reminders::CLIENT, morning::CLIENT, watch::CLIENT, devotional::CLIENT].contains(&client)
}

/// What the PC understands without the model.
enum Order {
    Snippet(snippets::Order),
    Health(health::Order),
    Reminder(reminders::Order),
    Watch(watch::Order),
    Morning(morning::Order),
    Devotional(devotional::Order),
}

impl Order {
    fn label(&self) -> &'static str {
        match self {
            Self::Reminder(_) => reminders::MODEL,
            Self::Watch(_) => "aviso",
            Self::Morning(_) => "bom dia",
            Self::Devotional(_) => "devocional",
            Self::Snippet(_) => "atalhos",
            Self::Health(_) => "saúde do pc",
        }
    }
}

fn now_secs() -> i64 {
    aureola_core::time::unix_secs(SystemTime::now())
}
