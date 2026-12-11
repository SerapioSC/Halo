//! Pages on this PC: a project's `index.html`, a PDF, an image. Aureola's browser opens them from a
//! path ("C:\code\site\index.html") or a `file:///` address, but only kinds of file a browser shows
//! (never a program: those would only download, and the download guard stops them anyway).

use std::path::{Path, PathBuf};

/// What a browser shows as a page.
const VIEWABLE: &[&str] = &[
    "html", "htm", "xhtml", "svg", "pdf", "txt", "md", "json", "xml", "csv", "log", "png", "jpg", "jpeg", "gif",
    "webp", "bmp", "ico", "avif", "mp4", "webm", "mp3", "wav", "ogg",
];

/// A local page's `file:///` address. `Ok(None)`: not a local path at all (a web address, a
/// search); `Err`: a local path that can't be opened, and why.
pub fn file_url(text: &str) -> Result<Option<String>, String> {
    let text = text.trim().trim_matches('"');
    let Some(path) = as_path(text) else { return Ok(None) };
    let path = if path.is_dir() {
        let index = path.join("index.html");
        if !index.is_file() {
            return Err(format!("{} is a folder without an index.html; give the page's file", path.display()));
        }
        index
    } else {
        path
    };
    if !path.is_file() {
        return Err(format!("{} does not exist", path.display()));
    }
    let extension = path.extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase();
    if !VIEWABLE.contains(&extension.as_str()) {
        return Err(format!(
            "{} is not a page Aureola's browser shows (pages, PDFs, images, text); read it with read_file instead",
            path.display()
        ));
    }
    Ok(Some(to_url(&path)))
}

/// "C:\x", "C:/x", "\\server\share\x" or "file:///C:/x" as a path; anything else is not local.
fn as_path(text: &str) -> Option<PathBuf> {
    let lower = text.to_ascii_lowercase();
    if let Some(rest) = lower.strip_prefix("file:") {
        let rest = &text[text.len() - rest.len()..];
        let rest = rest.trim_start_matches('/');
        let decoded = decode(rest);
        // file:///C:/x → C:/x; file://server/share/x → \\server\share\x
        let path = if decoded.as_bytes().get(1) == Some(&b':') { decoded } else { format!(r"\\{decoded}") };
        return Some(PathBuf::from(path.replace('/', "\\")));
    }
    let bytes = text.as_bytes();
    let drive =
        bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && matches!(bytes[2], b'\\' | b'/');
    if drive || text.starts_with(r"\\") {
        return Some(PathBuf::from(text.replace('/', "\\")));
    }
    None
}

/// The `file:///` address of a path, with what an address can't hold percent-encoded.
fn to_url(path: &Path) -> String {
    let path = path.to_string_lossy().replace('\\', "/");
    let (prefix, path) = match path.strip_prefix("//") {
        Some(unc) => ("file://", unc.to_string()),
        None => ("file:///", path),
    };
    let mut out = String::from(prefix);
    for byte in path.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'/' | b':' | b'-' | b'_' | b'.' | b'~' | b'(' | b')' | b'!' => {
                out.push(byte as char)
            }
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

/// Undoes percent-encoding (bad sequences are kept as they are).
fn decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let Some(hex) = text.get(i + 1..i + 3)
            && let Ok(value) = u8::from_str_radix(hex, 16)
        {
            out.push(value);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_project_page_opens_from_its_path_its_folder_or_its_address() {
        let dir = tempfile::tempdir().unwrap();
        let site = dir.path().join("meu jogo ção");
        std::fs::create_dir(&site).unwrap();
        std::fs::write(site.join("index.html"), "<h1>oi</h1>").unwrap();
        let page = site.join("index.html");

        let url = file_url(&page.display().to_string()).unwrap().unwrap();
        assert!(url.starts_with("file:///") && url.ends_with("/meu%20jogo%20%C3%A7%C3%A3o/index.html"), "{url}");
        assert_eq!(
            file_url(&format!("\"{}\"", site.display())).unwrap().as_deref(),
            Some(url.as_str()),
            "a folder: its index.html"
        );
        assert_eq!(file_url(&url).unwrap().as_deref(), Some(url.as_str()), "its own address round-trips");
        assert_eq!(file_url(&page.display().to_string().replace('\\', "/")).unwrap().as_deref(), Some(url.as_str()));
    }

    #[test]
    fn programs_missing_files_and_web_addresses_are_not_local_pages() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("setup.exe"), "MZ").unwrap();
        assert!(file_url(&dir.path().join("setup.exe").display().to_string()).unwrap_err().contains("not a page"));
        assert!(file_url(&dir.path().join("nope.html").display().to_string()).unwrap_err().contains("does not exist"));
        assert!(file_url(&dir.path().display().to_string()).unwrap_err().contains("without an index.html"));
        assert_eq!(file_url("https://meta.ai").unwrap(), None);
        assert_eq!(file_url("meta.ai").unwrap(), None);
        assert_eq!(file_url("como fazer bolo").unwrap(), None);
    }
}
