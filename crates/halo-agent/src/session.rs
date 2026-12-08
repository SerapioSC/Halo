//! A conversation: its history (sent to Gemini on every step) and its append-only log on disk
//! (`sessions\<id>.jsonl`). The log is also the audit trail: every message, model turn, tool call,
//! approval and run summary, one JSON object per line.

use std::fs::OpenOptions;
use std::io::Write;
use std::path::PathBuf;
use std::time::SystemTime;

use halo_gemini::Content;
use serde_json::{Value, json};

pub struct Session {
    pub id: String,
    pub history: Vec<Content>,
    log: Option<PathBuf>,
}

impl Session {
    /// A new, empty session that logs to `dir\<id>.jsonl` (no log when `dir` is `None`).
    pub fn new(id: String, dir: Option<PathBuf>) -> Self {
        let log = dir.map(|d| d.join(format!("{id}.jsonl")));
        Self { id, history: Vec::new(), log }
    }

    /// Adds a turn to the history and the log.
    pub fn push(&mut self, content: Content) {
        self.record("content", json!({"content": &content}));
        self.history.push(content);
    }

    /// Appends one record to the log. Failures are logged, never fatal.
    pub fn record(&self, kind: &str, mut fields: Value) {
        let Some(path) = &self.log else { return };
        if let Value::Object(map) = &mut fields {
            map.insert("at".into(), json!(halo_core::time::utc_datetime(SystemTime::now())));
            map.insert("kind".into(), json!(kind));
        }
        let line = format!("{fields}\n");
        let written = path
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|()| OpenOptions::new().create(true).append(true).open(path))
            .and_then(|mut file| file.write_all(line.as_bytes()));
        if let Err(e) = written {
            tracing::warn!("could not write the session log {}: {e}", path.display());
        }
    }

    /// Leaves the history valid for the next request after a run that stopped early:
    /// - a user message nobody answered is dropped (the user can simply send it again);
    /// - function calls still waiting get an error response (Gemini expects one per call);
    /// - the turn is closed with a short model note, so user and model turns keep alternating.
    pub fn repair(&mut self, len_before_run: usize, reason: &str) {
        if self.history.len() <= len_before_run {
            return;
        }
        if self.history.len() == len_before_run + 1 && self.history.last().is_some_and(|c| c.role == "user") {
            self.history.pop();
            self.record("dropped_message", json!({"reason": reason}));
            return;
        }
        if let Some(last) = self.history.last().filter(|c| c.role == "model") {
            let responses: Vec<_> = last
                .function_calls()
                .map(|call| {
                    halo_gemini::Part::function_response(halo_gemini::FunctionResponse {
                        name: call.name.clone(),
                        id: call.id.clone(),
                        response: json!({"error": reason}),
                    })
                })
                .collect();
            if !responses.is_empty() {
                self.push(Content::user(responses));
            }
        }
        if self.history.last().is_some_and(|c| c.role == "user") {
            self.push(Content::model(vec![halo_gemini::Part::text(format!("[Halo stopped this request: {reason}]"))]));
        }
    }
}

#[cfg(test)]
mod tests {
    use halo_gemini::{FunctionCall, Part};

    use super::*;

    #[test]
    fn log_lines_are_json_with_time_and_kind() {
        let dir = tempfile::tempdir().unwrap();
        let mut session = Session::new("s-test".into(), Some(dir.path().to_path_buf()));
        session.push(Content::user_text("oi"));
        session.record("run", json!({"steps": 1}));
        let text = std::fs::read_to_string(dir.path().join("s-test.jsonl")).unwrap();
        let lines: Vec<Value> = text.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0]["kind"], "content");
        assert_eq!(lines[0]["content"]["parts"][0]["text"], "oi");
        assert_eq!(lines[1]["steps"], 1);
        assert!(lines[1]["at"].as_str().unwrap().ends_with('Z'));
    }

    #[test]
    fn repair_drops_unanswered_messages() {
        let mut session = Session::new("s".into(), None);
        session.push(Content::user_text("first"));
        session.push(Content::model(vec![Part::text("answer")]));
        let before = session.history.len();
        session.push(Content::user_text("second"));
        session.repair(before, "failed");
        assert_eq!(session.history.len(), 2);
    }

    #[test]
    fn repair_answers_dangling_calls() {
        let mut session = Session::new("s".into(), None);
        session.push(Content::user_text("do it"));
        let call = FunctionCall { name: "run_shell".into(), id: Some("c1".into()), ..FunctionCall::default() };
        session.push(Content::model(vec![Part { function_call: Some(call), ..Part::default() }]));
        session.repair(0, "cancelled by the user");
        let roles: Vec<&str> = session.history.iter().map(|c| c.role.as_str()).collect();
        assert_eq!(roles, ["user", "model", "user", "model"]);
        let response = session.history[2].parts[0].function_response.as_ref().unwrap();
        assert_eq!(response.id.as_deref(), Some("c1"));
        assert_eq!(response.response["error"], "cancelled by the user");
        assert!(session.history[3].text().contains("cancelled by the user"));
    }

    #[test]
    fn repair_closes_a_turn_that_ended_on_tool_results() {
        let mut session = Session::new("s".into(), None);
        session.push(Content::user_text("do it"));
        session.push(Content::model(vec![Part::text("calling")]));
        session.push(Content::user(vec![Part::text("tool results")]));
        session.repair(0, "Gemini broke off");
        assert_eq!(session.history.last().unwrap().role, "model");
        // Nothing was added by the run: nothing to repair.
        let len = session.history.len();
        session.repair(len, "x");
        assert_eq!(session.history.len(), len);
    }
}
