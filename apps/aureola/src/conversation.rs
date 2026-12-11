//! The conversation on screen is a pure function of the brain's events: live ones, and the
//! transcript replayed when the window (re)connects. [`Conversation::apply`] folds one event in.

use std::collections::HashMap;

use aureola_protocol::{Event, RunOutcome};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolState {
    Running,
    Waiting,
    Ok,
    Error,
    Denied,
}

#[derive(Debug, Clone)]
pub struct ToolStep {
    pub call_id: String,
    pub tool: String,
    pub summary: String,
    /// The call's arguments (for the line the conversation shows).
    pub args: serde_json::Value,
    pub state: ToolState,
    /// When it started and finished (ms since the epoch; unknown in a replayed transcript).
    pub started_ms: Option<u64>,
    pub finished_ms: Option<u64>,
    /// The result note or the error.
    pub note: Option<String>,
    pub approval_id: Option<String>,
}

/// Aureola asked the user something (`ask_user`).
#[derive(Debug, Clone)]
pub struct QuestionStep {
    pub question_id: String,
    pub question: String,
    pub options: Vec<String>,
    /// Still waiting for the answer.
    pub open: bool,
    pub answer: Option<String>,
}

#[derive(Debug, Clone)]
pub enum Step {
    Tool(ToolStep),
    Text(String),
    Question(QuestionStep),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Running,
    Finished(RunOutcome),
}

#[derive(Debug, Clone)]
pub struct Turn {
    pub run_id: String,
    pub session_id: String,
    /// The model answering (it changes when Gemini is busy and Aureola switches).
    pub model: String,
    pub text: String,
    /// Another program using Aureola's tools (through MCP), not the user.
    pub client: Option<String>,
    /// Names of the files attached to the message.
    pub files: Vec<String>,
    pub steps: Vec<Step>,
    pub status: Status,
    pub message: Option<String>,
    /// Gemini is busy: when Aureola tries again (ms since the epoch).
    pub retry_at_ms: Option<u64>,
}

impl Turn {
    pub fn running(&self) -> bool {
        self.status == Status::Running
    }

    fn tool_mut(&mut self, call_id: &str) -> Option<&mut ToolStep> {
        self.steps.iter_mut().find_map(|step| match step {
            Step::Tool(tool) if tool.call_id == call_id => Some(tool),
            _ => None,
        })
    }
}

/// What the orb shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Activity {
    Idle,
    Thinking,
    Writing,
    Acting,
    Approval,
    Error,
}

#[derive(Debug, Default)]
pub struct Conversation {
    /// The conversation shown; `None` before the first message.
    pub session_id: Option<String>,
    /// Every run seen, of any conversation (the CLI may run others), by id.
    runs: HashMap<String, Turn>,
    /// Run ids in the order they started.
    order: Vec<String>,
}

impl Conversation {
    /// The newest turn of the shown conversation.
    pub fn latest(&self) -> Option<&Turn> {
        self.turns().last()
    }

    /// The turns of the shown conversation, oldest first.
    pub fn turns(&self) -> impl DoubleEndedIterator<Item = &Turn> {
        let session = self.session_id.as_deref();
        self.order
            .iter()
            .filter_map(|id| self.runs.get(id))
            .filter(move |turn| Some(turn.session_id.as_str()) == session)
    }

    /// Folds `event` in. `at_ms` is when it happened, or `None` when replaying a transcript.
    pub fn apply(&mut self, event: &Event, at_ms: Option<u64>) {
        if let Event::RunStarted { run_id, session_id, model, text, client, files } = event {
            if !self.runs.contains_key(run_id) {
                self.order.push(run_id.clone());
            }
            self.runs.insert(
                run_id.clone(),
                Turn {
                    run_id: run_id.clone(),
                    session_id: session_id.clone(),
                    model: model.clone(),
                    text: text.clone(),
                    client: client.clone(),
                    files: files.clone(),
                    steps: Vec::new(),
                    status: Status::Running,
                    message: None,
                    retry_at_ms: None,
                },
            );
            return;
        }
        let Some(turn) = event.run_id().and_then(|id| self.runs.get_mut(id)) else { return };
        match event {
            Event::GeminiWaiting { delay_ms, .. } => {
                turn.retry_at_ms = Some(at_ms.unwrap_or_else(now_ms) + delay_ms);
            }
            Event::ModelChanged { model, .. } => {
                turn.model.clone_from(model);
                turn.retry_at_ms = None;
            }
            Event::TextDelta { text, .. } => {
                turn.retry_at_ms = None;
                match turn.steps.last_mut() {
                    Some(Step::Text(last)) => last.push_str(text),
                    _ => turn.steps.push(Step::Text(text.clone())),
                }
            }
            Event::ToolCallStarted { call_id, tool, summary, args, .. } => {
                turn.retry_at_ms = None;
                turn.steps.push(Step::Tool(ToolStep {
                    call_id: call_id.clone(),
                    tool: tool.clone(),
                    summary: summary.clone(),
                    args: args.clone(),
                    state: ToolState::Running,
                    started_ms: at_ms,
                    finished_ms: None,
                    note: None,
                    approval_id: None,
                }));
            }
            Event::ApprovalRequested { call_id, approval_id, summary, .. } => {
                if let Some(step) = turn.tool_mut(call_id) {
                    step.state = ToolState::Waiting;
                    step.approval_id = Some(approval_id.clone());
                    step.summary.clone_from(summary);
                }
            }
            Event::ApprovalResolved { approval_id, approved, .. } => {
                for step in &mut turn.steps {
                    if let Step::Tool(tool) = step
                        && tool.approval_id.as_ref() == Some(approval_id)
                    {
                        tool.state = if *approved { ToolState::Running } else { ToolState::Denied };
                    }
                }
            }
            Event::QuestionAsked { question_id, call_id, question, options, .. } => {
                turn.retry_at_ms = None;
                // The question takes the place of its tool row.
                turn.steps.retain(|step| !matches!(step, Step::Tool(tool) if tool.call_id == *call_id));
                turn.steps.push(Step::Question(QuestionStep {
                    question_id: question_id.clone(),
                    question: question.clone(),
                    options: options.clone(),
                    open: true,
                    answer: None,
                }));
            }
            Event::QuestionAnswered { question_id, answer, .. } => {
                for step in &mut turn.steps {
                    if let Step::Question(q) = step
                        && q.question_id == *question_id
                    {
                        q.open = false;
                        q.answer.clone_from(answer);
                    }
                }
            }
            Event::ToolCallFinished { tool, .. } if tool == "ask_user" => {}
            Event::ToolCallFinished { call_id, ok, summary, .. } => {
                if let Some(step) = turn.tool_mut(call_id) {
                    if step.state != ToolState::Denied {
                        step.state = if *ok { ToolState::Ok } else { ToolState::Error };
                    }
                    step.note = (!summary.is_empty()).then(|| summary.clone());
                    step.finished_ms = at_ms;
                }
            }
            Event::RunFinished { outcome, message, .. } => {
                turn.status = Status::Finished(*outcome);
                turn.message.clone_from(message);
                turn.retry_at_ms = None;
                for step in &mut turn.steps {
                    match step {
                        Step::Tool(tool) if matches!(tool.state, ToolState::Running | ToolState::Waiting) => {
                            tool.state = ToolState::Error;
                        }
                        Step::Question(question) => question.open = false,
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }

    /// Replaces what is known about `session_id` with its transcript, and shows it.
    pub fn load(&mut self, session_id: &str, events: &[Event]) {
        self.runs.retain(|_, turn| turn.session_id != session_id);
        let runs = &self.runs;
        self.order.retain(|id| runs.contains_key(id));
        self.session_id = Some(session_id.to_string());
        for event in events {
            self.apply(event, None);
        }
    }

    pub fn activity(&self) -> Activity {
        let Some(turn) = self.latest() else { return Activity::Idle };
        match turn.status {
            Status::Finished(RunOutcome::Failed | RunOutcome::Limit) => return Activity::Error,
            Status::Finished(_) => return Activity::Idle,
            Status::Running => {}
        }
        let mut acting = false;
        for step in &turn.steps {
            match step {
                Step::Tool(tool) if tool.state == ToolState::Waiting => return Activity::Approval,
                Step::Question(question) if question.open => return Activity::Approval,
                Step::Tool(tool) if tool.state == ToolState::Running => acting = true,
                _ => {}
            }
        }
        if acting {
            Activity::Acting
        } else if matches!(turn.steps.last(), Some(Step::Text(_))) {
            Activity::Writing
        } else {
            Activity::Thinking
        }
    }

    /// The approval waiting in the shown conversation, if any.
    pub fn pending_approval(&self) -> Option<&ToolStep> {
        let turn = self.latest().filter(|turn| turn.running())?;
        turn.steps.iter().find_map(|step| match step {
            Step::Tool(tool) if tool.state == ToolState::Waiting => Some(tool),
            _ => None,
        })
    }

    /// The question waiting for the user in the shown conversation, if any.
    pub fn pending_question(&self) -> Option<&QuestionStep> {
        let turn = self.latest().filter(|turn| turn.running())?;
        turn.steps.iter().find_map(|step| match step {
            Step::Question(question) if question.open => Some(question),
            _ => None,
        })
    }

    pub fn busy(&self) -> bool {
        self.latest().is_some_and(Turn::running)
    }

    /// Whether `run_id` belongs to the conversation shown.
    pub fn shows(&self, run_id: &str) -> bool {
        self.runs.get(run_id).is_some_and(|turn| Some(&turn.session_id) == self.session_id.as_ref())
    }
}

pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

#[cfg(test)]
mod tests {
    use super::*;
    use aureola_protocol::TokenUsage;
    use serde_json::json;

    fn started(run: &str, session: &str) -> Event {
        Event::RunStarted {
            run_id: run.into(),
            session_id: session.into(),
            model: "m".into(),
            text: "oi".into(),
            client: None,
            files: Vec::new(),
        }
    }

    #[test]
    fn folds_a_run_with_tools_and_text() {
        let mut c = Conversation { session_id: Some("s".into()), ..Conversation::default() };
        c.apply(&started("r", "s"), Some(1));
        assert_eq!(c.activity(), Activity::Thinking);
        c.apply(
            &Event::ToolCallStarted {
                run_id: "r".into(),
                call_id: "c".into(),
                tool: "launch".into(),
                summary: "notepad".into(),
                args: json!({}),
            },
            Some(2),
        );
        assert_eq!(c.activity(), Activity::Acting);
        c.apply(
            &Event::ToolCallFinished {
                run_id: "r".into(),
                call_id: "c".into(),
                tool: "launch".into(),
                ok: true,
                summary: "opened".into(),
            },
            Some(3),
        );
        c.apply(&Event::TextDelta { run_id: "r".into(), text: "Abri ".into() }, Some(4));
        c.apply(&Event::TextDelta { run_id: "r".into(), text: "o Bloco.".into() }, Some(5));
        assert_eq!(c.activity(), Activity::Writing);
        let turn = c.latest().unwrap();
        assert_eq!(turn.steps.len(), 2);
        assert!(matches!(&turn.steps[1], Step::Text(t) if t == "Abri o Bloco."));
        c.apply(
            &Event::RunFinished {
                run_id: "r".into(),
                session_id: "s".into(),
                outcome: RunOutcome::Done,
                message: None,
                steps: 2,
                usage: TokenUsage::default(),
                cost_usd: Some(0.001),
                today_usd: 0.01,
            },
            Some(6),
        );
        assert_eq!(c.activity(), Activity::Idle);
        assert!(!c.busy());
    }

    #[test]
    fn other_conversations_do_not_show_and_load_replaces() {
        let mut c = Conversation { session_id: Some("a".into()), ..Conversation::default() };
        c.apply(&started("r1", "b"), Some(1));
        assert!(c.latest().is_none() && !c.shows("r1"));
        c.apply(&started("r2", "a"), Some(2));
        c.load("a", &[started("r3", "a")]);
        assert_eq!(c.latest().unwrap().run_id, "r3");
        assert!(c.shows("r3") && !c.shows("r2"));
    }

    #[test]
    fn approvals_wait_then_resolve() {
        let mut c = Conversation { session_id: Some("s".into()), ..Conversation::default() };
        c.apply(&started("r", "s"), None);
        c.apply(
            &Event::ToolCallStarted {
                run_id: "r".into(),
                call_id: "c".into(),
                tool: "run_shell".into(),
                summary: "x".into(),
                args: json!({}),
            },
            None,
        );
        c.apply(
            &Event::ApprovalRequested {
                run_id: "r".into(),
                approval_id: "a".into(),
                call_id: "c".into(),
                tool: "run_shell".into(),
                summary: "Remove-Item x".into(),
                args: json!({}),
            },
            None,
        );
        assert_eq!(c.activity(), Activity::Approval);
        assert_eq!(c.pending_approval().unwrap().approval_id.as_deref(), Some("a"));
        c.apply(&Event::ApprovalResolved { run_id: "r".into(), approval_id: "a".into(), approved: false }, None);
        assert!(c.pending_approval().is_none());
    }
}
