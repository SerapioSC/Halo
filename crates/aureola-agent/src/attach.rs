//! Files the user attaches to a message: what of each goes to the model.
//!
//! - Pictures (png, jpeg, webp) and PDFs: the file itself (Gemini reads both).
//! - Text and code (up to [`MAX_TEXT`]): its text.
//! - Anything else, or too big: its path, for Aureola's own tools.

use std::path::Path;

use aureola_gemini::Part;

/// A picture or PDF bigger than this goes as its path only (Gemini takes 20 MB per request).
pub const MAX_INLINE: u64 = 15 * 1024 * 1024;
/// A text file bigger than this goes as its path only.
pub const MAX_TEXT: u64 = 200 * 1024;

const TEXT: [&str; 34] = [
    "txt", "md", "csv", "tsv", "json", "jsonl", "log", "rs", "py", "js", "ts", "tsx", "jsx", "html", "css", "xml",
    "yaml", "yml", "toml", "ini", "cfg", "conf", "c", "cpp", "h", "hpp", "java", "cs", "go", "sh", "ps1", "bat", "sql",
    "kt",
];

/// The MIME type of a file the model can read as it is.
pub fn inline_type(path: &Path) -> Option<&'static str> {
    let extension = path.extension()?.to_str()?.to_ascii_lowercase();
    Some(match extension.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "pdf" => "application/pdf",
        _ => return None,
    })
}

fn size(bytes: u64) -> String {
    match bytes {
        b if b >= 1024 * 1024 => format!("{:.1} MB", b as f64 / (1024.0 * 1024.0)),
        b if b >= 1024 => format!("{} KB", b / 1024),
        b => format!("{b} bytes"),
    }
}

/// The parts that carry these files to the model, one or two per file, in order.
pub fn parts(paths: &[String]) -> Vec<Part> {
    let mut parts = Vec::new();
    for path in paths {
        let file = Path::new(path);
        let Some(meta) = std::fs::metadata(file).ok().filter(|m| m.is_file()) else {
            parts.push(Part::text(format!("[attached file: {path} — it was not found]")));
            continue;
        };
        let bytes = meta.len();
        if let Some(mime) = inline_type(file).filter(|_| bytes <= MAX_INLINE)
            && let Ok(data) = std::fs::read(file)
        {
            parts.push(Part::text(format!("[attached file: {path}]")));
            // Gemini's inline data (a user turn's blob takes no name: the line above names it).
            let mut part = Part::default();
            part.other.insert(
                "inlineData".into(),
                serde_json::json!({ "mimeType": mime, "data": aureola_tools::util::base64(&data) }),
            );
            parts.push(part);
            continue;
        }
        let textual =
            file.extension().and_then(|e| e.to_str()).is_some_and(|e| TEXT.contains(&e.to_ascii_lowercase().as_str()));
        if textual
            && bytes <= MAX_TEXT
            && let Ok(text) = std::fs::read_to_string(file)
            && !text.contains('\0')
        {
            parts.push(Part::text(format!("[attached file: {path}]\n```\n{}\n```", text.trim_end())));
            continue;
        }
        parts.push(Part::text(format!(
            "[attached file: {path} ({}) — not shown here; open it with your tools if you need what is in it]",
            size(bytes)
        )));
    }
    parts
}

/// The names shown in the user's bubble.
pub fn names(paths: &[String]) -> Vec<String> {
    paths
        .iter()
        .map(|p| Path::new(p).file_name().map_or_else(|| p.clone(), |n| n.to_string_lossy().into_owned()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_kind_of_file_goes_its_own_way() {
        let dir = tempfile::tempdir().unwrap();
        let path = |name: &str| dir.path().join(name).display().to_string();
        std::fs::write(dir.path().join("erro.png"), [0x89, b'P', b'N', b'G']).unwrap();
        std::fs::write(dir.path().join("main.rs"), "fn main() {}\n").unwrap();
        std::fs::write(dir.path().join("planilha.xlsx"), vec![0u8; 3000]).unwrap();
        let files = vec![path("erro.png"), path("main.rs"), path("planilha.xlsx"), path("sumiu.txt")];
        let parts = parts(&files);
        assert_eq!(parts.len(), 5);
        assert!(parts[0].text.as_deref().unwrap().ends_with("erro.png]"));
        assert_eq!(parts[1].other["inlineData"]["mimeType"], "image/png");
        assert_eq!(parts[1].other["inlineData"]["data"], "iVBORw==");
        assert!(parts[1].other["inlineData"].get("displayName").is_none());
        assert!(parts[2].text.as_deref().unwrap().contains("```\nfn main() {}\n```"));
        assert!(parts[3].text.as_deref().unwrap().contains("planilha.xlsx (2 KB) — not shown here"));
        assert!(parts[4].text.as_deref().unwrap().contains("it was not found"));
        assert_eq!(names(&files)[0], "erro.png");
    }
}
