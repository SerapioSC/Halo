//! Tailscale carries the phone app to your phone: a private network of your own devices. Aureola
//! asks it to serve the app at this PC's private HTTPS address (`tailscale serve`), and reads
//! that address to show it (with a QR code) in the window.

use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;

/// Where the phone app can be reached from.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Net {
    #[default]
    Checking,
    /// Tailscale is not installed on this PC.
    Missing,
    /// Installed, but not signed in (or turned off).
    SignedOut,
    /// Signed in, but the tailnet does not allow HTTPS addresses yet: this link turns it on.
    NeedsHttps(Option<String>),
    /// The app's address.
    Ready(String),
    Failed(String),
}

/// Looks at Tailscale, and asks it to serve the app if it doesn't yet.
pub fn check(port: u16) -> Net {
    let Some(exe) = exe() else { return Net::Missing };
    let status = match run(&exe, &["status", "--json"], Duration::from_secs(10)) {
        Ok((_, out)) => out,
        Err(e) => return Net::Failed(e),
    };
    let Ok(status) = serde_json::from_str::<Value>(&status) else { return Net::SignedOut };
    if status["BackendState"].as_str() != Some("Running") {
        return Net::SignedOut;
    }
    let Some(host) = status["Self"]["DNSName"].as_str().map(|h| h.trim_end_matches('.').to_string()) else {
        return Net::Failed("Tailscale não disse o nome deste PC".into());
    };
    if host.is_empty() {
        return Net::Failed("Tailscale não disse o nome deste PC".into());
    }
    let url = format!("https://{host}/");
    if serving(&exe, port) {
        return Net::Ready(url);
    }
    // Serve the app at https://<this PC>/ (kept by Tailscale across restarts). If HTTPS is off in
    // the tailnet, Tailscale prints a link to turn it on and waits: it is stopped after a while.
    let target = format!("http://127.0.0.1:{port}");
    match run(&exe, &["serve", "--bg", &target], Duration::from_secs(20)) {
        Ok((true, _)) if serving(&exe, port) => Net::Ready(url),
        Ok((_, out)) | Err(out) => {
            tracing::info!(out, "phone: tailscale serve");
            match link(&out) {
                Some(link) => Net::NeedsHttps(Some(link)),
                None if out.to_ascii_lowercase().contains("https") => Net::NeedsHttps(None),
                None => Net::Failed(out.lines().next().unwrap_or("tailscale serve").to_string()),
            }
        }
    }
}

/// Whether Tailscale already serves the app.
fn serving(exe: &PathBuf, port: u16) -> bool {
    run(exe, &["serve", "status", "--json"], Duration::from_secs(10))
        .is_ok_and(|(_, out)| out.contains(&format!("127.0.0.1:{port}")) || out.contains(&format!("localhost:{port}")))
}

/// The first login.tailscale.com link in Tailscale's words.
fn link(text: &str) -> Option<String> {
    text.split_whitespace().find(|w| w.starts_with("https://login.tailscale.com/")).map(str::to_string)
}

fn exe() -> Option<PathBuf> {
    let mut places = Vec::new();
    for var in ["ProgramFiles", "ProgramW6432", "ProgramFiles(x86)"] {
        if let Some(dir) = std::env::var_os(var) {
            places.push(PathBuf::from(dir).join("Tailscale").join("tailscale.exe"));
        }
    }
    places.into_iter().find(|p| p.is_file())
}

/// Runs Tailscale's command line, hidden; stopped after `limit`. Its words (output and errors).
fn run(exe: &PathBuf, args: &[&str], limit: Duration) -> Result<(bool, String), String> {
    let mut command = Command::new(exe);
    command.args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = command.spawn().map_err(|e| format!("tailscale: {e}"))?;
    // Read as it comes, so a command that waits still shows what it said.
    let mut out = child.stdout.take();
    let mut err = child.stderr.take();
    let reader = std::thread::spawn(move || {
        use std::io::Read;
        let mut text = String::new();
        if let Some(out) = out.as_mut() {
            let _ = out.read_to_string(&mut text);
        }
        if let Some(err) = err.as_mut() {
            let _ = err.read_to_string(&mut text);
        }
        text
    });
    let started = Instant::now();
    let ok = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status.success(),
            Ok(None) if started.elapsed() < limit => std::thread::sleep(Duration::from_millis(100)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break false;
            }
        }
    };
    let text = reader.join().unwrap_or_default();
    Ok((ok, text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_link_to_turn_https_on_is_found() {
        let said = "Serve is not enabled on your tailnet.\nTo enable, visit:\n\n         https://login.tailscale.com/f/serve?node=abc123\n";
        assert_eq!(link(said).as_deref(), Some("https://login.tailscale.com/f/serve?node=abc123"));
        assert_eq!(link("nothing here"), None);
    }
}
