//! Small helpers shared by the tools: paths, wildcards, sizes, dates, truncation.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// Turns what the model wrote into a real path: strips quotes, expands `~` and `%VAR%`, uses
/// backslashes, and makes relative paths start at the user's profile folder.
pub fn resolve_path(input: &str, home: &Path) -> PathBuf {
    let trimmed = input.trim().trim_matches('"');
    let expanded = expand_env(trimmed);
    // Windows takes either slash; one kind reads better in results.
    #[cfg(windows)]
    let expanded = expanded.replace('/', "\\");
    let path = if expanded == "~" {
        home.to_path_buf()
    } else if let Some(rest) = expanded.strip_prefix("~/").or_else(|| expanded.strip_prefix("~\\")) {
        home.join(rest)
    } else {
        PathBuf::from(&expanded)
    };
    if path.is_absolute() { path } else { home.join(path) }
}

/// Expands `%NAME%` from the environment; unknown names stay as written.
fn expand_env(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find('%') {
        let after = &rest[start + 1..];
        let Some(len) = after.find('%') else { break };
        let name = &after[..len];
        out.push_str(&rest[..start]);
        match std::env::var(name) {
            Ok(value) if !name.is_empty() => out.push_str(&value),
            _ => out.push_str(&rest[start..start + len + 2]),
        }
        rest = &after[len + 1..];
    }
    out.push_str(rest);
    out
}

/// Case-insensitive wildcard match (`*` any run, `?` one character). `;` separates alternatives:
/// `*.jpg;*.png`.
pub fn wildcard_match(pattern: &str, name: &str) -> bool {
    let name: Vec<char> = name.to_lowercase().chars().collect();
    pattern.split(';').map(str::trim).filter(|p| !p.is_empty()).any(|p| {
        let p: Vec<char> = p.to_lowercase().chars().collect();
        matches(&p, &name)
    })
}

fn matches(pattern: &[char], name: &[char]) -> bool {
    // Iterative glob with backtracking on the last `*`.
    let (mut p, mut n) = (0, 0);
    let (mut star, mut mark) = (None, 0);
    while n < name.len() {
        if p < pattern.len() && (pattern[p] == '?' || pattern[p] == name[n]) {
            p += 1;
            n += 1;
        } else if p < pattern.len() && pattern[p] == '*' {
            star = Some(p);
            mark = n;
            p += 1;
        } else if let Some(s) = star {
            p = s + 1;
            mark += 1;
            n = mark;
        } else {
            return false;
        }
    }
    pattern[p..].iter().all(|&c| c == '*')
}

/// `1536` → `"1.5 KB"`.
pub fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 { format!("{bytes} B") } else { format!("{value:.1} {}", UNITS[unit]) }
}

/// Modification time as `YYYY-MM-DDTHH:MMZ`, or `None` when Windows does not say.
pub fn modified(meta: &std::fs::Metadata) -> Option<String> {
    meta.modified().ok().map(aureola_core::time::utc_datetime)
}

pub fn now_utc() -> String {
    aureola_core::time::utc_datetime(SystemTime::now())
}

/// Keeps at most `max` bytes of `text` (on a character boundary): the head and the tail, with a
/// note in the middle saying how much was cut.
pub fn clip(text: &str, max: usize) -> (String, bool) {
    if text.len() <= max {
        return (text.to_string(), false);
    }
    let head_end = floor_boundary(text, max * 2 / 3);
    let tail_start = ceil_boundary(text, text.len() - (max - head_end));
    let cut = tail_start - head_end;
    (format!("{}\n[… {cut} bytes cut …]\n{}", &text[..head_end], &text[tail_start..]), true)
}

fn floor_boundary(text: &str, mut i: usize) -> usize {
    while !text.is_char_boundary(i) {
        i -= 1;
    }
    i
}

fn ceil_boundary(text: &str, mut i: usize) -> usize {
    while !text.is_char_boundary(i) {
        i += 1;
    }
    i
}

/// True when the bytes look like a binary file (a NUL in the first 8 KB).
pub fn looks_binary(bytes: &[u8]) -> bool {
    bytes.iter().take(8 * 1024).any(|&b| b == 0)
}

/// Standard base64 (with padding), for pictures sent to the model.
pub fn base64(bytes: &[u8]) -> String {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = (u32::from(chunk[0]) << 16)
            | (u32::from(chunk.get(1).copied().unwrap_or(0)) << 8)
            | u32::from(chunk.get(2).copied().unwrap_or(0));
        out.push(ABC[(n >> 18) as usize & 63] as char);
        out.push(ABC[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 { ABC[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if chunk.len() > 2 { ABC[n as usize & 63] as char } else { '=' });
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn base64_matches_the_standard() {
        assert_eq!(super::base64(b""), "");
        assert_eq!(super::base64(b"f"), "Zg==");
        assert_eq!(super::base64(b"fo"), "Zm8=");
        assert_eq!(super::base64(b"foo"), "Zm9v");
        assert_eq!(super::base64(b"foobar"), "Zm9vYmFy");
        assert_eq!(super::base64(&[0xff, 0xfe, 0xfd]), "//79");
    }

    use super::*;

    #[test]
    fn paths_resolve_against_home() {
        let home = Path::new(r"C:\Users\me");
        assert_eq!(resolve_path("Downloads", home), Path::new(r"C:\Users\me\Downloads"));
        assert_eq!(resolve_path("~", home), home);
        assert_eq!(resolve_path(r"~\Desktop", home), Path::new(r"C:\Users\me\Desktop"));
        assert_eq!(resolve_path(r#""D:\Games""#, home), Path::new(r"D:\Games"));
        assert_eq!(resolve_path("%AUREOLA_NO_SUCH_VAR%", home), Path::new(r"C:\Users\me\%AUREOLA_NO_SUCH_VAR%"));
    }

    #[test]
    fn wildcards() {
        assert!(wildcard_match("*.PDF", "Relatório.pdf"));
        assert!(wildcard_match("*.jpg; *.png", "a.png"));
        assert!(wildcard_match("img_??.*", "IMG_01.jpeg"));
        assert!(!wildcard_match("img_??.*", "img_1.jpeg"));
        assert!(wildcard_match("*", "anything"));
        assert!(wildcard_match("*report*", "2026-report-final.docx"));
        assert!(!wildcard_match("*.pdf", "pdf.txt"));
    }

    #[test]
    fn sizes() {
        assert_eq!(human_size(512), "512 B");
        assert_eq!(human_size(1536), "1.5 KB");
        assert_eq!(human_size(3 * 1024 * 1024 * 1024), "3.0 GB");
    }

    #[test]
    fn clipping_keeps_head_and_tail_on_char_boundaries() {
        let text = "á".repeat(1000);
        let (clipped, cut) = clip(&text, 300);
        assert!(cut);
        assert!(clipped.starts_with('á') && clipped.ends_with('á'));
        assert!(clipped.contains("bytes cut"));
        assert_eq!(clip("short", 300), ("short".to_string(), false));
    }
}
