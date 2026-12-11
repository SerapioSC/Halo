//! When a dictation started by voice (Aureola's name, or the seconds after a spoken answer) ends by
//! itself: sent once you are quiet after speaking, dropped if you said nothing.

use std::time::{Duration, Instant};

/// The microphone's level (0 to 1) that counts as you talking: speech sits well above a quiet
/// room's 0.1–0.25.
pub const LOUD: f32 = 0.3;
/// Quiet this long after words: you are done.
const QUIET: Duration = Duration::from_millis(1_300);
/// No new words this long (a noisy room never goes quiet): done too.
const NO_NEW_WORDS: Duration = Duration::from_millis(2_600);
/// Nothing said this long after the name: it was not for Aureola.
const NOTHING_AFTER_NAME: Duration = Duration::from_secs(7);
/// Nothing said this long after an answer: the talk is over.
const NOTHING_AFTER_ANSWER: Duration = Duration::from_secs(6);
/// The longest a message by voice goes before it is sent.
const LONGEST: Duration = Duration::from_secs(90);

pub struct HandsFree {
    pub started: Instant,
    /// When you were last heard talking.
    pub last_voice: Instant,
    /// When the words last changed.
    pub last_text: Instant,
    /// What you said (without Aureola's name).
    pub words: String,
    /// It started after an answer, not with the name.
    pub follow_up: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Next {
    Wait,
    Send,
    Drop,
}

impl HandsFree {
    pub fn decide(&self, now: Instant) -> Next {
        let since = |t: Instant| now.saturating_duration_since(t);
        if self.words.trim().is_empty() {
            let patience = if self.follow_up { NOTHING_AFTER_ANSWER } else { NOTHING_AFTER_NAME };
            // Still talking (the words are on their way): wait for them.
            return if since(self.started) > patience && since(self.last_voice) > QUIET {
                Next::Drop
            } else {
                Next::Wait
            };
        }
        if since(self.last_voice) > QUIET || since(self.last_text) > NO_NEW_WORDS || since(self.started) > LONGEST {
            Next::Send
        } else {
            Next::Wait
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(start: Instant, ms: u64) -> Instant {
        start + Duration::from_millis(ms)
    }

    #[test]
    fn words_then_quiet_are_sent() {
        let t = Instant::now();
        let mut h = HandsFree { started: t, last_voice: t, last_text: t, words: String::new(), follow_up: false };
        assert_eq!(h.decide(at(t, 3_000)), Next::Wait, "nothing said yet, but not for long");
        h.words = "abre o YouTube".into();
        h.last_voice = at(t, 3_000);
        h.last_text = at(t, 3_000);
        assert_eq!(h.decide(at(t, 3_800)), Next::Wait, "a short pause between words");
        assert_eq!(h.decide(at(t, 4_400)), Next::Send);
    }

    #[test]
    fn a_noisy_room_still_sends_once_the_words_stop() {
        let t = Instant::now();
        let h = HandsFree {
            started: t,
            last_voice: at(t, 5_000),
            last_text: at(t, 2_000),
            words: "oi".into(),
            follow_up: false,
        };
        assert_eq!(h.decide(at(t, 5_000)), Next::Send);
    }

    #[test]
    fn silence_after_the_name_or_an_answer_drops_it() {
        let t = Instant::now();
        let name = HandsFree { started: t, last_voice: t, last_text: t, words: String::new(), follow_up: false };
        assert_eq!(name.decide(at(t, 6_500)), Next::Wait);
        assert_eq!(name.decide(at(t, 7_500)), Next::Drop);
        let answer = HandsFree { follow_up: true, ..name };
        assert_eq!(answer.decide(at(t, 6_500)), Next::Drop);
        // Talking, though no words came back yet: wait for them.
        let talking = HandsFree { last_voice: at(t, 7_000), ..answer };
        assert_eq!(talking.decide(at(t, 7_500)), Next::Wait);
    }
}
