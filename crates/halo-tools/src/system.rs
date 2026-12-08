//! The system: running programs, power (lock, sleep, shut down…), the speaker volume and the
//! clipboard.

use std::os::windows::process::CommandExt;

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

const HALO: [&str; 3] = ["halo-daemon.exe", "halo-hud.exe", "halo.exe"];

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
                        if CRITICAL.contains(&lower.as_str()) || HALO.contains(&lower.as_str()) || process.pid <= 4 {
                            failed.push(
                                json!({"pid": process.pid, "name": process.name, "error": "Halo never ends this one"}),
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
        "Lock the PC, put it to sleep, shut it down, restart it or sign out; cancel stops a pending shutdown or \
         restart. Shut down and restart wait delay_secs (default 30) so the user can cancel; open apps may lose \
         unsaved work."
    }

    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "action": {"type": "string", "enum": ["lock", "sleep", "shutdown", "restart", "sign_out", "cancel"]},
                "delay_secs": {"type": "integer", "minimum": 0, "maximum": 3600}
            },
            "required": ["action"]
        })
    }

    fn tier(&self, args: &Value) -> Tier {
        match args["action"].as_str() {
            Some("lock" | "cancel") => Tier::Write,
            _ => Tier::Danger,
        }
    }

    fn describe(&self, args: &Value) -> String {
        match args["action"].as_str().unwrap_or("?") {
            "lock" => "lock the PC".into(),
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
        "Read the text on the clipboard (get), or put text there (set) so the user or an app can paste it."
    }

    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "action": {"type": "string", "enum": ["get", "set"]},
                "text": {"type": "string"}
            },
            "required": ["action"]
        })
    }

    fn tier(&self, args: &Value) -> Tier {
        if args["action"].as_str() == Some("set") { Tier::Write } else { Tier::Read }
    }

    fn describe(&self, args: &Value) -> String {
        if args["action"].as_str() == Some("set") {
            "copy text to the clipboard".into()
        } else {
            "read the clipboard".into()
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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn core_processes_are_never_ended() {
        assert_eq!(Processes.tier(&json!({"action": "end", "name": "lsass.exe"})), Tier::Forbidden);
        assert_eq!(Processes.tier(&json!({"action": "end", "name": "csrss"})), Tier::Forbidden);
        assert_eq!(Processes.tier(&json!({"action": "end", "name": "chrome.exe"})), Tier::Danger);
        assert_eq!(Processes.tier(&json!({"action": "list"})), Tier::Read);
    }

    #[tokio::test]
    async fn lists_processes() {
        let dir = tempfile::tempdir().unwrap();
        let cx = ToolCx::new(dir.path().to_path_buf(), dir.path().to_path_buf());
        let out = Processes.run(json!({"action": "list"}), cx).await.unwrap();
        assert!(out["total"].as_u64().unwrap() > 5);
    }
}
