//! The download guard. A download the user starts in the panel is theirs and goes where the browser
//! puts it. One Aureola starts (a click it made, a page it opened, a helper's tab) is different:
//! - programs and scripts (`.exe`, `.msi`, `.bat`, `.ps1`…) are refused: Aureola never brings in
//!   something that runs; the user can download it themselves if they trust it;
//! - anything else lands in a folder of its own, `Downloads\Aureola`, never over an existing file.

use std::path::{Path, PathBuf};
use std::time::Duration;

/// A download that starts this soon after Aureola acted in a tab is Aureola's.
pub const AUREOLA_WINDOW: Duration = Duration::from_secs(8);

/// File types that run, or open something that runs, when double-clicked.
const PROGRAMS: &[&str] = &[
    "exe",
    "msi",
    "msix",
    "msixbundle",
    "appx",
    "appxbundle",
    "appinstaller",
    "application",
    "bat",
    "cmd",
    "com",
    "scr",
    "pif",
    "cpl",
    "dll",
    "sys",
    "drv",
    "ocx",
    "ps1",
    "psm1",
    "psd1",
    "ps1xml",
    "psc1",
    "vbs",
    "vbe",
    "js",
    "jse",
    "wsf",
    "wsh",
    "wsc",
    "hta",
    "lnk",
    "url",
    "scf",
    "reg",
    "inf",
    "msp",
    "mst",
    "jar",
    "chm",
    "gadget",
    "iso",
    "img",
    "vhd",
    "vhdx",
    "docm",
    "xlsm",
    "pptm",
    "xll",
    "settingcontent-ms",
    "library-ms",
];

/// Whether `file` is a program or a script (by its extension, the way Windows decides).
pub fn is_program(file: &str) -> bool {
    let name = file.trim().trim_end_matches(['.', ' ']).to_ascii_lowercase();
    PROGRAMS.iter().any(|ext| name.strip_suffix(ext).is_some_and(|rest| rest.ends_with('.')))
}

/// The file's name, from the path the browser proposed (or the address, without one).
pub fn file_name(proposed: &str, url: &str) -> String {
    let from_path = Path::new(proposed).file_name().and_then(|n| n.to_str()).unwrap_or_default();
    let name = if from_path.is_empty() {
        url.split(['?', '#']).next().unwrap_or_default().rsplit('/').next().unwrap_or_default()
    } else {
        from_path
    };
    let clean: String =
        name.chars().filter(|c| !matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')).collect();
    let clean = clean.trim().trim_start_matches('.').to_string();
    if clean.is_empty() { "download".into() } else { clean }
}

/// The folder Aureola's downloads go to: `Downloads\Aureola` (in debug builds, `AUREOLA_DEV_DOWNLOADS` when
/// set, so tests stay out of the real Downloads).
pub fn folder() -> PathBuf {
    if cfg!(debug_assertions)
        && let Some(dir) = std::env::var_os("AUREOLA_DEV_DOWNLOADS")
    {
        return PathBuf::from(dir);
    }
    dirs::download_dir()
        .or_else(|| dirs::home_dir().map(|home| home.join("Downloads")))
        .unwrap_or_else(|| PathBuf::from("."))
        .join("Aureola")
}

/// Where `file` goes in `folder`: its own name, or "name (2).ext" and so on when that is taken.
pub fn free_path(folder: &Path, file: &str) -> PathBuf {
    let first = folder.join(file);
    if !first.exists() {
        return first;
    }
    let (stem, ext) = match file.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => (stem, format!(".{ext}")),
        _ => (file, String::new()),
    };
    (2..1000).map(|n| folder.join(format!("{stem} ({n}){ext}"))).find(|path| !path.exists()).unwrap_or(first)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn programs_and_scripts_are_recognised() {
        for file in ["setup.exe", "SETUP.EXE", "a.b.msi", "run.ps1", "x.bat ", "y.vbs.", "Doc.docm", "z.lnk"] {
            assert!(is_program(file), "{file}");
        }
        for file in ["report.pdf", "data.csv", "photo.jpg", "archive.zip", "exe", "notes.txt", "my.exe.txt"] {
            assert!(!is_program(file), "{file}");
        }
    }

    #[test]
    fn names_come_from_the_path_or_the_address() {
        assert_eq!(file_name(r"C:\Users\me\Downloads\report.pdf", "https://x/y"), "report.pdf");
        assert_eq!(file_name("", "https://x.example/files/data.csv?v=2"), "data.csv");
        assert_eq!(file_name("", "https://x.example/"), "download");
        assert_eq!(file_name("", "https://x.example/a%3F|b.txt"), "a%3Fb.txt");
    }

    #[test]
    fn taken_names_get_a_number() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(free_path(dir.path(), "a.pdf"), dir.path().join("a.pdf"));
        std::fs::write(dir.path().join("a.pdf"), "x").unwrap();
        assert_eq!(free_path(dir.path(), "a.pdf"), dir.path().join("a (2).pdf"));
        std::fs::write(dir.path().join("a (2).pdf"), "x").unwrap();
        assert_eq!(free_path(dir.path(), "a.pdf"), dir.path().join("a (3).pdf"));
        std::fs::write(dir.path().join("README"), "x").unwrap();
        assert_eq!(free_path(dir.path(), "README"), dir.path().join("README (2)"));
    }
}
