//! Reading from the console without blocking the async runtime, and reading secrets without
//! showing them.

use std::io::{BufRead, Write};

/// Prints `prompt` and reads one line. `None` at end of input (Ctrl+Z, closed pipe).
pub async fn read_line(prompt: &str) -> std::io::Result<Option<String>> {
    print!("{prompt}");
    std::io::stdout().flush()?;
    tokio::task::spawn_blocking(|| {
        let mut line = String::new();
        let read = std::io::stdin().lock().read_line(&mut line)?;
        Ok((read > 0).then(|| line.trim_end_matches(['\r', '\n']).to_string()))
    })
    .await
    .map_err(std::io::Error::other)?
}

/// Like [`read_line`], but what is typed (or pasted) is not shown on screen.
pub fn read_secret(prompt: &str) -> std::io::Result<String> {
    print!("{prompt}");
    std::io::stdout().flush()?;
    let _echo = EchoOff::new();
    let mut line = String::new();
    std::io::stdin().lock().read_line(&mut line)?;
    println!();
    Ok(line.trim().to_string())
}

/// `y`, `yes`, `s`, `sim` → true.
pub fn is_yes(answer: &str) -> bool {
    matches!(answer.trim().to_lowercase().as_str(), "y" | "yes" | "s" | "sim")
}

/// Turns console echo off until dropped (Windows console only; elsewhere does nothing).
struct EchoOff {
    #[cfg(windows)]
    restore: Option<(windows_sys::Win32::Foundation::HANDLE, u32)>,
}

#[cfg(windows)]
impl EchoOff {
    fn new() -> Self {
        use windows_sys::Win32::System::Console::{
            ENABLE_ECHO_INPUT, GetConsoleMode, GetStdHandle, STD_INPUT_HANDLE, SetConsoleMode,
        };
        // SAFETY: plain console calls on our own standard input handle.
        unsafe {
            let handle = GetStdHandle(STD_INPUT_HANDLE);
            let mut mode = 0;
            if GetConsoleMode(handle, &mut mode) == 0 {
                return Self { restore: None };
            }
            SetConsoleMode(handle, mode & !ENABLE_ECHO_INPUT);
            Self { restore: Some((handle, mode)) }
        }
    }
}

#[cfg(windows)]
impl Drop for EchoOff {
    fn drop(&mut self) {
        if let Some((handle, mode)) = self.restore {
            // SAFETY: restores the mode read in `new` on the same handle.
            unsafe {
                windows_sys::Win32::System::Console::SetConsoleMode(handle, mode);
            }
        }
    }
}

#[cfg(not(windows))]
impl EchoOff {
    fn new() -> Self {
        Self {}
    }
}
