//! Win32 for the desktop tools: top-level windows, focus, and input (keys, text, mouse) through
//! `SendInput`, like a person at the keyboard. Coordinates are physical pixels: the desktop
//! worker thread is per-monitor DPI aware.

use std::ffi::c_void;
use std::time::Duration;

use serde_json::{Value, json};
use windows_sys::Win32::Foundation::{CloseHandle, HWND, LPARAM, POINT, RECT};
use windows_sys::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows_sys::Win32::Graphics::Gdi::ClientToScreen;
use windows_sys::Win32::System::Threading::{
    AttachThreadInput, GetCurrentProcessId, GetCurrentThreadId, OpenProcess, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE,
    MAPVK_VK_TO_VSC, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP,
    MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_WHEEL, MOUSEINPUT, MapVirtualKeyW, SendInput, VkKeyScanW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, EnumWindows, GA_ROOT, GUITHREADINFO, GWL_EXSTYLE, GetAncestor, GetCursorPos, GetForegroundWindow,
    GetGUIThreadInfo, GetWindowLongPtrW, GetWindowRect, GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId,
    IsIconic, IsWindow, IsWindowVisible, IsZoomed, PostMessageW, SW_MAXIMIZE, SW_MINIMIZE, SW_RESTORE, SWP_NOACTIVATE,
    SWP_NOZORDER, SetCursorPos, SetForegroundWindow, SetWindowPos, ShowWindow, WM_CLOSE, WS_EX_TOOLWINDOW,
    WindowFromPoint,
};

use super::cursor::{self, Action as CursorAction, Pointer as CursorPointer};
use crate::ToolError;

/// A top-level window, as the tools report it.
#[derive(Debug, Clone)]
pub struct WinInfo {
    pub hwnd: isize,
    pub title: String,
    /// `notepad.exe`.
    pub process: String,
    pub pid: u32,
    pub minimized: bool,
    pub maximized: bool,
    pub rect: (i32, i32, i32, i32),
}

impl WinInfo {
    pub fn to_json(&self, focused: isize) -> Value {
        let (left, top, right, bottom) = self.rect;
        let mut value = json!({
            "window": self.hwnd.to_string(),
            "title": self.title,
            "app": self.process,
            "x": left,
            "y": top,
            "width": right - left,
            "height": bottom - top,
        });
        if self.hwnd == focused {
            value["focused"] = json!(true);
        }
        if self.minimized {
            value["minimized"] = json!(true);
        }
        if self.maximized {
            value["maximized"] = json!(true);
        }
        value
    }

    pub fn is_messaging(&self) -> bool {
        crate::safety::is_messaging(&self.process, &self.title)
    }
}

/// Processes whose windows the tools never touch: Aureola's own (this process, or another `Aureola.exe`).
fn is_aureola(process: &str, pid: u32) -> bool {
    // SAFETY: no arguments.
    pid == unsafe { GetCurrentProcessId() } || process.eq_ignore_ascii_case("Aureola.exe")
}

fn text_of(hwnd: HWND) -> String {
    // SAFETY: the buffer is as long as the length Windows reports, plus the NUL.
    unsafe {
        let len = GetWindowTextLengthW(hwnd);
        if len <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; len as usize + 1];
        let got = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
        String::from_utf16_lossy(&buf[..got.max(0) as usize])
    }
}

pub fn process_name(pid: u32) -> String {
    // SAFETY: the handle is checked and closed; the buffer size is passed in and updated.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return String::new();
        }
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, buf.as_mut_ptr(), &mut len) != 0;
        CloseHandle(process);
        if !ok {
            return String::new();
        }
        let path = String::from_utf16_lossy(&buf[..len as usize]);
        path.rsplit('\\').next().unwrap_or_default().to_string()
    }
}

pub fn info(hwnd: isize) -> Option<WinInfo> {
    let h = hwnd as HWND;
    // SAFETY: plain queries on a window handle; a stale handle only makes them fail.
    unsafe {
        if IsWindow(h) == 0 {
            return None;
        }
        let mut pid = 0;
        GetWindowThreadProcessId(h, &mut pid);
        let mut rect = RECT { left: 0, top: 0, right: 0, bottom: 0 };
        GetWindowRect(h, &mut rect);
        Some(WinInfo {
            hwnd,
            title: text_of(h),
            process: process_name(pid),
            pid,
            minimized: IsIconic(h) != 0,
            maximized: IsZoomed(h) != 0,
            rect: (rect.left, rect.top, rect.right, rect.bottom),
        })
    }
}

fn is_listed(h: HWND) -> bool {
    // SAFETY: plain queries on a window handle from EnumWindows.
    unsafe {
        if IsWindowVisible(h) == 0 || GetWindowTextLengthW(h) == 0 {
            return false;
        }
        if GetWindowLongPtrW(h, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW != 0 {
            return false;
        }
        // Hidden by the shell (other virtual desktops, suspended Store apps).
        let mut cloaked: u32 = 0;
        DwmGetWindowAttribute(h, DWMWA_CLOAKED as u32, (&raw mut cloaked).cast::<c_void>(), 4);
        cloaked == 0
    }
}

/// Visible top-level windows with a title, front to back, without Aureola's own.
pub fn top_windows() -> Vec<WinInfo> {
    unsafe extern "system" fn collect(h: HWND, list: LPARAM) -> windows_sys::core::BOOL {
        if is_listed(h) {
            // SAFETY: `list` is the Vec passed to EnumWindows below, alive for the whole call.
            unsafe { (*(list as *mut Vec<isize>)).push(h as isize) };
        }
        1
    }
    let mut handles: Vec<isize> = Vec::new();
    // SAFETY: the callback only touches `handles` while EnumWindows runs.
    unsafe {
        EnumWindows(Some(collect), (&raw mut handles) as LPARAM);
    }
    handles.into_iter().filter_map(info).filter(|w| !is_aureola(&w.process, w.pid)).collect()
}

/// The main window of process `pid` (a visible top-level window with a title), Aureola's own included:
/// for a picture of a Aureola preview. `None` while it has none.
pub fn window_of(pid: u32) -> Option<isize> {
    unsafe extern "system" fn collect(h: HWND, list: LPARAM) -> windows_sys::core::BOOL {
        if is_listed(h) {
            // SAFETY: `list` is the Vec passed to EnumWindows below, alive for the whole call.
            unsafe { (*(list as *mut Vec<isize>)).push(h as isize) };
        }
        1
    }
    let mut handles: Vec<isize> = Vec::new();
    // SAFETY: the callback only touches `handles` while EnumWindows runs; the query is plain.
    unsafe {
        EnumWindows(Some(collect), (&raw mut handles) as LPARAM);
    }
    handles.into_iter().find(|&h| {
        let mut owner = 0;
        // SAFETY: a plain query on a window handle from EnumWindows.
        unsafe { GetWindowThreadProcessId(h as HWND, &mut owner) };
        owner == pid
    })
}

/// The window keys and text go to when no window is named: the foreground one, or, when that is
/// Aureola's own bar, the window right behind it (the one the user was using).
pub fn current_target() -> Option<WinInfo> {
    // SAFETY: no arguments.
    let foreground = unsafe { GetForegroundWindow() } as isize;
    if let Some(window) = info(foreground)
        && !is_aureola(&window.process, window.pid)
        && !window.title.is_empty()
    {
        return Some(window);
    }
    top_windows().into_iter().find(|w| !w.minimized)
}

pub fn foreground() -> isize {
    // SAFETY: no arguments.
    unsafe { GetForegroundWindow() as isize }
}

/// A window by its handle (as `list_windows` gives it), title or app name: exact title first,
/// then a title containing the text, then the app (`notepad`, `chrome.exe`), front to back.
pub fn find(query: &str) -> Result<WinInfo, ToolError> {
    let query = query.trim();
    if let Ok(handle) = query.parse::<isize>() {
        return info(handle)
            .ok_or_else(|| ToolError(format!("there is no window {handle} any more; call list_windows")));
    }
    let wanted = query.to_lowercase();
    let windows = top_windows();
    let app = |w: &WinInfo| w.process.to_lowercase().trim_end_matches(".exe").to_string();
    let wanted_app = wanted.trim_end_matches(".exe");
    windows
        .iter()
        .find(|w| w.title.to_lowercase() == wanted)
        .or_else(|| windows.iter().find(|w| w.title.to_lowercase().contains(&wanted)))
        .or_else(|| windows.iter().find(|w| app(w) == wanted_app))
        .or_else(|| windows.iter().find(|w| app(w).contains(wanted_app)))
        .cloned()
        .ok_or_else(|| ToolError(format!("no open window matches {query:?}; call list_windows to see them")))
}

/// The window named, or the current target.
pub fn target(window: Option<&str>) -> Result<WinInfo, ToolError> {
    match window {
        Some(query) => find(query),
        None => current_target().ok_or_else(|| ToolError("there is no window to work in; open one first".into())),
    }
}

/// Brings a window to the front and gives it the keyboard. Windows only lets the foreground app
/// do that, so the worker borrows the foreground thread's input state for the call.
pub fn focus(hwnd: isize) -> Result<(), ToolError> {
    let h = hwnd as HWND;
    // SAFETY: plain calls on a window handle; AttachThreadInput is undone before returning.
    unsafe {
        if IsIconic(h) != 0 {
            ShowWindow(h, SW_RESTORE);
        }
        if GetForegroundWindow() == h {
            return Ok(());
        }
        let this = GetCurrentThreadId();
        let front = GetWindowThreadProcessId(GetForegroundWindow(), std::ptr::null_mut());
        let attached = front != 0 && front != this && AttachThreadInput(this, front, 1) != 0;
        // A harmless key event makes this process the last one with input, which also allows it.
        tap_unassigned_key();
        BringWindowToTop(h);
        SetForegroundWindow(h);
        if attached {
            AttachThreadInput(this, front, 0);
        }
    }
    for _ in 0..20 {
        if foreground() == hwnd {
            std::thread::sleep(Duration::from_millis(60));
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    Err(ToolError(
        "Windows did not let Aureola bring that window to the front; ask the user to click on it, then try again"
            .into(),
    ))
}

pub fn minimize(hwnd: isize) {
    // SAFETY: plain call on a window handle.
    unsafe { ShowWindow(hwnd as HWND, SW_MINIMIZE) };
}

pub fn maximize(hwnd: isize) {
    // SAFETY: plain call on a window handle.
    unsafe { ShowWindow(hwnd as HWND, SW_MAXIMIZE) };
}

pub fn restore(hwnd: isize) {
    // SAFETY: plain call on a window handle.
    unsafe { ShowWindow(hwnd as HWND, SW_RESTORE) };
}

/// Asks the window to close, like its X button (the app may ask to save first).
pub fn close(hwnd: isize) {
    // SAFETY: plain call on a window handle.
    unsafe { PostMessageW(hwnd as HWND, WM_CLOSE, 0, 0) };
}

pub fn place(hwnd: isize, x: i32, y: i32, width: i32, height: i32) {
    // SAFETY: plain calls on a window handle.
    unsafe {
        if IsZoomed(hwnd as HWND) != 0 || IsIconic(hwnd as HWND) != 0 {
            ShowWindow(hwnd as HWND, SW_RESTORE);
        }
        SetWindowPos(hwnd as HWND, std::ptr::null_mut(), x, y, width, height, SWP_NOZORDER | SWP_NOACTIVATE);
    }
}

/// The top-level window under a screen point.
pub fn window_at(x: i32, y: i32) -> Option<WinInfo> {
    // SAFETY: plain queries.
    let root = unsafe { GetAncestor(WindowFromPoint(POINT { x, y }), GA_ROOT) };
    if root.is_null() { None } else { info(root as isize) }
}

// --- input ---------------------------------------------------------------------------------

fn send(inputs: &[INPUT]) -> Result<(), ToolError> {
    // SAFETY: the slice is valid and its length and element size are passed.
    let sent = unsafe { SendInput(inputs.len() as u32, inputs.as_ptr(), size_of::<INPUT>() as i32) };
    if sent as usize == inputs.len() {
        Ok(())
    } else {
        Err(ToolError(
            "Windows blocked the input (the window may belong to an app running as administrator, or the screen is \
             locked)"
                .into(),
        ))
    }
}

fn key_input(vk: u16, scan: u16, flags: u32) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: vk, wScan: scan, dwFlags: flags, time: 0, dwExtraInfo: 0 } },
    }
}

fn mouse_input(flags: u32, data: i32) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT { dx: 0, dy: 0, mouseData: data as _, dwFlags: flags, time: 0, dwExtraInfo: 0 },
        },
    }
}

fn tap_unassigned_key() {
    // 0xE8 is an unassigned virtual key: apps ignore it.
    let _ = send(&[key_input(0xE8, 0, 0), key_input(0xE8, 0, KEYEVENTF_KEYUP)]);
}

/// One key of a combo: its virtual-key code and whether it is an "extended" key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Key {
    pub vk: u16,
    pub extended: bool,
}

/// `"ctrl+shift+s"` → the modifiers and the key, in press order.
pub fn parse_combo(combo: &str) -> Result<Vec<Key>, ToolError> {
    let combo = combo.trim();
    // "+" alone or at the end is the plus key itself.
    let mut parts: Vec<String> = Vec::new();
    for part in combo.split('+') {
        if part.is_empty() {
            if parts.last().is_none_or(|p| !p.is_empty()) {
                parts.push(String::new());
            }
            continue;
        }
        parts.push(part.trim().to_string());
    }
    let parts: Vec<String> = parts.into_iter().map(|p| if p.is_empty() { "+".into() } else { p }).collect();
    if parts.is_empty() {
        return Err(ToolError("no keys given".into()));
    }
    parts.iter().map(|p| key_named(p).ok_or_else(|| ToolError(format!("unknown key {p:?} in {combo:?}")))).collect()
}

fn key_named(name: &str) -> Option<Key> {
    let lower = name.to_lowercase();
    let plain = |vk: u16| Some(Key { vk, extended: false });
    let ext = |vk: u16| Some(Key { vk, extended: true });
    match lower.as_str() {
        "ctrl" | "control" | "ctl" => plain(0x11),
        "alt" | "menu" | "option" => plain(0x12),
        "shift" => plain(0x10),
        "win" | "windows" | "meta" | "cmd" | "super" | "start" => ext(0x5B),
        "enter" | "return" => plain(0x0D),
        "esc" | "escape" => plain(0x1B),
        "tab" => plain(0x09),
        "space" | "spacebar" => plain(0x20),
        "backspace" | "back" => plain(0x08),
        "delete" | "del" => ext(0x2E),
        "insert" | "ins" => ext(0x2D),
        "home" => ext(0x24),
        "end" => ext(0x23),
        "pageup" | "pgup" | "page_up" => ext(0x21),
        "pagedown" | "pgdn" | "page_down" => ext(0x22),
        "up" | "arrowup" => ext(0x26),
        "down" | "arrowdown" => ext(0x28),
        "left" | "arrowleft" => ext(0x25),
        "right" | "arrowright" => ext(0x27),
        "capslock" => plain(0x14),
        "printscreen" | "prtsc" | "print" => ext(0x2C),
        "apps" | "contextmenu" => ext(0x5D),
        "volumeup" => ext(0xAF),
        "volumedown" => ext(0xAE),
        "volumemute" | "mute" => ext(0xAD),
        "playpause" | "mediaplaypause" => ext(0xB3),
        "nexttrack" | "medianext" => ext(0xB0),
        "prevtrack" | "mediaprev" => ext(0xB1),
        "stop" | "mediastop" => ext(0xB2),
        _ => {
            if let Some(n) = lower.strip_prefix('f').and_then(|n| n.parse::<u16>().ok())
                && (1..=24).contains(&n)
            {
                return plain(0x6F + n);
            }
            let mut chars = name.chars();
            let (Some(ch), None) = (chars.next(), chars.next()) else { return None };
            if ch.is_ascii_alphanumeric() {
                return plain(ch.to_ascii_uppercase() as u16);
            }
            // Punctuation: the key that types it on this keyboard layout.
            let mut unit = [0u16; 2];
            ch.encode_utf16(&mut unit);
            // SAFETY: plain query.
            let scan = unsafe { VkKeyScanW(unit[0]) };
            if scan == -1 { None } else { plain((scan as u16) & 0xFF) }
        }
    }
}

fn scan_code(vk: u16) -> u16 {
    // SAFETY: plain query.
    unsafe { MapVirtualKeyW(vk as u32, MAPVK_VK_TO_VSC) as u16 }
}

/// Presses a combo: every key down in order, then up in reverse.
pub fn press(keys: &[Key]) -> Result<(), ToolError> {
    cursor::stay_at(cursor_position(), CursorAction::Key, CursorPointer::Arrow);
    let flags = |k: &Key| if k.extended { KEYEVENTF_EXTENDEDKEY } else { 0 };
    let mut inputs: Vec<INPUT> = keys.iter().map(|k| key_input(k.vk, scan_code(k.vk), flags(k))).collect();
    inputs.extend(keys.iter().rev().map(|k| key_input(k.vk, scan_code(k.vk), flags(k) | KEYEVENTF_KEYUP)));
    send(&inputs)
}

/// Whether the keyboard still goes to `target`'s app (its own dialogs count): input stops as soon
/// as the user, or a popup from another app, takes the focus.
pub fn still_in(target: &WinInfo) -> bool {
    info(foreground()).is_some_and(|w| w.pid == target.pid)
}

fn focus_moved(target: &WinInfo, done: usize) -> ToolError {
    ToolError(format!(
        "the focus moved away from {:?}, so Aureola stopped after {done} characters; check with screen, then go on",
        target.title
    ))
}

/// Types text as Unicode characters into `target` (already focused): `\n` presses Enter and `\t`
/// Tab. One character at a time, with a pause: apps that get a burst of characters (Notepad among
/// them) drop some or repeat the last one, above all right after Enter. Checks every few
/// characters that the focus is still there.
pub fn type_text(text: &str, target: &WinInfo) -> Result<(), ToolError> {
    // Aureola's cursor flies to where the text goes (the caret; the window's middle if the app has
    // none) and arrives before the first letter. If it is already there (it just clicked the
    // field), it stays.
    let (left, top, right, bottom) = target.rect;
    let at = caret_position().unwrap_or([(left + right) / 2, (top + bottom) / 2]);
    let already = cursor::frame().is_some_and(|frame| {
        let [x, y] = frame.position(std::time::Instant::now());
        (x - at[0] as f32).hypot(y - at[1] as f32) < 40.0
    });
    if already || !cursor::overlay_ready() {
        cursor::stay_at(at, CursorAction::Type, CursorPointer::Text);
    } else {
        let glide = cursor::move_to(cursor_position(), at, CursorAction::Type, CursorPointer::Text);
        std::thread::sleep(glide);
    }
    for (typed, ch) in text.chars().filter(|&c| c != '\r').enumerate() {
        if typed % 8 == 0 && !still_in(target) {
            return Err(focus_moved(target, typed));
        }
        let mut inputs: Vec<INPUT> = Vec::with_capacity(4);
        let pause = match ch {
            '\n' | '\t' => {
                let vk = if ch == '\n' { 0x0D } else { 0x09 };
                inputs.push(key_input(vk, scan_code(vk), 0));
                inputs.push(key_input(vk, scan_code(vk), KEYEVENTF_KEYUP));
                Duration::from_millis(160)
            }
            _ => {
                let mut units = [0u16; 2];
                for &unit in ch.encode_utf16(&mut units).iter() {
                    inputs.push(key_input(0, unit, KEYEVENTF_UNICODE));
                    inputs.push(key_input(0, unit, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP));
                }
                Duration::from_millis(100)
            }
        };
        send(&inputs)?;
        // A moment for the app to draw the character, then Aureola's cursor shows it and moves on to
        // where the caret went.
        let shown = Duration::from_millis(65);
        std::thread::sleep(shown);
        cursor::typed(ch, caret_position());
        std::thread::sleep(pause.saturating_sub(shown));
    }
    if let Some(caret) = caret_position() {
        cursor::follow(caret);
    }
    Ok(())
}

/// Where the text caret of the app in front is, in desktop pixels (its middle, on the left edge).
/// Apps that draw their own caret without telling Windows have none.
pub fn caret_position() -> Option<[i32; 2]> {
    // SAFETY: plain queries; `info` is sized and writable, `point` lives across the call.
    unsafe {
        let thread = GetWindowThreadProcessId(GetForegroundWindow(), std::ptr::null_mut());
        let mut info: GUITHREADINFO = std::mem::zeroed();
        info.cbSize = std::mem::size_of::<GUITHREADINFO>() as u32;
        if thread == 0 || GetGUIThreadInfo(thread, &mut info) == 0 || info.hwndCaret.is_null() {
            return None;
        }
        let caret = info.rcCaret;
        if caret.bottom <= caret.top {
            return None;
        }
        let mut point = POINT { x: caret.left, y: (caret.top + caret.bottom) / 2 };
        (ClientToScreen(info.hwndCaret, &mut point) != 0).then_some([point.x, point.y])
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Button {
    Left,
    Right,
    Middle,
}

/// Moves the pointer to `(x, y)` and clicks (`count` times).
pub fn click_at(x: i32, y: i32, button: Button, count: u32) -> Result<(), ToolError> {
    click_at_pointer(x, y, button, count, CursorPointer::Arrow)
}

/// Moves and clicks with the pointer shape used by the target control.
pub fn click_at_pointer(x: i32, y: i32, button: Button, count: u32, pointer: CursorPointer) -> Result<(), ToolError> {
    let action = if count > 1 { CursorAction::DoubleClick } else { CursorAction::Click };
    let duration = cursor::move_to(cursor_position(), [x, y], action, pointer);
    if cursor::overlay_ready() {
        std::thread::sleep(duration);
    }
    // SAFETY: plain call.
    if unsafe { SetCursorPos(x, y) } == 0 {
        return Err(ToolError(format!("could not move the pointer to {x},{y}")));
    }
    std::thread::sleep(Duration::from_millis(30));
    let (down, up) = match button {
        Button::Left => (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP),
        Button::Right => (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP),
        Button::Middle => (MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP),
    };
    for _ in 0..count.max(1) {
        send(&[mouse_input(down, 0), mouse_input(up, 0)])?;
        std::thread::sleep(Duration::from_millis(40));
    }
    cursor::ping();
    Ok(())
}

/// Scrolls the wheel at `(x, y)`: positive `notches` scroll up.
pub fn scroll_at(x: i32, y: i32, notches: i32) -> Result<(), ToolError> {
    let duration = cursor::move_to(cursor_position(), [x, y], CursorAction::Scroll, CursorPointer::Arrow);
    if cursor::overlay_ready() {
        std::thread::sleep(duration);
    }
    // SAFETY: plain call.
    unsafe { SetCursorPos(x, y) };
    let result = send(&[mouse_input(MOUSEEVENTF_WHEEL, notches * 120)]);
    cursor::ping();
    result
}

/// The real pointer position in physical desktop pixels.
pub fn cursor_position() -> [i32; 2] {
    let mut point = POINT { x: 0, y: 0 };
    // SAFETY: the pointer is writable and lives across the call.
    if unsafe { GetCursorPos(&mut point) } != 0 { [point.x, point.y] } else { [0, 0] }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn combos_parse() {
        let keys = parse_combo("Ctrl+Shift+S").unwrap();
        assert_eq!(keys.iter().map(|k| k.vk).collect::<Vec<_>>(), [0x11, 0x10, 0x53]);
        assert_eq!(parse_combo("alt+F4").unwrap()[1].vk, 0x73);
        assert_eq!(parse_combo("win+r").unwrap()[0], Key { vk: 0x5B, extended: true });
        assert_eq!(parse_combo("enter").unwrap(), [Key { vk: 0x0D, extended: false }]);
        assert!(parse_combo("ctrl++").unwrap().len() == 2);
        assert!(parse_combo("ctrl+banana").is_err());
    }

    #[test]
    fn lists_windows_without_aureola() {
        for window in top_windows() {
            assert!(!window.title.is_empty());
            assert!(!window.process.eq_ignore_ascii_case("Aureola.exe"));
        }
    }
}
