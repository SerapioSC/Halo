//! Conversations as the events that drew them, so a window that opens later can redraw any of
//! them exactly as a live client saw it: the list of chats on the left of Aureola's window.
//!
//! Each conversation is also written to `conversations\<id>.jsonl` (one `{"at", "event"}` per
//! line) and read back when Aureola starts, so the list survives restarts.

use std::collections::{HashMap, VecDeque};
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};

use aureola_protocol::methods::SessionInfo;
use aureola_protocol::{Event, RunOutcome, TokenUsage};
use serde_json::json;

/// Conversations kept; the least recently used ones go first (from memory, not from disk).
const MAX_SESSIONS: usize = 300;
/// Events kept per conversation (text deltas of a run are joined, so this is a lot of turns).
const MAX_EVENTS: usize = 4000;
/// Length of a conversation's title, in characters.
const TITLE_CHARS: usize = 80;

#[derive(Default)]
pub struct Transcripts {
    sessions: HashMap<String, Conversation>,
    /// Which conversation each run belongs to (only `run_started` carries the session id).
    run_session: HashMap<String, String>,
    /// Where conversations are written; `None` keeps them in memory only.
    dir: Option<PathBuf>,
}

struct Conversation {
    info: SessionInfo,
    events: VecDeque<Event>,
}

impl Transcripts {
    /// The conversations written in `dir` (the newest [`MAX_SESSIONS`]), and new ones written there.
    pub fn open(dir: PathBuf) -> Self {
        let mut transcripts = Self::default();
        let mut files: Vec<(std::time::SystemTime, PathBuf)> = std::fs::read_dir(&dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|e| e == "jsonl"))
            .filter_map(|path| Some((path.metadata().ok()?.modified().ok()?, path)))
            .collect();
        files.sort_by_key(|(modified, _)| std::cmp::Reverse(*modified));
        for (_, path) in files.into_iter().take(MAX_SESSIONS).rev() {
            transcripts.load(&path);
        }
        transcripts.dir = Some(dir);
        transcripts
    }

    fn load(&mut self, path: &Path) {
        let Ok(text) = std::fs::read_to_string(path) else { return };
        for line in text.lines() {
            let Ok(record) = serde_json::from_str::<serde_json::Value>(line) else { continue };
            let at_ms = record["at"].as_u64().unwrap_or(0);
            if let Ok(event) = serde_json::from_value::<Event>(record["event"].clone()) {
                self.record(at_ms, &event);
            }
        }
        // A run that was going when Aureola closed: it ended there.
        let open: Vec<(String, String)> = self.run_session.drain().collect();
        for (run_id, session_id) in open {
            let at_ms = self.sessions.get(&session_id).map_or(0, |c| c.info.updated_ms);
            let ended = Event::RunFinished {
                run_id,
                session_id,
                outcome: RunOutcome::Cancelled,
                message: Some("Aureola was closed".into()),
                steps: 0,
                usage: TokenUsage::default(),
                cost_usd: None,
                today_usd: 0.0,
            };
            // `record` needs the run's conversation again to place the event.
            if let Event::RunFinished { run_id, session_id, .. } = &ended {
                self.run_session.insert(run_id.clone(), session_id.clone());
            }
            self.record(at_ms, &ended);
        }
    }

    /// Forgets a conversation, here and on disk. `false` if it is unknown or still running.
    pub fn delete(&mut self, session_id: &str) -> bool {
        match self.sessions.get(session_id) {
            Some(c) if !c.info.running => {}
            _ => return false,
        }
        self.sessions.remove(session_id);
        if let Some(path) = self.file(session_id) {
            let _ = std::fs::remove_file(path);
        }
        true
    }

    fn file(&self, session_id: &str) -> Option<PathBuf> {
        let safe =
            !session_id.is_empty() && session_id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
        let dir = self.dir.as_ref()?;
        safe.then(|| dir.join(format!("{session_id}.jsonl")))
    }

    fn write(&self, session_id: &str, at_ms: u64, event: &Event) {
        let Some(path) = self.file(session_id) else { return };
        let line = format!("{}\n", json!({"at": at_ms, "event": event}));
        let written = path
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|()| OpenOptions::new().create(true).append(true).open(&path))
            .and_then(|mut file| file.write_all(line.as_bytes()));
        if let Err(e) = written {
            tracing::warn!("could not save the conversation {}: {e}", path.display());
        }
    }

    /// Adds an event; events that are not part of a run are ignored.
    pub fn record(&mut self, at_ms: u64, event: &Event) {
        let session_id = match event {
            Event::RunStarted { run_id, session_id, text, .. } => {
                self.run_session.insert(run_id.clone(), session_id.clone());
                let conversation = self.sessions.entry(session_id.clone()).or_insert_with(|| Conversation {
                    info: SessionInfo {
                        session_id: session_id.clone(),
                        title: title(text),
                        started_ms: at_ms,
                        updated_ms: at_ms,
                        runs: 0,
                        running: false,
                    },
                    events: VecDeque::new(),
                });
                conversation.info.runs += 1;
                conversation.info.running = true;
                session_id.clone()
            }
            // Transient: only interesting while it happens.
            Event::GeminiWaiting { .. } => return,
            other => match other.run_id().and_then(|run| self.run_session.get(run)) {
                Some(session_id) => session_id.clone(),
                None => return,
            },
        };

        if self.sessions.contains_key(&session_id) {
            self.write(&session_id, at_ms, event);
        }
        let Some(conversation) = self.sessions.get_mut(&session_id) else { return };
        conversation.info.updated_ms = at_ms;
        match (event, conversation.events.back_mut()) {
            (Event::TextDelta { run_id, text }, Some(Event::TextDelta { run_id: last_run, text: last_text }))
                if run_id == last_run =>
            {
                last_text.push_str(text)
            }
            _ => conversation.events.push_back(event.clone()),
        }
        while conversation.events.len() > MAX_EVENTS {
            conversation.events.pop_front();
        }
        if let Event::RunFinished { run_id, .. } = event {
            conversation.info.running = false;
            self.run_session.remove(run_id);
        }

        if self.sessions.len() > MAX_SESSIONS {
            let oldest = self
                .sessions
                .values()
                .filter(|c| !c.info.running)
                .min_by_key(|c| c.info.updated_ms)
                .map(|c| c.info.session_id.clone());
            if let Some(id) = oldest {
                self.sessions.remove(&id);
            }
        }
    }

    /// Conversations, newest first.
    pub fn list(&self) -> Vec<SessionInfo> {
        let mut list: Vec<SessionInfo> = self.sessions.values().map(|c| c.info.clone()).collect();
        list.sort_by_key(|info| std::cmp::Reverse(info.updated_ms));
        list
    }

    pub fn events(&mut self, session_id: &str) -> Option<Vec<Event>> {
        if !self.sessions.contains_key(session_id) {
            // Older than the newest MAX_SESSIONS kept in memory: read its file back (a search
            // hit can point here). Through a throwaway Transcripts, so closing the dangling
            // runs of that old file cannot touch the runs in progress here.
            if let Some(path) = self.file(session_id) {
                let mut one = Transcripts { dir: self.dir.clone(), ..Transcripts::default() };
                one.load(&path);
                if let Some(conversation) = one.sessions.remove(session_id) {
                    self.sessions.insert(session_id.to_string(), conversation);
                }
            }
        }
        self.sessions.get(session_id).map(|c| c.events.iter().cloned().collect())
    }
}

fn title(text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= TITLE_CHARS {
        return line;
    }
    let mut short: String = line.chars().take(TITLE_CHARS - 1).collect();
    short.push('…');
    short
}

#[cfg(test)]
mod tests {
    use super::*;

    fn started(run: &str, session: &str, text: &str) -> Event {
        Event::RunStarted {
            run_id: run.into(),
            session_id: session.into(),
            model: "m".into(),
            text: text.into(),
            client: None,
            files: Vec::new(),
        }
    }

    fn delta(run: &str, text: &str) -> Event {
        Event::TextDelta { run_id: run.into(), text: text.into() }
    }

    fn finished(run: &str, session: &str) -> Event {
        Event::RunFinished {
            run_id: run.into(),
            session_id: session.into(),
            outcome: RunOutcome::Done,
            message: None,
            steps: 1,
            usage: TokenUsage::default(),
            cost_usd: None,
            today_usd: 0.0,
        }
    }

    #[test]
    fn joins_text_and_tracks_conversations() {
        let mut t = Transcripts::default();
        t.record(1, &started("r1", "s1", "list   the\nbiggest files"));
        t.record(2, &delta("r1", "Here "));
        t.record(3, &delta("r1", "they are."));
        t.record(4, &Event::GeminiWaiting { run_id: "r1".into(), attempt: 1, delay_ms: 5, reason: "429".into() });
        t.record(5, &Event::ConfigChanged);
        assert!(t.list()[0].running);
        t.record(6, &finished("r1", "s1"));
        t.record(7, &delta("r-unknown", "ignored"));

        let events = t.events("s1").unwrap();
        assert_eq!(events.len(), 3);
        assert_eq!(events[1], delta("r1", "Here they are."));

        t.record(8, &started("r2", "s2", "second"));
        let list = t.list();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].session_id, "s2");
        assert_eq!(list[1].title, "list the biggest files");
        assert_eq!((list[1].started_ms, list[1].updated_ms, list[1].runs, list[1].running), (1, 6, 1, false));
        assert!(t.events("nope").is_none());
    }

    #[test]
    fn a_conversation_not_in_memory_is_read_back_from_disk() {
        let dir = tempfile::tempdir().unwrap();
        let mut writer = Transcripts { dir: Some(dir.path().to_path_buf()), ..Transcripts::default() };
        writer.record(1, &started("r1", "s-old", "conversa antiga"));
        writer.record(2, &delta("r1", "resposta antiga"));
        writer.record(3, &finished("r1", "s-old"));

        // A fresh store over the same folder, before anything is loaded into it.
        let mut reader = Transcripts { dir: Some(dir.path().to_path_buf()), ..Transcripts::default() };
        assert!(reader.list().is_empty());
        let events = reader.events("s-old").expect("read back from disk");
        assert_eq!(events.len(), 3);
        assert_eq!(events[1], delta("r1", "resposta antiga"));
        assert_eq!(reader.list()[0].title, "conversa antiga");
        assert!(!reader.list()[0].running);
        assert!(reader.events("nope").is_none());
    }

    #[test]
    fn text_of_different_runs_stays_apart_and_titles_are_short() {
        let mut t = Transcripts::default();
        t.record(1, &started("r1", "s1", &"x".repeat(200)));
        t.record(2, &delta("r1", "a"));
        t.record(3, &finished("r1", "s1"));
        t.record(4, &started("r2", "s1", "again"));
        t.record(5, &delta("r2", "b"));
        let events = t.events("s1").unwrap();
        assert_eq!(events.len(), 5);
        let title = &t.list()[0].title;
        assert_eq!(title.chars().count(), TITLE_CHARS);
        assert!(title.ends_with('…'));
        assert_eq!(t.list()[0].runs, 2);
    }

    #[test]
    fn conversations_come_back_after_a_restart_and_can_be_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let mut t = Transcripts::open(dir.path().to_path_buf());
        t.record(1, &started("r1", "s-1", "oi"));
        t.record(2, &delta("r1", "olá"));
        t.record(3, &finished("r1", "s-1"));
        // Aureola closes while answering in another conversation.
        t.record(4, &started("r2", "s-2", "abre o site"));
        t.record(5, &delta("r2", "Abrindo"));
        drop(t);

        let mut t = Transcripts::open(dir.path().to_path_buf());
        let list = t.list();
        assert_eq!(list.iter().map(|s| s.title.as_str()).collect::<Vec<_>>(), ["abre o site", "oi"]);
        assert!(list.iter().all(|s| !s.running), "nothing is running after a restart");
        assert_eq!(t.events("s-1").unwrap()[1], delta("r1", "olá"));
        let cut = t.events("s-2").unwrap();
        assert!(matches!(cut.last(), Some(Event::RunFinished { outcome: RunOutcome::Cancelled, .. })));

        assert!(t.delete("s-1"));
        assert!(!t.delete("s-1"));
        drop(t);
        let t = Transcripts::open(dir.path().to_path_buf());
        assert_eq!(t.list().len(), 1);
    }

    #[test]
    fn forgets_the_oldest_idle_conversation() {
        let mut t = Transcripts::default();
        for i in 0..=MAX_SESSIONS {
            let (run, session) = (format!("r{i}"), format!("s{i}"));
            t.record(i as u64 * 2, &started(&run, &session, "hi"));
            t.record(i as u64 * 2 + 1, &finished(&run, &session));
        }
        assert_eq!(t.list().len(), MAX_SESSIONS);
        assert!(t.events("s0").is_none());
        assert!(t.events("s1").is_some());
    }
}
