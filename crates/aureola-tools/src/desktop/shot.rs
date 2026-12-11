//! A picture of a window, for what its controls don't tell: photos, charts, a canvas or a game, how
//! a design looks. `PrintWindow` with `PW_RENDERFULLCONTENT` draws the window even when others cover
//! it, and draws windows the GPU paints (which a plain copy of the screen gets black). The picture
//! is scaled down to at most [`MAX_WIDTH`] pixels wide and encoded as PNG.

use std::ffi::c_void;

use windows_sys::Win32::Foundation::{HWND, LPARAM, POINT, RECT};
use windows_sys::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CAPTUREBLT, CreateCompatibleBitmap, CreateCompatibleDC,
    DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, GetDIBits, GetMonitorInfoW, HDC, MONITOR_DEFAULTTONEAREST,
    MONITORINFO, MonitorFromPoint, ReleaseDC, SRCCOPY, SelectObject,
};
use windows_sys::Win32::Storage::Xps::PrintWindow;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetCursorPos, GetWindowDisplayAffinity, GetWindowRect, GetWindowThreadProcessId, IsWindowVisible,
    SetWindowDisplayAffinity, WDA_EXCLUDEFROMCAPTURE,
};

use crate::ToolError;

/// Pictures wider than this are scaled down (enough to see; fewer tokens).
pub const MAX_WIDTH: u32 = 1280;
const PW_RENDERFULLCONTENT: u32 = 2;

/// A picture of a window, and where it is on the screen.
pub struct Shot {
    pub png: Vec<u8>,
    /// The window's top-left corner on the screen (physical pixels).
    pub left: i32,
    pub top: i32,
    /// Screen pixels per picture pixel (1 unless the window was wider than [`MAX_WIDTH`]).
    pub scale: f64,
}

/// The window `hwnd` as a PNG.
pub fn window_png(hwnd: isize) -> Result<Vec<u8>, ToolError> {
    window_shot(hwnd).map(|shot| shot.png)
}

/// The window `hwnd` as a PNG, with where it is: a point in the picture is on the screen at
/// `left + x * scale`, `top + y * scale`.
pub fn window_shot(hwnd: isize) -> Result<Shot, ToolError> {
    let (left, top, width, height, bgra) = capture(hwnd)?;
    let (new_width, new_height, rgb) = shrink(width, height, &bgra, MAX_WIDTH);
    let png = encode_png(new_width, new_height, &rgb)?;
    Ok(Shot { png, left, top, scale: f64::from(width) / f64::from(new_width) })
}

/// The whole monitor under the mouse as a PNG, at most `max_width` wide, with where it is. Aureola's own
/// windows are left out of it (made invisible to captures for that instant): it shows what is behind.
pub fn monitor_shot(max_width: u32) -> Result<Shot, ToolError> {
    let fail = |what: &str| ToolError(format!("could not take a picture of the screen ({what})"));
    // SAFETY: plain Win32 calls; every object made here is released below.
    let rect = unsafe {
        let mut point = POINT { x: 0, y: 0 };
        GetCursorPos(&raw mut point);
        let monitor = MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST);
        let mut info: MONITORINFO = std::mem::zeroed();
        info.cbSize = size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(monitor, &raw mut info) == 0 {
            return Err(fail("no monitor"));
        }
        info.rcMonitor
    };
    let (width, height) = (rect.right - rect.left, rect.bottom - rect.top);
    if width <= 0 || height <= 0 || width > 16_384 || height > 16_384 {
        return Err(fail("the monitor has no size"));
    }
    let hidden = hide_own_windows();
    if !hidden.is_empty() {
        // The compositor drops them from captures from its next frame on.
        std::thread::sleep(std::time::Duration::from_millis(80));
    }
    // SAFETY: as above.
    let pixels = unsafe {
        let screen = GetDC(std::ptr::null_mut());
        let memory = CreateCompatibleDC(screen);
        let bitmap = CreateCompatibleBitmap(screen, width, height);
        let previous = SelectObject(memory, bitmap);
        let copied = BitBlt(memory, 0, 0, width, height, screen, rect.left, rect.top, SRCCOPY | CAPTUREBLT) != 0;
        SelectObject(memory, previous);
        let pixels = read_bitmap(memory, bitmap, width, height);
        DeleteObject(bitmap);
        DeleteDC(memory);
        ReleaseDC(std::ptr::null_mut(), screen);
        copied.then_some(pixels).flatten()
    };
    for (hwnd, affinity) in hidden {
        // SAFETY: the window's own setting, put back as it was.
        unsafe { SetWindowDisplayAffinity(hwnd, affinity) };
    }
    let bgra = pixels.ok_or_else(|| fail("Windows did not copy it"))?;
    let (new_width, new_height, rgb) = shrink(width as u32, height as u32, &bgra, max_width);
    let png = encode_png(new_width, new_height, &rgb)?;
    Ok(Shot { png, left: rect.left, top: rect.top, scale: f64::from(width as u32) / f64::from(new_width) })
}

/// This process's visible top-level windows made invisible to captures, with what each had before.
fn hide_own_windows() -> Vec<(HWND, u32)> {
    unsafe extern "system" fn each(hwnd: HWND, found: LPARAM) -> i32 {
        // SAFETY: `found` is the Vec passed to EnumWindows below, alive for the whole call.
        unsafe {
            let mut pid = 0;
            GetWindowThreadProcessId(hwnd, &raw mut pid);
            if pid == std::process::id() && IsWindowVisible(hwnd) != 0 {
                (*(found as *mut Vec<HWND>)).push(hwnd);
            }
        }
        1
    }
    let mut windows: Vec<HWND> = Vec::new();
    // SAFETY: the callback only reads the windows and pushes into `windows`.
    unsafe { EnumWindows(Some(each), (&raw mut windows) as LPARAM) };
    windows
        .into_iter()
        .filter_map(|hwnd| {
            let mut before = 0;
            // SAFETY: plain calls on this process's own windows.
            unsafe {
                GetWindowDisplayAffinity(hwnd, &raw mut before);
                (SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE) != 0).then_some((hwnd, before))
            }
        })
        .collect()
}

/// The pixels of `bitmap` (selected out of any DC), top row first, BGRA.
unsafe fn read_bitmap(
    dc: HDC,
    bitmap: windows_sys::Win32::Graphics::Gdi::HBITMAP,
    width: i32,
    height: i32,
) -> Option<Vec<u8>> {
    // SAFETY: the caller owns both objects; the buffer is the size GetDIBits writes.
    unsafe {
        let mut info: BITMAPINFO = std::mem::zeroed();
        info.bmiHeader = BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            ..std::mem::zeroed()
        };
        let mut pixels = vec![0u8; width as usize * height as usize * 4];
        let rows = GetDIBits(
            dc,
            bitmap,
            0,
            height as u32,
            pixels.as_mut_ptr().cast::<c_void>(),
            &raw mut info,
            DIB_RGB_COLORS,
        );
        (rows != 0).then_some(pixels)
    }
}

/// Where the window is (left, top), its size, and its pixels, top row first, 4 bytes each (blue,
/// green, red, unused).
fn capture(hwnd: isize) -> Result<(i32, i32, u32, u32, Vec<u8>), ToolError> {
    let fail = |what: &str| ToolError(format!("could not take a picture of the window ({what})"));
    let hwnd = hwnd as HWND;
    let mut rect = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    // SAFETY: plain Win32 calls on a window handle; every object made here is released below.
    unsafe {
        if GetWindowRect(hwnd, &raw mut rect) == 0 {
            return Err(fail("no such window"));
        }
        let (width, height) = (rect.right - rect.left, rect.bottom - rect.top);
        if width <= 0 || height <= 0 || width > 16_384 || height > 16_384 {
            return Err(fail("the window has no size"));
        }
        let screen = GetDC(std::ptr::null_mut());
        let memory = CreateCompatibleDC(screen);
        let bitmap = CreateCompatibleBitmap(screen, width, height);
        let previous = SelectObject(memory, bitmap);
        let drawn = PrintWindow(hwnd, memory, PW_RENDERFULLCONTENT) != 0;
        let mut info: BITMAPINFO = std::mem::zeroed();
        info.bmiHeader = BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            ..std::mem::zeroed()
        };
        let mut pixels = vec![0u8; width as usize * height as usize * 4];
        SelectObject(memory, previous);
        let rows = GetDIBits(
            memory,
            bitmap,
            0,
            height as u32,
            pixels.as_mut_ptr().cast::<c_void>(),
            &raw mut info,
            DIB_RGB_COLORS,
        );
        DeleteObject(bitmap);
        DeleteDC(memory);
        ReleaseDC(std::ptr::null_mut(), screen);
        if !drawn || rows == 0 {
            return Err(fail("Windows did not draw it"));
        }
        Ok((rect.left, rect.top, width as u32, height as u32, pixels))
    }
}

/// Scales `bgra` down to at most `max_width` wide (each new pixel is the average of the ones it
/// covers), as RGB.
pub(crate) fn shrink(width: u32, height: u32, bgra: &[u8], max_width: u32) -> (u32, u32, Vec<u8>) {
    let factor = (f64::from(width) / f64::from(max_width)).max(1.0);
    let new_width = ((f64::from(width) / factor).round() as u32).max(1);
    let new_height = ((f64::from(height) / factor).round() as u32).max(1);
    let mut rgb = Vec::with_capacity(new_width as usize * new_height as usize * 3);
    for y in 0..new_height {
        let y0 = (f64::from(y) * factor) as u32;
        let y1 = ((f64::from(y + 1) * factor) as u32).clamp(y0 + 1, height);
        for x in 0..new_width {
            let x0 = (f64::from(x) * factor) as u32;
            let x1 = ((f64::from(x + 1) * factor) as u32).clamp(x0 + 1, width);
            let mut sum = [0u32; 3];
            for sy in y0..y1 {
                for sx in x0..x1 {
                    let at = (sy as usize * width as usize + sx as usize) * 4;
                    sum[0] += u32::from(bgra[at + 2]);
                    sum[1] += u32::from(bgra[at + 1]);
                    sum[2] += u32::from(bgra[at]);
                }
            }
            let count = (y1 - y0) * (x1 - x0);
            // 5 bits a channel: the same to read, and soft gradients compress several times better.
            rgb.extend(sum.map(|channel| (channel / count) as u8 & 0xF8));
        }
    }
    (new_width, new_height, rgb)
}

pub(crate) fn encode_png(width: u32, height: u32, rgb: &[u8]) -> Result<Vec<u8>, ToolError> {
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, width, height);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_compression(png::Compression::High);
    let mut writer = encoder.write_header().map_err(|e| ToolError(format!("could not encode the picture: {e}")))?;
    writer.write_image_data(rgb).map_err(|e| ToolError(format!("could not encode the picture: {e}")))?;
    writer.finish().map_err(|e| ToolError(format!("could not encode the picture: {e}")))?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shrinking_averages_and_keeps_the_shape() {
        // 4×2, left half black, right half white, as BGRA.
        let mut bgra = Vec::new();
        for _ in 0..2 {
            for x in 0..4 {
                let v = if x < 2 { 0 } else { 255 };
                bgra.extend([v, v, v, 0]);
            }
        }
        let (w, h, rgb) = shrink(4, 2, &bgra, 2);
        assert_eq!((w, h), (2, 1));
        assert_eq!(rgb, vec![0, 0, 0, 248, 248, 248]);
        let (w, h, rgb) = shrink(4, 2, &bgra, 1280);
        assert_eq!((w, h, rgb.len()), (4, 2, 24), "small pictures stay as they are");
    }

    #[test]
    fn red_is_red() {
        let (_, _, rgb) = shrink(1, 1, &[0, 0, 255, 0], 1280);
        assert_eq!(rgb, vec![248, 0, 0], "BGRA becomes RGB");
    }

    #[test]
    fn pictures_are_png() {
        let png = encode_png(2, 1, &[255, 0, 0, 0, 0, 255]).unwrap();
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
    }

    #[test]
    #[ignore = "takes a picture of the real screen: run by hand"]
    fn a_real_screen() {
        let shot = monitor_shot(1920).unwrap();
        let out = std::env::temp_dir().join("aureola-shot-screen.png");
        std::fs::write(&out, &shot.png).unwrap();
        println!("{} bytes at ({}, {}) scale {}: {}", shot.png.len(), shot.left, shot.top, shot.scale, out.display());
    }

    #[test]
    #[ignore = "takes a picture of a real program's window: run by hand"]
    fn a_real_program() {
        let pid: u32 =
            std::env::var("AUREOLA_SHOT_PID").expect("AUREOLA_SHOT_PID: the program to take").parse().unwrap();
        let hwnd = crate::desktop::window_of(pid).expect("that program has no window");
        let shot = window_shot(hwnd).unwrap();
        let out = std::env::temp_dir().join("aureola-shot-program.png");
        std::fs::write(&out, &shot.png).unwrap();
        println!("{} bytes at ({}, {}) scale {}: {}", shot.png.len(), shot.left, shot.top, shot.scale, out.display());
    }

    #[test]
    #[ignore = "takes a picture of a real window: run by hand"]
    fn a_real_window() {
        let hwnd: isize =
            std::env::var("AUREOLA_SHOT_HWND").expect("AUREOLA_SHOT_HWND: the window to take").parse().unwrap();
        let png = window_png(hwnd).unwrap();
        let out = std::env::temp_dir().join("aureola-shot-test.png");
        std::fs::write(&out, &png).unwrap();
        println!("{} bytes: {}", png.len(), out.display());
    }
}
