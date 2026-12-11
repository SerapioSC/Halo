//! Tools that change files: `write_file`, `make_dir`, `copy_path`, `move_path`, `delete_path` (to
//! the Recycle Bin) and `undo`. Every change goes into the [journal](crate::journal) first, so it
//! can be taken back.

use std::fs;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde_json::{Value, json};

use crate::files::blocking;
use crate::journal::{Change, Journal};
use crate::safety::{protected_reason, protected_target};
use crate::util::{human_size, resolve_path};
use crate::{BoxFuture, Tier, Tool, ToolCx, ToolError, ToolResult, parse_args};

/// For `tier`, which has no [`ToolCx`]: relative paths start at the profile folder as in `run`.
fn resolve_for_tier(args: &Value, key: &str) -> Option<PathBuf> {
    let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
    args[key].as_str().map(|p| resolve_path(p, &home))
}

fn refuse_protected(path: &Path) -> Result<(), ToolError> {
    match protected_reason(path) {
        Some(reason) => Err(ToolError(format!("Aureola never changes this: {reason}"))),
        None => Ok(()),
    }
}

fn refuse_protected_target(path: &Path) -> Result<(), ToolError> {
    match protected_target(path) {
        Some(reason) => Err(ToolError(format!("Aureola never writes here: {reason}"))),
        None => Ok(()),
    }
}

/// Creates `dir` and its missing parents, noting the topmost folder that was created.
fn make_dirs(dir: &Path, journal: &Journal) -> Result<(), ToolError> {
    if dir.is_dir() {
        return Ok(());
    }
    let mut topmost = dir.to_path_buf();
    while let Some(parent) = topmost.parent() {
        if parent.as_os_str().is_empty() || parent.exists() {
            break;
        }
        topmost = parent.to_path_buf();
    }
    fs::create_dir_all(dir).map_err(|e| ToolError(format!("could not create {}: {e}", dir.display())))?;
    journal.record(Change::MadeDir { path: topmost })?;
    Ok(())
}

/// Sends `path` to the Recycle Bin and notes it.
fn to_bin(path: &Path, journal: &Journal) -> Result<(), ToolError> {
    #[cfg(windows)]
    {
        let in_bin = crate::recycle::recycle(path)?;
        journal.record(Change::Recycled { path: path.to_path_buf(), bin: in_bin.bin, info: in_bin.info })?;
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = journal;
        Err(ToolError(format!("deleting {} needs Windows' Recycle Bin", path.display())))
    }
}

/// `to` itself, or inside it when it is an existing folder (like Explorer's drag and drop).
fn destination(from: &Path, to: &Path) -> Result<PathBuf, ToolError> {
    if to.is_dir() {
        let name = from.file_name().ok_or_else(|| ToolError(format!("{} has no name", from.display())))?;
        Ok(to.join(name))
    } else {
        Ok(to.to_path_buf())
    }
}

/// Makes room at `dest`: refuses unless `overwrite`, then sends what is there to the bin.
fn clear_destination(dest: &Path, overwrite: bool, journal: &Journal) -> Result<(), ToolError> {
    if dest.exists() {
        if !overwrite {
            return Err(ToolError(format!(
                "{} already exists; pass overwrite: true to replace it (the old one goes to the Recycle Bin)",
                dest.display()
            )));
        }
        refuse_protected(dest)?;
        to_bin(dest, journal)?;
    }
    Ok(())
}

fn copy_any(from: &Path, to: &Path) -> std::io::Result<u64> {
    if from.is_dir() {
        fs::create_dir_all(to)?;
        let mut total = 0;
        for entry in fs::read_dir(from)? {
            let entry = entry?;
            if entry.file_type()?.is_symlink() {
                continue;
            }
            total += copy_any(&entry.path(), &to.join(entry.file_name()))?;
        }
        Ok(total)
    } else {
        fs::copy(from, to)
    }
}

/// Renames, or copies then removes the original when it goes to another drive.
fn move_any(from: &Path, to: &Path) -> std::io::Result<()> {
    match fs::rename(from, to) {
        Ok(()) => Ok(()),
        // ERROR_NOT_SAME_DEVICE
        Err(e) if e.raw_os_error() == Some(17) => {
            copy_any(from, to)?;
            if from.is_dir() { fs::remove_dir_all(from) } else { fs::remove_file(from) }
        }
        Err(e) => Err(e),
    }
}

fn require_exists(path: &Path) -> Result<(), ToolError> {
    if path.exists() { Ok(()) } else { Err(ToolError(format!("{} does not exist", path.display()))) }
}

// ---------------------------------------------------------------------------------------------

pub struct WriteFile;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WriteFileArgs {
    path: String,
    content: String,
    #[serde(default)]
    append: bool,
}

impl Tool for WriteFile {
    fn name(&self) -> &'static str {
        "write_file"
    }

    fn description(&self) -> &'static str {
        "Create or overwrite a text file (UTF-8) with the given content, or append to it. Missing folders are \
         created. The old content is kept so `undo` can restore it."
    }

    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "path": {"type": "string", "description": "File path. Relative paths start at the user's profile folder."},
                "content": {"type": "string", "description": "The text to write."},
                "append": {"type": "boolean", "description": "Add to the end instead of replacing (default false)."}
            },
            "required": ["path", "content"]
        })
    }

    fn tier(&self, args: &Value) -> Tier {
        match resolve_for_tier(args, "path") {
            Some(path) if protected_target(&path).is_some() => Tier::Forbidden,
            _ => Tier::Write,
        }
    }

    fn describe(&self, args: &Value) -> String {
        format!("write {}", args["path"].as_str().unwrap_or("?"))
    }

    fn run(&self, args: Value, cx: ToolCx) -> BoxFuture<'_, ToolResult> {
        Box::pin(async move {
            let args: WriteFileArgs = parse_args(args)?;
            let path = resolve_path(&args.path, &cx.home);
            let journal = cx.journal();
            blocking(move || {
                refuse_protected_target(&path)?;
                if path.is_dir() {
                    return Err(ToolError(format!("{} is a folder", path.display())));
                }
                let existed = path.is_file();
                if let Some(parent) = path.parent() {
                    make_dirs(parent, &journal)?;
                }
                let backup = if existed { Some(journal.backup(&path)?) } else { None };
                let written = if args.append {
                    use std::io::Write as _;
                    fs::OpenOptions::new().create(true).append(true).open(&path)?.write_all(args.content.as_bytes())
                } else {
                    fs::write(&path, args.content.as_bytes())
                };
                if let Err(e) = written {
                    if let Some(backup) = &backup {
                        let _ = fs::remove_file(backup);
                    }
                    return Err(ToolError(format!("could not write {}: {e}", path.display())));
                }
                journal.record(Change::Wrote { path: path.clone(), backup })?;
                let size = fs::metadata(&path).map(|m| m.len()).unwrap_or_default();
                Ok(json!({
                    "path": path.display().to_string(),
                    "created": !existed,
                    "appended": args.append,
                    "size": human_size(size),
                }))
            })
            .await
        })
    }
}

// ---------------------------------------------------------------------------------------------

pub struct MakeDir;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MakeDirArgs {
    path: String,
}

impl Tool for MakeDir {
    fn name(&self) -> &'static str {
        "make_dir"
    }

    fn description(&self) -> &'static str {
        "Create a folder (and any missing parent folders)."
    }

    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {"path": {"type": "string", "description": "Folder path. Relative paths start at the user's profile folder."}},
            "required": ["path"]
        })
    }

    fn tier(&self, args: &Value) -> Tier {
        match resolve_for_tier(args, "path") {
            Some(path) if protected_target(&path).is_some() => Tier::Forbidden,
            _ => Tier::Write,
        }
    }

    fn describe(&self, args: &Value) -> String {
        format!("create folder {}", args["path"].as_str().unwrap_or("?"))
    }

    fn run(&self, args: Value, cx: ToolCx) -> BoxFuture<'_, ToolResult> {
        Box::pin(async move {
            let args: MakeDirArgs = parse_args(args)?;
            let path = resolve_path(&args.path, &cx.home);
            let journal = cx.journal();
            blocking(move || {
                refuse_protected_target(&path)?;
                if path.is_file() {
                    return Err(ToolError(format!("{} is a file", path.display())));
                }
                let existed = path.is_dir();
                make_dirs(&path, &journal)?;
                Ok(json!({"path": path.display().to_string(), "already_existed": existed}))
            })
            .await
        })
    }
}

// ---------------------------------------------------------------------------------------------

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FromToArgs {
    from: String,
    to: String,
    #[serde(default)]
    overwrite: bool,
}

fn from_to_schema(verb: &str) -> Value {
    json!({
        "type": "object",
        "properties": {
            "from": {"type": "string", "description": format!("File or folder to {verb}.")},
            "to": {"type": "string", "description": "New path. If it is an existing folder, the item goes inside it."},
            "overwrite": {"type": "boolean", "description": "Replace what is already there (it goes to the Recycle Bin). Default false."}
        },
        "required": ["from", "to"]
    })
}

pub struct CopyPath;

impl Tool for CopyPath {
    fn name(&self) -> &'static str {
        "copy_path"
    }

    fn description(&self) -> &'static str {
        "Copy a file or a whole folder."
    }

    fn schema(&self) -> Value {
        from_to_schema("copy")
    }

    fn tier(&self, args: &Value) -> Tier {
        match resolve_for_tier(args, "to") {
            Some(to) if protected_target(&to).is_some() => Tier::Forbidden,
            _ => Tier::Write,
        }
    }

    fn describe(&self, args: &Value) -> String {
        format!("copy {} to {}", args["from"].as_str().unwrap_or("?"), args["to"].as_str().unwrap_or("?"))
    }

    fn run(&self, args: Value, cx: ToolCx) -> BoxFuture<'_, ToolResult> {
        Box::pin(async move {
            let args: FromToArgs = parse_args(args)?;
            let from = resolve_path(&args.from, &cx.home);
            let to = resolve_path(&args.to, &cx.home);
            let journal = cx.journal();
            blocking(move || {
                require_exists(&from)?;
                let dest = destination(&from, &to)?;
                refuse_protected_target(&dest)?;
                if dest.starts_with(&from) {
                    return Err(ToolError("cannot copy a folder into itself".into()));
                }
                clear_destination(&dest, args.overwrite, &journal)?;
                if let Some(parent) = dest.parent() {
                    make_dirs(parent, &journal)?;
                }
                let copied = copy_any(&from, &dest);
                // Even a partial copy is recorded, so undo can clean it up.
                journal.record(Change::Copied { to: dest.clone() })?;
                let bytes = copied.map_err(|e| ToolError(format!("copy failed: {e}")))?;
                Ok(json!({"from": from.display().to_string(), "to": dest.display().to_string(), "size": human_size(bytes)}))
            })
            .await
        })
    }
}

pub struct MovePath;

impl Tool for MovePath {
    fn name(&self) -> &'static str {
        "move_path"
    }

    fn description(&self) -> &'static str {
        "Move or rename a file or a folder."
    }

    fn schema(&self) -> Value {
        from_to_schema("move or rename")
    }

    fn tier(&self, args: &Value) -> Tier {
        let from = resolve_for_tier(args, "from");
        let to = resolve_for_tier(args, "to");
        if from.is_some_and(|p| protected_reason(&p).is_some()) || to.is_some_and(|p| protected_target(&p).is_some()) {
            Tier::Forbidden
        } else {
            Tier::Write
        }
    }

    fn describe(&self, args: &Value) -> String {
        format!("move {} to {}", args["from"].as_str().unwrap_or("?"), args["to"].as_str().unwrap_or("?"))
    }

    fn run(&self, args: Value, cx: ToolCx) -> BoxFuture<'_, ToolResult> {
        Box::pin(async move {
            let args: FromToArgs = parse_args(args)?;
            let from = resolve_path(&args.from, &cx.home);
            let to = resolve_path(&args.to, &cx.home);
            let journal = cx.journal();
            blocking(move || {
                require_exists(&from)?;
                refuse_protected(&from)?;
                let dest = destination(&from, &to)?;
                refuse_protected_target(&dest)?;
                if dest == from {
                    return Err(ToolError(format!("{} is already there", from.display())));
                }
                if dest.starts_with(&from) {
                    return Err(ToolError("cannot move a folder into itself".into()));
                }
                // A rename that only changes letter case is the same path on Windows.
                let same_item = dest.to_string_lossy().to_lowercase() == from.to_string_lossy().to_lowercase();
                if !same_item {
                    clear_destination(&dest, args.overwrite, &journal)?;
                }
                if let Some(parent) = dest.parent() {
                    make_dirs(parent, &journal)?;
                }
                move_any(&from, &dest).map_err(|e| ToolError(format!("move failed: {e}")))?;
                journal.record(Change::Moved { from: from.clone(), to: dest.clone() })?;
                Ok(json!({"from": from.display().to_string(), "to": dest.display().to_string()}))
            })
            .await
        })
    }
}

// ---------------------------------------------------------------------------------------------

pub struct DeletePath;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DeleteArgs {
    paths: Vec<String>,
}

impl Tool for DeletePath {
    fn name(&self) -> &'static str {
        "delete_path"
    }

    fn description(&self) -> &'static str {
        "Delete files or folders by sending them to the Recycle Bin (never permanently; `undo` brings them back). \
         Refuses drives without a Recycle Bin and Windows' own folders."
    }

    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "paths": {"type": "array", "items": {"type": "string"}, "minItems": 1, "maxItems": 100,
                          "description": "Files or folders. Relative paths start at the user's profile folder."}
            },
            "required": ["paths"]
        })
    }

    fn tier(&self, args: &Value) -> Tier {
        let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
        let protected = args["paths"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .any(|p| protected_reason(&resolve_path(p, &home)).is_some());
        if protected { Tier::Forbidden } else { Tier::Danger }
    }

    fn describe(&self, args: &Value) -> String {
        let paths: Vec<&str> = args["paths"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
        match paths.as_slice() {
            [one] => format!("send {one} to the Recycle Bin"),
            many => format!("send {} items to the Recycle Bin", many.len()),
        }
    }

    fn run(&self, args: Value, cx: ToolCx) -> BoxFuture<'_, ToolResult> {
        Box::pin(async move {
            let args: DeleteArgs = parse_args(args)?;
            if args.paths.is_empty() || args.paths.len() > 100 {
                return Err(ToolError("give between 1 and 100 paths".into()));
            }
            let paths: Vec<PathBuf> = args.paths.iter().map(|p| resolve_path(p, &cx.home)).collect();
            let journal = cx.journal();
            blocking(move || {
                let mut done = Vec::new();
                let mut failed = Vec::new();
                for path in paths {
                    let result = require_exists(&path)
                        .and_then(|()| refuse_protected(&path))
                        .and_then(|()| to_bin(&path, &journal));
                    match result {
                        Ok(()) => done.push(path.display().to_string()),
                        Err(e) => failed.push(json!({"path": path.display().to_string(), "error": e.0})),
                    }
                }
                if done.is_empty()
                    && let Some(first) = failed.first()
                {
                    return Err(ToolError(first["error"].as_str().unwrap_or("delete failed").to_string()));
                }
                Ok(json!({"sent_to_recycle_bin": done, "failed": failed}))
            })
            .await
        })
    }
}

// ---------------------------------------------------------------------------------------------

pub struct Undo;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UndoArgs {
    #[serde(default)]
    steps: Option<usize>,
    #[serde(default)]
    preview: bool,
}

impl Tool for Undo {
    fn name(&self) -> &'static str {
        "undo"
    }

    fn description(&self) -> &'static str {
        "Take back Aureola's latest file changes, newest first: restores overwritten files, brings deleted items back \
         from the Recycle Bin, moves things back, removes what was created or copied. With preview: true it only \
         lists the recent changes."
    }

    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "steps": {"type": "integer", "minimum": 1, "maximum": 50, "description": "How many changes to take back (default 1)."},
                "preview": {"type": "boolean", "description": "Only list the latest changes (default false)."}
            }
        })
    }

    fn tier(&self, args: &Value) -> Tier {
        if args["preview"].as_bool() == Some(true) { Tier::Read } else { Tier::Write }
    }

    fn describe(&self, args: &Value) -> String {
        if args["preview"].as_bool() == Some(true) {
            "list recent changes".into()
        } else {
            match args["steps"].as_u64().unwrap_or(1) {
                1 => "undo the last change".into(),
                n => format!("undo the last {n} changes"),
            }
        }
    }

    fn run(&self, args: Value, cx: ToolCx) -> BoxFuture<'_, ToolResult> {
        Box::pin(async move {
            let args: UndoArgs = parse_args(args)?;
            let journal = cx.journal();
            blocking(move || {
                if args.preview {
                    let recent: Vec<Value> = journal
                        .recent(15)
                        .into_iter()
                        .map(|e| json!({"at": e.at, "change": e.change.describe()}))
                        .collect();
                    return Ok(json!({"latest_first": recent}));
                }
                let mut undone = Vec::new();
                for _ in 0..args.steps.unwrap_or(1).clamp(1, 50) {
                    let Some(entry) = journal.take_last()? else { break };
                    if let Err(e) = revert(&entry.change, &journal) {
                        let what = entry.change.describe();
                        journal.push(entry)?;
                        if undone.is_empty() {
                            return Err(ToolError(format!("could not undo \"{what}\": {}", e.0)));
                        }
                        return Ok(json!({"undone": undone, "stopped_at": what, "error": e.0}));
                    }
                    undone.push(entry.change.describe());
                }
                if undone.is_empty() {
                    return Ok(json!({"undone": [], "note": "there is nothing left to undo"}));
                }
                Ok(json!({"undone": undone}))
            })
            .await
        })
    }
}

/// Puts one change back. Bin-removals made here are not journaled: undo does not redo.
fn revert(change: &Change, journal: &Journal) -> Result<(), ToolError> {
    match change {
        Change::Wrote { path, backup: Some(backup) } => {
            fs::copy(backup, path).map_err(|e| ToolError(format!("could not restore {}: {e}", path.display())))?;
            journal.forget_backup(change);
            Ok(())
        }
        Change::Wrote { path, backup: None } | Change::Copied { to: path } => {
            if path.exists() {
                remove_quietly(path)?;
            }
            Ok(())
        }
        Change::MadeDir { path } => {
            if path.is_dir() {
                fs::remove_dir(path).map_err(|_| {
                    ToolError(format!("{} is not empty any more, so it was left in place", path.display()))
                })?;
            }
            Ok(())
        }
        Change::Moved { from, to } => {
            if from.exists() {
                return Err(ToolError(format!("something is already at {}", from.display())));
            }
            require_exists(to)?;
            move_any(to, from).map_err(|e| ToolError(format!("could not move it back: {e}")))
        }
        Change::Recycled { path, bin, info } => match bin {
            #[cfg(windows)]
            Some(bin) => crate::recycle::restore(bin, info.as_deref(), path),
            _ => {
                let _ = info;
                Err(ToolError(format!(
                    "Aureola could not find {} in the Recycle Bin; restore it from the Recycle Bin by hand",
                    path.display()
                )))
            }
        },
    }
}

/// What undo removes goes to the bin too, so nothing is ever lost.
fn remove_quietly(path: &Path) -> Result<(), ToolError> {
    #[cfg(windows)]
    {
        crate::recycle::recycle(path).map(|_| ())
    }
    #[cfg(not(windows))]
    {
        if path.is_dir() { fs::remove_dir_all(path) } else { fs::remove_file(path) }.map_err(ToolError::from)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cx(dir: &Path) -> ToolCx {
        ToolCx::new(dir.join("home"), dir.join("data"))
    }

    async fn run(tool: &dyn Tool, args: Value, cx: &ToolCx) -> ToolResult {
        tool.run(args, cx.clone()).await
    }

    #[tokio::test]
    async fn write_then_undo_restores_the_old_text() {
        let dir = tempfile::tempdir().unwrap();
        let cx = cx(dir.path());
        let file = cx.home.join("notes").join("list.txt");
        let out = run(&WriteFile, json!({"path": "notes/list.txt", "content": "eggs"}), &cx).await.unwrap();
        assert_eq!(out["created"], true);
        run(&WriteFile, json!({"path": "notes/list.txt", "content": "\nmilk", "append": true}), &cx).await.unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "eggs\nmilk");
        run(&WriteFile, json!({"path": "notes/list.txt", "content": "wrong"}), &cx).await.unwrap();

        let out = run(&Undo, json!({}), &cx).await.unwrap();
        assert_eq!(out["undone"][0].as_str().unwrap(), format!("changed {}", file.display()));
        assert_eq!(fs::read_to_string(&file).unwrap(), "eggs\nmilk");
        run(&Undo, json!({"steps": 1}), &cx).await.unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "eggs");
    }

    #[tokio::test]
    async fn moves_copies_and_folders_undo() {
        let dir = tempfile::tempdir().unwrap();
        let cx = cx(dir.path());
        fs::create_dir_all(&cx.home).unwrap();
        fs::write(cx.home.join("a.txt"), "a").unwrap();
        run(&MakeDir, json!({"path": "box"}), &cx).await.unwrap();
        run(&MovePath, json!({"from": "a.txt", "to": "box"}), &cx).await.unwrap();
        assert!(cx.home.join("box").join("a.txt").is_file());
        assert!(run(&MovePath, json!({"from": "box/a.txt", "to": "box"}), &cx).await.is_err());

        run(&Undo, json!({"steps": 2}), &cx).await.unwrap();
        assert!(cx.home.join("a.txt").is_file());
        assert!(!cx.home.join("box").exists());

        let preview = run(&Undo, json!({"preview": true}), &cx).await.unwrap();
        assert_eq!(preview["latest_first"].as_array().unwrap().len(), 0);
        let out = run(&Undo, json!({}), &cx).await.unwrap();
        assert_eq!(out["undone"].as_array().unwrap().len(), 0);
    }

    #[tokio::test]
    async fn refuses_to_overwrite_unless_asked() {
        let dir = tempfile::tempdir().unwrap();
        let cx = cx(dir.path());
        fs::create_dir_all(&cx.home).unwrap();
        fs::write(cx.home.join("a.txt"), "a").unwrap();
        fs::write(cx.home.join("b.txt"), "b").unwrap();
        let err = run(&CopyPath, json!({"from": "a.txt", "to": "b.txt"}), &cx).await.unwrap_err();
        assert!(err.0.contains("already exists"), "{err}");
        run(&CopyPath, json!({"from": "a.txt", "to": "c.txt"}), &cx).await.unwrap();
        assert_eq!(fs::read_to_string(cx.home.join("c.txt")).unwrap(), "a");
    }

    #[test]
    fn system_places_are_forbidden() {
        assert_eq!(DeletePath.tier(&json!({"paths": ["C:\\Windows\\System32"]})), Tier::Forbidden);
        assert_eq!(DeletePath.tier(&json!({"paths": ["C:\\"]})), Tier::Forbidden);
        assert_eq!(DeletePath.tier(&json!({"paths": ["~"]})), Tier::Forbidden);
        assert_eq!(DeletePath.tier(&json!({"paths": ["Downloads\\old.zip"]})), Tier::Danger);
        assert_eq!(WriteFile.tier(&json!({"path": "C:\\Program Files\\x.txt"})), Tier::Forbidden);
        assert_eq!(WriteFile.tier(&json!({"path": "Desktop\\x.txt"})), Tier::Write);
        assert_eq!(MovePath.tier(&json!({"from": "C:\\Windows", "to": "D:\\w"})), Tier::Forbidden);
        assert_eq!(Undo.tier(&json!({"preview": true})), Tier::Read);
    }
}
