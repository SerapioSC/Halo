//! What each request sends: the conversation, with old, large tool results shortened.
//!
//! Every request sends the whole conversation again. A page read or a long file from twenty steps
//! ago would ride along at every step: tokens that make answers slower and eat the free tier's
//! per-minute limit, for something the model has already used. So results older than the last few
//! tool turns keep their small fields (an address, a title, a count, the start of a text) and lose
//! the long ones; pictures from those turns become a line saying one was there.
//!
//! The boundary moves a few turns at a time, never one by one, so consecutive requests begin with
//! exactly the same bytes and the provider's prompt cache keeps working.
//!
//! Only what is sent changes: the session log keeps every result whole.

use aureola_gemini::{Content, Part};
use serde_json::{Value, json};

/// The last tool turns always go whole.
const KEEP_TURNS: usize = 3;
/// Pictures are the heaviest: they go only with the last tool turns (older ones become a line, as
/// soon as they are this old, whatever the stride).
const PICTURE_TURNS: usize = 2;
/// The boundary moves this many tool turns at a time.
const STRIDE: usize = 4;
/// A result this small (as JSON) is never shortened.
const SMALL: usize = 1500;
/// In a shortened result, a text keeps this many characters…
const HEAD: usize = 160;
/// …and any value longer than this (as JSON) is cut.
const LONG: usize = 240;
/// Results these tools give are what the answer is made of: they always go whole.
const KEEP_TOOLS: [&str; 2] = ["research", "ask_user"];
/// What an old picture becomes.
pub const OLD_PICTURE: &str = "[a picture from an earlier step: no longer shown]";

/// The conversation as it goes to the model.
pub fn for_request(history: &[Content]) -> Vec<Content> {
    let turns: Vec<usize> = history
        .iter()
        .enumerate()
        .filter(|(_, content)| content.role == "user" && content.parts.iter().any(|p| p.function_response.is_some()))
        .map(|(index, _)| index)
        .collect();
    let old = turns.len().saturating_sub(KEEP_TURNS) / STRIDE * STRIDE;
    let mut contents = history.to_vec();
    for &index in &turns[..old] {
        for part in &mut contents[index].parts {
            shorten_part(part);
        }
    }
    for &index in &turns[old.min(turns.len().saturating_sub(PICTURE_TURNS))..turns.len().saturating_sub(PICTURE_TURNS)]
    {
        for part in &mut contents[index].parts {
            drop_pictures(part);
        }
    }
    // Files the user attached (pictures, PDFs) go with their message and the next one only.
    let attached: Vec<usize> = contents
        .iter()
        .enumerate()
        .filter(|(_, content)| content.role == "user" && content.parts.iter().any(is_picture))
        .map(|(index, _)| index)
        .collect();
    for &index in &attached[..attached.len().saturating_sub(PICTURE_TURNS)] {
        for part in &mut contents[index].parts {
            if is_picture(part) {
                *part = Part::text(OLD_FILE);
            }
        }
    }
    contents
}

/// What a file attached to an older message becomes.
pub const OLD_FILE: &str = "[a file attached to an earlier message: no longer shown]";

fn shorten_part(part: &mut Part) {
    drop_pictures(part);
    let Some(response) = &mut part.function_response else { return };
    if KEEP_TOOLS.contains(&response.name.as_str()) || response.response.to_string().len() <= SMALL {
        return;
    }
    shorten(&mut response.response, 0);
    if let Value::Object(map) = &mut response.response {
        map.insert("shortened".into(), json!("an older result: its long parts were cut to save space"));
    }
}

/// Replaces a part's pictures with a line saying one was there.
fn drop_pictures(part: &mut Part) {
    if is_picture(part) {
        *part = Part::text(OLD_PICTURE);
    }
    if let Some(response) = &mut part.function_response
        && !response.parts.is_empty()
    {
        response.parts.clear();
        if let Value::Object(map) = &mut response.response {
            map.insert("picture".into(), json!(OLD_PICTURE));
        }
    }
}

/// A turn without its pictures (what the session log keeps).
pub fn without_pictures(content: &Content) -> Content {
    let mut content = content.clone();
    for part in &mut content.parts {
        drop_pictures(part);
    }
    content
}

/// A picture on its own in a turn (not inside a function response).
fn is_picture(part: &Part) -> bool {
    part.other.contains_key("inlineData")
}

fn shorten(value: &mut Value, depth: usize) {
    match value {
        Value::String(text) if text.len() > LONG => {
            let total = text.chars().count();
            let head: String = text.chars().take(HEAD).collect();
            *value = json!(format!("{}… [{} more characters]", head.trim_end(), total.saturating_sub(HEAD)));
        }
        Value::Array(items) if value_len(items) > LONG => {
            let count = items.len();
            *value = json!(format!("[{count} items]"));
        }
        Value::Object(map) if depth < 3 => {
            for item in map.values_mut() {
                shorten(item, depth + 1);
            }
        }
        Value::Object(map) => {
            let count = map.len();
            *value = json!(format!("[{count} fields]"));
        }
        _ => {}
    }
}

fn value_len(items: &[Value]) -> usize {
    items.iter().map(|item| item.to_string().len()).sum()
}

#[cfg(test)]
mod tests {
    use aureola_gemini::FunctionResponse;

    use super::*;

    #[test]
    fn attached_files_go_with_their_message_and_the_next() {
        let attached = |n: usize| {
            let mut picture = Part::default();
            picture.other.insert("inlineData".into(), json!({"mimeType": "image/png", "data": n.to_string()}));
            Content::user(vec![Part::text("olha"), picture])
        };
        let history = vec![attached(1), Content::model(vec![Part::text("ok")]), attached(2), attached(3)];
        let sent = for_request(&history);
        assert_eq!(sent[0].parts[1].text.as_deref(), Some(OLD_FILE));
        assert!(is_picture(&sent[2].parts[1]) && is_picture(&sent[3].parts[1]));
    }

    fn tool_turn(name: &str, output: Value) -> Content {
        Content::user(vec![Part::function_response(FunctionResponse {
            name: name.into(),
            id: None,
            response: json!({ "output": output }),
            parts: Vec::new(),
        })])
    }

    fn conversation(turns: usize) -> Vec<Content> {
        let mut history = vec![Content::user(vec![Part::text("abre o site e lê")])];
        for turn in 0..turns {
            history.push(Content::model(vec![Part::text(format!("step {turn}"))]));
            history.push(tool_turn(
                "browser_read",
                json!({ "url": format!("https://example.com/{turn}"), "title": "Example", "text": "palavra ".repeat(900) }),
            ));
        }
        history
    }

    fn output(contents: &[Content], index: usize) -> Value {
        contents[index].parts[0].function_response.as_ref().unwrap().response["output"].clone()
    }

    #[test]
    fn recent_results_go_whole() {
        let history = conversation(KEEP_TURNS + STRIDE - 1);
        assert_eq!(for_request(&history), history, "nothing is old enough yet");
    }

    #[test]
    fn old_large_results_keep_their_small_fields() {
        let history = conversation(KEEP_TURNS + STRIDE);
        let sent = for_request(&history);
        let first = output(&sent, 2);
        assert_eq!(first["url"], "https://example.com/0", "small fields stay");
        assert_eq!(first["title"], "Example");
        let text = first["text"].as_str().unwrap();
        assert!(text.starts_with("palavra palavra") && text.ends_with("more characters]"), "{text}");
        assert!(text.len() < 300);
        let last = sent.len() - 1;
        assert_eq!(output(&sent, last), output(&history, last), "the latest result is whole");
    }

    #[test]
    fn the_boundary_moves_in_strides_so_requests_share_their_start() {
        let a = for_request(&conversation(KEEP_TURNS + STRIDE));
        let b = for_request(&conversation(KEEP_TURNS + STRIDE + 1));
        assert_eq!(&b[..a.len()], &a[..], "one more step: the earlier part is sent exactly as before");
        let c = for_request(&conversation(KEEP_TURNS + 2 * STRIDE));
        assert_ne!(&c[..a.len()], &a[..], "a stride later, more is shortened");
    }

    #[test]
    fn pictures_go_only_with_the_last_two_tool_turns() {
        let mut look = tool_turn("browser_look", json!({ "url": "https://example.com" }));
        if let Some(response) = &mut look.parts[0].function_response {
            response.parts.push(aureola_gemini::picture_part("image/png", "AAAA", "shot.png"));
        }
        let mut history = vec![look.clone()];
        assert_eq!(for_request(&history), history, "the latest picture goes");
        history.push(tool_turn("read_file", json!({ "text": "a" })));
        assert_eq!(for_request(&history), history, "and with the next turn");
        history.push(tool_turn("read_file", json!({ "text": "b" })));
        let sent = for_request(&history);
        let first = sent[0].parts[0].function_response.as_ref().unwrap();
        assert!(first.parts.is_empty(), "two turns later it is no longer sent");
        assert_eq!(&sent[1..], &history[1..], "the rest is untouched");
    }

    #[test]
    fn small_results_research_and_pictures() {
        let mut history = vec![tool_turn("read_file", json!({ "text": "pouco" }))];
        history.push(tool_turn("research", json!({ "reports": ["x".repeat(5000)] })));
        let mut with_picture = tool_turn("browser_look", json!({ "url": "https://example.com" }));
        if let Some(response) = &mut with_picture.parts[0].function_response {
            response.parts.push(aureola_gemini::picture_part("image/jpeg", "AAAA", "shot.jpg"));
        }
        history.push(with_picture.clone());
        history.extend(conversation(KEEP_TURNS + STRIDE).into_iter().skip(1));
        let sent = for_request(&history);
        assert_eq!(output(&sent, 0), json!({ "text": "pouco" }), "small results stay whole");
        assert_eq!(output(&sent, 1), output(&history, 1), "research reports stay whole");
        let old = sent[2].parts[0].function_response.as_ref().unwrap();
        assert!(old.parts.is_empty(), "an old picture is not sent again");
        assert_eq!(old.response["picture"], OLD_PICTURE);
        let logged = without_pictures(&with_picture);
        assert_eq!(logged, sent[2], "the log keeps the turn without its picture");
    }
}
