//! Read-only file tools (tier T0): list a folder, find files, read a file, search text.
//!
//! Scans run on a blocking thread, never follow links or junctions (no loops), skip folders they
//! cannot open, and stop after a fixed number of entries so a scan of `C:\` can't run forever.

use std::cmp::Reverse;
use std::fs;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde_json::{Value, json};

use crate::util::{clip, human_size, looks_binary, modified, resolve_path, wildcard_match};
use crate::{BoxFuture, Tier, Tool, ToolCx, ToolError, ToolResult, parse_args};

/// Entries a single scan may visit.
const MAX_SCAN_ENTRIES: usize = 300_000;
/// Folders `search_text` skips: generated or huge, rarely what anyone means.
const SKIPPED_DIRS: [&str; 6] =
    [".git", "node_modules", "target", "$recycle.bin", "system volume information", ".venv"];

pub(crate) async fn blocking<T: Send + 'static>(
    job: impl FnOnce() -> Result<T, ToolError> + Send + 'static,
) -> Result<T, ToolError> {
    tokio::task::spawn_blocking(job).await.map_err(|e| ToolError(format!("the tool crashed: {e}")))?
}

/// Every file under `root` (or only its direct files), without following links.
fn walk(root: &Path, recursive: bool, mut visit: impl FnMut(&Path, &fs::Metadata) -> bool) -> WalkStats {
    let mut stats = WalkStats::default();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            stats.unreadable_dirs += 1;
            continue;
        };
        for entry in entries.filter_map(Result::ok) {
            stats.entries += 1;
            if stats.entries > MAX_SCAN_ENTRIES {
                stats.stopped_early = true;
                return stats;
            }
            let Ok(kind) = entry.file_type() else { continue };
            if kind.is_symlink() {
                continue;
            }
            let path = entry.path();
            if kind.is_dir() {
                let skip = SKIPPED_DIRS.contains(&entry.file_name().to_string_lossy().to_lowercase().as_str());
                if recursive && !skip {
                    stack.push(path);
                }
            } else if let Ok(meta) = entry.metadata() {
                stats.files += 1;
                if !visit(&path, &meta) {
                    stats.stopped_early = true;
                    return stats;
                }
            }
        }
    }
    stats
}

#[derive(Debug, Default)]
struct WalkStats {
    entries: usize,
    files: usize,
    unreadable_dirs: usize,
    stopped_early: bool,
}

fn require_dir(path: &Path) -> Result<(), ToolError> {
    match fs::metadata(path) {
        Ok(meta) if meta.is_dir() => Ok(()),
        Ok(_) => Err(ToolError(format!("{} is a file, not a folder", path.display()))),
        Err(e) => Err(ToolError(format!("{}: {e}", path.display()))),
    }
}

// ---------------------------------------------------------------------------------------------

pub struct ListDir;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ListDirArgs {
    path: String,
    #[serde(default)]
    limit: Option<usize>,
}

impl Tool for ListDir {
    fn name(&self) -> &'static str {
        "list_dir"
    }

    fn description(&self) -> &'static str {
        "List what is directly inside one folder: subfolders first, then files with size and last change \
         (UTC). Use find_files to search inside subfolders."
    }

    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "path": {"type": "string", "description": "Folder path. Relative paths start at the user's profile folder."},
                "limit": {"type": "integer", "minimum": 1, "maximum": 1000, "description": "Most entries to return (default 200)."}
            },
            "required": ["path"]
        })
    }

    fn tier(&self, _args: &Value) -> Tier {
        Tier::Read
    }

    fn describe(&self, args: &Value) -> String {
        format!("list {}", args["path"].as_str().unwrap_or("?"))
    }

    fn run(&self, args: Value, cx: ToolCx) -> BoxFuture<'_, ToolResult> {
        Box::pin(async move {
            let args: ListDirArgs = parse_args(args)?;
            let path = resolve_path(&args.path, &cx.home);
            let limit = args.limit.unwrap_or(200).clamp(1, 1000);
            blocking(move || {
                require_dir(&path)?;
                let mut dirs = Vec::new();
                let mut files = Vec::new();
                for entry in fs::read_dir(&path)?.filter_map(Result::ok) {
                    let name = entry.file_name().to_string_lossy().into_owned();
                    let Ok(kind) = entry.file_type() else { continue };
                    let meta = entry.metadata().ok();
                    let changed = meta.as_ref().and_then(modified);
                    if kind.is_symlink() {
                        dirs.push(json!({"name": name, "kind": "link", "modified": changed}));
                    } else if kind.is_dir() {
                        dirs.push(json!({"name": name, "kind": "folder", "modified": changed}));
                    } else {
                        let size = meta.map_or(0, |m| m.len());
                        files.push(json!({"name": name, "kind": "file", "size_bytes": size, "size": human_size(size), "modified": changed}));
                    }
                }
                let by_name = |a: &Value, b: &Value| {
                    a["name"].as_str().unwrap_or_default().to_lowercase().cmp(&b["name"].as_str().unwrap_or_default().to_lowercase())
                };
                dirs.sort_by(by_name);
                files.sort_by(by_name);
                let total = dirs.len() + files.len();
                let entries: Vec<Value> = dirs.into_iter().chain(files).take(limit).collect();
                Ok(json!({
                    "path": path.display().to_string(),
                    "total_entries": total,
                    "shown": entries.len(),
                    "entries": entries,
                }))
            })
            .await
        })
    }
}

// ---------------------------------------------------------------------------------------------

pub struct FindFiles;

#[derive(Deserialize, Clone, Copy, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum SortBy {
    #[default]
    Size,
    Modified,
    Name,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FindFilesArgs {
    root: String,
    #[serde(default)]
    pattern: Option<String>,
    #[serde(default = "yes")]
    recursive: bool,
    #[serde(default)]
    sort_by: SortBy,
    #[serde(default)]
    ascending: bool,
    #[serde(default)]
    limit: Option<usize>,
    #[serde(default)]
    min_size_bytes: Option<u64>,
}

fn yes() -> bool {
    true
}

struct Found {
    path: PathBuf,
    size: u64,
    modified: Option<std::time::SystemTime>,
}

impl Tool for FindFiles {
    fn name(&self) -> &'static str {
        "find_files"
    }

    fn description(&self) -> &'static str {
        "Find files under a folder (subfolders included by default), optionally filtered by a name pattern \
         and a minimum size, sorted by size (default, biggest first), last change (newest first) or name. \
         Use it for questions like 'the 10 biggest files in Downloads' or 'PDFs changed this week'."
    }

    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "root": {"type": "string", "description": "Folder to search. Relative paths start at the user's profile folder."},
                "pattern": {"type": "string", "description": "Wildcards on the file name, case-insensitive; ';' separates alternatives. Example: \"*.mp4;*.mkv\"."},
                "recursive": {"type": "boolean", "description": "Look inside subfolders (default true)."},
                "sort_by": {"type": "string", "enum": ["size", "modified", "name"], "description": "Default size."},
                "ascending": {"type": "boolean", "description": "Smallest/oldest first instead of biggest/newest first (default false). Name order is always A→Z."},
                "limit": {"type": "integer", "minimum": 1, "maximum": 500, "description": "Most files to return (default 50)."},
                "min_size_bytes": {"type": "integer", "minimum": 0}
            },
            "required": ["root"]
        })
    }

    fn tier(&self, _args: &Value) -> Tier {
        Tier::Read
    }

    fn describe(&self, args: &Value) -> String {
        let mut text = format!("find files in {}", args["root"].as_str().unwrap_or("?"));
        if let Some(pattern) = args["pattern"].as_str() {
            text.push_str(&format!(" matching {pattern}"));
        }
        text
    }

    fn run(&self, args: Value, cx: ToolCx) -> BoxFuture<'_, ToolResult> {
        Box::pin(async move {
            let args: FindFilesArgs = parse_args(args)?;
            let root = resolve_path(&args.root, &cx.home);
            let limit = args.limit.unwrap_or(50).clamp(1, 500);
            blocking(move || {
                require_dir(&root)?;
                let pattern = args.pattern.filter(|p| !p.trim().is_empty());
                let sort = |found: &mut Vec<Found>| match (args.sort_by, args.ascending) {
                    (SortBy::Size, false) => found.sort_by_key(|f| Reverse(f.size)),
                    (SortBy::Size, true) => found.sort_by_key(|f| f.size),
                    (SortBy::Modified, false) => found.sort_by_key(|f| Reverse(f.modified)),
                    (SortBy::Modified, true) => found.sort_by_key(|f| f.modified),
                    (SortBy::Name, _) => found.sort_by_cached_key(|f| f.path.to_string_lossy().to_lowercase()),
                };

                let mut found: Vec<Found> = Vec::new();
                let mut matched = 0usize;
                let stats = walk(&root, args.recursive, |path, meta| {
                    let name = path.file_name().map(|n| n.to_string_lossy()).unwrap_or_default();
                    if pattern.as_deref().is_some_and(|p| !wildcard_match(p, &name)) {
                        return true;
                    }
                    if args.min_size_bytes.is_some_and(|min| meta.len() < min) {
                        return true;
                    }
                    matched += 1;
                    found.push(Found { path: path.to_path_buf(), size: meta.len(), modified: meta.modified().ok() });
                    // Keep memory flat on huge trees: trim to the best `limit` now and then.
                    if found.len() >= limit + 4_096 {
                        sort(&mut found);
                        found.truncate(limit);
                    }
                    true
                });
                sort(&mut found);
                found.truncate(limit);

                let files: Vec<Value> = found
                    .iter()
                    .map(|f| {
                        json!({
                            "path": f.path.display().to_string(),
                            "size_bytes": f.size,
                            "size": human_size(f.size),
                            "modified": f.modified.map(aureola_core::time::utc_datetime),
                        })
                    })
                    .collect();
                Ok(json!({
                    "root": root.display().to_string(),
                    "files_scanned": stats.files,
                    "matched": matched,
                    "shown": files.len(),
                    "unreadable_folders": stats.unreadable_dirs,
                    "scan_incomplete": stats.stopped_early,
                    "files": files,
                }))
            })
            .await
        })
    }
}

// ---------------------------------------------------------------------------------------------

pub struct ReadFile;

/// Files above this are not loaded whole; search them instead.
const MAX_READ_BYTES: u64 = 10 * 1024 * 1024;
/// Text sent back per call.
const MAX_RETURN_BYTES: usize = 60 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReadFileArgs {
    path: String,
    #[serde(default)]
    start_line: Option<usize>,
    #[serde(default)]
    max_lines: Option<usize>,
}

impl Tool for ReadFile {
    fn name(&self) -> &'static str {
        "read_file"
    }

    fn description(&self) -> &'static str {
        "Read a text file (UTF-8; other encodings are shown as best as possible), optionally a range of lines. \
         Binary files and files over 10 MB are refused; use search_text on big files."
    }

    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "path": {"type": "string"},
                "start_line": {"type": "integer", "minimum": 1, "description": "First line to return, 1-based (default 1)."},
                "max_lines": {"type": "integer", "minimum": 1, "maximum": 2000, "description": "Default 400."}
            },
            "required": ["path"]
        })
    }

    fn tier(&self, _args: &Value) -> Tier {
        Tier::Read
    }

    fn describe(&self, args: &Value) -> String {
        format!("read {}", args["path"].as_str().unwrap_or("?"))
    }

    fn run(&self, args: Value, cx: ToolCx) -> BoxFuture<'_, ToolResult> {
        Box::pin(async move {
            let args: ReadFileArgs = parse_args(args)?;
            let path = resolve_path(&args.path, &cx.home);
            let start = args.start_line.unwrap_or(1).max(1);
            let max_lines = args.max_lines.unwrap_or(400).clamp(1, 2000);
            blocking(move || {
                let meta = fs::metadata(&path).map_err(|e| ToolError(format!("{}: {e}", path.display())))?;
                if meta.is_dir() {
                    return Err(ToolError(format!("{} is a folder; use list_dir", path.display())));
                }
                if meta.len() > MAX_READ_BYTES {
                    return Err(ToolError(format!(
                        "{} is {}; too big to read whole, use search_text",
                        path.display(),
                        human_size(meta.len())
                    )));
                }
                let bytes = fs::read(&path)?;
                if looks_binary(&bytes) {
                    return Err(ToolError(format!("{} is a binary file", path.display())));
                }
                let text = String::from_utf8_lossy(&bytes);
                let total_lines = text.lines().count();
                let selected: Vec<&str> = text.lines().skip(start - 1).take(max_lines).collect();
                let end = start - 1 + selected.len();
                let (body, clipped) = clip(&selected.join("\n"), MAX_RETURN_BYTES);
                Ok(json!({
                    "path": path.display().to_string(),
                    "size": human_size(meta.len()),
                    "total_lines": total_lines,
                    "start_line": start,
                    "end_line": end,
                    "more_after": end < total_lines,
                    "clipped": clipped,
                    "content": body,
                }))
            })
            .await
        })
    }
}

// ---------------------------------------------------------------------------------------------

pub struct SearchText;

const MAX_SEARCH_FILE_BYTES: u64 = 5 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SearchTextArgs {
    root: String,
    query: String,
    #[serde(default)]
    pattern: Option<String>,
    #[serde(default)]
    case_sensitive: bool,
    #[serde(default)]
    limit: Option<usize>,
}

impl Tool for SearchText {
    fn name(&self) -> &'static str {
        "search_text"
    }

    fn description(&self) -> &'static str {
        "Search for a piece of text inside the files under a folder (plain text, not a regex). Returns \
         matching lines with file and line number. Skips binary files, files over 5 MB, and folders like \
         .git and node_modules. If root is a file, searches only that file."
    }

    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "root": {"type": "string", "description": "Folder (or one file) to search."},
                "query": {"type": "string", "description": "Text to find."},
                "pattern": {"type": "string", "description": "Only files whose name matches these wildcards, e.g. \"*.rs;*.toml\"."},
                "case_sensitive": {"type": "boolean", "description": "Default false."},
                "limit": {"type": "integer", "minimum": 1, "maximum": 200, "description": "Most matching lines (default 50)."}
            },
            "required": ["root", "query"]
        })
    }

    fn tier(&self, _args: &Value) -> Tier {
        Tier::Read
    }

    fn describe(&self, args: &Value) -> String {
        format!("search {:?} in {}", args["query"].as_str().unwrap_or("?"), args["root"].as_str().unwrap_or("?"))
    }

    fn run(&self, args: Value, cx: ToolCx) -> BoxFuture<'_, ToolResult> {
        Box::pin(async move {
            let args: SearchTextArgs = parse_args(args)?;
            if args.query.is_empty() {
                return Err(ToolError("query is empty".into()));
            }
            let root = resolve_path(&args.root, &cx.home);
            let limit = args.limit.unwrap_or(50).clamp(1, 200);
            blocking(move || {
                let needle = if args.case_sensitive { args.query.clone() } else { args.query.to_lowercase() };
                let pattern = args.pattern.filter(|p| !p.trim().is_empty());
                let mut matches = Vec::new();
                let mut files_searched = 0usize;

                let mut search = |path: &Path, meta: &fs::Metadata| -> bool {
                    let name = path.file_name().map(|n| n.to_string_lossy()).unwrap_or_default();
                    if pattern.as_deref().is_some_and(|p| !wildcard_match(p, &name))
                        || meta.len() > MAX_SEARCH_FILE_BYTES
                    {
                        return true;
                    }
                    let Ok(bytes) = fs::read(path) else { return true };
                    if looks_binary(&bytes) {
                        return true;
                    }
                    files_searched += 1;
                    let text = String::from_utf8_lossy(&bytes);
                    for (index, line) in text.lines().enumerate() {
                        let hit = if args.case_sensitive {
                            line.contains(&needle)
                        } else {
                            line.to_lowercase().contains(&needle)
                        };
                        if hit {
                            let (shown, _) = clip(line.trim(), 300);
                            matches.push(json!({"path": path.display().to_string(), "line": index + 1, "text": shown}));
                            if matches.len() >= limit {
                                return false;
                            }
                        }
                    }
                    true
                };

                let meta = fs::metadata(&root).map_err(|e| ToolError(format!("{}: {e}", root.display())))?;
                let stopped_early =
                    if meta.is_file() { !search(&root, &meta) } else { walk(&root, true, search).stopped_early };
                Ok(json!({
                    "root": root.display().to_string(),
                    "files_searched": files_searched,
                    "matches": matches,
                    "stopped_early": stopped_early,
                }))
            })
            .await
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cx(home: &Path) -> ToolCx {
        ToolCx::new(home.to_path_buf(), home.join(".aureola-test"))
    }

    fn sample_tree() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("Downloads/sub")).unwrap();
        fs::write(root.join("Downloads/small.txt"), "hello world\nsecond line\n").unwrap();
        fs::write(root.join("Downloads/big.bin"), vec![0u8; 5_000]).unwrap();
        fs::write(root.join("Downloads/sub/medium.PDF"), vec![b'x'; 2_000]).unwrap();
        fs::write(root.join("Downloads/sub/notes.md"), "TODO: Hello again\n").unwrap();
        dir
    }

    #[tokio::test]
    async fn biggest_files_first() {
        let tree = sample_tree();
        let out = FindFiles.run(json!({"root": "Downloads", "limit": 2}), cx(tree.path())).await.unwrap();
        let files = out["files"].as_array().unwrap();
        assert_eq!(files.len(), 2);
        assert!(files[0]["path"].as_str().unwrap().ends_with("big.bin"));
        assert!(files[1]["path"].as_str().unwrap().ends_with("medium.PDF"));
        assert_eq!(out["matched"], 4);
        assert_eq!(files[0]["size"], "4.9 KB");
    }

    #[tokio::test]
    async fn pattern_and_non_recursive() {
        let tree = sample_tree();
        let pdfs = FindFiles.run(json!({"root": "Downloads", "pattern": "*.pdf"}), cx(tree.path())).await.unwrap();
        assert_eq!(pdfs["matched"], 1);
        let top = FindFiles.run(json!({"root": "Downloads", "recursive": false}), cx(tree.path())).await.unwrap();
        assert_eq!(top["matched"], 2);
    }

    #[tokio::test]
    async fn list_dir_shows_folders_first() {
        let tree = sample_tree();
        let out = ListDir.run(json!({"path": "Downloads"}), cx(tree.path())).await.unwrap();
        let entries = out["entries"].as_array().unwrap();
        assert_eq!(entries[0]["name"], "sub");
        assert_eq!(entries[0]["kind"], "folder");
        assert_eq!(out["total_entries"], 3);
    }

    #[tokio::test]
    async fn read_file_ranges_and_refusals() {
        let tree = sample_tree();
        let out = ReadFile
            .run(json!({"path": "Downloads/small.txt", "start_line": 2, "max_lines": 1}), cx(tree.path()))
            .await
            .unwrap();
        assert_eq!(out["content"], "second line");
        assert_eq!(out["total_lines"], 2);
        let binary = ReadFile.run(json!({"path": "Downloads/big.bin"}), cx(tree.path())).await.unwrap_err();
        assert!(binary.0.contains("binary"));
        let folder = ReadFile.run(json!({"path": "Downloads"}), cx(tree.path())).await.unwrap_err();
        assert!(folder.0.contains("folder"));
    }

    #[tokio::test]
    async fn search_is_case_insensitive_by_default() {
        let tree = sample_tree();
        let out = SearchText.run(json!({"root": "Downloads", "query": "hello"}), cx(tree.path())).await.unwrap();
        assert_eq!(out["matches"].as_array().unwrap().len(), 2);
        let exact = SearchText
            .run(json!({"root": "Downloads", "query": "Hello", "case_sensitive": true}), cx(tree.path()))
            .await
            .unwrap();
        assert_eq!(exact["matches"].as_array().unwrap().len(), 1);
        assert_eq!(exact["matches"][0]["line"], 1);
    }

    #[tokio::test]
    async fn missing_folders_are_reported() {
        let tree = sample_tree();
        let err = FindFiles.run(json!({"root": "Nope"}), cx(tree.path())).await.unwrap_err();
        assert!(err.0.contains("Nope"), "{err}");
    }
}
