//! Where the window goes, in physical pixels (Win32), so it lands right on mixed-DPI setups:
//! the bar near the top of the screen under the mouse, the mini orb in a corner or where it was
//! dragged.

/// A window position in physical pixels.
pub type Point = (i32, i32);

#[cfg(windows)]
mod imp {
    use super::Point;
    use windows_sys::Win32::Foundation::{HWND, POINT, RECT};
    use windows_sys::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTONULL, MONITORINFO, MonitorFromPoint,
    };
    use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetCursorPos, GetWindowRect, HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOSIZE, SetForegroundWindow, SetWindowPos,
    };

    /// The work area (no taskbar) and scale of the monitor under the mouse.
    fn cursor_monitor() -> Option<(RECT, f32)> {
        let mut cursor = POINT { x: 0, y: 0 };
        // SAFETY: plain Win32 queries with valid out-pointers.
        unsafe {
            GetCursorPos(&mut cursor);
            let monitor = MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST);
            let mut info: MONITORINFO = std::mem::zeroed();
            info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
            if GetMonitorInfoW(monitor, &mut info) == 0 {
                return None;
            }
            let (mut dpi_x, mut dpi_y) = (96u32, 96u32);
            GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y);
            Some((info.rcWork, dpi_x as f32 / 96.0))
        }
    }

    /// Top-left for a window `width` points wide, centered, `top_share` down the work area.
    pub fn bar_origin(width: f32, top_share: f32) -> Option<Point> {
        let (work, scale) = cursor_monitor()?;
        let width = (width * scale).round() as i32;
        let x = work.left + (work.right - work.left - width) / 2;
        let y = work.top + ((work.bottom - work.top) as f32 * top_share).round() as i32;
        Some((x, y))
    }

    /// Top-left for a `size`-point square `margin` points from the work area's bottom-right corner.
    pub fn corner_origin(size: f32, margin: f32) -> Option<Point> {
        let (work, scale) = cursor_monitor()?;
        let edge = ((size + margin) * scale).round() as i32;
        Some((work.right - edge, work.bottom - edge))
    }

    /// Whether a window at `point` would still be on a screen (monitors change).
    pub fn on_screen(point: Point) -> bool {
        // SAFETY: a plain query.
        unsafe { !MonitorFromPoint(POINT { x: point.0 + 8, y: point.1 + 8 }, MONITOR_DEFAULTTONULL).is_null() }
    }

    pub fn move_to(hwnd: isize, point: Point) {
        // SAFETY: `hwnd` is this process's own window; a bad handle only makes the call fail.
        unsafe {
            SetWindowPos(hwnd as HWND, HWND_TOPMOST, point.0, point.1, 0, 0, SWP_NOSIZE | SWP_NOACTIVATE);
        }
    }

    pub fn position(hwnd: isize) -> Option<Point> {
        let mut rect = RECT { left: 0, top: 0, right: 0, bottom: 0 };
        // SAFETY: as in `move_to`, with a valid out-pointer.
        (unsafe { GetWindowRect(hwnd as HWND, &mut rect) } != 0).then_some((rect.left, rect.top))
    }

    /// No Windows 11 border or rounding around the (transparent) window: the HUD draws its own.
    pub fn frameless(hwnd: isize) {
        use windows_sys::Win32::Graphics::Dwm::{
            DWMNCRP_DISABLED, DWMWA_BORDER_COLOR, DWMWA_COLOR_NONE, DWMWA_NCRENDERING_POLICY,
            DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND, DwmSetWindowAttribute,
        };
        let none: u32 = DWMWA_COLOR_NONE;
        let square = DWMWCP_DONOTROUND;
        let no_frame = DWMNCRP_DISABLED;
        // SAFETY: as in `move_to`; each value lives across its call and the sizes match.
        unsafe {
            DwmSetWindowAttribute(hwnd as HWND, DWMWA_BORDER_COLOR as u32, (&raw const none).cast(), 4);
            DwmSetWindowAttribute(hwnd as HWND, DWMWA_WINDOW_CORNER_PREFERENCE as u32, (&raw const square).cast(), 4);
            // No frame drawing at all: this also removes the thin shadow line around the window.
            DwmSetWindowAttribute(hwnd as HWND, DWMWA_NCRENDERING_POLICY as u32, (&raw const no_frame).cast(), 4);
        }
    }

    pub fn bring_to_front(hwnd: isize) {
        // SAFETY: as in `move_to`. The daemon allowed this process to take the foreground.
        unsafe {
            SetForegroundWindow(hwnd as HWND);
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use super::Point;
    pub fn bar_origin(_width: f32, _top_share: f32) -> Option<Point> {
        None
    }
    pub fn corner_origin(_size: f32, _margin: f32) -> Option<Point> {
        None
    }
    pub fn on_screen(_point: Point) -> bool {
        true
    }
    pub fn move_to(_hwnd: isize, _point: Point) {}
    pub fn position(_hwnd: isize) -> Option<Point> {
        None
    }
    pub fn bring_to_front(_hwnd: isize) {}
    pub fn frameless(_hwnd: isize) {}
}

pub use imp::*;
