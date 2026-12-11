//! The system: running programs, power (lock, sleep, shut down…), the speaker volume, what is
//! playing (any player, through Windows' media controls) and the clipboard.

use std::os::windows::process::CommandExt;
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};

use crate::files::blocking;
use crate::{BoxFuture, Tier, Tool, ToolCx, ToolError, ToolResult, parse_args};

/// Processes Windows cannot live without: ending them crashes or logs out the PC.
const CRITICAL: [&str; 14] = [
    "system",
    "registry",
    "smss.exe",
    "csrss.exe",
    "wininit.exe",
    "winlogon.exe",
    "services.exe",
    "lsass.exe",
    "lsaiso.exe",
    "svchost.exe",
    "fontdrvhost.exe",
    "dwm.exe",
    "memcompression",
    "msmpeng.exe",
];

/// Aureola's own processes (lowercase): the app and the CLI.
const AUREOLA: [&str; 2] = ["aureola.exe", "aureola-cli.exe"];

pub struct Processes;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProcessesArgs {
    action: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    pid: Option<u32>,
}

impl Tool for Processes {
    fn name(&self) -> &'static str {
        "processes"
    }

    fn description(&self) -> &'static str {
        "List running programs with their memory use (action list, optionally filtered by name), or force a \
         program to quit (action end, by pid or exact name like \"chrome.exe\"; unsaved work is lost, so prefer \
         window close). Windows' own core processes are never ended."
    }

    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "action": {"type": "string", "enum": ["list", "end"]},
                "name": {"type": "string", "description": "list: part of the name; end: the exact program name."},
                "pid": {"type": "integer", "minimum": 1}
            },
            "required": ["action"]
        })
    }

    fn tier(&self, args: &Value) -> Tier {
        if args["action"].as_str() != Some("end") {
            return Tier::Read;
        }
        let name = args["name"].as_str().unwrap_or_default().to_lowercase();
        if CRITICAL.contains(&name.as_str()) || CRITICAL.contains(&format!("{name}.exe").as_str()) {
            Tier::Forbidden
        } else {
            Tier::Danger
        }
    }

    fn describe(&self, args: &Value) -> String {
        match (args["action"].as_str(), args["name"].as_str(), args["pid"].as_u64()) {
            (Some("end"), Some(name), _) => format!("end {name}"),
            (Some("end"), None, Some(pid)) => format!("end process {pid}"),
            _ => "list running programs".into(),
        }
    }

    fn run(&self, args: Value, _cx: ToolCx) -> BoxFuture<'_, ToolResult> {
        Box::pin(async move {
            let args: ProcessesArgs = parse_args(args)?;
            blocking(move || match args.action.as_str() {
                "list" => {
                    let filter = args.name.unwrap_or_default().to_lowercase();
                    let mut list: Vec<proc::Process> = proc::all()
                        .into_iter()
                        .filter(|p| filter.is_empty() || p.name.to_lowercase().contains(&filter))
                        .collect();
                    list.sort_by_key(|p| std::cmp::Reverse(p.memory));
                    let total = list.len();
                    let shown: Vec<Value> = list
                        .iter()
                        .take(60)
                        .map(|p| json!({"pid": p.pid, "name": p.name, "memory": crate::util::human_size(p.memory)}))
                        .collect();
                    Ok(json!({"total": total, "by_memory": shown}))
                }
                "end" => {
                    let targets: Vec<proc::Process> = match (args.pid, args.name.as_deref()) {
                        (Some(pid), _) => proc::all().into_iter().filter(|p| p.pid == pid).collect(),
                        (None, Some(name)) => {
                            let name = name.to_lowercase();
                            let name = if name.ends_with(".exe") { name } else { format!("{name}.exe") };
                            proc::all().into_iter().filter(|p| p.name.to_lowercase() == name).collect()
                        }
                        (None, None) => return Err(ToolError("give pid or name".into())),
                    };
                    if targets.is_empty() {
                        return Err(ToolError("no running program matches".into()));
                    }
                    let mut ended = Vec::new();
                    let mut failed = Vec::new();
                    for process in targets {
                        let lower = process.name.to_lowercase();
                        if CRITICAL.contains(&lower.as_str()) || AUREOLA.contains(&lower.as_str()) || process.pid <= 4 {
                            failed.push(
                                json!({"pid": process.pid, "name": process.name, "error": "Aureola never ends this one"}),
                            );
                            continue;
                        }
                        match proc::end(process.pid) {
                            Ok(()) => ended.push(json!({"pid": process.pid, "name": process.name})),
                            Err(e) => failed.push(json!({"pid": process.pid, "name": process.name, "error": e.0})),
                        }
                    }
                    Ok(json!({"ended": ended, "failed": failed}))
                }
                other => Err(ToolError(format!("unknown action {other:?}"))),
            })
            .await
        })
    }
}

/// The names of the programs running now ("steam.exe"), each once.
pub fn running_names() -> Vec<String> {
    let mut names: Vec<String> = proc::all().into_iter().map(|p| p.name).collect();
    names.sort_by_key(|n| n.to_ascii_lowercase());
    names.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
    names
}

/// Seconds since the user last touched the mouse or keyboard.
pub fn idle_secs() -> Option<u64> {
    use windows_sys::Win32::System::SystemInformation::GetTickCount;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
    let mut info = LASTINPUTINFO { cbSize: size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
    // SAFETY: plain calls; the struct's size is set.
    unsafe {
        if GetLastInputInfo(&raw mut info) == 0 {
            return None;
        }
        Some(u64::from(GetTickCount().wrapping_sub(info.dwTime)) / 1000)
    }
}

/// Whether a program with this name (e.g. "Obsidian.exe") is running.
pub fn is_running(name: &str) -> bool {
    proc::all().iter().any(|p| p.name.eq_ignore_ascii_case(name))
}
mod proc {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE, TerminateProcess,
    };

    use crate::ToolError;

    pub struct Process {
        pub pid: u32,
        pub name: String,
        /// Working set, bytes (0 when Windows does not say).
        pub memory: u64,
    }

    pub fn all() -> Vec<Process> {
        let mut out = Vec::new();
        // SAFETY: the snapshot handle is checked and closed; the entry's size is set.
        unsafe {
            let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if snapshot == INVALID_HANDLE_VALUE {
                return out;
            }
            let mut entry: PROCESSENTRY32W = std::mem::zeroed();
            entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;
            let mut more = Process32FirstW(snapshot, &mut entry) != 0;
            while more {
                let end = entry.szExeFile.iter().position(|&c| c == 0).unwrap_or(entry.szExeFile.len());
                let pid = entry.th32ProcessID;
                out.push(Process { pid, name: String::from_utf16_lossy(&entry.szExeFile[..end]), memory: memory(pid) });
                more = Process32NextW(snapshot, &mut entry) != 0;
            }
            CloseHandle(snapshot);
        }
        out
    }

    fn memory(pid: u32) -> u64 {
        // SAFETY: the handle is checked and closed; the counters' size is passed.
        unsafe {
            let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if process.is_null() {
                return 0;
            }
            let mut counters: PROCESS_MEMORY_COUNTERS = std::mem::zeroed();
            let size = size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
            let ok = GetProcessMemoryInfo(process, &mut counters, size) != 0;
            CloseHandle(process);
            if ok { counters.WorkingSetSize as u64 } else { 0 }
        }
    }

    pub fn end(pid: u32) -> Result<(), ToolError> {
        // SAFETY: the handle is checked and closed.
        unsafe {
            let process = OpenProcess(PROCESS_TERMINATE, 0, pid);
            if process.is_null() {
                return Err(ToolError("access denied (it may run as administrator)".into()));
            }
            let ok = TerminateProcess(process, 1) != 0;
            CloseHandle(process);
            if ok { Ok(()) } else { Err(ToolError("Windows refused to end it".into())) }
        }
    }
}

// ---------------------------------------------------------------------------------------------

pub struct Power;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PowerArgs {
    action: String,
    #[serde(default)]
    delay_secs: Option<u32>,
}

impl Tool for Power {
    fn name(&self) -> &'static str {
        "power"
    }

    fn description(&self) -> &'static str {
        "Lock the PC, turn the screen off (screen_off: the PC keeps running; a key or the mouse wakes it), put \
         it to sleep, shut it down, restart it or sign out; cancel stops a pending shutdown or restart. Shut \
         down and restart wait delay_secs (default 30) so the user can cancel; open apps may lose unsaved work."
    }

    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "action": {"type": "string", "enum": ["lock", "screen_off", "sleep", "shutdown", "restart", "sign_out", "cancel"]},
                "delay_secs": {"type": "integer", "minimum": 0, "maximum": 3600}
            },
            "required": ["action"]
        })
    }

    fn tier(&self, args: &Value) -> Tier {
        match args["action"].as_str() {
            Some("lock" | "screen_off" | "cancel") => Tier::Write,
            _ => Tier::Danger,
        }
    }

    fn describe(&self, args: &Value) -> String {
        match args["action"].as_str().unwrap_or("?") {
            "lock" => "lock the PC".into(),
            "screen_off" => "turn the screen off".into(),
            "sleep" => "put the PC to sleep".into(),
            "shutdown" => "shut down the PC".into(),
            "restart" => "restart the PC".into(),
            "sign_out" => "sign out".into(),
            "cancel" => "cancel the shutdown".into(),
            other => format!("power {other}"),
        }
    }

    fn run(&self, args: Value, _cx: ToolCx) -> BoxFuture<'_, ToolResult> {
        Box::pin(async move {
            let args: PowerArgs = parse_args(args)?;
            let delay = args.delay_secs.unwrap_or(30).min(3600).to_string();
            blocking(move || {
                let shutdown = |flags: &[&str]| -> Result<(), ToolError> {
                    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
                    let status = std::process::Command::new("shutdown.exe")
                        .args(flags)
                        .creation_flags(CREATE_NO_WINDOW)
                        .status()
                        .map_err(|e| ToolError(format!("could not run shutdown.exe: {e}")))?;
                    if status.success() { Ok(()) } else { Err(ToolError(format!("shutdown.exe failed ({status})"))) }
                };
                match args.action.as_str() {
                    "lock" => {
                        // SAFETY: no arguments.
                        let ok = unsafe { windows_sys::Win32::System::Shutdown::LockWorkStation() } != 0;
                        if !ok {
                            return Err(ToolError("Windows did not lock".into()));
                        }
                    }
                    "screen_off" => {
                        use windows_sys::Win32::UI::WindowsAndMessaging::{
                            HWND_BROADCAST, PostMessageW, SC_MONITORPOWER, WM_SYSCOMMAND,
                        };
                        // SAFETY: a plain broadcast; 2 means "off".
                        unsafe { PostMessageW(HWND_BROADCAST, WM_SYSCOMMAND, SC_MONITORPOWER as usize, 2) };
                    }
                    "sleep" => {
                        // SAFETY: plain call (sleep, not hibernate; wake events allowed).
                        let ok = unsafe { windows_sys::Win32::System::Power::SetSuspendState(0, 0, 0) } != 0;
                        if !ok {
                            return Err(ToolError("Windows did not go to sleep".into()));
                        }
                    }
                    "shutdown" => shutdown(&["/s", "/t", &delay])?,
                    "restart" => shutdown(&["/r", "/t", &delay])?,
                    "sign_out" => shutdown(&["/l"])?,
                    "cancel" => shutdown(&["/a"])?,
                    other => return Err(ToolError(format!("unknown action {other:?}"))),
                }
                Ok(json!({"done": args.action}))
            })
            .await
        })
    }
}

// ---------------------------------------------------------------------------------------------

/// What is playing, in any player that shows in Windows' media controls (Spotify, a browser, the
/// Media Player…): play, pause, skip, and what the song is.
pub struct Media;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MediaArgs {
    action: String,
}

impl Tool for Media {
    fn name(&self) -> &'static str {
        "media"
    }

    fn description(&self) -> &'static str {
        "The music or video playing on the PC, in any player that shows in Windows' media controls (Spotify, \
         YouTube in a browser, …): play, pause, toggle, next, previous, or now (what is playing: title, artist, \
         app, whether it plays)."
    }

    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "action": {"type": "string", "enum": ["play", "pause", "toggle", "next", "previous", "now"]}
            },
            "required": ["action"]
        })
    }

    fn tier(&self, args: &Value) -> Tier {
        if args["action"].as_str() == Some("now") { Tier::Read } else { Tier::Write }
    }

    fn describe(&self, args: &Value) -> String {
        match args["action"].as_str().unwrap_or("?") {
            "now" => "see what is playing".into(),
            "play" => "play the music".into(),
            "pause" => "pause the music".into(),
            "toggle" => "play or pause the music".into(),
            "next" => "skip to the next song".into(),
            "previous" => "go back a song".into(),
            other => format!("media {other}"),
        }
    }

    fn run(&self, args: Value, _cx: ToolCx) -> BoxFuture<'_, ToolResult> {
        Box::pin(async move {
            let args: MediaArgs = parse_args(args)?;
            blocking(move || media(&args.action)).await
        })
    }
}

fn media(action: &str) -> ToolResult {
    use windows::Media::Control::{
        GlobalSystemMediaTransportControlsSessionManager as Manager,
        GlobalSystemMediaTransportControlsSessionPlaybackStatus as Status,
    };
    use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
    let fail = |e: windows::core::Error| ToolError(format!("Windows' media controls failed: {}", e.message()));
    // SAFETY: plain call; a thread already set up keeps its setting.
    let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    let manager = Manager::RequestAsync().and_then(|op| op.join()).map_err(fail)?;
    let Ok(session) = manager.GetCurrentSession() else {
        return if action == "now" {
            Ok(json!({"playing": false, "note": "nothing is playing"}))
        } else {
            Err(ToolError("nothing is playing (no player shows in Windows' media controls)".into()))
        };
    };
    let done = match action {
        "now" => {
            let playing = session
                .GetPlaybackInfo()
                .and_then(|info| info.PlaybackStatus())
                .is_ok_and(|status| status == Status::Playing);
            let properties = session.TryGetMediaPropertiesAsync().and_then(|op| op.join()).map_err(fail)?;
            let text =
                |value: windows::core::Result<windows::core::HSTRING>| value.map(|s| s.to_string()).unwrap_or_default();
            return Ok(json!({
                "playing": playing,
                "title": text(properties.Title()),
                "artist": text(properties.Artist()),
                "app": text(session.SourceAppUserModelId()),
            }));
        }
        "play" => session.TryPlayAsync(),
        "pause" => session.TryPauseAsync(),
        "toggle" => session.TryTogglePlayPauseAsync(),
        "next" => session.TrySkipNextAsync(),
        "previous" => session.TrySkipPreviousAsync(),
        other => return Err(ToolError(format!("unknown action {other:?}"))),
    };
    if done.and_then(|op| op.join()).map_err(fail)? {
        Ok(json!({"done": action}))
    } else {
        Err(ToolError(format!("the player did not take {action:?}")))
    }
}

// ---------------------------------------------------------------------------------------------

pub struct Volume;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct VolumeArgs {
    action: String,
    #[serde(default)]
    level: Option<u32>,
}

impl Tool for Volume {
    fn name(&self) -> &'static str {
        "volume"
    }

    fn description(&self) -> &'static str {
        "Read or change the speaker volume: get, set (level 0-100), up or down (by level, default 10), mute, \
         unmute."
    }

    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "action": {"type": "string", "enum": ["get", "set", "up", "down", "mute", "unmute"]},
                "level": {"type": "integer", "minimum": 0, "maximum": 100}
            },
            "required": ["action"]
        })
    }

    fn tier(&self, args: &Value) -> Tier {
        if args["action"].as_str() == Some("get") { Tier::Read } else { Tier::Write }
    }

    fn describe(&self, args: &Value) -> String {
        match (args["action"].as_str().unwrap_or("?"), args["level"].as_u64()) {
            ("set", Some(level)) => format!("set the volume to {level}%"),
            (action, _) => format!("volume {action}"),
        }
    }

    fn run(&self, args: Value, _cx: ToolCx) -> BoxFuture<'_, ToolResult> {
        Box::pin(async move {
            let args: VolumeArgs = parse_args(args)?;
            blocking(move || audio::apply(&args.action, args.level)).await
        })
    }
}

mod audio {
    use serde_json::{Value, json};
    use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
    use windows::Win32::Media::Audio::{IMMDeviceEnumerator, MMDeviceEnumerator, eConsole, eRender};
    use windows::Win32::System::Com::{CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx};

    use crate::ToolError;

    fn fail(e: windows::core::Error) -> ToolError {
        ToolError(format!("could not reach the speakers: {e}"))
    }

    pub fn apply(action: &str, level: Option<u32>) -> Result<Value, ToolError> {
        // SAFETY: COM calls on this (blocking pool) thread after initializing it; the interfaces
        // release themselves when dropped.
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).map_err(fail)?;
            let speaker = devices
                .GetDefaultAudioEndpoint(eRender, eConsole)
                .map_err(|_| ToolError("there is no speaker or headset connected".into()))?;
            let volume: IAudioEndpointVolume = speaker.Activate(CLSCTX_ALL, None).map_err(fail)?;
            let now = (volume.GetMasterVolumeLevelScalar().map_err(fail)? * 100.0).round() as i64;
            let set = |percent: i64| {
                volume.SetMasterVolumeLevelScalar(percent.clamp(0, 100) as f32 / 100.0, std::ptr::null())
            };
            let step = i64::from(level.unwrap_or(10));
            match action {
                "get" => {}
                "set" => {
                    let level = level.ok_or_else(|| ToolError("set needs level (0-100)".into()))?;
                    set(i64::from(level)).map_err(fail)?;
                }
                "up" => set(now + step).map_err(fail)?,
                "down" => set(now - step).map_err(fail)?,
                "mute" => volume.SetMute(true, std::ptr::null()).map_err(fail)?,
                "unmute" => volume.SetMute(false, std::ptr::null()).map_err(fail)?,
                other => return Err(ToolError(format!("unknown action {other:?}"))),
            }
            let level = (volume.GetMasterVolumeLevelScalar().map_err(fail)? * 100.0).round() as i64;
            let muted = volume.GetMute().map_err(fail)?.as_bool();
            Ok(json!({"level": level, "muted": muted}))
        }
    }
}

// ---------------------------------------------------------------------------------------------

pub struct Clipboard;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ClipboardArgs {
    action: String,
    #[serde(default)]
    text: Option<String>,
}

impl Tool for Clipboard {
    fn name(&self) -> &'static str {
        "clipboard"
    }

    fn description(&self) -> &'static str {
        "Read the text on the clipboard (get), or put text there (set) so the user or an app can paste it. paste: \
         types text into the window the user was in (goes back to it, pastes with Ctrl+V, puts the clipboard back)."
    }

    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "action": {"type": "string", "enum": ["get", "set", "paste"]},
                "text": {"type": "string"}
            },
            "required": ["action"]
        })
    }

    fn tier(&self, args: &Value) -> Tier {
        if matches!(args["action"].as_str(), Some("set" | "paste")) { Tier::Write } else { Tier::Read }
    }

    fn describe(&self, args: &Value) -> String {
        match args["action"].as_str() {
            Some("set") => "copy text to the clipboard".into(),
            Some("paste") => "paste text where you were typing".into(),
            _ => "read the clipboard".into(),
        }
    }

    fn run(&self, args: Value, _cx: ToolCx) -> BoxFuture<'_, ToolResult> {
        Box::pin(async move {
            let args: ClipboardArgs = parse_args(args)?;
            blocking(move || match args.action.as_str() {
                "get" => {
                    let text = clip::get()?;
                    let (text, clipped) = crate::util::clip(&text, 32 * 1024);
                    Ok(json!({"text": text, "clipped": clipped}))
                }
                "set" => {
                    let text = args.text.ok_or_else(|| ToolError("set needs text".into()))?;
                    clip::set(&text)?;
                    Ok(json!({"copied_characters": text.chars().count()}))
                }
                "paste" => {
                    let text = args.text.ok_or_else(|| ToolError("paste needs text".into()))?;
                    let window = paste(&text)?;
                    Ok(json!({"pasted_into": window, "characters": text.chars().count()}))
                }
                other => Err(ToolError(format!("unknown action {other:?}"))),
            })
            .await
        })
    }
}

mod clip {
    use std::time::Duration;

    use windows_sys::Win32::Foundation::{GlobalFree, HANDLE};
    use windows_sys::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData,
    };
    use windows_sys::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock};
    use windows_sys::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, HWND_MESSAGE};

    use crate::ToolError;

    const CF_UNICODETEXT: u32 = 13;

    /// The clipboard, opened for a hidden window of ours (needed to own what is put there).
    struct Open(windows_sys::Win32::Foundation::HWND);

    impl Open {
        fn new() -> Result<Self, ToolError> {
            let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
            // SAFETY: a message-only window of a system class; destroyed in Drop.
            let window = unsafe {
                CreateWindowExW(
                    0,
                    class.as_ptr(),
                    std::ptr::null(),
                    0,
                    0,
                    0,
                    0,
                    0,
                    HWND_MESSAGE,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null(),
                )
            };
            // Another app may hold the clipboard for a moment.
            for _ in 0..20 {
                // SAFETY: plain call.
                if unsafe { OpenClipboard(window) } != 0 {
                    return Ok(Self(window));
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            if !window.is_null() {
                // SAFETY: our own window.
                unsafe { DestroyWindow(window) };
            }
            Err(ToolError("another app is holding the clipboard; try again".into()))
        }
    }

    impl Drop for Open {
        fn drop(&mut self) {
            // SAFETY: the clipboard was opened by this thread; the window is ours.
            unsafe {
                CloseClipboard();
                if !self.0.is_null() {
                    DestroyWindow(self.0);
                }
            }
        }
    }

    pub fn get() -> Result<String, ToolError> {
        let _open = Open::new()?;
        // SAFETY: the clipboard is open; the memory is locked while read and its size bounds the read.
        unsafe {
            let data: HANDLE = GetClipboardData(CF_UNICODETEXT);
            if data.is_null() {
                return Ok(String::new());
            }
            let ptr = GlobalLock(data) as *const u16;
            if ptr.is_null() {
                return Ok(String::new());
            }
            let units = GlobalSize(data) / 2;
            let slice = std::slice::from_raw_parts(ptr, units);
            let end = slice.iter().position(|&u| u == 0).unwrap_or(units);
            let text = String::from_utf16_lossy(&slice[..end]);
            GlobalUnlock(data);
            Ok(text)
        }
    }

    pub fn set(text: &str) -> Result<(), ToolError> {
        let units: Vec<u16> = text.encode_utf16().chain([0]).collect();
        let _open = Open::new()?;
        // SAFETY: the clipboard is open; the block is as big as the text and owned by the
        // clipboard once SetClipboardData succeeds (freed here otherwise).
        unsafe {
            EmptyClipboard();
            let block = GlobalAlloc(GMEM_MOVEABLE, units.len() * 2);
            if block.is_null() {
                return Err(ToolError("out of memory".into()));
            }
            let ptr = GlobalLock(block) as *mut u16;
            std::ptr::copy_nonoverlapping(units.as_ptr(), ptr, units.len());
            GlobalUnlock(block);
            if SetClipboardData(CF_UNICODETEXT, block).is_null() {
                GlobalFree(block);
                return Err(ToolError("Windows refused the clipboard text".into()));
            }
        }
        Ok(())
    }

    const CF_DIB: u32 = 8;
    const CF_HDROP: u32 = 15;

    /// The bytes of one clipboard format, if it holds it.
    fn bytes(format: u32) -> Option<Vec<u8>> {
        let _open = Open::new().ok()?;
        // SAFETY: the clipboard is open; the memory is locked while copied and its size bounds the copy.
        unsafe {
            let data: HANDLE = GetClipboardData(format);
            if data.is_null() {
                return None;
            }
            let ptr = GlobalLock(data) as *const u8;
            if ptr.is_null() {
                return None;
            }
            let copy = std::slice::from_raw_parts(ptr, GlobalSize(data)).to_vec();
            GlobalUnlock(data);
            Some(copy)
        }
    }

    /// Files copied in Explorer (full paths).
    pub fn files() -> Vec<String> {
        bytes(CF_HDROP).map(|drop| drop_files(&drop)).unwrap_or_default()
    }

    /// A DROPFILES block: the offset of the names, then (wide or not) names ended by an empty one.
    pub(crate) fn drop_files(drop: &[u8]) -> Vec<String> {
        let read = |at: usize| drop.get(at..at + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
        let (Some(offset), Some(wide)) = (read(0), read(16)) else { return Vec::new() };
        let Some(names) = drop.get(offset as usize..) else { return Vec::new() };
        let text = if wide != 0 {
            let units: Vec<u16> = names.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
            String::from_utf16_lossy(&units)
        } else {
            String::from_utf8_lossy(names).into_owned()
        };
        text.split('\0').take_while(|name| !name.is_empty()).map(str::to_string).collect()
    }

    /// A copied picture (a screen clipping, an image copied in a browser) as PNG.
    pub fn picture_png(max_width: u32) -> Option<Vec<u8>> {
        let dib = bytes(CF_DIB)?;
        let (width, height, bgra) = dib_pixels(&dib)?;
        let (width, height, rgb) = crate::desktop::shot::shrink(width, height, &bgra, max_width);
        crate::desktop::shot::encode_png(width, height, &rgb).ok()
    }

    /// A packed DIB (24 or 32 bits a pixel) as its size and top-down BGRA pixels.
    pub(crate) fn dib_pixels(dib: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
        let u32_at = |at: usize| dib.get(at..at + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
        let header = u32_at(0)? as usize;
        let width = u32_at(4)? as i32;
        let height = u32_at(8)? as i32;
        let bits = u16::from_le_bytes([*dib.get(14)?, *dib.get(15)?]);
        let compression = u32_at(16)?;
        let colors = u32_at(32)? as usize;
        if width <= 0 || height == 0 || width > 16_384 || height.abs() > 16_384 || !(bits == 24 || bits == 32) {
            return None;
        }
        // BI_RGB, or BI_BITFIELDS with its three masks after a plain header.
        let masks = if compression == 3 && header == 40 { 12 } else { 0 };
        if compression != 0 && compression != 3 {
            return None;
        }
        let start = header + masks + colors * 4;
        let (w, h) = (width as usize, height.unsigned_abs() as usize);
        let stride = (w * usize::from(bits) / 8 + 3) & !3;
        let data = dib.get(start..start + stride * h)?;
        let mut bgra = Vec::with_capacity(w * h * 4);
        for y in 0..h {
            // Positive height: the bottom row comes first.
            let row = if height > 0 { h - 1 - y } else { y };
            let line = &data[row * stride..];
            for x in 0..w {
                let px = &line[x * usize::from(bits) / 8..];
                bgra.extend([px[0], px[1], px[2], 255]);
            }
        }
        Some((w as u32, h as u32, bgra))
    }
}

/// Types `text` into the window the user was in: back to it, Ctrl+V, the clipboard put back. The
/// window's title.
pub fn paste(text: &str) -> Result<String, ToolError> {
    use crate::desktop::win;
    let window = win::target(None)?;
    win::focus(window.hwnd)?;
    std::thread::sleep(Duration::from_millis(150));
    let before = clip::get().unwrap_or_default();
    clip::set(text)?;
    win::press(&win::parse_combo("ctrl+v")?)?;
    // The app reads the clipboard when it gets the keys: wait before putting the old text back.
    std::thread::sleep(Duration::from_millis(400));
    if !before.is_empty() {
        let _ = clip::set(&before);
    }
    Ok(window.title)
}

/// The text on the clipboard.
pub fn clipboard_text() -> Result<String, ToolError> {
    clip::get()
}

/// How the PC is doing: CPU and memory in use, the programs using most memory (summed per program),
/// free space per fixed disk, how long it has been on, and the temporary folder's size.
pub fn health() -> Value {
    let cpu = cpu_percent(Duration::from_millis(500));
    let mut per_program: std::collections::HashMap<String, u64> = std::collections::HashMap::new();
    for p in proc::all() {
        *per_program.entry(p.name).or_default() += p.memory;
    }
    let mut heavy: Vec<(String, u64)> = per_program.into_iter().collect();
    heavy.sort_by_key(|p| std::cmp::Reverse(p.1));
    heavy.truncate(5);
    let temp = std::env::temp_dir();
    let mut json = quick_health();
    json["cpu_percent"] = json!(cpu);
    json["heavy"] = json!(
        heavy.iter().map(|(name, bytes)| json!({"name": name, "memory_mb": bytes / (1024 * 1024)})).collect::<Vec<_>>()
    );
    json["uptime_hours"] = json!(uptime_secs() / 3600);
    json["temp_mb"] = json!(folder_size(&temp, 200_000) / (1024 * 1024));
    json["temp_dir"] = json!(temp.display().to_string());
    json
}

/// Memory and disks only (cheap: for the alerts).
pub fn quick_health() -> Value {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut memory: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    memory.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
    // SAFETY: the struct's size is set.
    let known = unsafe { GlobalMemoryStatusEx(&raw mut memory) } != 0;
    json!({
        "memory_percent": if known { memory.dwMemoryLoad } else { 0 },
        "memory_total_gb": (memory.ullTotalPhys as f64 / 1_073_741_824.0 * 10.0).round() / 10.0,
        "disks": disks(),
    })
}

fn disks() -> Vec<Value> {
    use windows_sys::Win32::Storage::FileSystem::{GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives};
    const DRIVE_FIXED: u32 = 3;
    let mut out = Vec::new();
    // SAFETY: no arguments.
    let mask = unsafe { GetLogicalDrives() };
    for i in 0..26u8 {
        if mask & (1 << i) == 0 {
            continue;
        }
        let root = format!("{}:\\", (b'A' + i) as char);
        let wide: Vec<u16> = root.encode_utf16().chain([0]).collect();
        let (mut free, mut total) = (0u64, 0u64);
        // SAFETY: a nul-ended path and two out values.
        let ok = unsafe {
            GetDriveTypeW(wide.as_ptr()) == DRIVE_FIXED
                && GetDiskFreeSpaceExW(wide.as_ptr(), std::ptr::null_mut(), &raw mut total, &raw mut free) != 0
        };
        if ok && total > 0 {
            let used = (total - free.min(total)) * 100 / total;
            out.push(json!({"drive": &root[..2], "free_gb": free / 1_073_741_824, "total_gb": total / 1_073_741_824, "used_percent": used}));
        }
    }
    out
}

fn cpu_percent(over: Duration) -> u32 {
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::Threading::GetSystemTimes;
    let read = || {
        let zero = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
        let (mut idle, mut kernel, mut user) = (zero, zero, zero);
        // SAFETY: three out values.
        unsafe { GetSystemTimes(&raw mut idle, &raw mut kernel, &raw mut user) };
        let n = |t: FILETIME| (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime);
        (n(idle), n(kernel) + n(user))
    };
    let (idle1, total1) = read();
    std::thread::sleep(over);
    let (idle2, total2) = read();
    let total = total2.saturating_sub(total1);
    if total == 0 {
        return 0;
    }
    (100 - idle2.saturating_sub(idle1) * 100 / total) as u32
}

fn uptime_secs() -> u64 {
    // SAFETY: no arguments.
    unsafe { windows_sys::Win32::System::SystemInformation::GetTickCount64() / 1000 }
}

/// Bytes under `dir`, counting at most `limit` entries.
fn folder_size(dir: &std::path::Path, limit: usize) -> u64 {
    let mut total = 0;
    let mut seen = 0;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            seen += 1;
            if seen > limit {
                return total;
            }
            match entry.metadata() {
                Ok(meta) if meta.is_dir() => stack.push(entry.path()),
                Ok(meta) => total += meta.len(),
                Err(_) => {}
            }
        }
    }
    total
}

/// Moves what is in the temporary folder and older than a day to the Recycle Bin (what is in use
/// stays). How many items went and how many megabytes they held.
pub fn clean_temp() -> Value {
    let temp = std::env::temp_dir();
    let day = Duration::from_secs(24 * 3600);
    let (mut moved, mut bytes, mut kept) = (0u64, 0u64, 0u64);
    for entry in std::fs::read_dir(&temp).into_iter().flatten().flatten() {
        let path = entry.path();
        let old = entry
            .metadata()
            .ok()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age > day);
        if !old {
            continue;
        }
        let size = if path.is_dir() { folder_size(&path, 50_000) } else { entry.metadata().map_or(0, |m| m.len()) };
        match crate::recycle::recycle(&path) {
            Ok(_) => {
                moved += 1;
                bytes += size;
            }
            Err(_) => kept += 1,
        }
    }
    json!({"moved": moved, "freed_mb": bytes / (1024 * 1024), "kept_in_use": kept, "to": "Recycle Bin"})
}

/// Files copied in Explorer (full paths), for pasting into Aureola.
pub fn clipboard_files() -> Vec<String> {
    clip::files()
}

/// A picture on the clipboard as PNG (at most `max_width` wide).
pub fn clipboard_picture(max_width: u32) -> Option<Vec<u8>> {
    clip::picture_png(max_width)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copied_files_and_pictures_are_read() {
        // DROPFILES: offset 20, wide; two names.
        let mut drop = vec![20, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0];
        for unit in "C:\\a.png\0C:\\b.pdf\0\0".encode_utf16() {
            drop.extend(unit.to_le_bytes());
        }
        assert_eq!(clip::drop_files(&drop), ["C:\\a.png", "C:\\b.pdf"]);
        // A 1×2 bottom-up 24-bit DIB: bottom pixel blue, top pixel red.
        let mut dib = vec![0u8; 40];
        dib[0] = 40;
        dib[4] = 1;
        dib[8] = 2;
        dib[14] = 24;
        dib.extend([255, 0, 0, 0, 0, 0, 255, 0]);
        let (w, h, bgra) = clip::dib_pixels(&dib).unwrap();
        assert_eq!((w, h), (1, 2));
        assert_eq!(bgra, [0, 0, 255, 255, 255, 0, 0, 255], "top row first: red, then blue");
    }

    #[test]
    fn core_processes_are_never_ended() {
        assert_eq!(Processes.tier(&json!({"action": "end", "name": "lsass.exe"})), Tier::Forbidden);
        assert_eq!(Processes.tier(&json!({"action": "end", "name": "csrss"})), Tier::Forbidden);
        assert_eq!(Processes.tier(&json!({"action": "end", "name": "chrome.exe"})), Tier::Danger);
        assert_eq!(Processes.tier(&json!({"action": "list"})), Tier::Read);
    }

    #[test]
    #[ignore = "reads what is playing on this PC: run by hand"]
    fn media_now_for_real() {
        println!("{}", media("now").unwrap());
    }

    #[test]
    fn media_tiers_and_schema() {
        assert_eq!(Media.tier(&json!({"action": "now"})), Tier::Read);
        assert_eq!(Media.tier(&json!({"action": "pause"})), Tier::Write);
        assert_eq!(Media.schema()["properties"]["action"]["enum"].as_array().map(Vec::len), Some(6));
        assert_eq!(Power.tier(&json!({"action": "screen_off"})), Tier::Write);
        assert_eq!(Power.tier(&json!({"action": "shutdown"})), Tier::Danger);
    }

    #[tokio::test]
    async fn lists_processes() {
        let dir = tempfile::tempdir().unwrap();
        let cx = ToolCx::new(dir.path().to_path_buf(), dir.path().to_path_buf());
        let out = Processes.run(json!({"action": "list"}), cx).await.unwrap();
        assert!(out["total"].as_u64().unwrap() > 5);
    }
}
