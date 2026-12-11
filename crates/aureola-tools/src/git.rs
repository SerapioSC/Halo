//! `git`: a fixed set of git actions in one repository, run as `git` with arguments Aureola builds
//! (never a shell, never options the model wrote). Looking is free; changing the working tree is a
//! write; committing and pushing are in your name, so they always ask (§13). Nothing here rewrites
//! history: no amend, reset, rebase, force or clean.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};

use crate::shell::run_program;
use crate::util::{clip, resolve_path};
use crate::{BoxFuture, Tier, Tool, ToolCx, ToolError, ToolResult, parse_args};

const MAX_DIFF_BYTES: usize = 40 * 1024;
const MAX_OUTPUT_BYTES: usize = 12 * 1024;

pub struct Git;

#[derive(Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "snake_case")]
enum Action {
    Status,
    Diff,
    Log,
    Show,
    Branches,
    CreateBranch,
    Switch,
    Stage,
    Unstage,
    Commit,
    Push,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GitArgs {
    repo: String,
    action: Action,
    /// diff: only staged changes.
    #[serde(default)]
    staged: bool,
    /// diff, log, stage, unstage: limit to these files.
    #[serde(default)]
    paths: Vec<String>,
    /// log: how many commits.
    #[serde(default)]
    count: Option<u32>,
    /// show: the commit; create_branch, switch: the branch.
    #[serde(default)]
    name: Option<String>,
    /// commit: the message.
    #[serde(default)]
    message: Option<String>,
    /// commit: stage every change to tracked files first (`-a`).
    #[serde(default)]
    all: bool,
}

impl Tool for Git {
    fn name(&self) -> &'static str {
        "git"
    }

    fn description(&self) -> &'static str {
        "Git in a repository folder. Actions: status (branch, changed files), diff (unstaged, or staged: true; \
         optional paths), log (recent commits, count), show (one commit, name = hash), branches, create_branch \
         (name; switches to it), switch (name), stage (paths, or all changes when none), unstage (paths), commit \
         (message; all: true stages changes to tracked files first), push (the current branch to its remote). \
         commit and push always ask the user first. History is never rewritten (no amend, reset, rebase or \
         force)."
    }

    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "repo": {"type": "string", "description": "The repository folder (or any folder inside it)."},
                "action": {"type": "string", "enum": ["status", "diff", "log", "show", "branches", "create_branch", "switch", "stage", "unstage", "commit", "push"]},
                "staged": {"type": "boolean", "description": "diff: the staged changes instead of the unstaged ones."},
                "paths": {"type": "array", "items": {"type": "string"}, "description": "diff, log, stage, unstage: only these files (relative to the repo)."},
                "count": {"type": "integer", "minimum": 1, "maximum": 100, "description": "log: commits to list (default 15)."},
                "name": {"type": "string", "description": "show: a commit hash; create_branch, switch: a branch name."},
                "message": {"type": "string", "description": "commit: the commit message (first line short, in the repo's style)."},
                "all": {"type": "boolean", "description": "commit: stage every change to tracked files first."}
            },
            "required": ["repo", "action"]
        })
    }

    fn tier(&self, args: &Value) -> Tier {
        match serde_json::from_value::<Action>(args["action"].clone()) {
            Ok(Action::Status | Action::Diff | Action::Log | Action::Show | Action::Branches) => Tier::Read,
            Ok(Action::CreateBranch | Action::Switch | Action::Stage | Action::Unstage) => Tier::Write,
            // In the user's name: always asks.
            Ok(Action::Commit | Action::Push) => Tier::Message,
            Err(_) => Tier::Read,
        }
    }

    fn describe(&self, args: &Value) -> String {
        let action = args["action"].as_str().unwrap_or("?");
        match action {
            "commit" => format!("git commit: {}", args["message"].as_str().unwrap_or("?").lines().next().unwrap_or("")),
            "create_branch" | "switch" | "show" => format!("git {action} {}", args["name"].as_str().unwrap_or("?")),
            _ => format!("git {action}"),
        }
    }

    fn run(&self, args: Value, cx: ToolCx) -> BoxFuture<'_, ToolResult> {
        Box::pin(async move {
            let args: GitArgs = parse_args(args)?;
            let folder = resolve_path(&args.repo, &cx.home);
            if !folder.is_dir() {
                return Err(ToolError(format!("{} is not a folder", folder.display())));
            }
            let root = PathBuf::from(
                git(&folder, &["rev-parse", "--show-toplevel"], Duration::from_secs(20))
                    .await
                    .map_err(|e| ToolError(format!("{} is not inside a git repository ({e})", folder.display())))?
                    .trim()
                    .replace('/', std::path::MAIN_SEPARATOR_STR),
            );
            for path in &args.paths {
                check_path(path)?;
            }
            let paths: Vec<&str> = args.paths.iter().map(String::as_str).collect();
            let quick = Duration::from_secs(30);
            let repo = root.display().to_string();
            match args.action {
                Action::Status => current_status(&root, repo).await,
                Action::Diff => {
                    let mut command = vec!["diff", "--no-color", "--no-ext-diff"];
                    if args.staged {
                        command.push("--cached");
                    }
                    let mut stat = command.clone();
                    stat.push("--stat");
                    with_paths(&mut stat, &paths);
                    with_paths(&mut command, &paths);
                    let stat = git(&root, &stat, quick).await?;
                    let diff = git(&root, &command, quick).await?;
                    let (diff, clipped) = clip(&diff, MAX_DIFF_BYTES);
                    let empty = diff.trim().is_empty();
                    Ok(json!({
                        "repo": repo,
                        "staged": args.staged,
                        "summary": stat.trim(),
                        "diff": if empty { "no changes".to_string() } else { diff },
                        "clipped": clipped,
                    }))
                }
                Action::Log => {
                    let count = format!("-n{}", args.count.unwrap_or(15).clamp(1, 100));
                    let mut command =
                        vec!["log", "--no-color", &count, "--date=short", "--pretty=format:%h %ad %an: %s"];
                    with_paths(&mut command, &paths);
                    let out = git(&root, &command, quick).await?;
                    Ok(json!({"repo": repo, "commits": out.lines().collect::<Vec<_>>()}))
                }
                Action::Show => {
                    let name = check_ref(args.name.as_deref(), "a commit hash")?;
                    let out = git(&root, &["show", "--no-color", "--stat", "--patch", name, "--"], quick).await?;
                    let (out, clipped) = clip(&out, MAX_DIFF_BYTES);
                    Ok(json!({"repo": repo, "commit": out, "clipped": clipped}))
                }
                Action::Branches => {
                    let out = git(
                        &root,
                        &["branch", "--no-color", "--format=%(HEAD) %(refname:short) %(upstream:short)"],
                        quick,
                    )
                    .await?;
                    let mut current = None;
                    let branches: Vec<Value> = out
                        .lines()
                        .map(|line| {
                            let here = line.starts_with('*');
                            let mut words = line[1..].split_whitespace();
                            let name = words.next().unwrap_or_default().to_string();
                            if here {
                                current = Some(name.clone());
                            }
                            json!({"name": name, "upstream": words.next()})
                        })
                        .collect();
                    Ok(json!({"repo": repo, "current": current, "branches": branches}))
                }
                Action::CreateBranch => {
                    let name = check_ref(args.name.as_deref(), "a branch name")?;
                    git(&root, &["switch", "--create", name], quick).await?;
                    Ok(json!({"repo": repo, "branch": name, "created": true}))
                }
                Action::Switch => {
                    let name = check_ref(args.name.as_deref(), "a branch name")?;
                    git(&root, &["switch", name], quick).await?;
                    Ok(json!({"repo": repo, "branch": name}))
                }
                Action::Stage => {
                    let mut command = vec!["add"];
                    if paths.is_empty() {
                        command.push("--all");
                    } else {
                        with_paths(&mut command, &paths);
                    }
                    git(&root, &command, quick).await?;
                    current_status(&root, repo).await
                }
                Action::Unstage => {
                    let mut command = vec!["restore", "--staged"];
                    if paths.is_empty() {
                        command.push(".");
                    } else {
                        with_paths(&mut command, &paths);
                    }
                    git(&root, &command, quick).await?;
                    current_status(&root, repo).await
                }
                Action::Commit => {
                    let message = args.message.as_deref().map(str::trim).unwrap_or_default();
                    if message.is_empty() {
                        return Err(ToolError("a commit needs a message".into()));
                    }
                    let mut command = vec!["commit", "--no-edit", "-m", message];
                    if args.all {
                        command.push("--all");
                    }
                    let out = git(&root, &command, quick).await?;
                    let head = git(&root, &["log", "-n1", "--pretty=format:%h %s"], quick).await?;
                    let (out, _) = clip(out.trim(), MAX_OUTPUT_BYTES);
                    Ok(json!({"repo": repo, "commit": head.trim(), "output": out}))
                }
                Action::Push => {
                    let branch = git(&root, &["branch", "--show-current"], quick).await?;
                    let branch = branch.trim();
                    if branch.is_empty() {
                        return Err(ToolError("not on a branch (detached HEAD); switch to one first".into()));
                    }
                    let upstream = git(&root, &["rev-parse", "--abbrev-ref", "@{upstream}"], quick).await.ok();
                    let mut command = vec!["push"];
                    if upstream.is_none() {
                        command.extend(["--set-upstream", "origin", branch]);
                    }
                    let out = git(&root, &command, Duration::from_secs(180)).await?;
                    let (out, _) = clip(out.trim(), MAX_OUTPUT_BYTES);
                    Ok(json!({"repo": repo, "branch": branch, "output": out}))
                }
            }
        })
    }
}

/// `status` with the repository's folder.
async fn current_status(root: &Path, repo: String) -> ToolResult {
    let out = git(root, &["status", "--porcelain=v1", "--branch"], Duration::from_secs(30)).await?;
    let mut map = status(&out);
    map.insert("repo".into(), json!(repo));
    Ok(Value::Object(map))
}

/// Runs git in `dir`; its output (stdout, then stderr), or its error text when it fails.
pub(crate) async fn git(dir: &Path, args: &[&str], timeout: Duration) -> Result<String, ToolError> {
    let mut full = vec!["-c", "core.quotepath=false", "-c", "color.ui=false"];
    full.extend_from_slice(args);
    // Never wait for a password prompt in a window nobody sees.
    let env = [("GIT_TERMINAL_PROMPT", "0"), ("GIT_PAGER", ""), ("LC_ALL", "C")];
    let Some(ran) = run_program("git", &full, dir, &env, timeout).await? else {
        return Err(ToolError(format!("git {} did not finish within {} s", args[0], timeout.as_secs())));
    };
    match ran.exit_code {
        // git says progress and notes (line endings…) on stderr: only worth it when nothing else came.
        Some(0) => Ok(if ran.stdout.trim().is_empty() { ran.stderr } else { ran.stdout }),
        _ => {
            let text = if ran.stderr.trim().is_empty() { ran.stdout } else { ran.stderr };
            Err(ToolError(format!("git {}: {}", args[0], clip(text.trim(), 4000).0)))
        }
    }
}

fn with_paths<'a>(command: &mut Vec<&'a str>, paths: &[&'a str]) {
    if !paths.is_empty() {
        command.push("--");
        command.extend_from_slice(paths);
    }
}

/// A path for git: relative to the repo, and never an option.
fn check_path(path: &str) -> Result<(), ToolError> {
    if path.trim().is_empty() || path.starts_with('-') {
        return Err(ToolError(format!("{path:?} is not a file path")));
    }
    Ok(())
}

/// A branch name or commit hash: plain characters only, never an option.
fn check_ref<'a>(name: Option<&'a str>, what: &str) -> Result<&'a str, ToolError> {
    let name = name.map(str::trim).unwrap_or_default();
    let fine = !name.is_empty()
        && !name.starts_with('-')
        && !name.contains("..")
        && name.chars().all(|c| c.is_alphanumeric() || matches!(c, '/' | '_' | '-' | '.'));
    if fine { Ok(name) } else { Err(ToolError(format!("give {what} (letters, digits, / _ - .)"))) }
}

/// `git status --porcelain=v1 --branch`, as branch, ahead/behind and files by kind.
pub(crate) fn status(out: &str) -> serde_json::Map<String, Value> {
    let mut lines = out.lines();
    let head = lines.next().unwrap_or_default().trim_start_matches("## ");
    let (branch, rest) = head.split_once("...").map_or((head, ""), |(b, r)| (b, r));
    let tracking = |word: &str| {
        rest.split(['[', ']', ',']).map(str::trim).find_map(|part| part.strip_prefix(word)?.trim().parse::<u32>().ok())
    };
    let (mut staged, mut changed, mut untracked, mut conflicts) = (vec![], vec![], vec![], vec![]);
    for line in lines.filter(|l| l.len() > 3) {
        let (x, y, file) = (&line[0..1], &line[1..2], line[3..].to_string());
        if x == "?" {
            untracked.push(file);
        } else if x == "U" || y == "U" || (x == "A" && y == "A") || (x == "D" && y == "D") {
            conflicts.push(file);
        } else {
            if x != " " {
                staged.push(format!("{x} {file}"));
            }
            if y != " " {
                changed.push(format!("{y} {file}"));
            }
        }
    }
    let clean = staged.is_empty() && changed.is_empty() && untracked.is_empty() && conflicts.is_empty();
    let mut map = serde_json::Map::new();
    map.insert("branch".into(), json!(branch.trim_start_matches("No commits yet on ")));
    map.insert("ahead".into(), json!(tracking("ahead").unwrap_or(0)));
    map.insert("behind".into(), json!(tracking("behind").unwrap_or(0)));
    map.insert("clean".into(), json!(clean));
    map.insert("staged".into(), json!(staged));
    map.insert("changed".into(), json!(changed));
    map.insert("untracked".into(), json!(untracked));
    if !conflicts.is_empty() {
        map.insert("conflicts".into(), json!(conflicts));
    }
    map
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_is_read_from_porcelain() {
        let out = "## main...origin/main [ahead 2, behind 1]\nM  src/a.rs\n M README.md\nMM both.rs\n?? new.txt\nUU fight.rs\n";
        let s = status(out);
        assert_eq!(s["branch"], "main");
        assert_eq!(s["ahead"], 2);
        assert_eq!(s["behind"], 1);
        assert_eq!(s["staged"], json!(["M src/a.rs", "M both.rs"]));
        assert_eq!(s["changed"], json!(["M README.md", "M both.rs"]));
        assert_eq!(s["untracked"], json!(["new.txt"]));
        assert_eq!(s["conflicts"], json!(["fight.rs"]));
        assert_eq!(s["clean"], false);
        assert_eq!(status("## main\n")["clean"], true);
    }

    #[test]
    fn tiers_follow_the_action() {
        assert_eq!(Git.tier(&json!({"action": "status"})), Tier::Read);
        assert_eq!(Git.tier(&json!({"action": "stage"})), Tier::Write);
        assert_eq!(Git.tier(&json!({"action": "commit"})), Tier::Message);
        assert_eq!(Git.tier(&json!({"action": "push"})), Tier::Message);
    }

    #[test]
    fn names_and_paths_are_never_options() {
        assert!(check_ref(Some("--force"), "x").is_err());
        assert!(check_ref(Some("a..b"), "x").is_err());
        assert!(check_ref(Some("fix the build"), "x").is_err());
        assert_eq!(check_ref(Some(" feature/fix-build "), "x").unwrap(), "feature/fix-build");
        assert!(check_path("-rf").is_err());
        assert!(check_path("src/main.rs").is_ok());
        assert!(parse_args::<GitArgs>(json!({"repo": ".", "action": "reset"})).is_err());
    }

    #[tokio::test]
    async fn works_in_a_real_repository() {
        let dir = tempfile::tempdir().unwrap();
        let cx = ToolCx::new(dir.path().to_path_buf(), dir.path().join("data"));
        let repo = dir.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        let quick = Duration::from_secs(30);
        if git(&repo, &["init", "-b", "main"], quick).await.is_err() {
            eprintln!("git is not installed; skipping");
            return;
        }
        git(&repo, &["config", "user.name", "Aureola Test"], quick).await.unwrap();
        git(&repo, &["config", "user.email", "aureola@example.invalid"], quick).await.unwrap();
        std::fs::write(repo.join("a.txt"), "one\n").unwrap();
        let run = |args: Value| Git.run(args, cx.clone());
        let s = run(json!({"repo": "repo", "action": "status"})).await.unwrap();
        assert_eq!(s["untracked"], json!(["a.txt"]));
        run(json!({"repo": "repo", "action": "stage"})).await.unwrap();
        let c = run(json!({"repo": "repo", "action": "commit", "message": "first"})).await.unwrap();
        assert!(c["commit"].as_str().unwrap().ends_with("first"), "{c}");
        std::fs::write(repo.join("a.txt"), "one\ntwo\n").unwrap();
        let d = run(json!({"repo": "repo", "action": "diff"})).await.unwrap();
        assert!(d["diff"].as_str().unwrap().contains("+two"), "{d}");
        run(json!({"repo": "repo", "action": "create_branch", "name": "fix"})).await.unwrap();
        let b = run(json!({"repo": "repo", "action": "branches"})).await.unwrap();
        assert_eq!(b["current"], "fix");
        let l = run(json!({"repo": "repo", "action": "log"})).await.unwrap();
        assert_eq!(l["commits"].as_array().unwrap().len(), 1);
        let err = run(json!({"repo": "repo", "action": "commit", "message": " "})).await.unwrap_err();
        assert!(err.0.contains("message"));
    }
}
