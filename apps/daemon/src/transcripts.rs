//! Recent conversations as the events that drew them, so a client that opens later (the HUD is
//! closed most of the time) can redraw a conversation exactly as a live client saw it.
//!
//! Kept in memory only, for the daemon's lifetime; the session logs on disk are the durable record.

use std::collections::{HashMap, VecDeque};

use halo_protocol::Event;
use halo_protocol::methods::SessionInfo;

/// Conversations kept; the least recently used ones go first.
const MAX_SESSIONS: usize = 50;
/// Events kept per conversation (text deltas of a run are joined, so this is a lot of turns).
const MAX_EVENTS: usize = 4000;
/// Length of a conversation's title, in characters.
const TITLE_CHARS: usize = 80;

#[derive(Default)]
pub struct Transcripts {
    sessions: HashMap<String, Conversation>,
    /// Which conversation each run belongs to (only `run_started` carries the session id).
    run_session: HashMap<String, String>,
}

struct Conversation {
    info: SessionInfo,
    events: VecDeque<Event>,
}

impl Transcripts {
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

    pub fn events(&self, session_id: &str) -> Option<Vec<Event>> {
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
    use halo_protocol::{RunOutcome, TokenUsage};

    use super::*;

    fn started(run: &str, session: &str, text: &str) -> Event {
        Event::RunStarted { run_id: run.into(), session_id: session.into(), model: "m".into(), text: text.into() }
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
