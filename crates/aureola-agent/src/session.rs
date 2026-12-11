//! A conversation: its history (sent to Gemini on every step) and its append-only log on disk
//! (`sessions\<id>.jsonl`). The log is also the audit trail: every message, model turn, tool call,
//! approval and run summary, one JSON object per line.

use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use aureola_gemini::Content;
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

    /// A conversation from its log, to go on with it after Aureola restarted. `None` when there is no
    /// log for `id` (or `id` is not a session id).
    pub fn load(id: &str, dir: &Path) -> Option<Self> {
        if !valid_id(id) {
            return None;
        }
        let path = dir.join(format!("{id}.jsonl"));
        let text = std::fs::read_to_string(&path).ok()?;
        let mut history = Vec::new();
        for line in text.lines() {
            let Ok(record) = serde_json::from_str::<Value>(line) else { continue };
            match record["kind"].as_str() {
                Some("content") => {
                    if let Ok(content) = serde_json::from_value::<Content>(record["content"].clone()) {
                        history.push(content);
                    }
                }
                Some("dropped_message") => {
                    history.pop();
                }
                _ => {}
            }
        }
        let mut session = Self { id: id.to_string(), history, log: Some(path) };
        session.settle("Aureola was closed during this request");
        Some(session)
    }

    /// Leaves a history that ended mid-run (Aureola closed) valid for the next request.
    fn settle(&mut self, reason: &str) {
        let Some(last) = self.history.last() else { return };
        if last.role == "user" && last.parts.iter().all(|p| p.function_response.is_none()) {
            // A message never answered: dropped, as a stopped run does.
            self.history.pop();
            self.record("dropped_message", json!({"reason": reason}));
        } else {
            self.repair(0, reason);
        }
    }

    /// Adds a turn to the history and the log (pictures stay out of the log: they are big, and a
    /// conversation taken up again later does not need to see them).
    pub fn push(&mut self, content: Content) {
        self.record("content", json!({"content": crate::context::without_pictures(&content)}));
        self.history.push(content);
    }

    /// Appends one record to the log. Failures are logged, never fatal.
    pub fn record(&self, kind: &str, mut fields: Value) {
        let Some(path) = &self.log else { return };
        if let Value::Object(map) = &mut fields {
            map.insert("at".into(), json!(aureola_core::time::utc_datetime(SystemTime::now())));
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
                    aureola_gemini::Part::function_response(aureola_gemini::FunctionResponse {
                        name: call.name.clone(),
                        id: call.id.clone(),
                        response: json!({"error": reason}),
                        parts: Vec::new(),
                    })
                })
                .collect();
            if !responses.is_empty() {
                self.push(Content::user(responses));
            }
        }
        if self.history.last().is_some_and(|c| c.role == "user") {
            self.push(Content::model(vec![aureola_gemini::Part::text(format!(
                "[Aureola stopped this request: {reason}]"
            ))]));
        }
    }
}

/// One place where a search term appears in an old conversation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchHit {
    pub session_id: String,
    pub role: String,
    /// The message text around the match, whitespace folded, with `…` where it was cut.
    pub snippet: String,
    /// When the message was logged (UTC, ISO). Empty when the log line had no time.
    pub at: String,
}

/// Folds case, accents (Portuguese first) and whitespace runs to one char per original char, so a
/// match position in the folded text maps back to the same char position in the original:
/// `café` is found by `cafe`, `AMANHÃ` by `amanha`.
fn fold(text: &str) -> Vec<char> {
    text.chars()
        .map(|c| {
            if c.is_whitespace() {
                return ' ';
            }
            match c.to_lowercase().next().unwrap_or(c) {
                'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' => 'a',
                'è' | 'é' | 'ê' | 'ë' => 'e',
                'ì' | 'í' | 'î' | 'ï' => 'i',
                'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' => 'o',
                'ù' | 'ú' | 'û' | 'ü' => 'u',
                'ç' => 'c',
                'ñ' => 'n',
                'ý' | 'ÿ' => 'y',
                other => other,
            }
        })
        .collect()
}

/// The part of `message` around the first match of `needle` (already folded), or `None`.
fn snippet_around(message: &str, needle: &[char]) -> Option<String> {
    if needle.is_empty() {
        return None;
    }
    let folded = fold(message);
    let start = folded.windows(needle.len()).position(|w| w == needle)?;
    let chars: Vec<char> = message.chars().collect();
    let from = start.saturating_sub(40);
    let to = (start + needle.len() + 40).min(chars.len());
    let mut snippet: String =
        chars[from..to].iter().collect::<String>().split_whitespace().collect::<Vec<_>>().join(" ");
    if from > 0 {
        snippet = format!("…{snippet}");
    }
    if to < chars.len() {
        snippet = format!("{snippet}…");
    }
    Some(snippet)
}

/// Searches every conversation log in `dir` for text messages containing `query`, newest first
/// (at most 50 hits). Local and model-free; lines that are not `content` records, files that are
/// not session logs and unreadable files are skipped.
pub fn search(dir: &Path, query: &str) -> Vec<SearchHit> {
    let needle = fold(query.trim());
    if needle.is_empty() {
        return Vec::new();
    }
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut hits = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("jsonl") {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else { continue };
        if !valid_id(stem) {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else { continue };
        for line in text.lines() {
            let Ok(record) = serde_json::from_str::<Value>(line) else { continue };
            if record["kind"].as_str() != Some("content") {
                continue;
            }
            let content = &record["content"];
            let role = content["role"].as_str().unwrap_or_default().to_string();
            let at = record["at"].as_str().unwrap_or_default().to_string();
            let Some(parts) = content["parts"].as_array() else { continue };
            for part in parts {
                let Some(message) = part["text"].as_str() else { continue };
                if let Some(snippet) = snippet_around(message, &needle) {
                    hits.push(SearchHit { session_id: stem.to_string(), role: role.clone(), snippet, at: at.clone() });
                }
            }
        }
    }
    hits.sort_by(|a, b| b.at.cmp(&a.at).then_with(|| a.session_id.cmp(&b.session_id)));
    hits.truncate(50);
    hits
}

/// Session ids are made by Aureola (`s-…`): letters, digits and dashes, nothing that leaves the folder.
pub fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 80 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

#[cfg(test)]
mod tests {
    use aureola_gemini::{FunctionCall, Part};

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
    fn a_session_comes_back_from_its_log() {
        let dir = tempfile::tempdir().unwrap();
        let mut session = Session::new("s-1".into(), Some(dir.path().to_path_buf()));
        session.push(Content::user_text("oi"));
        session.push(Content::model(vec![Part::text("olá")]));
        session.push(Content::user_text("e agora?"));
        session.repair(2, "cancelled");
        session.push(Content::user_text("de novo"));
        session.push(Content::model(vec![Part::text("pronto")]));
        // Aureola closed while answering this one.
        session.push(Content::user_text("mais uma"));

        let back = Session::load("s-1", dir.path()).unwrap();
        let texts: Vec<String> = back.history.iter().map(Content::text).collect();
        assert_eq!(texts, ["oi", "olá", "de novo", "pronto"]);
        // Loading again gives the same (the drop was logged).
        assert_eq!(Session::load("s-1", dir.path()).unwrap().history.len(), 4);
        assert!(Session::load("s-2", dir.path()).is_none());
        assert!(Session::load(r"..\x", dir.path()).is_none());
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

    #[test]
    fn search_finds_messages_without_accents_or_case() {
        let dir = tempfile::tempdir().unwrap();
        let mut session = Session::new("s-1".into(), Some(dir.path().to_path_buf()));
        session.push(Content::user_text("Quero um café da manhã reforçado"));
        session.push(Content::model(vec![Part::text("Amanhã de manhã, sem falta.")]));
        // Not a session log: never searched.
        std::fs::write(dir.path().join("notas.txt"), "café").unwrap();

        let hits = search(dir.path(), "cafe");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].session_id, "s-1");
        assert_eq!(hits[0].role, "user");
        assert!(hits[0].snippet.contains("café"), "snippet keeps the original text: {}", hits[0].snippet);
        assert!(!hits[0].at.is_empty());

        let hits = search(dir.path(), "AMANHÃ");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].role, "model");
        assert!(hits[0].snippet.contains("Amanhã"));

        assert!(search(dir.path(), "  ").is_empty());
        assert!(search(dir.path(), "jantar").is_empty());
        assert!(search(&dir.path().join("nao-existe"), "cafe").is_empty());
    }
}
