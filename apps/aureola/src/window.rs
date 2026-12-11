//! The Win32 side of Aureola's window: a dark title bar that matches the app, bringing the window to
//! the front (Windows guards the foreground), minimizing, and a taskbar flash when Aureola needs you.

/// A color as `0x00BBGGRR` (Win32 COLORREF).
pub const fn colorref(r: u8, g: u8, b: u8) -> u32 {
    (b as u32) << 16 | (g as u32) << 8 | r as u32
}

#[cfg(windows)]
mod imp {
    use windows_sys::Win32::Foundation::{HWND, POINT, RECT};
    use windows_sys::Win32::Graphics::Dwm::{
        DWMWA_BORDER_COLOR, DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute,
    };
    use windows_sys::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTONULL, MONITORINFO, MonitorFromPoint,
        MonitorFromWindow,
    };
    use windows_sys::Win32::UI::HiDpi::GetDpiForSystem;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        GetFocus, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, SendInput, SetFocus,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        ASFW_ANY, AllowSetForegroundWindow, FLASHW_TIMERNOFG, FLASHW_TRAY, FLASHWINFO, FlashWindowEx, GWL_STYLE,
        GetForegroundWindow, GetSystemMetrics, GetWindowLongPtrW, GetWindowRect, IsIconic, IsZoomed,
        SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SW_MINIMIZE, SW_RESTORE, SW_SHOW,
        SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOZORDER, SetForegroundWindow, SetWindowLongPtrW, SetWindowPos,
        ShowWindow, ShowWindowAsync, WS_CLIPCHILDREN,
    };

    /// Title bar and border in Aureola's colors (Windows 11; older Windows keeps its own).
    pub fn style(hwnd: isize, caption: u32, text: u32, border: u32) {
        let dark: i32 = 1;
        // SAFETY: `hwnd` is this process's own window (a bad handle only makes the calls fail);
        // each value lives across its call and the sizes match.
        unsafe {
            let set = |attribute: i32, value: *const core::ffi::c_void| {
                DwmSetWindowAttribute(hwnd as HWND, attribute as u32, value, 4);
            };
            set(DWMWA_USE_IMMERSIVE_DARK_MODE, (&raw const dark).cast());
            set(DWMWA_CAPTION_COLOR, (&raw const caption).cast());
            set(DWMWA_TEXT_COLOR, (&raw const text).cast());
            set(DWMWA_BORDER_COLOR, (&raw const border).cast());
        }
    }

    /// Restores the window if minimized and puts it in front with the keyboard.
    pub fn bring_forward(hwnd: isize) {
        let hwnd = hwnd as HWND;
        // SAFETY: plain calls on our own window handle.
        unsafe {
            ShowWindow(hwnd, if IsIconic(hwnd) != 0 { SW_RESTORE } else { SW_SHOW });
            if GetForegroundWindow() != hwnd && SetForegroundWindow(hwnd) == 0 {
                // Windows lets only the app that got the latest input take the foreground. A tap
                // of an unassigned key makes that Aureola.
                tap_unassigned_key();
                SetForegroundWindow(hwnd);
            }
        }
    }

    /// The hotkey: to the front, or minimized when it already is in front.
    pub fn toggle(hwnd: isize) {
        // SAFETY: as in `bring_forward`.
        let in_front = unsafe { GetForegroundWindow() == hwnd as HWND && IsIconic(hwnd as HWND) == 0 };
        if in_front {
            // SAFETY: as above.
            unsafe { ShowWindow(hwnd as HWND, SW_MINIMIZE) };
        } else {
            bring_forward(hwnd);
        }
    }

    pub fn is_in_front(hwnd: isize) -> bool {
        // SAFETY: plain queries.
        unsafe { GetForegroundWindow() == hwnd as HWND && IsIconic(hwnd as HWND) == 0 }
    }

    /// Un-minimizes the window without taking the keyboard from whatever you are using. Safe to
    /// call from any thread (it does not wait for the window).
    pub fn show_quietly(hwnd: isize) {
        // SAFETY: plain calls on our own window handle.
        unsafe {
            if IsIconic(hwnd as HWND) != 0 {
                ShowWindowAsync(hwnd as HWND, SW_SHOWNOACTIVATE);
            }
        }
    }

    /// Gives the keyboard back to the window itself (from the web page inside it).
    pub fn take_focus(hwnd: isize) {
        // SAFETY: plain calls on our own window handle.
        unsafe {
            if GetFocus() != hwnd as HWND {
                SetFocus(hwnd as HWND);
            }
        }
    }

    /// Makes the window `extra` pixels wider (to make room for the browser), staying on its screen;
    /// a negative `extra` makes it narrower again. Not while maximized. Returns how much wider it
    /// got (less than asked at the screen's edge).
    pub fn widen(hwnd: isize, extra: i32) -> i32 {
        // SAFETY: our own window; the structs are fully initialized and live across the calls.
        unsafe {
            let hwnd = hwnd as HWND;
            if IsZoomed(hwnd) != 0 || IsIconic(hwnd) != 0 || extra == 0 {
                return 0;
            }
            let mut rect: RECT = std::mem::zeroed();
            if GetWindowRect(hwnd, &mut rect) == 0 {
                return 0;
            }
            let mut info: MONITORINFO = std::mem::zeroed();
            info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
            if GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST), &mut info) == 0 {
                return 0;
            }
            let work = info.rcWork;
            let before = rect.right - rect.left;
            let width = (before + extra).min(work.right - work.left).max(1);
            let left = rect.left.min(work.right - width).max(work.left);
            if SetWindowPos(
                hwnd,
                std::ptr::null_mut(),
                left,
                rect.top,
                width,
                rect.bottom - rect.top,
                SWP_NOZORDER | SWP_NOACTIVATE,
            ) == 0
            {
                return 0;
            }
            width - before
        }
    }

    /// The window's width in pixels, frame included (`None` while maximized or minimized).
    pub fn outer_width(hwnd: isize) -> Option<i32> {
        // SAFETY: plain queries on our own window.
        unsafe {
            let hwnd = hwnd as HWND;
            if IsZoomed(hwnd) != 0 || IsIconic(hwnd) != 0 {
                return None;
            }
            let mut rect: RECT = std::mem::zeroed();
            (GetWindowRect(hwnd, &mut rect) != 0).then_some(rect.right - rect.left)
        }
    }

    /// Lets child windows (the web page) draw over the window without it painting over them.
    pub fn clip_children(hwnd: isize) {
        // SAFETY: reads and updates our own window's style.
        unsafe {
            let style = GetWindowLongPtrW(hwnd as HWND, GWL_STYLE);
            SetWindowLongPtrW(hwnd as HWND, GWL_STYLE, style | WS_CLIPCHILDREN as isize);
        }
    }

    /// Flashes the taskbar button until the window comes to the front.
    pub fn flash(hwnd: isize) {
        let info = FLASHWINFO {
            cbSize: std::mem::size_of::<FLASHWINFO>() as u32,
            hwnd: hwnd as HWND,
            dwFlags: FLASHW_TRAY | FLASHW_TIMERNOFG,
            uCount: 0,
            dwTimeout: 0,
        };
        // SAFETY: the struct is fully initialized and lives across the call.
        unsafe { FlashWindowEx(&info) };
    }

    /// Lets the first Aureola take the foreground when a second launch hands over to it.
    pub fn allow_any_foreground() {
        // SAFETY: a plain call without pointers.
        unsafe { AllowSetForegroundWindow(ASFW_ANY) };
    }

    /// Whether a window whose top-left is at `(x, y)` points would be on a screen (monitors
    /// change between launches).
    pub fn on_screen(x: f32, y: f32) -> bool {
        // SAFETY: plain queries.
        unsafe {
            let scale = GetDpiForSystem().max(96) as f32 / 96.0;
            let point = POINT { x: (x * scale) as i32 + 24, y: (y * scale) as i32 + 12 };
            !MonitorFromPoint(point, MONITOR_DEFAULTTONULL).is_null()
        }
    }

    /// The desktop's virtual screen, in egui points, plus the physical-pixel scale.
    pub fn virtual_screen() -> (f32, f32, f32, f32, f32) {
        // SAFETY: plain metric queries.
        unsafe {
            let scale = GetDpiForSystem().max(96) as f32 / 96.0;
            let left = GetSystemMetrics(SM_XVIRTUALSCREEN) as f32;
            let top = GetSystemMetrics(SM_YVIRTUALSCREEN) as f32;
            let width = GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1) as f32;
            let height = GetSystemMetrics(SM_CYVIRTUALSCREEN).max(1) as f32;
            (left / scale, top / scale, width / scale, height / scale, scale)
        }
    }

    /// Uses the icon built into Aureola.exe (resource 1) for the title bar, the taskbar and Alt+Tab,
    /// at the sizes this screen wants. False when the exe has none.
    pub fn use_exe_icon(hwnd: isize) -> bool {
        use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
        use windows_sys::Win32::UI::HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi};
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            ICON_BIG, ICON_SMALL, IMAGE_ICON, LR_DEFAULTCOLOR, LoadImageW, SM_CXICON, SM_CXSMICON, SendMessageW,
            WM_SETICON,
        };
        let mut set = false;
        // SAFETY: the module handle is this exe's; the resource name is an ordinal (MAKEINTRESOURCE);
        // the icons stay alive for the life of the window.
        unsafe {
            let module = GetModuleHandleW(std::ptr::null());
            let dpi = GetDpiForWindow(hwnd as HWND).max(96);
            for (which, metric) in [(ICON_BIG, SM_CXICON), (ICON_SMALL, SM_CXSMICON)] {
                let size = GetSystemMetricsForDpi(metric, dpi);
                let icon = LoadImageW(module, std::ptr::without_provenance(1), IMAGE_ICON, size, size, LR_DEFAULTCOLOR);
                if !icon.is_null() {
                    SendMessageW(hwnd as HWND, WM_SETICON, which as usize, icon as isize);
                    set = true;
                }
            }
        }
        set
    }

    fn tap_unassigned_key() {
        let key = |flags| INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: 0xE8, wScan: 0, dwFlags: flags, time: 0, dwExtraInfo: 0 } },
        };
        let inputs = [key(0), key(KEYEVENTF_KEYUP)];
        // SAFETY: the array is valid for its length and the size matches the struct.
        unsafe { SendInput(inputs.len() as u32, inputs.as_ptr(), std::mem::size_of::<INPUT>() as i32) };
    }
}

#[cfg(not(windows))]
mod imp {
    pub fn style(_hwnd: isize, _caption: u32, _text: u32, _border: u32) {}
    pub fn bring_forward(_hwnd: isize) {}
    pub fn toggle(_hwnd: isize) {}
    pub fn is_in_front(_hwnd: isize) -> bool {
        true
    }
    pub fn flash(_hwnd: isize) {}
    pub fn show_quietly(_hwnd: isize) {}
    pub fn take_focus(_hwnd: isize) {}
    pub fn clip_children(_hwnd: isize) {}
    pub fn widen(_hwnd: isize, _extra: i32) -> i32 {
        0
    }
    pub fn outer_width(_hwnd: isize) -> Option<i32> {
        None
    }
    pub fn use_exe_icon(_hwnd: isize) -> bool {
        false
    }
    pub fn allow_any_foreground() {}
    pub fn on_screen(_x: f32, _y: f32) -> bool {
        true
    }
    pub fn virtual_screen() -> (f32, f32, f32, f32, f32) {
        (0.0, 0.0, 1920.0, 1080.0, 1.0)
    }
}

pub use imp::*;

#[cfg(test)]
mod tests {
    #[test]
    fn colorref_is_bgr() {
        assert_eq!(super::colorref(0x11, 0x22, 0x33), 0x0033_2211);
    }
}
