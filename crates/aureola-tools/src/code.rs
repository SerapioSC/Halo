//! `edit_file`: changes part of a text file by replacing an exact piece of it, the way a programmer
//! edits code: the model quotes what is there and says what goes instead. The answer shows the change
//! as a diff; the old file goes into the journal, so `undo` takes it back.

use std::fs;

use serde::Deserialize;
use serde_json::{Value, json};

use crate::files::blocking;
use crate::journal::Change;
use crate::safety::protected_target;
use crate::util::{clip, looks_binary, resolve_path};
use crate::{BoxFuture, Tier, Tool, ToolCx, ToolError, ToolResult, parse_args};

/// Files above this are not edited (they are not code).
const MAX_EDIT_BYTES: u64 = 5 * 1024 * 1024;
/// Diff text sent back.
const MAX_DIFF_BYTES: usize = 12 * 1024;
/// Lines of context around a change in the diff.
const CONTEXT: usize = 2;

pub struct EditFile;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EditFileArgs {
    path: String,
    old_text: String,
    new_text: String,
    #[serde(default)]
    replace_all: bool,
}

impl Tool for EditFile {
    fn name(&self) -> &'static str {
        "edit_file"
    }

    fn description(&self) -> &'static str {
        "Change part of a text file (code, config, docs): replace old_text, copied exactly from the file (spaces \
         and indentation included, without line numbers), with new_text. old_text must appear exactly once, so \
         include a few lines around the change to make it unique; or set replace_all to change every place. Read \
         the file first. Returns a diff of the change; undo takes it back. To create a file, use write_file."
    }

    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "path": {"type": "string"},
                "old_text": {"type": "string", "description": "The exact text to replace."},
                "new_text": {"type": "string", "description": "What goes instead (empty deletes old_text)."},
                "replace_all": {"type": "boolean", "description": "Replace every place old_text appears (default false)."}
            },
            "required": ["path", "old_text", "new_text"]
        })
    }

    fn tier(&self, args: &Value) -> Tier {
        let home = dirs::home_dir().unwrap_or_default();
        match args["path"].as_str().map(|p| resolve_path(p, &home)) {
            Some(path) if protected_target(&path).is_some() => Tier::Forbidden,
            _ => Tier::Write,
        }
    }

    fn describe(&self, args: &Value) -> String {
        format!("edit {}", args["path"].as_str().unwrap_or("?"))
    }

    fn run(&self, args: Value, cx: ToolCx) -> BoxFuture<'_, ToolResult> {
        Box::pin(async move {
            let args: EditFileArgs = parse_args(args)?;
            let path = resolve_path(&args.path, &cx.home);
            let journal = cx.journal();
            blocking(move || {
                if let Some(reason) = protected_target(&path) {
                    return Err(ToolError(format!("Aureola never writes here: {reason}")));
                }
                let meta = fs::metadata(&path).map_err(|e| ToolError(format!("{}: {e}", path.display())))?;
                if meta.is_dir() {
                    return Err(ToolError(format!("{} is a folder", path.display())));
                }
                if meta.len() > MAX_EDIT_BYTES {
                    return Err(ToolError(format!("{} is too big to edit here", path.display())));
                }
                let bytes = fs::read(&path)?;
                if looks_binary(&bytes) {
                    return Err(ToolError(format!("{} is a binary file", path.display())));
                }
                let text = String::from_utf8(bytes).map_err(|_| {
                    ToolError(format!("{} is not UTF-8 text; rewrite it with write_file if you must", path.display()))
                })?;
                let edited = replace(&text, &args.old_text, &args.new_text, args.replace_all)?;
                let backup = journal.backup(&path)?;
                if let Err(e) = fs::write(&path, edited.text.as_bytes()) {
                    let _ = fs::remove_file(&backup);
                    return Err(ToolError(format!("could not write {}: {e}", path.display())));
                }
                journal.record(Change::Wrote { path: path.clone(), backup: Some(backup) })?;
                let (diff, clipped) = clip(&edited.diff, MAX_DIFF_BYTES);
                Ok(json!({
                    "path": path.display().to_string(),
                    "replacements": edited.count,
                    "diff": diff,
                    "diff_clipped": clipped,
                }))
            })
            .await
        })
    }
}

/// The file after the edit, how many places changed, and the diff.
#[derive(Debug)]
struct Edited {
    text: String,
    count: usize,
    diff: String,
}

/// Replaces `old` with `new` in `text`. The model writes `\n`; a file with Windows line endings
/// keeps them. Errors say what to do instead (where similar text is, which lines repeat it).
fn replace(text: &str, old: &str, new: &str, all: bool) -> Result<Edited, ToolError> {
    if old.is_empty() {
        return Err(ToolError("old_text is empty; to add text, quote the lines around where it goes".into()));
    }
    let crlf = text.contains("\r\n");
    let fix = |s: &str| if crlf { s.replace("\r\n", "\n").replace('\n', "\r\n") } else { s.replace("\r\n", "\n") };
    let (old, new) = (fix(old), fix(new));
    if old == new {
        return Err(ToolError("old_text and new_text are the same; nothing to change".into()));
    }
    let starts: Vec<usize> = text.match_indices(&old).map(|(i, _)| i).collect();
    match starts.len() {
        0 => return Err(not_found(text, &old)),
        1 => {}
        n if !all => {
            let lines: Vec<String> = starts.iter().map(|&i| line_of(text, i).to_string()).collect();
            return Err(ToolError(format!(
                "old_text appears {n} times (lines {}); quote more lines around the one to change, or set replace_all",
                lines.join(", ")
            )));
        }
        _ => {}
    }
    let mut out = String::with_capacity(text.len() + new.len());
    let mut last = 0;
    for &start in &starts {
        out.push_str(&text[last..start]);
        out.push_str(&new);
        last = start + old.len();
    }
    out.push_str(&text[last..]);
    let diff = diff(text, &starts, old.len(), &new);
    Ok(Edited { text: out, count: starts.len(), diff })
}

/// 1-based line of byte `index`.
fn line_of(text: &str, index: usize) -> usize {
    text[..index].matches('\n').count() + 1
}

/// No exact match: maybe the indentation or spacing differs. Points at the closest line.
fn not_found(text: &str, old: &str) -> ToolError {
    let squash = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
    let first = old.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or_default();
    let wanted = squash(old);
    let lines: Vec<&str> = text.lines().collect();
    let n = old.lines().count().max(1);
    for i in 0..lines.len() {
        let window = lines[i..(i + n).min(lines.len())].join("\n");
        if squash(&window) == wanted {
            return ToolError(format!(
                "old_text was not found exactly, but lines {}-{} match it except for spaces or indentation; read those \
                 lines again and copy them exactly",
                i + 1,
                i + n.min(lines.len() - i)
            ));
        }
    }
    let near: Vec<String> = lines
        .iter()
        .enumerate()
        .filter(|(_, l)| !first.is_empty() && l.trim() == first)
        .map(|(i, _)| (i + 1).to_string())
        .take(5)
        .collect();
    if near.is_empty() {
        ToolError("old_text was not found in the file; read the file again and copy the text exactly".into())
    } else {
        ToolError(format!(
            "old_text was not found as a whole, but its first line is on line {}; the lines after it differ. Read them \
             again and copy them exactly",
            near.join(", ")
        ))
    }
}

/// A unified-style diff of the changed places: `@@ line N @@`, then context, `-` and `+` lines.
fn diff(text: &str, starts: &[usize], old_len: usize, new: &str) -> String {
    let lines: Vec<&str> = text.split('\n').map(|l| l.trim_end_matches('\r')).collect();
    let mut out = String::new();
    // The whole lines a region of text covers, without the final line break.
    let as_lines = |region: &str| -> Vec<String> {
        let region = region.strip_suffix('\n').unwrap_or(region);
        if region.is_empty() {
            Vec::new()
        } else {
            region.split('\n').map(|l| l.trim_end_matches('\r').into()).collect()
        }
    };
    for &start in starts {
        let end = start + old_len;
        // The whole lines touched: from the start of the first one to the end of the last one.
        let region_start = text[..start].rfind('\n').map_or(0, |i| i + 1);
        let region_end =
            if text[..end].ends_with('\n') { end } else { text[end..].find('\n').map_or(text.len(), |i| end + i + 1) };
        let before = as_lines(&text[region_start..region_end]);
        let after = as_lines(&format!("{}{new}{}", &text[region_start..start], &text[end..region_end]));
        let first = line_of(text, region_start) - 1;
        let next = first + before.len();
        out.push_str(&format!("@@ line {} @@\n", first + 1));
        for line in &lines[first.saturating_sub(CONTEXT)..first] {
            out.push_str(&format!(" {line}\n"));
        }
        for line in &before {
            out.push_str(&format!("-{line}\n"));
        }
        for line in &after {
            out.push_str(&format!("+{line}\n"));
        }
        for line in lines.iter().skip(next).take(CONTEXT).filter(|l| !l.is_empty()) {
            out.push_str(&format!(" {line}\n"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replaces_one_exact_place_and_shows_a_diff() {
        let text = "fn main() {\n    let x = 1;\n    println!(\"{x}\");\n}\n";
        let edited = replace(text, "let x = 1;", "let x = 2;", false).unwrap();
        assert_eq!(edited.text, "fn main() {\n    let x = 2;\n    println!(\"{x}\");\n}\n");
        assert_eq!(edited.count, 1);
        assert!(edited.diff.contains("@@ line 2 @@"), "{}", edited.diff);
        assert!(edited.diff.contains("-    let x = 1;"), "{}", edited.diff);
        assert!(edited.diff.contains("+    let x = 2;"), "{}", edited.diff);
        assert!(edited.diff.contains(" fn main() {"), "{}", edited.diff);
    }

    #[test]
    fn keeps_windows_line_endings() {
        let text = "a\r\nb\r\nc\r\n";
        let edited = replace(text, "a\nb", "a\nB\nb2", false).unwrap();
        assert_eq!(edited.text, "a\r\nB\r\nb2\r\nc\r\n");
    }

    #[test]
    fn repeated_text_needs_more_context_or_replace_all() {
        let text = "x = 1\ny = 1\nx = 1\n";
        let err = replace(text, "x = 1", "x = 3", false).unwrap_err();
        assert!(err.0.contains("2 times (lines 1, 3)"), "{err}");
        let edited = replace(text, "x = 1", "x = 3", true).unwrap();
        assert_eq!(edited.text, "x = 3\ny = 1\nx = 3\n");
        assert_eq!(edited.count, 2);
    }

    #[test]
    fn near_misses_point_at_the_lines() {
        let text = "fn a() {\n\tlet v = 1;\n\treturn v;\n}\n";
        let err = replace(text, "let v = 1;\n    return v;", "let v = 2;", false).unwrap_err();
        assert!(err.0.contains("lines 2-3"), "{err}");
        let err = replace(text, "fn a() {\n  oops", "x", false).unwrap_err();
        assert!(err.0.contains("first line is on line 1"), "{err}");
        assert!(replace(text, "nothing like it", "x", false).unwrap_err().0.contains("not found"));
        assert!(replace(text, "", "x", false).is_err());
        assert!(replace(text, "fn a", "fn a", false).is_err());
    }

    #[test]
    fn deleting_text_works() {
        let edited = replace("keep\ndrop me\nkeep too\n", "drop me\n", "", false).unwrap();
        assert_eq!(edited.text, "keep\nkeep too\n");
        assert_eq!(edited.diff, "@@ line 2 @@\n keep\n-drop me\n keep too\n");
    }

    #[tokio::test]
    async fn edits_on_disk_and_undo_restores() {
        let dir = tempfile::tempdir().unwrap();
        let cx = ToolCx::new(dir.path().to_path_buf(), dir.path().join("data"));
        let file = dir.path().join("lib.rs");
        fs::write(&file, "pub fn two() -> u32 { 3 }\n").unwrap();
        let out = EditFile
            .run(json!({"path": "lib.rs", "old_text": "{ 3 }", "new_text": "{ 2 }"}), cx.clone())
            .await
            .unwrap();
        assert_eq!(out["replacements"], 1);
        assert_eq!(fs::read_to_string(&file).unwrap(), "pub fn two() -> u32 { 2 }\n");
        crate::edit::Undo.run(json!({}), cx).await.unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "pub fn two() -> u32 { 3 }\n");
    }
}
