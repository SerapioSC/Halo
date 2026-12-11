//! The desktop: open apps, find and arrange windows, read what a window shows, and use the mouse
//! and keyboard like a person would. Sending a message in a chat or mail app always asks first
//! ([`Tier::Message`]).

pub mod cursor;
mod screen;
pub mod shot;
pub(crate) mod win;
mod worker;

use std::collections::HashSet;
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{Value, json};

use crate::safety::{is_messaging, looks_like_send};
use crate::{BoxFuture, PICTURE, Tier, Tool, ToolCx, ToolError, ToolResult, parse_args, picture};
use cursor::{Action as CursorAction, Pointer as CursorPointer};
use win::{Button, WinInfo};

/// Time for the app to react before Aureola reads it again.
const SETTLE: Duration = Duration::from_millis(250);

fn window_property() -> Value {
    json!({"type": "string", "description": "Window to act on: its number from list_windows, part of its title, or the app name (\"notepad\"). Default: the window the user is working in."})
}

/// The window a call will go to, for safety checks (from any thread).
fn target_for_tier(args: &Value) -> Option<WinInfo> {
    match args["window"].as_str() {
        Some(query) => win::find(query).ok(),
        None => win::current_target(),
    }
}

fn messaging_target(args: &Value) -> bool {
    if let Some(info) = args["ref"].as_str().and_then(worker::element_info) {
        return is_messaging(&info.app, &info.title);
    }
    target_for_tier(args).is_some_and(|w| w.is_messaging())
}

/// Focuses the target window on the worker and returns it.
fn focus_target(window: Option<&str>) -> Result<WinInfo, ToolError> {
    let target = win::target(window)?;
    win::focus(target.hwnd)?;
    Ok(target)
}

fn done(mut value: Value, window: &WinInfo) -> Value {
    value["window"] = json!(window.hwnd.to_string());
    value["title"] = json!(window.title);
    value
}

fn window_cursor(window: &WinInfo, args: &WindowArgs) {
    let (left, top, right, bottom) = window.rect;
    let from = win::cursor_position();
    let (start, end, action, pointer) = match args.action.as_str() {
        "focus" => (from, [left + 48, top + 14], CursorAction::Move, CursorPointer::Arrow),
        "minimize" => (from, [right - 120, top + 14], CursorAction::Click, CursorPointer::Arrow),
        "maximize" | "restore" => (from, [right - 74, top + 14], CursorAction::Click, CursorPointer::Arrow),
        "close" => (from, [right - 28, top + 14], CursorAction::Click, CursorPointer::Arrow),
        "place" => {
            let target_width = args.width.unwrap_or(right - left).max(100);
            let target_height = args.height.unwrap_or(bottom - top).max(100);
            let target_left = args.x.unwrap_or(left);
            let target_top = args.y.unwrap_or(top);
            let width_changed = target_width != right - left;
            let height_changed = target_height != bottom - top;
            let target_right = target_left + target_width;
            let target_bottom = target_top + target_height;
            let (start, end, pointer) = match (width_changed, height_changed) {
                (true, true) => {
                    ([right - 3, bottom - 3], [target_right - 3, target_bottom - 3], CursorPointer::NwSeResize)
                }
                (true, false) => (
                    [right - 3, (top + bottom) / 2],
                    [target_right - 3, target_top + target_height / 2],
                    CursorPointer::HorizontalResize,
                ),
                (false, true) => (
                    [(left + right) / 2, bottom - 3],
                    [target_left + target_width / 2, target_bottom - 3],
                    CursorPointer::VerticalResize,
                ),
                (false, false) => ([left + 24, top + 14], [target_left + 24, target_top + 14], CursorPointer::Move),
            };
            (start, end, CursorAction::Drag, pointer)
        }
        _ => return,
    };
    let duration = cursor::move_to(start, end, action, pointer);
    if cursor::overlay_ready() {
        std::thread::sleep(duration);
    }
}

// ---------------------------------------------------------------------------------------------

pub struct ListWindows;

impl Tool for ListWindows {
    fn name(&self) -> &'static str {
        "list_windows"
    }

    fn description(&self) -> &'static str {
        "List the open windows, front to back: number, title, app, position and size (physical pixels), and which \
         one has the focus."
    }

    fn schema(&self) -> Value {
        json!({"type": "object", "properties": {}})
    }

    fn tier(&self, _args: &Value) -> Tier {
        Tier::Read
    }

    fn describe(&self, _args: &Value) -> String {
        "list open windows".into()
    }

    fn run(&self, args: Value, _cx: ToolCx) -> BoxFuture<'_, ToolResult> {
        Box::pin(async move {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Args {}
            let _: Args = parse_args(args)?;
            worker::run(|_| {
                let focused = win::foreground();
                let windows: Vec<Value> = win::top_windows().iter().map(|w| w.to_json(focused)).collect();
                Ok(json!({"windows": windows}))
            })
            .await
        })
    }
}

// ---------------------------------------------------------------------------------------------

pub struct Launch;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LaunchArgs {
    app: String,
    #[serde(default)]
    args: Option<String>,
    #[serde(default)]
    wait_secs: Option<u64>,
}

impl Tool for Launch {
    fn name(&self) -> &'static str {
        "launch"
    }

    fn description(&self) -> &'static str {
        "Open an app, a file, a folder or a web address, and wait for its window. `app` can be a program \
         (\"notepad\", \"calc\", \"chrome\"), an app from the Start menu by its name (\"WhatsApp\", \"Spotify\", \
         \"Bloco de Notas\"), a path, or a URL."
    }

    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "app": {"type": "string", "description": "What to open."},
                "args": {"type": "string", "description": "Command-line arguments for a program."},
                "wait_secs": {"type": "integer", "minimum": 0, "maximum": 30, "description": "How long to wait for a window (default 10)."}
            },
            "required": ["app"]
        })
    }

    fn tier(&self, _args: &Value) -> Tier {
        Tier::Write
    }

    fn describe(&self, args: &Value) -> String {
        format!("open {}", args["app"].as_str().unwrap_or("?"))
    }

    fn run(&self, args: Value, cx: ToolCx) -> BoxFuture<'_, ToolResult> {
        Box::pin(async move {
            let args: LaunchArgs = parse_args(args)?;
            let app = args.app.trim().to_string();
            if app.is_empty() {
                return Err(ToolError("app is empty".into()));
            }
            let before: HashSet<isize> =
                worker::run(|_| Ok(win::top_windows().iter().map(|w| w.hwnd).collect())).await?;

            let home = cx.home.clone();
            let opened = tokio::task::spawn_blocking(move || launch::open(&app, args.args.as_deref(), &home))
                .await
                .map_err(|e| ToolError(format!("the tool crashed: {e}")))??;

            let wait = Duration::from_secs(args.wait_secs.unwrap_or(10).min(30));
            let started = Instant::now();
            loop {
                let pid = opened.pid;
                let before = before.clone();
                let found = worker::run(move |_| {
                    let fresh: Vec<WinInfo> =
                        win::top_windows().into_iter().filter(|w| !before.contains(&w.hwnd)).collect();
                    let pick = fresh.iter().find(|w| Some(w.pid) == pid).or(fresh.first()).cloned();
                    if let Some(window) = &pick {
                        let _ = win::focus(window.hwnd);
                    }
                    Ok(pick.map(|w| w.to_json(win::foreground())))
                })
                .await?;
                if let Some(window) = found {
                    return Ok(json!({"opened": opened.what, "window": window}));
                }
                if started.elapsed() >= wait {
                    return Ok(json!({
                        "opened": opened.what,
                        "window": null,
                        "note": "no new window appeared; the app may have been open already, or opens in the background. \
                                 Call list_windows to find it."
                    }));
                }
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
        })
    }
}

mod launch {
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::process::CommandExt;
    use std::path::Path;

    use windows_sys::Win32::Foundation::{CloseHandle, GetLastError};
    use windows_sys::Win32::System::Threading::GetProcessId;
    use windows_sys::Win32::UI::Shell::{
        SEE_MASK_FLAG_NO_UI, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    use crate::ToolError;
    use crate::util::resolve_path;

    pub struct Opened {
        /// What was opened, as Windows understood it.
        pub what: String,
        pub pid: Option<u32>,
    }

    fn wide(text: &str) -> Vec<u16> {
        std::ffi::OsStr::new(text).encode_wide().chain([0]).collect()
    }

    /// Opens `target` the way the Start menu or Explorer would.
    fn shell_open(target: &str, args: Option<&str>) -> Result<Option<u32>, u32> {
        let target = target.to_string();
        let args = args.map(str::to_string);
        // The shell wants a single-threaded COM apartment: a short-lived thread of its own.
        std::thread::spawn(move || {
            use windows::Win32::System::Com::{
                COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
            };
            let file = wide(&target);
            let params = args.as_deref().map(wide);
            let verb = wide("open");
            // SAFETY: the strings outlive the call; the process handle is closed.
            unsafe {
                let com = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE).is_ok();
                let mut info: SHELLEXECUTEINFOW = std::mem::zeroed();
                info.cbSize = size_of::<SHELLEXECUTEINFOW>() as u32;
                info.fMask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_FLAG_NO_UI;
                info.lpVerb = verb.as_ptr();
                info.lpFile = file.as_ptr();
                info.lpParameters = params.as_ref().map_or(std::ptr::null(), |p| p.as_ptr());
                info.nShow = SW_SHOWNORMAL;
                let ok = ShellExecuteExW(&mut info) != 0;
                let result = if ok {
                    let pid = if info.hProcess.is_null() {
                        None
                    } else {
                        let pid = GetProcessId(info.hProcess);
                        CloseHandle(info.hProcess);
                        (pid != 0).then_some(pid)
                    };
                    Ok(pid)
                } else {
                    Err(GetLastError())
                };
                if com {
                    CoUninitialize();
                }
                result
            }
        })
        .join()
        .unwrap_or(Err(0))
    }

    /// The Start menu's apps (desktop and Store), by name.
    fn start_apps() -> Vec<(String, String)> {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let output = std::process::Command::new("powershell.exe")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "[Console]::OutputEncoding=[Text.Encoding]::UTF8; Get-StartApps | Select-Object Name,AppID | ConvertTo-Json -Compress",
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .output();
        let Ok(output) = output else { return Vec::new() };
        let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap_or_default();
        let items = match value {
            serde_json::Value::Array(items) => items,
            single @ serde_json::Value::Object(_) => vec![single],
            _ => Vec::new(),
        };
        items
            .iter()
            .filter_map(|item| Some((item["Name"].as_str()?.to_string(), item["AppID"].as_str()?.to_string())))
            .collect()
    }

    /// The best Start-menu match for a name: exact, then starts with, then contains.
    pub fn best_match<'a>(apps: &'a [(String, String)], wanted: &str) -> Option<&'a (String, String)> {
        let wanted = wanted.to_lowercase();
        let name = |app: &(String, String)| app.0.to_lowercase();
        apps.iter()
            .find(|a| name(a) == wanted)
            .or_else(|| apps.iter().find(|a| name(a).starts_with(&wanted)))
            .or_else(|| apps.iter().find(|a| name(a).contains(&wanted)))
            .or_else(|| apps.iter().find(|a| !name(a).is_empty() && wanted.contains(&name(a))))
    }

    pub fn open(app: &str, args: Option<&str>, home: &Path) -> Result<Opened, ToolError> {
        let looks_like_address = app.contains("://") || app.starts_with("www.") || app.starts_with("mailto:");
        let path = resolve_path(app, home);
        let target = if !looks_like_address && path.exists() { path.display().to_string() } else { app.to_string() };
        if looks_like_address && app.starts_with("www.") {
            let url = format!("https://{app}");
            return shell_open(&url, None)
                .map(|pid| Opened { what: url.clone(), pid })
                .map_err(|code| failed(&url, code));
        }
        match shell_open(&target, args) {
            Ok(pid) => Ok(Opened { what: target, pid }),
            Err(code) if !looks_like_address => {
                let apps = start_apps();
                match best_match(&apps, app) {
                    Some((name, id)) => {
                        let shortcut = format!("shell:AppsFolder\\{id}");
                        shell_open(&shortcut, args)
                            .map(|pid| Opened { what: name.clone(), pid })
                            .map_err(|code| failed(name, code))
                    }
                    None => Err(failed(app, code)),
                }
            }
            Err(code) => Err(failed(app, code)),
        }
    }

    fn failed(what: &str, code: u32) -> ToolError {
        let why = match code {
            2 | 3 => "Windows could not find it (not a program, file or Start menu app)".to_string(),
            5 => "access denied".to_string(),
            1155 => "no app is set to open this kind of file".to_string(),
            1223 => "it was cancelled".to_string(),
            code => format!("error {code}"),
        };
        ToolError(format!("could not open {what:?}: {why}"))
    }
}

// ---------------------------------------------------------------------------------------------

pub struct Window;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WindowArgs {
    window: String,
    action: String,
    #[serde(default)]
    x: Option<i32>,
    #[serde(default)]
    y: Option<i32>,
    #[serde(default)]
    width: Option<i32>,
    #[serde(default)]
    height: Option<i32>,
}

impl Tool for Window {
    fn name(&self) -> &'static str {
        "window"
    }

    fn description(&self) -> &'static str {
        "Bring a window to the front (focus), minimize, maximize, restore, close it (like its X button; the app \
         may ask to save), or move and resize it (place: x, y, width, height in physical pixels)."
    }

    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "window": window_property(),
                "action": {"type": "string", "enum": ["focus", "minimize", "maximize", "restore", "close", "place"]},
                "x": {"type": "integer"},
                "y": {"type": "integer"},
                "width": {"type": "integer", "minimum": 100},
                "height": {"type": "integer", "minimum": 100}
            },
            "required": ["window", "action"]
        })
    }

    fn tier(&self, args: &Value) -> Tier {
        if args["action"].as_str() == Some("close") { Tier::Danger } else { Tier::Write }
    }

    fn describe(&self, args: &Value) -> String {
        format!("{} window {}", args["action"].as_str().unwrap_or("?"), args["window"].as_str().unwrap_or("?"))
    }

    fn run(&self, args: Value, _cx: ToolCx) -> BoxFuture<'_, ToolResult> {
        Box::pin(async move {
            let args: WindowArgs = parse_args(args)?;
            worker::run(move |_| {
                let window = win::find(&args.window)?;
                window_cursor(&window, &args);
                match args.action.as_str() {
                    "focus" => win::focus(window.hwnd)?,
                    "minimize" => win::minimize(window.hwnd),
                    "maximize" => win::maximize(window.hwnd),
                    "restore" => win::restore(window.hwnd),
                    "close" => win::close(window.hwnd),
                    "place" => {
                        let (left, top, right, bottom) = window.rect;
                        win::place(
                            window.hwnd,
                            args.x.unwrap_or(left),
                            args.y.unwrap_or(top),
                            args.width.unwrap_or(right - left).max(100),
                            args.height.unwrap_or(bottom - top).max(100),
                        );
                    }
                    other => return Err(ToolError(format!("unknown action {other:?}"))),
                }
                cursor::ping();
                std::thread::sleep(SETTLE);
                let after = win::info(window.hwnd);
                let mut result = json!({"done": args.action});
                match after {
                    Some(now) => result["window"] = now.to_json(win::foreground()),
                    None => result["closed"] = json!(true),
                }
                if args.action == "close" && win::info(window.hwnd).is_some() {
                    result["note"] = json!("the window is still open: the app may be asking something (call screen)");
                }
                Ok(result)
            })
            .await
        })
    }
}

// ---------------------------------------------------------------------------------------------

/// The main window of process `pid`, once it has one (Aureola's own processes included).
pub fn window_of(pid: u32) -> Option<isize> {
    win::window_of(pid)
}

/// A picture (PNG) of the main window of process `pid`: what a preview of a new Aureola looks like.
pub fn picture_of(pid: u32) -> Result<Vec<u8>, ToolError> {
    let hwnd = win::window_of(pid).ok_or_else(|| ToolError("that program has no window".into()))?;
    shot::window_png(hwnd)
}

// ---------------------------------------------------------------------------------------------

pub struct Screen;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ScreenArgs {
    #[serde(default)]
    window: Option<String>,
    #[serde(default)]
    max_controls: Option<usize>,
    #[serde(default)]
    look: bool,
    #[serde(default)]
    whole_screen: bool,
}

impl Tool for Screen {
    fn name(&self) -> &'static str {
        "screen"
    }

    fn description(&self) -> &'static str {
        "Read what a window shows: its controls (buttons, fields, menus, lists, text) as an outline, each with a \
         reference like e12 for click, type_text and set_value, plus field values and which control has the \
         focus. Call it before clicking, and again after a step to check that it worked. References change with \
         every call. With look, a picture of the window comes too: for what controls don't tell (photos, charts, a \
         canvas or a game, how a design looks, an app whose controls can't be read). A picture costs more than the \
         outline: look when it matters. With whole_screen, only a picture of the whole screen (the monitor under the \
         mouse, Aureola's own window left out): for \"olha minha tela\", an error the user sees, anything across windows."
    }

    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "window": window_property(),
                "max_controls": {"type": "integer", "minimum": 20, "maximum": 800, "description": "Most controls to list (default 250)."},
                "look": {"type": "boolean", "description": "Also send a picture of the window (default false)."},
                "whole_screen": {"type": "boolean", "description": "Only a picture of the whole screen, no controls (default false)."}
            }
        })
    }

    fn tier(&self, _args: &Value) -> Tier {
        Tier::Read
    }

    fn describe(&self, args: &Value) -> String {
        if args["whole_screen"].as_bool() == Some(true) {
            return "look at the whole screen".into();
        }
        let verb = if args["look"].as_bool() == Some(true) { "look at" } else { "read" };
        match args["window"].as_str() {
            Some(window) => format!("{verb} {window}"),
            None => format!("{verb} the screen"),
        }
    }

    fn run(&self, args: Value, _cx: ToolCx) -> BoxFuture<'_, ToolResult> {
        Box::pin(async move {
            let args: ScreenArgs = parse_args(args)?;
            let max = args.max_controls.unwrap_or(250).clamp(20, 800);
            if args.whole_screen {
                let shot = tokio::task::spawn_blocking(|| shot::monitor_shot(shot::MAX_WIDTH))
                    .await
                    .map_err(|e| ToolError(e.to_string()))??;
                return Ok(json!({
                    PICTURE: picture("image/png", crate::util::base64(&shot.png)),
                    "picture": {
                        "left": shot.left,
                        "top": shot.top,
                        "scale": (shot.scale * 1000.0).round() / 1000.0,
                        "to_click": "a point (px, py) in the picture is on the screen at x = left + px * scale, y = top + py * scale",
                    },
                    "note": "the whole screen under the mouse; Aureola's own window is left out",
                }));
            }
            worker::run(move |state| {
                let window = win::target(args.window.as_deref())?;
                if window.minimized {
                    return Ok(json!({
                        "window": window.hwnd.to_string(),
                        "title": window.title,
                        "note": "this window is minimized; bring it back with window (action restore or focus) first"
                    }));
                }
                let mut seen = screen::snapshot(state, &window, max)?;
                if args.look {
                    match shot::window_shot(window.hwnd) {
                        Ok(shot) => {
                            seen[PICTURE] = picture("image/png", crate::util::base64(&shot.png));
                            // To click what the picture shows: click takes screen points.
                            seen["picture"] = json!({
                                "left": shot.left,
                                "top": shot.top,
                                "scale": (shot.scale * 1000.0).round() / 1000.0,
                                "to_click": "a point (px, py) in the picture is on the screen at x = left + px * scale, \
                                             y = top + py * scale: click with x and y. A control's reference is surer \
                                             when it has one",
                            });
                        }
                        Err(e) => seen["picture"] = json!(e.0),
                    }
                }
                Ok(seen)
            })
            .await
        })
    }
}

// ---------------------------------------------------------------------------------------------

pub struct Click;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ClickArgs {
    #[serde(default, rename = "ref")]
    reference: Option<String>,
    #[serde(default)]
    x: Option<i32>,
    #[serde(default)]
    y: Option<i32>,
    #[serde(default)]
    button: Option<String>,
    #[serde(default)]
    double: bool,
    #[serde(default)]
    scroll: Option<i32>,
}

impl Tool for Click {
    fn name(&self) -> &'static str {
        "click"
    }

    fn description(&self) -> &'static str {
        "Click a control by its reference from screen (preferred), or a point on the screen (x, y in physical \
         pixels). Left button by default; right for context menus; double for opening items. With scroll, turns \
         the mouse wheel there instead (positive scrolls up, in notches)."
    }

    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "ref": {"type": "string", "description": "Control reference from the latest screen call, like e12."},
                "x": {"type": "integer"},
                "y": {"type": "integer"},
                "button": {"type": "string", "enum": ["left", "right", "middle"]},
                "double": {"type": "boolean"},
                "scroll": {"type": "integer", "minimum": -30, "maximum": 30}
            }
        })
    }

    fn tier(&self, args: &Value) -> Tier {
        if let Some(info) = args["ref"].as_str().and_then(worker::element_info) {
            let send = is_messaging(&info.app, &info.title) && looks_like_send(&info.name);
            return if send { Tier::Message } else { Tier::Write };
        }
        if let (Some(x), Some(y)) = (args["x"].as_i64(), args["y"].as_i64()) {
            if args["scroll"].is_i64() {
                return Tier::Write;
            }
            // A bare point in a chat app could be its send button: ask.
            let window = dpi_aware(|| win::window_at(x as i32, y as i32));
            if window.is_some_and(|w| w.is_messaging()) {
                return Tier::Message;
            }
        }
        Tier::Write
    }

    fn describe(&self, args: &Value) -> String {
        let what = match (args["ref"].as_str(), args["x"].as_i64(), args["y"].as_i64()) {
            (Some(reference), ..) => match worker::element_info(reference) {
                Some(info) if !info.name.is_empty() => format!("\"{}\"", info.name),
                Some(info) => format!("{} {reference}", info.control),
                None => reference.to_string(),
            },
            (None, Some(x), Some(y)) => format!("{x},{y}"),
            _ => "?".into(),
        };
        if args["scroll"].is_i64() { format!("scroll at {what}") } else { format!("click {what}") }
    }

    fn run(&self, args: Value, _cx: ToolCx) -> BoxFuture<'_, ToolResult> {
        Box::pin(async move {
            let args: ClickArgs = parse_args(args)?;
            let button = match args.button.as_deref().unwrap_or("left") {
                "left" => Button::Left,
                "right" => Button::Right,
                "middle" => Button::Middle,
                other => return Err(ToolError(format!("unknown button {other:?}"))),
            };
            let count = if args.double { 2 } else { 1 };
            worker::run(move |state| {
                let result = match (args.reference.as_deref(), args.x, args.y) {
                    (Some(reference), _, _) => {
                        if let Some(notches) = args.scroll {
                            let window = screen::focus(state, reference)?;
                            let (left, top, right, bottom) = window.rect;
                            win::scroll_at((left + right) / 2, (top + bottom) / 2, notches)?;
                            json!({"scrolled": notches})
                        } else {
                            screen::click(state, reference, button, count)?
                        }
                    }
                    (None, Some(x), Some(y)) => {
                        let window =
                            win::window_at(x, y).ok_or_else(|| ToolError(format!("{x},{y} is not on any screen")))?;
                        win::focus(window.hwnd)?;
                        match args.scroll {
                            Some(notches) => win::scroll_at(x, y, notches)?,
                            None => win::click_at(x, y, button, count)?,
                        }
                        done(json!({"clicked": format!("{x},{y}")}), &window)
                    }
                    _ => return Err(ToolError("give ref, or both x and y".into())),
                };
                std::thread::sleep(SETTLE);
                Ok(result)
            })
            .await
        })
    }
}

/// Runs `f` with this thread seeing physical pixels, like the worker.
fn dpi_aware<T>(f: impl FnOnce() -> T) -> T {
    use windows_sys::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext};
    // SAFETY: plain per-thread calls; the old context is put back.
    let old = unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    let result = f();
    unsafe { SetThreadDpiAwarenessContext(old) };
    result
}

// ---------------------------------------------------------------------------------------------

pub struct TypeText;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TypeTextArgs {
    text: String,
    #[serde(default)]
    window: Option<String>,
    #[serde(default, rename = "ref")]
    reference: Option<String>,
}

impl Tool for TypeText {
    fn name(&self) -> &'static str {
        "type_text"
    }

    fn description(&self) -> &'static str {
        "Type text with the keyboard into a window (any language, accents and emoji work). A line break \
         in text (a real newline character) presses Enter and a tab character presses Tab; the two characters \
         `n or \\n are typed as they are. With ref, puts the cursor in that control first (the window read by \
         the latest screen call). Typing stops if the focus moves to another app. For long text (more than a few \
         lines), put it on the clipboard (clipboard set) and press ctrl+v instead: it is much faster."
    }

    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "text": {"type": "string"},
                "window": window_property(),
                "ref": {"type": "string", "description": "Control to type into, from screen."}
            },
            "required": ["text"]
        })
    }

    fn tier(&self, args: &Value) -> Tier {
        let sends = args["text"].as_str().is_some_and(|t| t.contains('\n'));
        if sends && messaging_target(args) { Tier::Message } else { Tier::Write }
    }

    fn describe(&self, args: &Value) -> String {
        let text = args["text"].as_str().unwrap_or_default();
        let short: String = text.chars().take(60).collect();
        let short = short.replace('\n', " ⏎ ");
        if text.chars().count() > 60 { format!("type \"{short}…\"") } else { format!("type \"{short}\"") }
    }

    fn run(&self, args: Value, _cx: ToolCx) -> BoxFuture<'_, ToolResult> {
        Box::pin(async move {
            let args: TypeTextArgs = parse_args(args)?;
            worker::run(move |state| {
                let window = match args.reference.as_deref() {
                    Some(reference) => screen::focus(state, reference)?,
                    None => focus_target(args.window.as_deref())?,
                };
                win::type_text(&args.text, &window)?;
                std::thread::sleep(SETTLE);
                Ok(done(json!({"typed_characters": args.text.chars().count()}), &window))
            })
            .await
        })
    }
}

// ---------------------------------------------------------------------------------------------

pub struct PressKeys;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PressKeysArgs {
    keys: String,
    #[serde(default)]
    window: Option<String>,
    #[serde(default)]
    repeat: Option<u32>,
}

impl Tool for PressKeys {
    fn name(&self) -> &'static str {
        "press_keys"
    }

    fn description(&self) -> &'static str {
        "Press keys or shortcuts in a window, like \"ctrl+s\", \"alt+f4\", \"enter\", \"win+d\". Several in a row \
         are separated by spaces: \"ctrl+a delete\". Keys: letters, digits, f1-f24, enter, esc, tab, space, \
         backspace, delete, home, end, pageup, pagedown, up, down, left, right, and ctrl, alt, shift, win."
    }

    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "keys": {"type": "string"},
                "window": window_property(),
                "repeat": {"type": "integer", "minimum": 1, "maximum": 50, "description": "Press it all this many times (default 1)."}
            },
            "required": ["keys"]
        })
    }

    fn tier(&self, args: &Value) -> Tier {
        let presses_enter = args["keys"]
            .as_str()
            .unwrap_or_default()
            .split_whitespace()
            .filter_map(|combo| win::parse_combo(combo).ok())
            .any(|keys| keys.last().is_some_and(|k| k.vk == 0x0D));
        if presses_enter && messaging_target(args) { Tier::Message } else { Tier::Write }
    }

    fn describe(&self, args: &Value) -> String {
        format!("press {}", args["keys"].as_str().unwrap_or("?"))
    }

    fn run(&self, args: Value, _cx: ToolCx) -> BoxFuture<'_, ToolResult> {
        Box::pin(async move {
            let args: PressKeysArgs = parse_args(args)?;
            let combos = args.keys.split_whitespace().map(win::parse_combo).collect::<Result<Vec<_>, _>>()?;
            if combos.is_empty() {
                return Err(ToolError("no keys given".into()));
            }
            worker::run(move |_| {
                let window = focus_target(args.window.as_deref())?;
                for _ in 0..args.repeat.unwrap_or(1).clamp(1, 50) {
                    for keys in &combos {
                        if !win::still_in(&window) {
                            return Err(ToolError(format!(
                                "the focus moved away from {:?}, so Aureola stopped pressing keys",
                                window.title
                            )));
                        }
                        win::press(keys)?;
                        std::thread::sleep(Duration::from_millis(40));
                    }
                }
                std::thread::sleep(SETTLE);
                Ok(done(json!({"pressed": args.keys}), &window))
            })
            .await
        })
    }
}

// ---------------------------------------------------------------------------------------------

pub struct SetValue;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SetValueArgs {
    #[serde(rename = "ref")]
    reference: String,
    value: String,
}

impl Tool for SetValue {
    fn name(&self) -> &'static str {
        "set_value"
    }

    fn description(&self) -> &'static str {
        "Replace the whole text of a field (an address bar, a search box, a file name) in one step, by its \
         reference from screen. Faster than typing; use type_text when the app ignores it."
    }

    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "ref": {"type": "string", "description": "Control reference from screen, like e12."},
                "value": {"type": "string"}
            },
            "required": ["ref", "value"]
        })
    }

    fn tier(&self, _args: &Value) -> Tier {
        Tier::Write
    }

    fn describe(&self, args: &Value) -> String {
        let value: String = args["value"].as_str().unwrap_or_default().chars().take(60).collect();
        format!("set {} to \"{value}\"", args["ref"].as_str().unwrap_or("?"))
    }

    fn run(&self, args: Value, _cx: ToolCx) -> BoxFuture<'_, ToolResult> {
        Box::pin(async move {
            let args: SetValueArgs = parse_args(args)?;
            worker::run(move |state| screen::set_value(state, &args.reference, &args.value)).await
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn start_menu_names_match_loosely() {
        let apps = vec![
            ("Bloco de Notas".to_string(), "notepad".to_string()),
            ("WhatsApp".to_string(), "wa".to_string()),
            ("Spotify Music".to_string(), "sp".to_string()),
        ];
        assert_eq!(launch::best_match(&apps, "whatsapp").unwrap().1, "wa");
        assert_eq!(launch::best_match(&apps, "spotify").unwrap().1, "sp");
        assert_eq!(launch::best_match(&apps, "abrir o bloco de notas").unwrap().1, "notepad");
        assert!(launch::best_match(&apps, "photoshop").is_none());
    }

    #[test]
    fn sending_in_chat_apps_asks() {
        // Enter in a window that is not a chat app is an ordinary key.
        let keys = json!({"keys": "ctrl+s"});
        assert_eq!(PressKeys.tier(&keys), Tier::Write);
        assert_eq!(Window.tier(&json!({"window": "x", "action": "close"})), Tier::Danger);
        assert_eq!(TypeText.tier(&json!({"text": "oi", "window": "no window has this title 1234"})), Tier::Write);
    }
}
