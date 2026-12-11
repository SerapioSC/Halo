//! Calls that go nowhere. A model that is stuck tends to repeat itself: the same click that fails,
//! the same scroll at the end of a page, the same read of a file that did not change. A call
//! (same tool, same arguments) that already gave the same result twice in a row is not run a third
//! time; the model is told to change its approach instead, which saves the step and the quota.

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};

use aureola_gemini::FunctionCall;
use serde_json::Value;

/// Tools whose repetition is the user's doing, not a loop.
const NEVER: [&str; 2] = ["ask_user", "research"];

/// What a refused call answers.
pub const REFUSED: &str = "not run: this exact call (same tool, same arguments) already gave the same result twice in \
     a row, so a third time would change nothing. Try something different: another element or argument, another way \
     to the goal, or tell the user what is in the way.";

/// The calls of one run, and what they gave.
#[derive(Default)]
pub struct Repeats {
    /// Call → (hash of its last result, how many times in a row it gave that result).
    seen: HashMap<String, (u64, u32)>,
}

impl Repeats {
    /// For each call: `Some(reason)` when it must not run.
    pub fn check(&self, calls: &[FunctionCall]) -> Vec<Option<String>> {
        calls
            .iter()
            .map(|call| {
                let stuck = self.seen.get(&signature(call)).is_some_and(|(_, times)| *times >= 2);
                (stuck && !NEVER.contains(&call.name.as_str())).then(|| REFUSED.to_string())
            })
            .collect()
    }

    /// Notes what a call that ran gave.
    pub fn saw(&mut self, call: &FunctionCall, result: &Value) {
        let hash = hash_of(result);
        let entry = self.seen.entry(signature(call)).or_insert((hash, 0));
        if entry.0 == hash {
            entry.1 += 1;
        } else {
            *entry = (hash, 1);
        }
    }
}

fn signature(call: &FunctionCall) -> String {
    format!("{}{}", call.name, call.args)
}

fn hash_of(value: &Value) -> u64 {
    let mut hasher = DefaultHasher::new();
    value.to_string().hash(&mut hasher);
    hasher.finish()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn call(name: &str, args: Value) -> FunctionCall {
        FunctionCall { name: name.into(), args, ..FunctionCall::default() }
    }

    #[test]
    fn the_third_identical_call_with_the_same_result_is_refused() {
        let mut repeats = Repeats::default();
        let scroll = call("browser_scroll", json!({ "direction": "down" }));
        let end = json!({ "output": { "scrolled_percent": 100 } });
        assert_eq!(repeats.check(std::slice::from_ref(&scroll)), vec![None]);
        repeats.saw(&scroll, &end);
        assert_eq!(repeats.check(std::slice::from_ref(&scroll)), vec![None], "twice is fine");
        repeats.saw(&scroll, &end);
        assert_eq!(repeats.check(std::slice::from_ref(&scroll)), vec![Some(REFUSED.to_string())]);
    }

    #[test]
    fn progress_and_other_arguments_are_not_loops() {
        let mut repeats = Repeats::default();
        let scroll = call("browser_scroll", json!({ "direction": "down" }));
        for percent in [20, 40, 60, 80] {
            assert_eq!(repeats.check(std::slice::from_ref(&scroll)), vec![None], "the page moves each time");
            repeats.saw(&scroll, &json!({ "output": { "scrolled_percent": percent } }));
        }
        let click = call("browser_click", json!({ "ref": 4 }));
        repeats.saw(&click, &json!({ "error": "stale" }));
        repeats.saw(&click, &json!({ "error": "stale" }));
        let other = call("browser_click", json!({ "ref": 5 }));
        assert_eq!(repeats.check(&[click, other]), vec![Some(REFUSED.to_string()), None]);
    }

    #[test]
    fn questions_to_the_user_are_never_refused() {
        let mut repeats = Repeats::default();
        let ask = call("ask_user", json!({ "question": "Já fez o login?" }));
        for _ in 0..3 {
            repeats.saw(&ask, &json!({ "output": { "answer": "Ainda não" } }));
        }
        assert_eq!(repeats.check(&[ask]), vec![None]);
    }
}
