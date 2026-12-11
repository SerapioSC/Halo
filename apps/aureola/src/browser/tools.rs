//! What the agent can do with Aureola's browser. It reads the page as numbered elements
//! (`[12] button "Entrar"`) and acts on them with real mouse clicks and key presses, like a person.
//!
//! Safety: it never types into a password field (the user signs in themselves, in the panel), and
//! sending a message or posting on a messaging site always asks first ([`Tier::Message`]).

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use aureola_tools::safety::{is_messaging_site, looks_like_send};
use aureola_tools::{
    Bench, BoxFuture, PICTURE, Registry, Tier, Tool, ToolCx, ToolError, ToolResult, Workbench, parse_args, picture,
};
use serde::Deserialize;
use serde_json::{Value, json};

use super::host::{Host, Op};

/// How long a page may take to load before Aureola looks at it anyway.
const LOAD: Duration = Duration::from_secs(30);
/// How long a script or an input event may take.
const STEP: Duration = Duration::from_secs(10);
/// How long an action's effects may take before Aureola reads the page anyway.
const SETTLE: Duration = Duration::from_secs(5);
/// A screenshot this many pixels wide at most.
const LOOK_WIDTH: f64 = 1280.0;

/// Aureola's browser tools, all on `host`.
pub fn tools(host: &Host) -> Vec<Arc<dyn Tool>> {
    vec![
        Arc::new(Open(host.clone())),
        Arc::new(Read(host.clone())),
        Arc::new(Look(host.clone())),
        Arc::new(Click(host.clone())),
        Arc::new(Type(host.clone())),
        Arc::new(Press(host.clone())),
        Arc::new(Scroll(host.clone())),
        Arc::new(Back(host.clone())),
        Arc::new(Tabs(host.clone())),
    ]
}

/// What a research helper may do in its own tab: open, read, click (links, "more"), scroll, back.
/// No typing and no keys: a helper never fills in or sends anything.
pub fn helper_tools(host: &Host) -> Registry {
    let mut tools = Registry::default();
    tools.add(Open(host.clone()));
    tools.add(Read(host.clone()));
    tools.add(Click(host.clone()));
    tools.add(Scroll(host.clone()));
    tools.add(Back(host.clone()));
    tools
}

/// Research helpers' tabs: each helper gets a new tab in the background (the tab strip shows it
/// while it works), closed when the helper is done.
pub struct Helpers(pub Host);

impl Workbench for Helpers {
    fn open(&self) -> BoxFuture<'_, Result<Bench, ToolError>> {
        Box::pin(async move {
            let answer = self.0.run(Op::HelperTab, STEP).await?;
            let tab = serde_json::from_str::<Value>(&answer)
                .ok()
                .and_then(|v| v["tab"].as_u64())
                .ok_or_else(|| ToolError("the browser did not open a tab".into()))? as u32;
            let tools = helper_tools(&self.0.in_tab(tab));
            let host = self.0.clone();
            let close: BoxFuture<'static, ()> = Box::pin(async move {
                if let Err(e) = host.run(Op::CloseTab(tab), STEP).await {
                    tracing::debug!("browser: closing helper tab {tab}: {e}");
                }
            });
            Ok(Bench { tools, close })
        })
    }
}

// ---- open ----

struct Open(Host);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OpenArgs {
    url: String,
    #[serde(default)]
    new_tab: bool,
}

impl Tool for Open {
    fn name(&self) -> &'static str {
        "browser_open"
    }

    fn description(&self) -> &'static str {
        "Open a web page in Aureola's own browser: a panel inside Aureola's window, beside the conversation, that the user \
         sees and can use too. It is not Chrome or Edge (Aureola never drives those) and it keeps its sign-ins between \
         launches. It has tabs like any browser: with new_tab the page opens in a new tab (use it when the user \
         wants several sites open, or to keep the current page); otherwise it replaces the current tab's page. Use \
         it for anything on the web: sites, web apps, dashboards, sign-ups. It also opens pages on this PC by their \
         path: a project's index.html (or its folder), a PDF, an image, e.g. C:\\code\\site\\index.html. The answer \
         is the page once it loaded, as browser_read gives it. \
         When the site needs the user to sign in, never ask for their password: open the sign-in page and ask with \
         ask_user, e.g. \"Faça o login no painel ao lado. Já fez?\" with options [\"Login feito\", \"Ainda não\"], \
         then read the page again and carry on."
    }

    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "url": { "type": "string", "description": "The address, e.g. https://www.meta.ai (https:// is added when missing), or the path of a page on this PC, e.g. C:\\code\\site\\index.html." },
                "new_tab": { "type": "boolean", "description": "Open it in a new tab (default false: the current tab)." }
            },
            "required": ["url"],
            "additionalProperties": false
        })
    }

    fn tier(&self, _args: &Value) -> Tier {
        Tier::Read
    }

    fn describe(&self, args: &Value) -> String {
        let tab = if args["new_tab"].as_bool().unwrap_or(false) { " in a new tab" } else { "" };
        format!("open {}{tab}", args["url"].as_str().unwrap_or("?"))
    }

    fn run(&self, args: Value, _cx: ToolCx) -> BoxFuture<'_, ToolResult> {
        Box::pin(async move {
            let args: OpenArgs = parse_args(args)?;
            let url = web_address(&args.url)?;
            // A helper always stays in its own tab.
            let op = if args.new_tab && self.0.tab().is_none() { Op::NewTab(url) } else { Op::Open(url) };
            let loaded = match self.0.call(op, LOAD).await? {
                Some(answer) => serde_json::from_str::<Value>(&answer).ok().and_then(|v| v["loaded"].as_bool()),
                None => None,
            };
            let mut page = settle(&self.0).await;
            match loaded {
                Some(true) => {}
                Some(false) => page["note"] = "the page did not load (no connection, or the address is wrong)".into(),
                None => page["note"] = "still loading; read it in a moment".into(),
            }
            Ok(page)
        })
    }
}

/// Web addresses (`https://` when none is given), or a page on this PC by its path; no scripts.
fn web_address(url: &str) -> Result<String, ToolError> {
    if let Some(local) = super::local::file_url(url).map_err(ToolError)? {
        return Ok(local);
    }
    let url = url.trim();
    let lower = url.to_ascii_lowercase();
    if lower.starts_with("https://") || lower.starts_with("http://") {
        return Ok(url.to_string());
    }
    if lower.contains("://")
        || lower.starts_with("javascript:")
        || lower.starts_with("file:")
        || lower.starts_with("data:")
    {
        return Err(ToolError(
            "only http(s) addresses and pages on this PC (by their path) open in Aureola's browser".into(),
        ));
    }
    if url.is_empty() || url.contains(char::is_whitespace) {
        return Err(ToolError("give a web address, like https://www.meta.ai".into()));
    }
    Ok(format!("https://{url}"))
}

// ---- read ----

struct Read(Host);

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct ReadArgs {
    #[serde(default)]
    find: Option<String>,
    #[serde(default)]
    whole: bool,
}

impl Tool for Read {
    fn name(&self) -> &'static str {
        "browser_read"
    }

    fn description(&self) -> &'static str {
        "Read the page in Aureola's browser: its address, title, how far it is scrolled, the text on screen (and one \
         screen below it), and its interactive elements as numbered lines like `[12] button \"Entrar\"` or `[3] input \
         email \"E-mail\"`. Use the numbers with browser_click and browser_type; elements marked (below) are further \
         down. The other browser tools already answer with the page as it is after them, so read only when you need \
         more: find looks for words on the whole page (only the text around each match comes back, and the elements \
         that match); whole gives the page's whole text at once (an article, a long list) instead of scrolling."
    }

    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "find": { "type": "string", "description": "Words to look for on the whole page (any case)." },
                "whole": { "type": "boolean", "description": "The page's whole text from the top (up to about 15000 characters) instead of what is on screen." }
            },
            "additionalProperties": false
        })
    }

    fn tier(&self, _args: &Value) -> Tier {
        Tier::Read
    }

    fn describe(&self, args: &Value) -> String {
        match args["find"].as_str().filter(|find| !find.trim().is_empty()) {
            Some(find) => format!("look for \"{}\" on the page", short(find)),
            None if args["whole"].as_bool() == Some(true) => "read the whole page".into(),
            None => "read the page".into(),
        }
    }

    fn run(&self, args: Value, _cx: ToolCx) -> BoxFuture<'_, ToolResult> {
        Box::pin(async move {
            let args: ReadArgs = parse_args(args)?;
            let mut page = read(&self.0, args.find.as_deref(), args.whole).await?;
            let downloads = self.0.recent_downloads();
            if !downloads.is_empty() {
                page["downloads"] = json!(downloads);
            }
            Ok(page)
        })
    }
}

/// The page as the model sees it (see [`READ_JS`]). Keeps what each element is called, to see a
/// send button coming.
async fn read(host: &Host, find: Option<&str>, whole: bool) -> Result<Value, ToolError> {
    let find = serde_json::to_string(find.unwrap_or_default().trim()).unwrap_or_else(|_| "\"\"".into());
    let script = READ_JS.replace("__WHOLE__", if whole { "true" } else { "false" }).replace("__FIND__", &find);
    let mut page = eval(host, script).await?;
    let labels = page.as_object_mut().and_then(|p| p.remove("labels")).unwrap_or_default();
    let labels: HashMap<u64, String> = labels
        .as_object()
        .map(|l| {
            l.iter().filter_map(|(k, v)| Some((k.parse().ok()?, v.as_str().unwrap_or_default().to_string()))).collect()
        })
        .unwrap_or_default();
    host.set_labels(labels);
    Ok(page)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Empty {}

// ---- look ----

struct Look(Host);

impl Tool for Look {
    fn name(&self) -> &'static str {
        "browser_look"
    }

    fn description(&self) -> &'static str {
        "See the page in Aureola's browser as a picture: a screenshot of what the panel shows now. For what text can't \
         tell: photos, charts, maps, a layout or a design to check, something that looks broken, an app drawn on a \
         canvas, where things are on the page. A picture costs more than reading: read first, look when it matters."
    }

    fn schema(&self) -> Value {
        json!({ "type": "object", "properties": {}, "additionalProperties": false })
    }

    fn tier(&self, _args: &Value) -> Tier {
        Tier::Read
    }

    fn describe(&self, _args: &Value) -> String {
        "look at the page".into()
    }

    fn run(&self, args: Value, _cx: ToolCx) -> BoxFuture<'_, ToolResult> {
        Box::pin(async move {
            let _: Empty = parse_args(args)?;
            wait_quiet(&self.0).await;
            let size = eval(&self.0, "({ w: innerWidth, h: innerHeight, dpr: devicePixelRatio })".into()).await?;
            let (w, h) = (size["w"].as_f64().unwrap_or(1280.0), size["h"].as_f64().unwrap_or(800.0));
            let dpr = size["dpr"].as_f64().unwrap_or(1.0).max(0.5);
            // At most about LOOK_WIDTH pixels wide: enough to see, and fewer tokens.
            let scale = (LOOK_WIDTH / (w * dpr)).min(1.0);
            let params = json!({
                "format": "jpeg", "quality": 70, "captureBeyondViewport": false,
                "clip": { "x": 0, "y": 0, "width": w, "height": h, "scale": scale }
            });
            let shot = cdp(&self.0, "Page.captureScreenshot", params.to_string()).await?;
            let data = shot["data"]
                .as_str()
                .filter(|data| !data.is_empty())
                .ok_or_else(|| ToolError("the browser gave no picture: open the panel and try again".into()))?;
            let page = self.0.page();
            Ok(json!({ "url": page.url, "title": page.title, PICTURE: picture("image/jpeg", data.to_string()) }))
        })
    }
}

// ---- click ----

struct Click(Host);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ClickArgs {
    #[serde(rename = "ref")]
    reference: u64,
}

impl Tool for Click {
    fn name(&self) -> &'static str {
        "browser_click"
    }

    fn description(&self) -> &'static str {
        "Click an element of the page in Aureola's browser (its number from browser_read) with a real mouse click: \
         buttons, links, tabs, checkboxes, menu items. Clicking send or post on a messaging site asks the user \
         first. The answer is the page after the click (once it settled), as browser_read gives it: no need to read \
         it again."
    }

    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": { "ref": { "type": "integer", "description": "The element's number from browser_read." } },
            "required": ["ref"],
            "additionalProperties": false
        })
    }

    fn tier(&self, args: &Value) -> Tier {
        let label = args["ref"].as_u64().and_then(|r| self.0.label(r)).unwrap_or_default();
        if on_messaging_site(&self.0) && looks_like_send(&label) { Tier::Message } else { Tier::Write }
    }

    fn describe(&self, args: &Value) -> String {
        match args["ref"].as_u64().map(|r| (r, self.0.label(r))) {
            Some((_, Some(label))) if !label.is_empty() => format!("click \"{}\"", short(&label)),
            Some((r, _)) => format!("click element {r}"),
            None => "click".into(),
        }
    }

    fn run(&self, args: Value, _cx: ToolCx) -> BoxFuture<'_, ToolResult> {
        Box::pin(async move {
            let args: ClickArgs = parse_args(args)?;
            click(&self.0, args.reference).await?;
            Ok(settle(&self.0).await)
        })
    }
}

/// Scrolls the element into view and clicks its middle (a script click when it has no box, or in a
/// helper's tab: that one is in the background, where no mouse goes).
async fn click(host: &Host, reference: u64) -> Result<(), ToolError> {
    if host.tab().is_some() {
        return act(host, SCRIPT_CLICK_JS.replace("__REF__", &reference.to_string())).await.map(drop);
    }
    let spot = locate(host, reference, false).await?;
    match (spot["inside"].as_bool(), spot["x"].as_f64(), spot["y"].as_f64()) {
        (Some(true), Some(x), Some(y)) => {
            let target = host
                .label(reference)
                .filter(|label| !label.is_empty())
                .unwrap_or_else(|| format!("elemento {reference}"));
            mouse_click(host, x, y, &target).await
        }
        _ => act(host, SCRIPT_CLICK_JS.replace("__REF__", &reference.to_string())).await.map(drop),
    }
}

async fn locate(host: &Host, reference: u64, typing: bool) -> Result<Value, ToolError> {
    let script = LOCATE_JS.replace("__REF__", &reference.to_string()).replace("__TYPING__", &typing.to_string());
    eval(host, script).await
}

async fn mouse_click(host: &Host, x: f64, y: f64, target: &str) -> Result<(), ToolError> {
    const GLIDE: u64 = 760;
    agent_cursor(host, Some(x), Some(y), "move", target, "", GLIDE).await;
    tokio::time::sleep(Duration::from_millis(GLIDE)).await;
    agent_cursor(host, Some(x), Some(y), "click", target, "", 300).await;
    let event = |kind: &str, button: &str, buttons: u8| {
        json!({ "type": kind, "x": x, "y": y, "button": button, "buttons": buttons, "clickCount": 1 }).to_string()
    };
    let _ = cdp(host, "Input.dispatchMouseEvent", event("mouseMoved", "none", 0)).await;
    cdp(host, "Input.dispatchMouseEvent", event("mousePressed", "left", 1)).await?;
    // The click may start leaving the page before the release is acknowledged: that is fine.
    if let Err(e) = cdp(host, "Input.dispatchMouseEvent", event("mouseReleased", "left", 0)).await {
        tracing::debug!("browser: mouse release: {e}");
    }
    Ok(())
}

// ---- type ----

struct Type(Host);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TypeArgs {
    #[serde(rename = "ref")]
    reference: u64,
    text: String,
    #[serde(default = "yes")]
    clear: bool,
    #[serde(default)]
    submit: bool,
}

fn yes() -> bool {
    true
}

impl Tool for Type {
    fn name(&self) -> &'static str {
        "browser_type"
    }

    fn description(&self) -> &'static str {
        "Type text into a field of the page in Aureola's browser (its number from browser_read): text and search \
         boxes, message boxes, rich editors; for a dropdown (select), the option to pick. Replaces what the field \
         has unless clear is false. submit presses Enter afterwards. It never types into password fields: the user \
         types passwords themselves, in the panel (ask with ask_user). Submitting a message on a messaging site \
         asks the user first. The answer is the page afterwards, as browser_read gives it."
    }

    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "ref": { "type": "integer", "description": "The field's number from browser_read." },
                "text": { "type": "string", "description": "What to type (or the option to pick)." },
                "clear": { "type": "boolean", "description": "Replace what is there (default true); false adds to the end." },
                "submit": { "type": "boolean", "description": "Press Enter afterwards (default false)." }
            },
            "required": ["ref", "text"],
            "additionalProperties": false
        })
    }

    fn tier(&self, args: &Value) -> Tier {
        let submits = args["submit"].as_bool().unwrap_or(false);
        if submits && on_messaging_site(&self.0) { Tier::Message } else { Tier::Write }
    }

    fn describe(&self, args: &Value) -> String {
        let text = args["text"].as_str().unwrap_or_default();
        let enter = if args["submit"].as_bool().unwrap_or(false) { " + Enter" } else { "" };
        format!("type \"{}\"{enter}", short(text))
    }

    fn run(&self, args: Value, _cx: ToolCx) -> BoxFuture<'_, ToolResult> {
        Box::pin(async move {
            let args: TypeArgs = parse_args(args)?;
            let host = &self.0;
            let spot = locate(host, args.reference, true).await?;
            if spot["select"].as_bool() == Some(true) {
                let target = host
                    .label(args.reference)
                    .filter(|label| !label.is_empty())
                    .unwrap_or_else(|| "lista de opções".into());
                agent_cursor(host, spot["x"].as_f64(), spot["y"].as_f64(), "move", &target, "", 760).await;
                tokio::time::sleep(Duration::from_millis(760)).await;
                agent_cursor(host, spot["x"].as_f64(), spot["y"].as_f64(), "select", &target, &args.text, 300).await;
                let script = SELECT_JS
                    .replace("__REF__", &args.reference.to_string())
                    .replace("__TEXT__", &serde_json::to_string(&args.text).unwrap_or_default());
                act(host, script).await?;
                return Ok(settle(host).await);
            }
            // Click into the field first, as a person would (some editors only wake up that way).
            if let (Some(true), Some(x), Some(y)) = (spot["inside"].as_bool(), spot["x"].as_f64(), spot["y"].as_f64()) {
                let target = host
                    .label(args.reference)
                    .filter(|label| !label.is_empty())
                    .unwrap_or_else(|| "campo de texto".into());
                mouse_click(host, x, y, &target).await?;
            }
            let prepare = PREPARE_JS
                .replace("__REF__", &args.reference.to_string())
                .replace("__CLEAR__", &args.clear.to_string());
            eval(host, prepare).await?;
            if args.text.is_empty() {
                if args.clear {
                    press(host, "Backspace").await?;
                }
            } else {
                let target = host
                    .label(args.reference)
                    .filter(|label| !label.is_empty())
                    .unwrap_or_else(|| "campo de texto".into());
                let count = args.text.chars().count();
                let (chunk_size, pause_ms) = typing_burst(count);
                let bursts = count.div_ceil(chunk_size);
                let duration = (bursts as u64 * (pause_ms + 35) + 500).min(60_000);
                agent_cursor(host, spot["x"].as_f64(), spot["y"].as_f64(), "type", &target, &args.text, duration).await;
                type_text(host, &args.text).await?;
            }
            if args.submit {
                press(host, "Enter").await?;
            }
            Ok(settle(host).await)
        })
    }
}

// ---- keys ----

struct Press(Host);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PressArgs {
    key: String,
}

/// Keys the page can get: (name, DOM key, DOM code, Windows virtual key, text it types).
const KEYS: [(&str, &str, &str, u32, &str); 14] = [
    ("Enter", "Enter", "Enter", 0x0D, "\r"),
    ("Tab", "Tab", "Tab", 0x09, ""),
    ("Escape", "Escape", "Escape", 0x1B, ""),
    ("Backspace", "Backspace", "Backspace", 0x08, ""),
    ("Delete", "Delete", "Delete", 0x2E, ""),
    ("ArrowUp", "ArrowUp", "ArrowUp", 0x26, ""),
    ("ArrowDown", "ArrowDown", "ArrowDown", 0x28, ""),
    ("ArrowLeft", "ArrowLeft", "ArrowLeft", 0x25, ""),
    ("ArrowRight", "ArrowRight", "ArrowRight", 0x27, ""),
    ("PageUp", "PageUp", "PageUp", 0x21, ""),
    ("PageDown", "PageDown", "PageDown", 0x22, ""),
    ("Home", "Home", "Home", 0x24, ""),
    ("End", "End", "End", 0x23, ""),
    ("Space", " ", "Space", 0x20, " "),
];

fn key_named(name: &str) -> Option<(&'static str, &'static str, u32, &'static str)> {
    KEYS.iter()
        .find(|(n, ..)| {
            n.eq_ignore_ascii_case(name.trim()) || (name.trim().eq_ignore_ascii_case("esc") && *n == "Escape")
        })
        .map(|&(_, key, code, vk, text)| (key, code, vk, text))
}

impl Tool for Press {
    fn name(&self) -> &'static str {
        "browser_press"
    }

    fn description(&self) -> &'static str {
        "Press a key in the page in Aureola's browser, where the keyboard is (usually the field typed into last): \
         Enter, Tab, Escape, Backspace, Delete, ArrowUp, ArrowDown, ArrowLeft, ArrowRight, PageUp, PageDown, Home, \
         End or Space. Enter on a messaging site asks the user first. The answer is the page afterwards."
    }

    fn schema(&self) -> Value {
        let names: Vec<&str> = KEYS.iter().map(|(n, ..)| *n).collect();
        json!({
            "type": "object",
            "properties": { "key": { "type": "string", "enum": names } },
            "required": ["key"],
            "additionalProperties": false
        })
    }

    fn tier(&self, args: &Value) -> Tier {
        let enter = args["key"].as_str().is_some_and(|k| k.trim().eq_ignore_ascii_case("enter"));
        if enter && on_messaging_site(&self.0) { Tier::Message } else { Tier::Write }
    }

    fn describe(&self, args: &Value) -> String {
        format!("press {}", args["key"].as_str().unwrap_or("?"))
    }

    fn run(&self, args: Value, _cx: ToolCx) -> BoxFuture<'_, ToolResult> {
        Box::pin(async move {
            let args: PressArgs = parse_args(args)?;
            press(&self.0, &args.key).await?;
            Ok(settle(&self.0).await)
        })
    }
}

async fn press(host: &Host, name: &str) -> Result<(), ToolError> {
    let (key, code, vk, text) = key_named(name).ok_or_else(|| ToolError(format!("unknown key {name:?}")))?;
    agent_cursor(host, None, None, "key", key, "", 600).await;
    let down = json!({
        "type": if text.is_empty() { "rawKeyDown" } else { "keyDown" },
        "key": key, "code": code, "windowsVirtualKeyCode": vk, "nativeVirtualKeyCode": vk,
        "text": text, "unmodifiedText": text,
    });
    cdp(host, "Input.dispatchKeyEvent", down.to_string()).await?;
    let up =
        json!({ "type": "keyUp", "key": key, "code": code, "windowsVirtualKeyCode": vk, "nativeVirtualKeyCode": vk });
    if let Err(e) = cdp(host, "Input.dispatchKeyEvent", up.to_string()).await {
        tracing::debug!("browser: key up: {e}");
    }
    Ok(())
}

/// Inserts text in short bursts so the page and Aureola's cursor animation show the typing as it happens.
async fn type_text(host: &Host, text: &str) -> Result<(), ToolError> {
    let chars: Vec<char> = text.chars().collect();
    if chars.is_empty() {
        return Ok(());
    }
    let (chunk_size, pause_ms) = typing_burst(chars.len());
    for (index, chunk) in chars.chunks(chunk_size).enumerate() {
        let piece: String = chunk.iter().collect();
        cdp(host, "Input.insertText", json!({ "text": piece }).to_string()).await?;
        if index + 1 < chars.len().div_ceil(chunk_size) {
            tokio::time::sleep(Duration::from_millis(pause_ms)).await;
        }
    }
    Ok(())
}

fn typing_burst(chars: usize) -> (usize, u64) {
    match chars {
        0..=140 => (1, 115),
        141..=420 => (2, 165),
        _ => (4, 180),
    }
}

// ---- scroll ----

struct Scroll(Host);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ScrollArgs {
    direction: Direction,
}

#[derive(Deserialize, Clone, Copy)]
#[serde(rename_all = "lowercase")]
enum Direction {
    Down,
    Up,
}

impl Tool for Scroll {
    fn name(&self) -> &'static str {
        "browser_scroll"
    }

    fn description(&self) -> &'static str {
        "Scroll the page in Aureola's browser by about a screen, down or up (the part under the middle of the page, \
         which also scrolls lists and chats). The answer is the page as it is then: what is on screen now. To read a \
         long page at once, browser_read with whole is quicker."
    }

    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": { "direction": { "type": "string", "enum": ["down", "up"] } },
            "required": ["direction"],
            "additionalProperties": false
        })
    }

    fn tier(&self, _args: &Value) -> Tier {
        Tier::Read
    }

    fn describe(&self, args: &Value) -> String {
        format!("scroll {}", args["direction"].as_str().unwrap_or("down"))
    }

    fn run(&self, args: Value, _cx: ToolCx) -> BoxFuture<'_, ToolResult> {
        Box::pin(async move {
            let args: ScrollArgs = parse_args(args)?;
            let sign = if matches!(args.direction, Direction::Down) { 1 } else { -1 };
            if self.0.tab().is_some() {
                // A helper's tab is in the background: scroll it with a script.
                act(&self.0, format!("(scrollBy(0, {sign} * innerHeight * 0.8), {{}})")).await?;
                tokio::time::sleep(Duration::from_millis(300)).await;
                return Ok(settle(&self.0).await);
            }
            let size = eval(&self.0, "({ w: innerWidth, h: innerHeight })".into()).await?;
            let (w, h) = (size["w"].as_f64().unwrap_or(800.0), size["h"].as_f64().unwrap_or(600.0));
            let delta = h * 0.8 * f64::from(sign);
            let wheel = json!({ "type": "mouseWheel", "x": w / 2.0, "y": h / 2.0, "deltaX": 0, "deltaY": delta });
            agent_cursor(&self.0, Some(w / 2.0), Some(h / 2.0), "move", "", "", 700).await;
            tokio::time::sleep(Duration::from_millis(700)).await;
            agent_cursor(&self.0, Some(w / 2.0), Some(h / 2.0), "scroll", "", "", 300).await;
            cdp(&self.0, "Input.dispatchMouseEvent", wheel.to_string()).await?;
            tokio::time::sleep(Duration::from_millis(350)).await;
            Ok(settle(&self.0).await)
        })
    }
}

// ---- back ----

struct Back(Host);

impl Tool for Back {
    fn name(&self) -> &'static str {
        "browser_back"
    }

    fn description(&self) -> &'static str {
        "Go back to the previous page in Aureola's browser. The answer is that page, as browser_read gives it."
    }

    fn schema(&self) -> Value {
        json!({ "type": "object", "properties": {}, "additionalProperties": false })
    }

    fn tier(&self, _args: &Value) -> Tier {
        Tier::Read
    }

    fn describe(&self, _args: &Value) -> String {
        "go back".into()
    }

    fn run(&self, args: Value, _cx: ToolCx) -> BoxFuture<'_, ToolResult> {
        Box::pin(async move {
            let _: Empty = parse_args(args)?;
            self.0.call(Op::Back, LOAD).await?;
            Ok(settle(&self.0).await)
        })
    }
}

// ---- tabs ----

struct Tabs(Host);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TabsArgs {
    action: TabAction,
    #[serde(default)]
    tab: Option<u32>,
}

#[derive(Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum TabAction {
    List,
    Switch,
    Close,
}

impl Tool for Tabs {
    fn name(&self) -> &'static str {
        "browser_tabs"
    }

    fn description(&self) -> &'static str {
        "The tabs of Aureola's browser: list them (number, title, address, which is current), switch to one (the \
         other browser tools act in the current tab; the answer is that tab's page, like the other actions), or \
         close one. Open a new tab with browser_open new_tab."
    }

    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "action": { "type": "string", "enum": ["list", "switch", "close"] },
                "tab": { "type": "integer", "description": "The tab's number from list (for switch and close)." }
            },
            "required": ["action"],
            "additionalProperties": false
        })
    }

    fn tier(&self, args: &Value) -> Tier {
        if args["action"].as_str() == Some("close") { Tier::Write } else { Tier::Read }
    }

    fn describe(&self, args: &Value) -> String {
        match (args["action"].as_str().unwrap_or("list"), args["tab"].as_u64()) {
            (action, Some(tab)) => format!("{action} tab {tab}"),
            (action, None) => format!("{action} tabs"),
        }
    }

    fn run(&self, args: Value, _cx: ToolCx) -> BoxFuture<'_, ToolResult> {
        Box::pin(async move {
            let args: TabsArgs = parse_args(args)?;
            let op = match (args.action, args.tab) {
                (TabAction::List, _) => Op::Tabs,
                (TabAction::Switch, Some(tab)) => Op::SelectTab(tab),
                (TabAction::Close, Some(tab)) => Op::CloseTab(tab),
                (_, None) => return Err(ToolError("say which tab (its number from list)".into())),
            };
            let switching = matches!(op, Op::SelectTab(_));
            let json = self.0.run(op, STEP).await?;
            let tabs = serde_json::from_str(&json).unwrap_or(Value::Null);
            if switching {
                // Like the other actions: the page now in front, and the tabs.
                let mut page = settle(&self.0).await;
                page["tabs"] = tabs;
                return Ok(page);
            }
            Ok(tabs)
        })
    }
}

// ---- helpers ----

fn on_messaging_site(host: &Host) -> bool {
    let page = host.page();
    is_messaging_site(&page.url, &page.title)
}

fn short(text: &str) -> String {
    let flat = text.replace('\n', " ⏎ ");
    if flat.chars().count() > 60 { format!("{}…", flat.chars().take(60).collect::<String>()) } else { flat }
}

/// Runs a script that returns an object; `{error}` in it becomes the tool's error.
async fn eval(host: &Host, script: String) -> Result<Value, ToolError> {
    answer_of(host.run(Op::Eval(script), STEP).await?)
}

/// [`eval`] for a script that acts on the page (a click): it counts as Aureola acting there.
async fn act(host: &Host, script: String) -> Result<Value, ToolError> {
    answer_of(host.run(Op::Act(script), STEP).await?)
}

fn answer_of(json: String) -> Result<Value, ToolError> {
    let value: Value = serde_json::from_str(&json).unwrap_or(Value::Null);
    match value["error"].as_str() {
        Some("stale") => {
            Err(ToolError("that element is no longer on the page; call browser_read for the current numbers".into()))
        }
        Some("password") => Err(ToolError(
            "that is a password field: Aureola never types passwords. Ask the user (ask_user) to type it in the panel \
             themselves, then carry on"
                .into(),
        )),
        Some(other) => Err(ToolError(other.to_string())),
        None if value.is_null() => Err(ToolError("the page is still loading; try again in a moment".into())),
        None => Ok(value),
    }
}

async fn cdp(host: &Host, method: &'static str, params: String) -> Result<Value, ToolError> {
    let json = host.run(Op::Cdp { method, params }, STEP).await?;
    Ok(serde_json::from_str(&json).unwrap_or(Value::Null))
}

/// Shows a short-lived pointer inside the browser page. The visual effect is best effort and never
/// prevents the actual click or keystroke from being sent.
async fn agent_cursor(
    host: &Host,
    x: Option<f64>,
    y: Option<f64>,
    mode: &str,
    target: &str,
    text: &str,
    duration_ms: u64,
) {
    // Nobody watches a helper's tab in the background.
    if host.tab().is_some() {
        return;
    }
    let data = json!({ "x": x, "y": y, "mode": mode, "target": target, "text": text, "duration": duration_ms });
    let script = AGENT_CURSOR_JS.replace("__DATA__", &data.to_string());
    if let Err(error) = host.run(Op::Eval(script), Duration::from_millis(700)).await {
        tracing::debug!("browser: cursor animation: {error}");
    }
}

/// Waits for the page to finish what an action started: loaded, and its content no longer changing
/// (a few small changes at a time are fine: clocks, carousels). Gives up after [`SETTLE`].
async fn wait_quiet(host: &Host) {
    tokio::time::sleep(Duration::from_millis(250)).await;
    let started = Instant::now();
    let (mut last, mut quiet) = (None, 0);
    while started.elapsed() < SETTLE {
        let state = host
            .run(Op::Eval(QUIET_JS.into()), Duration::from_secs(3))
            .await
            .ok()
            .and_then(|state| serde_json::from_str::<Value>(&state).ok());
        match state {
            Some(state) if state["ready"] == "complete" && !host.loading() => {
                let changes = state["changes"].as_u64().unwrap_or(0);
                quiet = match last {
                    Some(before) if changes.saturating_sub(before) <= 2 => quiet + 1,
                    _ => 0,
                };
                last = Some(changes);
                if quiet >= 2 {
                    return;
                }
            }
            _ => (last, quiet) = (None, 0),
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
}

/// What an action answers: the page once it settled, as browser_read gives it (so the model needs
/// no extra step to see what happened), and what the action downloaded (or was refused).
async fn settle(host: &Host) -> Value {
    wait_quiet(host).await;
    let mut page = match read(host, None, false).await {
        Ok(page) => page,
        Err(_) => {
            let page = host.page();
            json!({ "url": page.url, "title": page.title, "note": "the page is still loading: read it in a moment" })
        }
    };
    let downloads = host.new_downloads();
    if !downloads.is_empty() {
        page["downloads"] = json!(downloads);
    }
    page
}

/// Where the page is, and how much it changed so far (counted from the first time this ran on it).
const QUIET_JS: &str = r#"(() => {
  const H = window.__aureola || (window.__aureola = { next: 1, els: new Map() });
  if (!H.watch && document.documentElement) {
    H.changes = 0;
    H.watch = new MutationObserver((list) => { H.changes += list.length; });
    H.watch.observe(document.documentElement, { subtree: true, childList: true, characterData: true });
  }
  return { url: location.href, title: document.title, ready: document.readyState, changes: H.changes || 0 };
})()"#;

/// Aureola's cursor inside the page, the same comet as on the desktop: a glowing head with a thin ring
/// that flies along a curve, a fading trail and sparks, a ripple on click; while Aureola types, a
/// glowing caret that follows the field's real caret, with each letter rising from it and fading.
/// It is a canvas in a shadow root (the page's CSS cannot reach it) that never takes clicks, and it
/// goes away a moment after Aureola's last action. `input` events drive the typing animation, so it
/// keeps pace with the text as it really appears.
const AGENT_CURSOR_JS: &str = r##"((d) => {
  try {
    const W = window;
    let C = W.__aureolaCursor;
    if (!C || C.v !== 3) {
      C = W.__aureolaCursor = {
        v: 3, x: NaN, y: NaN, glide: null, mode: 'move', typing: false, until: 0, lastActive: 0,
        lastStroke: -1e9, press: -1e9, caretH: 20, trail: [], sparks: [], ripples: [], running: false,
        host: null, canvas: null, mirror: null, last: null, seed: 7,
        calm: !!(W.matchMedia && matchMedia('(prefers-reduced-motion: reduce)').matches),
      };
      const rnd = () => { C.seed = (C.seed * 1664525 + 1013904223) >>> 0; return C.seed / 2147483648 - 1; };
      const ease = (t) => t < .5 ? 4 * t * t * t : 1 - Math.pow(-2 * t + 2, 3) / 2;
      C.ensure = () => {
        if (C.host && C.host.isConnected) return;
        const host = document.createElement('div');
        host.id = '__aureola_agent_cursor';
        host.setAttribute('aria-hidden', 'true');
        host.style.cssText = 'position:fixed;inset:0;z-index:2147483647;pointer-events:none;overflow:visible;';
        const shadow = host.attachShadow({ mode: 'open' });
        shadow.innerHTML = '<style>:host{all:initial}canvas{position:fixed;left:0;top:0;width:100vw;height:100vh;pointer-events:none}' +
          '#m{position:fixed;visibility:hidden;overflow:hidden;pointer-events:none}</style><canvas></canvas><div id="m"></div>';
        (document.body || document.documentElement).appendChild(host);
        C.host = host; C.canvas = shadow.querySelector('canvas'); C.mirror = shadow.getElementById('m');
      };
      C.pos = (now) => {
        const g = C.glide;
        if (!g) return { x: C.x, y: C.y, moving: false };
        const t = Math.min(1, Math.max(0, (now - g.t0) / g.dur));
        const e = ease(t), u = 1 - e;
        const p = { x: u * u * g.ax + 2 * u * e * g.cx + e * e * g.bx, y: u * u * g.ay + 2 * u * e * g.cy + e * e * g.by, moving: t < 1 };
        if (t >= 1) { C.glide = null; C.x = g.bx; C.y = g.by; }
        return p;
      };
      C.go = (x, y, dur, now) => {
        const p = C.pos(now);
        const ax = Number.isFinite(p.x) ? p.x : -14, ay = Number.isFinite(p.y) ? p.y : y + 40;
        const dx = x - ax, dy = y - ay, bend = Math.hypot(dx, dy) > 40 ? .16 : 0;
        C.glide = { ax, ay, bx: x, by: y, cx: (ax + x) / 2 - dy * bend, cy: (ay + y) / 2 + dx * bend, t0: now, dur: C.calm ? 1 : Math.max(60, dur) };
        C.x = x; C.y = y;
      };
      // Where the text caret of a field is, on screen.
      C.caret = (el) => {
        try {
          if (!el) return null;
          const r = el.getBoundingClientRect();
          const clamp = (p) => ({ x: Math.min(r.right - 3, Math.max(r.left + 3, p.x)), y: Math.min(r.bottom - 3, Math.max(r.top + 3, p.y)), h: p.h });
          if (el.tagName === 'INPUT' || el.tagName === 'TEXTAREA') {
            const cs = getComputedStyle(el), m = C.mirror;
            let at = el.value.length;
            try { if (el.selectionEnd != null) at = el.selectionEnd; } catch (_) {}
            const props = ['boxSizing', 'width', 'height', 'paddingTop', 'paddingRight', 'paddingBottom', 'paddingLeft',
              'borderTopWidth', 'borderRightWidth', 'borderBottomWidth', 'borderLeftWidth', 'borderStyle', 'fontFamily',
              'fontSize', 'fontWeight', 'fontStyle', 'fontVariant', 'fontStretch', 'letterSpacing', 'lineHeight',
              'textTransform', 'textIndent', 'wordSpacing', 'tabSize', 'textAlign', 'direction'];
            m.style.cssText = '';
            for (const p of props) m.style[p] = cs[p];
            m.style.left = r.left + 'px'; m.style.top = r.top + 'px'; m.style.borderColor = 'transparent';
            m.style.whiteSpace = el.tagName === 'TEXTAREA' ? 'pre-wrap' : 'pre';
            m.style.overflowWrap = el.tagName === 'TEXTAREA' ? 'break-word' : 'normal';
            const secret = el.type === 'password';
            m.textContent = secret ? '•'.repeat(at) : el.value.slice(0, at);
            const mark = document.createElement('span');
            mark.textContent = secret ? '•' : (el.value.slice(at, at + 1) || '.');
            m.appendChild(mark);
            const mr = mark.getBoundingClientRect();
            const size = parseFloat(cs.fontSize) || 14;
            const h = Math.min(r.height - 4, size * 1.3);
            const y = el.tagName === 'INPUT' ? r.top + r.height / 2 : mr.top - el.scrollTop + mr.height / 2;
            return clamp({ x: mr.left - el.scrollLeft, y, h });
          }
          const sel = getSelection();
          if (sel && sel.rangeCount && el.contains(sel.focusNode)) {
            const range = sel.getRangeAt(0).cloneRange();
            range.collapse(false);
            const rects = range.getClientRects();
            const rr = rects.length ? rects[rects.length - 1] : range.getBoundingClientRect();
            if (rr && (rr.height || rr.left)) return clamp({ x: rr.right, y: rr.top + rr.height / 2, h: Math.max(14, rr.height) });
            const cs = getComputedStyle(el);
            return clamp({ x: r.left + (parseFloat(cs.paddingLeft) || 6), y: r.top + Math.min(r.height / 2, 18), h: 18 });
          }
        } catch (_) {}
        return null;
      };
      C.spark = (x, y, vx, vy, life, size, ch) => C.sparks.push({ x, y, vx, vy, t0: performance.now(), life, size, ch });
      // Each piece of text that really lands in the field: the caret moves on and the letters rise.
      document.addEventListener('input', (e) => {
        const now = performance.now();
        if (!C.typing || now > C.until) return;
        const at = C.caret(document.activeElement);
        if (at) { C.caretH = at.h || C.caretH; C.go(at.x, at.y, 90, now); }
        const text = String(e.data || '');
        // Letters come out of the caret (where the head is going), not from where it still is.
        const p = at || C.pos(now);
        let i = 0;
        for (const ch of Array.from(text).slice(-4)) {
          if (/\s/.test(ch)) { for (let k = 0; k < 3; k++) C.spark(p.x + 4, p.y, 16 + 20 * Math.abs(rnd()), 26 * rnd(), 380, 1.4, null); }
          else if (!C.calm) C.spark(p.x + 8 + 2 * rnd() + i * 6, p.y - 7, 10 + 6 * rnd(), -30, 800, 14, ch);
          i++;
        }
        C.lastStroke = now; C.lastActive = now; C.until = Math.max(C.until, now + 1200);
        C.run();
      }, true);
      C.draw = (now) => {
        const cv = C.canvas, dpr = W.devicePixelRatio || 1;
        const w = Math.round(innerWidth * dpr), h = Math.round(innerHeight * dpr);
        if (cv.width !== w || cv.height !== h) { cv.width = w; cv.height = h; }
        const g = cv.getContext('2d');
        g.setTransform(dpr, 0, 0, dpr, 0, 0);
        g.clearRect(0, 0, innerWidth, innerHeight);
        const fade = Math.min(1, Math.max(0, (C.until + 450 - now) / 450));
        const p = C.pos(now);
        // The trail.
        if (C.last) {
          const moved = Math.hypot(p.x - C.last.x, p.y - C.last.y), dt = Math.max(1, now - C.last.t);
          if (moved > .4) C.trail.push({ x: p.x, y: p.y, t: now });
          if (!C.calm && moved / dt > .09) {
            const bx = (C.last.x - p.x) / (moved || 1), by = (C.last.y - p.y) / (moved || 1);
            const j = rnd();
            C.spark(p.x - by * j * 3, p.y + bx * j * 3, bx * 24 - by * rnd() * 18, by * 24 + bx * rnd() * 18, 420 + 180 * Math.abs(rnd()), 1.3 + .8 * Math.abs(j), null);
          }
        } else if (Number.isFinite(p.x)) C.trail.push({ x: p.x, y: p.y, t: now });
        C.last = { x: p.x, y: p.y, t: now };
        C.trail = C.trail.filter((q) => now - q.t < 380);
        g.lineCap = 'round';
        for (let i = 1; i < C.trail.length; i++) {
          const a = C.trail[i - 1], b = C.trail[i];
          const life = 1 - ((now - a.t) + (now - b.t)) / 2 / 380;
          g.strokeStyle = `rgba(59,232,255,${Math.pow(life, 1.6) * .5 * Math.max(fade, .35)})`;
          g.lineWidth = .6 + 6 * life;
          g.beginPath(); g.moveTo(a.x, a.y); g.lineTo(b.x, b.y); g.stroke();
          if (life > .45) {
            g.strokeStyle = `rgba(236,253,255,${(life - .45) * 1.3 * fade})`;
            g.lineWidth = (.6 + 6 * life) * .32;
            g.beginPath(); g.moveTo(a.x, a.y); g.lineTo(b.x, b.y); g.stroke();
          }
        }
        // Sparks and letters.
        C.sparks = C.sparks.filter((s) => now - s.t0 < s.life);
        for (const s of C.sparks) {
          const age = (now - s.t0) / 1000, t = (now - s.t0) / s.life, x = s.x + s.vx * age, y = s.y + s.vy * age;
          if (s.ch) {
            const al = t < .12 ? t / .12 : (1 - t) / .88;
            const mix = Math.min(1, t * 1.6);
            g.save();
            g.shadowColor = 'rgba(59,232,255,.9)'; g.shadowBlur = 9;
            g.font = `600 ${s.size}px "Segoe UI Variable Text","Segoe UI",system-ui,sans-serif`;
            g.textAlign = 'center'; g.textBaseline = 'middle';
            g.lineWidth = 2.4; g.lineJoin = 'round'; g.strokeStyle = `rgba(0,46,62,${.5 * al})`;
            g.strokeText(s.ch, x, y);
            g.fillStyle = `rgba(${Math.round(236 - 177 * mix)},${Math.round(253 - 21 * mix)},255,${al})`;
            g.fillText(s.ch, x, y);
            g.restore();
          } else {
            const al = Math.pow(1 - t, 1.4);
            g.fillStyle = `rgba(59,232,255,${.12 * al})`;
            g.beginPath(); g.arc(x, y, s.size * 2.4, 0, 7); g.fill();
            g.fillStyle = `rgba(236,253,255,${.85 * al})`;
            g.beginPath(); g.arc(x, y, s.size * (1 - .5 * t), 0, 7); g.fill();
          }
        }
        if (Number.isFinite(p.x) && fade > 0) {
          if (C.typing) {
            // The caret: glowing, flaring with each letter, breathing between them.
            const since = now - C.lastStroke;
            const flare = Math.max(0, 1 - since / 180);
            const breathe = since > 500 ? .7 + .3 * (Math.sin(now / 250) * .5 + .5) : 1;
            const al = fade * breathe, ch = C.caretH;
            g.save();
            g.shadowColor = 'rgba(59,232,255,1)'; g.shadowBlur = 10 + 8 * flare;
            g.fillStyle = `rgba(0,46,62,${.7 * al})`;
            g.beginPath(); g.roundRect(p.x - 2.5, p.y - ch / 2 - 1.2, 5, ch + 2.4, 2.5); g.fill();
            g.fillStyle = `rgba(236,253,255,${al})`;
            g.beginPath(); g.roundRect(p.x - 1.3, p.y - ch / 2, 2.6, ch, 1.3); g.fill();
            g.restore();
            g.fillStyle = `rgba(59,232,255,${al})`;
            g.beginPath(); g.arc(p.x, p.y - ch / 2, 1.6, 0, 7); g.arc(p.x, p.y + ch / 2, 1.6, 0, 7); g.fill();
          } else {
            const pt = (now - C.press) / 160;
            const press = pt >= 0 && pt < 1 ? 1 - .3 * Math.sin(pt * Math.PI) : 1;
            const glow = g.createRadialGradient(p.x, p.y, 0, p.x, p.y, 18 * press);
            glow.addColorStop(0, `rgba(59,232,255,${.38 * fade})`);
            glow.addColorStop(.45, `rgba(59,232,255,${.14 * fade})`);
            glow.addColorStop(1, 'rgba(59,232,255,0)');
            g.fillStyle = glow; g.beginPath(); g.arc(p.x, p.y, 18 * press, 0, 7); g.fill();
            g.fillStyle = `rgba(0,22,32,${.35 * fade})`;
            g.beginPath(); g.arc(p.x, p.y, 5.6 * press, 0, 7); g.fill();
            g.fillStyle = `rgba(236,253,255,${fade})`;
            g.beginPath(); g.arc(p.x, p.y, 4.6 * press, 0, 7); g.fill();
            g.fillStyle = `rgba(255,255,255,${fade})`;
            g.beginPath(); g.arc(p.x, p.y, 2.2 * press, 0, 7); g.fill();
            // The ring: an open arc that turns while it flies, whole at rest.
            const radius = (9.5 + .6 * Math.sin(now / 385)) * press;
            const start = p.moving ? now / 143 : 0, end = p.moving ? start + Math.PI * 1.4 : Math.PI * 2;
            g.lineWidth = 2.8; g.strokeStyle = `rgba(0,22,32,${.22 * fade})`;
            g.beginPath(); g.arc(p.x, p.y, radius, start, end); g.stroke();
            g.lineWidth = 1.3; g.strokeStyle = `rgba(59,232,255,${.8 * fade})`;
            g.beginPath(); g.arc(p.x, p.y, radius, start, end); g.stroke();
          }
        }
        // Ripples from clicks.
        C.ripples = C.ripples.filter((r) => now - r.t0 < 550);
        for (const r of C.ripples) {
          const t = (now - r.t0) / 550;
          if (t < 0) continue;
          const out = 1 - Math.pow(1 - t, 3);
          if (t < .4) {
            g.fillStyle = `rgba(59,232,255,${(1 - t / .4) * .22})`;
            g.beginPath(); g.arc(r.x, r.y, 14 + 6 * t, 0, 7); g.fill();
          }
          g.lineWidth = 2.2 - 1.6 * t; g.strokeStyle = `rgba(59,232,255,${(1 - t) * .85})`;
          g.beginPath(); g.arc(r.x, r.y, 6 + 26 * out, 0, 7); g.stroke();
          if (t > .15) {
            const t2 = (t - .15) / .85;
            g.lineWidth = 1; g.strokeStyle = `rgba(236,253,255,${(1 - t2) * .5})`;
            g.beginPath(); g.arc(r.x, r.y, 6 + 16 * t2, 0, 7); g.stroke();
          }
        }
        return fade > 0 || C.sparks.length || C.ripples.length || C.trail.length;
      };
      C.run = () => {
        C.ensure();
        if (C.running) return;
        C.running = true;
        const tick = () => {
          let more = false;
          try { more = C.draw(performance.now()); } catch (_) {}
          if (more) { requestAnimationFrame(tick); return; }
          C.running = false; C.typing = false; C.last = null; C.trail = [];
          if (C.host) C.host.remove();
        };
        requestAnimationFrame(tick);
      };
    }
    const now = performance.now();
    const mode = String(d.mode || 'move');
    const active = document.activeElement;
    const editable = !!(active && (active.isContentEditable || /^(INPUT|TEXTAREA)$/.test(active.tagName)));
    let x = Number.isFinite(d.x) ? d.x : NaN, y = Number.isFinite(d.y) ? d.y : NaN;
    if (!Number.isFinite(x) || !Number.isFinite(y)) {
      const at = editable ? C.caret(active) : null;
      const r = active && active.getBoundingClientRect ? active.getBoundingClientRect() : null;
      if (at) { x = at.x; y = at.y; }
      else if (r && r.width && r.height) { x = r.left + Math.min(r.width - 8, Math.max(8, r.width * .35)); y = r.top + r.height / 2; }
      else if (Number.isFinite(C.x)) { x = C.x; y = C.y; }
      else { x = Math.round(innerWidth * .42); y = Math.round(innerHeight * .55); }
    }
    C.ensure();
    const duration = Math.max(180, Math.min(Number(d.duration) || 700, 60000));
    if (mode === 'type' || (mode === 'key' && editable)) {
      C.typing = true;
      const at = C.caret(active);
      if (at) { C.caretH = at.h || 20; C.go(at.x, at.y, 260, now); } else C.go(x, y, 260, now);
    } else {
      C.typing = false;
      const far = !Number.isFinite(C.x) || Math.hypot(x - C.x, y - C.y) > 2;
      if (mode === 'click' || mode === 'select' || mode === 'scroll' || mode === 'key') {
        if (far) C.go(x, y, 160, now);
        C.ripples.push({ x, y, t0: now + (far ? 160 : 0) });
        C.press = now + (far ? 160 : 0);
      } else C.go(x, y, Math.min(duration, 980), now);
    }
    C.mode = mode; C.lastActive = now;
    C.until = Math.max(now + 900, now + (mode === 'move' ? Math.min(duration, 980) : duration) + 900);
    C.run();
  } catch (_) { /* A page's policy must never block the real browser action. */ }
})(__DATA__)"##;

/// Numbers the visible interactive elements (the numbers stay with an element while it exists)
/// and returns them as lines, with the page's text: by default what is on screen and one screen
/// below it, in reading order; with `find`, the bits of the whole text around each match (and only
/// the elements that match, when some do); with `whole`, the whole text from the top.
const READ_JS: &str = r#"((find, whole) => {
  const H = window.__aureola || (window.__aureola = { next: 1, els: new Map() });
  const sel = 'a[href],button,input:not([type=hidden]),textarea,select,summary,[role=button],[role=link],' +
    '[role=checkbox],[role=radio],[role=tab],[role=menuitem],[role=menuitemcheckbox],[role=option],[role=switch],' +
    '[role=textbox],[role=combobox],[role=searchbox],[contenteditable=""],[contenteditable=true],[onclick],' +
    '[tabindex]:not([tabindex="-1"])';
  const found = new Set();
  const walk = (root) => {
    root.querySelectorAll(sel).forEach((el) => found.add(el));
    root.querySelectorAll('*').forEach((el) => { if (el.shadowRoot) walk(el.shadowRoot); });
  };
  walk(document);
  const clean = (s) => String(s || '').replace(/\s+/g, ' ').trim();
  const paragraphs = (s) => String(s || '').replace(/[ \t ]+/g, ' ').replace(/ ?\n\s*/g, '\n').trim();
  const cut = (s, n) => (s.length > n ? s.slice(0, n - 1) + '…' : s);
  const vw = innerWidth, vh = innerHeight;
  const want = String(find || '').toLowerCase();
  const lines = [], labels = {};
  for (const el of found) {
    const r = el.getBoundingClientRect();
    if (r.width < 2 || r.height < 2 || r.bottom < 0 || r.right < 0 || r.left > vw || r.top > vh * 2) continue;
    const st = getComputedStyle(el);
    if (st.visibility === 'hidden' || st.display === 'none' || Number(st.opacity) === 0) continue;
    let ref = el.__aureolaRef;
    if (!ref) { ref = H.next++; el.__aureolaRef = ref; }
    H.els.set(ref, new WeakRef(el));
    const tag = el.tagName.toLowerCase();
    const field = tag === 'input' || tag === 'textarea' || tag === 'select';
    const type = tag === 'input' ? (el.type || 'text') : '';
    let kind = el.getAttribute('role') || tag;
    if (tag === 'input') kind = type === 'text' ? 'input' : 'input ' + type;
    else if (el.isContentEditable && tag !== 'textarea') kind = 'textbox';
    const img = el.querySelector && el.querySelector('img[alt]');
    const name = clean(el.getAttribute('aria-label')) ||
      (field && el.labels && el.labels[0] ? clean(el.labels[0].innerText) : '') ||
      (field ? '' : clean(el.innerText)) || clean(el.getAttribute('placeholder')) ||
      clean(el.getAttribute('title')) || clean(el.getAttribute('alt')) || clean(img && img.alt) ||
      clean(el.getAttribute('name'));
    let line = '[' + ref + '] ' + kind + ' "' + cut(name, 80) + '"';
    if (type === 'password') line += ' (password: the user types it)';
    else if ((tag === 'input' || tag === 'textarea') && el.value) line += ' value="' + cut(clean(el.value), 80) + '"';
    if (tag === 'select' && el.selectedOptions && el.selectedOptions[0]) line += ' selected="' + cut(clean(el.selectedOptions[0].text), 40) + '"';
    if (el.checked || el.getAttribute('aria-checked') === 'true') line += ' checked';
    if (el.getAttribute('aria-expanded') === 'true') line += ' expanded';
    if (el.disabled || el.getAttribute('aria-disabled') === 'true') line += ' disabled';
    if (tag === 'a') {
      const href = el.getAttribute('href') || '';
      if (href && href !== '#' && !/^javascript:/i.test(href)) line += ' -> ' + cut(href, 100);
    }
    if (r.top >= vh) line += ' (below)';
    lines.push(line);
    labels[ref] = name;
    if (lines.length >= 250) break;
  }
  const se = document.scrollingElement || document.documentElement;
  const room = se.scrollHeight - vh;
  const page = {
    url: location.href, title: document.title,
    scrolled_percent: room > 0 ? Math.round((se.scrollTop / room) * 100) : 100, labels,
  };
  const matching = want ? lines.filter((l) => l.toLowerCase().includes(want)) : [];
  page.elements = (matching.length ? matching : lines).join('\n');
  const body = document.body;
  if (want) {
    const all = paragraphs(body ? body.innerText : '');
    const hay = all.toLowerCase(), hits = [];
    for (let at = 0; hits.length < 12;) {
      const i = hay.indexOf(want, at);
      if (i < 0) break;
      hits.push('…' + all.slice(Math.max(0, i - 180), i + want.length + 180).replace(/\n/g, ' ') + '…');
      at = i + want.length + 180;
    }
    page.found = hits.length;
    page.text = hits.length ? hits.join('\n') : 'not on this page: "' + find + '"';
  } else if (whole) {
    const all = paragraphs(body ? body.innerText : '');
    page.text = cut(all, 15000);
    if (all.length > 15000) page.text_more = (all.length - 15000) + ' more characters not shown: find looks through all of it';
  } else {
    // The text on screen and one screen below it, in reading order, a line per block.
    const top = -vh * 0.25, bottom = vh * 2, seen = new Map(), out = [];
    let size = 0, last = null;
    const tw = body && document.createTreeWalker(body, NodeFilter.SHOW_TEXT);
    for (let n = tw && tw.nextNode(); n && size < 6000; n = tw.nextNode()) {
      const s = n.nodeValue.replace(/\s+/g, ' ').trim();
      const el = n.parentElement;
      if (!s || !el) continue;
      let ok = seen.get(el);
      if (ok === undefined) {
        const t = el.tagName;
        ok = t !== 'SCRIPT' && t !== 'STYLE' && t !== 'NOSCRIPT' && t !== 'TEMPLATE';
        if (ok) { const r = el.getBoundingClientRect(); ok = r.width > 0 && r.height > 0 && r.bottom >= top && r.top <= bottom; }
        if (ok) { const st = getComputedStyle(el); ok = st.visibility !== 'hidden' && Number(st.opacity) !== 0; }
        seen.set(el, ok);
      }
      if (!ok) continue;
      const block = el.closest('p,li,tr,h1,h2,h3,h4,h5,h6,pre,blockquote,dt,dd,figcaption,label,button,section,article,div') || el;
      if (out.length) out.push(block === last ? ' ' : '\n');
      out.push(s);
      last = block;
      size += s.length + 1;
    }
    page.text = cut(out.join(''), 6000);
  }
  return page;
})(__FIND__, __WHOLE__)"#;

/// Finds element `__REF__`, scrolls it to the middle and says where its middle is. Refuses password
/// fields when `__TYPING__`.
const LOCATE_JS: &str = r#"((ref, typing) => {
  const H = window.__aureola, w = H && H.els.get(ref), el = w && w.deref();
  if (!el || !el.isConnected) return { error: 'stale' };
  if (typing) {
    const auto = (el.getAttribute('autocomplete') || '').toLowerCase();
    if ((el.tagName === 'INPUT' && el.type === 'password') || auto.includes('password')) return { error: 'password' };
  }
  el.scrollIntoView({ block: 'center', inline: 'center', behavior: 'instant' });
  const r = el.getBoundingClientRect();
  const x = r.left + r.width / 2, y = r.top + r.height / 2;
  const inside = r.width > 0 && r.height > 0 && x >= 0 && y >= 0 && x <= innerWidth && y <= innerHeight;
  return { x, y, inside, select: el.tagName === 'SELECT' };
})(__REF__, __TYPING__)"#;

const SCRIPT_CLICK_JS: &str = r#"((ref) => {
  const H = window.__aureola, w = H && H.els.get(ref), el = w && w.deref();
  if (!el || !el.isConnected) return { error: 'stale' };
  el.click();
  return {};
})(__REF__)"#;

/// Puts the keyboard in element `__REF__`, with everything selected (to replace it) or the caret
/// at the end.
const PREPARE_JS: &str = r#"((ref, clear) => {
  const H = window.__aureola, w = H && H.els.get(ref), el = w && w.deref();
  if (!el || !el.isConnected) return { error: 'stale' };
  if (document.activeElement !== el && !el.contains(document.activeElement)) el.focus();
  if ('value' in el && typeof el.setSelectionRange === 'function') {
    try {
      const n = el.value.length;
      if (clear) el.setSelectionRange(0, n); else el.setSelectionRange(n, n);
    } catch (e) {
      if (clear && el.select) el.select();
    }
  } else if (el.isContentEditable || el.querySelector('[contenteditable]')) {
    const box = el.isContentEditable ? el : el.querySelector('[contenteditable]');
    const target = el.contains(document.activeElement) && document.activeElement.isContentEditable ? document.activeElement : box;
    target.focus();
    const range = document.createRange();
    range.selectNodeContents(target);
    if (!clear) range.collapse(false);
    const s = getSelection();
    s.removeAllRanges();
    s.addRange(range);
  }
  return {};
})(__REF__, __CLEAR__)"#;

/// Picks the option of select `__REF__` whose text is (or contains) `__TEXT__`.
const SELECT_JS: &str = r#"((ref, wanted) => {
  const H = window.__aureola, w = H && H.els.get(ref), el = w && w.deref();
  if (!el || !el.isConnected) return { error: 'stale' };
  const want = wanted.trim().toLowerCase();
  const options = [...el.options];
  const option = options.find((o) => o.text.trim().toLowerCase() === want) ||
    options.find((o) => o.value.toLowerCase() === want) ||
    options.find((o) => o.text.toLowerCase().includes(want));
  if (!option) return { error: 'no such option; the options are: ' + options.map((o) => o.text.trim()).slice(0, 40).join(' | ') };
  el.value = option.value;
  el.dispatchEvent(new Event('input', { bubbles: true }));
  el.dispatchEvent(new Event('change', { bubbles: true }));
  return { selected: option.text.trim() };
})(__REF__, __TEXT__)"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_web_addresses_open() {
        assert_eq!(web_address("meta.ai").unwrap(), "https://meta.ai");
        assert_eq!(web_address("http://localhost:3000").unwrap(), "http://localhost:3000");
        assert!(web_address("file:///C:/Windows").is_err(), "a folder without a page");
        assert!(web_address("javascript:alert(1)").is_err());
        assert!(web_address("javascript:alert(1)").is_err());
        assert!(web_address("ftp://x").is_err());
        assert!(web_address("two words").is_err());
    }

    #[test]
    fn keys_by_name() {
        assert_eq!(key_named("enter").map(|k| k.2), Some(0x0D));
        assert_eq!(key_named("Esc").map(|k| k.0), Some("Escape"));
        assert!(key_named("F13").is_none());
    }

    #[test]
    fn sending_on_messaging_sites_asks() {
        let (host, _jobs) = Host::new();
        let type_tool = Type(host.clone());
        let press_tool = Press(host.clone());
        let click_tool = Click(host.clone());
        host.set_page(super::super::host::Page { url: "https://www.meta.ai/".into(), title: "Meta AI".into() });
        assert_eq!(type_tool.tier(&json!({"ref": 1, "text": "oi", "submit": true})), Tier::Write);
        host.set_page(super::super::host::Page { url: "https://web.whatsapp.com/".into(), title: "WhatsApp".into() });
        assert_eq!(type_tool.tier(&json!({"ref": 1, "text": "oi", "submit": true})), Tier::Message);
        assert_eq!(type_tool.tier(&json!({"ref": 1, "text": "oi"})), Tier::Write);
        assert_eq!(press_tool.tier(&json!({"key": "Enter"})), Tier::Message);
        assert_eq!(press_tool.tier(&json!({"key": "Tab"})), Tier::Write);
        host.set_labels(HashMap::from([(7, "Enviar".to_string()), (8, "Anexar".to_string())]));
        assert_eq!(click_tool.tier(&json!({"ref": 7})), Tier::Message);
        assert_eq!(click_tool.tier(&json!({"ref": 8})), Tier::Write);
    }
}
