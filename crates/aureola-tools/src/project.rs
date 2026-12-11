//! `project`: the code projects Aureola works on (§7 "Project copilot"). Opening one gives the model
//! what a newcomer reads first: what kind of project it is and how to build, test and lint it, the
//! git state, the conventions file (AGENTS.md, CLAUDE.md…), the README's start, the top folder and
//! the docs. Aureola keeps a list of them with notes (decisions, conventions, where things are) in
//! `projects.json` in its data folder, never in the repo.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::check::{Check, guess};
use crate::files::blocking;
use crate::git::{git, status};
use crate::util::{clip, now_utc, resolve_path};
use crate::{BoxFuture, Tier, Tool, ToolCx, ToolError, ToolResult, parse_args};

/// Files that tell an agent how to work in a repo, in order of preference.
const INSTRUCTION_FILES: &[&str] =
    &["AGENTS.md", "CLAUDE.md", ".github/copilot-instructions.md", "GEMINI.md", "CONTRIBUTING.md"];
const SKIP_DIRS: &[&str] =
    &[".git", "target", "node_modules", "bin", "obj", "dist", "build", ".venv", "venv", "__pycache__"];
const MAX_NOTES: usize = 50;

/// One write of `projects.json` at a time.
static LOCK: Mutex<()> = Mutex::new(());

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Store {
    projects: Vec<Saved>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Saved {
    name: String,
    path: PathBuf,
    opened: String,
    #[serde(default)]
    notes: Vec<Note>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Note {
    at: String,
    text: String,
}

impl Store {
    fn file(data_dir: &Path) -> PathBuf {
        data_dir.join("projects.json")
    }

    fn load(data_dir: &Path) -> Self {
        fs::read_to_string(Self::file(data_dir)).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
    }

    fn save(&self, data_dir: &Path) -> Result<(), ToolError> {
        fs::create_dir_all(data_dir)?;
        let text = serde_json::to_vec_pretty(self).map_err(|e| ToolError(e.to_string()))?;
        aureola_core::fs::atomic_write(&Self::file(data_dir), &text).map_err(|e| ToolError(e.to_string()))
    }

    /// The project named `key` (its name, any case) or at the folder `key`.
    fn find(&mut self, key: &str, home: &Path) -> Option<&mut Saved> {
        let path = resolve_path(key, home);
        self.projects.iter_mut().find(|p| p.name.eq_ignore_ascii_case(key.trim()) || same_path(&p.path, &path))
    }
}

fn same_path(a: &Path, b: &Path) -> bool {
    a.to_string_lossy()
        .trim_end_matches(['\\', '/'])
        .eq_ignore_ascii_case(b.to_string_lossy().trim_end_matches(['\\', '/']))
}

pub struct Project;

#[derive(Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Action {
    Open,
    List,
    Note,
    Forget,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProjectArgs {
    action: Action,
    /// open: the folder; note, forget: the project's name or folder.
    #[serde(default)]
    project: Option<String>,
    /// open: a name to remember it by.
    #[serde(default)]
    name: Option<String>,
    /// note: what to remember.
    #[serde(default)]
    text: Option<String>,
}

impl Tool for Project {
    fn name(&self) -> &'static str {
        "project"
    }

    fn description(&self) -> &'static str {
        "Code projects the user works on. open (project = its folder, or a name from list): an overview to start \
         from: kind, the build/test/lint commands, git branch and changes, the repo's instructions for agents \
         (AGENTS.md, CLAUDE.md…) and README, the top folder, the docs, and your saved notes; Aureola remembers the \
         project. list: the projects you know. note (project, text): remember a decision, convention or fact about \
         a project for later. forget (project): drop it from the list. Open a project before working on its code."
    }

    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "action": {"type": "string", "enum": ["open", "list", "note", "forget"]},
                "project": {"type": "string", "description": "open: the folder (or a known name); note, forget: the name or folder."},
                "name": {"type": "string", "description": "open: a short name to remember it by (default: the folder's name)."},
                "text": {"type": "string", "description": "note: what to remember, one fact per note."}
            },
            "required": ["action"]
        })
    }

    fn tier(&self, args: &Value) -> Tier {
        match args["action"].as_str() {
            Some("note" | "forget") => Tier::Write,
            _ => Tier::Read,
        }
    }

    fn describe(&self, args: &Value) -> String {
        format!("{} {}", args["action"].as_str().unwrap_or("?"), args["project"].as_str().unwrap_or("")).trim().into()
    }

    fn run(&self, args: Value, cx: ToolCx) -> BoxFuture<'_, ToolResult> {
        Box::pin(async move {
            let args: ProjectArgs = parse_args(args)?;
            let key = args.project.as_deref().map(str::trim).filter(|p| !p.is_empty());
            match args.action {
                Action::List => {
                    let store = Store::load(&cx.data_dir);
                    let projects: Vec<Value> = store
                        .projects
                        .iter()
                        .map(|p| json!({"name": p.name, "path": p.path, "opened": p.opened, "notes": p.notes.len()}))
                        .collect();
                    Ok(json!({"projects": projects}))
                }
                Action::Open => {
                    let key = key.ok_or_else(|| ToolError("say which project: its folder".into()))?;
                    let folder = {
                        let mut store = Store::load(&cx.data_dir);
                        store.find(key, &cx.home).map_or_else(|| resolve_path(key, &cx.home), |p| p.path.clone())
                    };
                    if !folder.is_dir() {
                        return Err(ToolError(format!("{} is not a folder", folder.display())));
                    }
                    // The repository's top, when the folder is inside one.
                    let quick = Duration::from_secs(20);
                    let root = match git(&folder, &["rev-parse", "--show-toplevel"], quick).await {
                        Ok(top) => PathBuf::from(top.trim().replace('/', std::path::MAIN_SEPARATOR_STR)),
                        Err(_) => folder.clone(),
                    };
                    let git_state = match git(&root, &["status", "--porcelain=v1", "--branch"], quick).await {
                        Ok(out) => {
                            let s = status(&out);
                            let count = |k: &str| s.get(k).and_then(Value::as_array).map_or(0, Vec::len);
                            let last = git(&root, &["log", "-n3", "--date=short", "--pretty=format:%h %ad %s"], quick)
                                .await
                                .unwrap_or_default();
                            json!({
                                "branch": s["branch"], "clean": s["clean"], "ahead": s["ahead"], "behind": s["behind"],
                                "staged": count("staged"), "changed": count("changed"), "untracked": count("untracked"),
                                "last_commits": last.lines().collect::<Vec<_>>(),
                            })
                        }
                        Err(_) => Value::Null,
                    };
                    let data_dir = cx.data_dir.clone();
                    let wanted = args.name.clone();
                    blocking(move || {
                        let mut overview = overview(&root);
                        overview["git"] = git_state;
                        let _guard = LOCK.lock().expect("projects lock");
                        let mut store = Store::load(&data_dir);
                        let name = wanted
                            .map(|n| n.trim().to_string())
                            .filter(|n| !n.is_empty())
                            .or_else(|| store.find(&root.display().to_string(), &root).map(|p| p.name.clone()))
                            .unwrap_or_else(|| folder_name(&root));
                        store.projects.retain(|p| !same_path(&p.path, &root) && !p.name.eq_ignore_ascii_case(&name));
                        let notes = Store::load(&data_dir)
                            .projects
                            .into_iter()
                            .find(|p| same_path(&p.path, &root))
                            .map(|p| p.notes)
                            .unwrap_or_default();
                        overview["name"] = json!(name);
                        overview["notes"] =
                            json!(notes.iter().map(|n| format!("{}: {}", n.at, n.text)).collect::<Vec<_>>());
                        store.projects.insert(0, Saved { name, path: root, opened: now_utc(), notes });
                        store.save(&data_dir)?;
                        Ok(overview)
                    })
                    .await
                }
                Action::Note => {
                    let key = key.ok_or_else(|| ToolError("say which project".into()))?.to_string();
                    let text = args.text.as_deref().map(str::trim).unwrap_or_default().to_string();
                    if text.is_empty() {
                        return Err(ToolError("the note is empty".into()));
                    }
                    if crate::safety::looks_secret(&text) {
                        return Err(ToolError(
                            "that looks like a password, key or token; Aureola never stores those".into(),
                        ));
                    }
                    let _guard = LOCK.lock().expect("projects lock");
                    let mut store = Store::load(&cx.data_dir);
                    let project = store.find(&key, &cx.home).ok_or_else(|| {
                        ToolError(format!("no project {key:?}; open it first (project open with its folder)"))
                    })?;
                    project.notes.push(Note { at: now_utc(), text });
                    let extra = project.notes.len().saturating_sub(MAX_NOTES);
                    project.notes.drain(..extra);
                    let (name, count) = (project.name.clone(), project.notes.len());
                    store.save(&cx.data_dir)?;
                    Ok(json!({"project": name, "notes": count}))
                }
                Action::Forget => {
                    let key = key.ok_or_else(|| ToolError("say which project".into()))?.to_string();
                    let _guard = LOCK.lock().expect("projects lock");
                    let mut store = Store::load(&cx.data_dir);
                    let name = store
                        .find(&key, &cx.home)
                        .map(|p| p.name.clone())
                        .ok_or_else(|| ToolError(format!("no project {key:?}")))?;
                    store.projects.retain(|p| p.name != name);
                    store.save(&cx.data_dir)?;
                    Ok(json!({"forgot": name, "files": "untouched"}))
                }
            }
        })
    }
}

fn folder_name(path: &Path) -> String {
    path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned())
}

/// What the project is, read from its files.
fn overview(root: &Path) -> Value {
    let checks: serde_json::Map<String, Value> =
        [("build", Check::Build), ("test", Check::Test), ("lint", Check::Lint)]
            .into_iter()
            .filter_map(|(name, check)| guess(root, check).map(|c| (name.to_string(), json!(c))))
            .collect();
    let mut kinds = Vec::new();
    for (file, kind) in [
        ("Cargo.toml", "Rust"),
        ("package.json", "Node/JavaScript"),
        ("tsconfig.json", "TypeScript"),
        ("go.mod", "Go"),
        ("pyproject.toml", "Python"),
        ("requirements.txt", "Python"),
        ("pom.xml", "Java (Maven)"),
        ("build.gradle", "Java/Kotlin (Gradle)"),
        ("CMakeLists.txt", "C/C++ (CMake)"),
    ] {
        if root.join(file).exists() && !kinds.contains(&kind) {
            kinds.push(kind);
        }
    }
    if checks.get("build").and_then(Value::as_str).is_some_and(|c| c.starts_with("dotnet")) {
        kinds.push(".NET");
    }

    let instructions: Vec<Value> = INSTRUCTION_FILES
        .iter()
        .filter_map(|name| {
            let text = fs::read_to_string(root.join(name)).ok()?;
            Some(json!({"file": name, "text": clip(&text, 5000).0}))
        })
        .take(2)
        .collect();
    let readme = ["README.md", "README", "readme.md", "README.txt"]
        .iter()
        .find_map(|name| fs::read_to_string(root.join(name)).ok())
        .map(|text| clip(&text.lines().take(60).collect::<Vec<_>>().join("\n"), 3500).0);

    let mut top: Vec<String> = fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let dir = e.file_type().ok()?.is_dir();
            if dir && SKIP_DIRS.contains(&name.as_str()) {
                return None;
            }
            Some(if dir { format!("{name}/") } else { name })
        })
        .collect();
    top.sort_by_key(|n| (!n.ends_with('/'), n.to_lowercase()));
    top.truncate(80);

    let mut docs = Vec::new();
    for dir in ["docs", "doc", "adr", "specs"] {
        collect_markdown(root, &root.join(dir), &mut docs, 0);
    }
    docs.truncate(60);

    json!({
        "path": root.display().to_string(),
        "kind": kinds,
        "commands": checks,
        "instructions": instructions,
        "readme": readme,
        "top": top,
        "docs": docs,
    })
}

fn collect_markdown(root: &Path, dir: &Path, out: &mut Vec<String>, depth: usize) {
    if depth > 3 || out.len() >= 60 {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else { return };
    let mut entries: Vec<_> = entries.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let path = entry.path();
        if path.is_dir() {
            collect_markdown(root, &path, out, depth + 1);
        } else if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("md")) {
            let relative = path.strip_prefix(root).unwrap_or(&path);
            out.push(relative.display().to_string());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn opens_remembers_and_takes_notes() {
        let dir = tempfile::tempdir().unwrap();
        let cx = ToolCx::new(dir.path().to_path_buf(), dir.path().join("data"));
        let repo = dir.path().join("shop");
        fs::create_dir_all(repo.join("docs").join("specs")).unwrap();
        fs::create_dir_all(repo.join("src")).unwrap();
        fs::create_dir_all(repo.join("target")).unwrap();
        fs::write(repo.join("Cargo.toml"), "[package]\nname = \"shop\"").unwrap();
        fs::write(repo.join("AGENTS.md"), "Run cargo fmt before committing.").unwrap();
        fs::write(repo.join("README.md"), "# Shop\nA small shop.").unwrap();
        fs::write(repo.join("docs").join("specs").join("001-cart.md"), "# Cart").unwrap();

        let open = Project.run(json!({"action": "open", "project": "shop", "name": "Loja"}), cx.clone()).await.unwrap();
        assert_eq!(open["name"], "Loja");
        assert_eq!(open["kind"], json!(["Rust"]));
        assert!(open["commands"]["test"].as_str().unwrap().starts_with("cargo test"));
        assert_eq!(open["instructions"][0]["file"], "AGENTS.md");
        assert!(open["readme"].as_str().unwrap().starts_with("# Shop"));
        assert_eq!(open["top"], json!(["docs/", "src/", "AGENTS.md", "Cargo.toml", "README.md"]));
        assert_eq!(open["docs"], json!([format!("docs{0}specs{0}001-cart.md", std::path::MAIN_SEPARATOR)]));

        Project
            .run(json!({"action": "note", "project": "loja", "text": "Prices are in cents."}), cx.clone())
            .await
            .unwrap();
        let secret = Project
            .run(
                json!({"action": "note", "project": "Loja", "text": "api key sk-abcdefghijklmnopqrstuvwxyz123456"}),
                cx.clone(),
            )
            .await;
        assert!(secret.is_err());
        let again = Project.run(json!({"action": "open", "project": "Loja"}), cx.clone()).await.unwrap();
        assert_eq!(again["name"], "Loja");
        assert!(again["notes"][0].as_str().unwrap().ends_with("Prices are in cents."));
        let list = Project.run(json!({"action": "list"}), cx.clone()).await.unwrap();
        assert_eq!(list["projects"].as_array().unwrap().len(), 1);
        assert_eq!(list["projects"][0]["notes"], 1);
        Project.run(json!({"action": "forget", "project": "Loja"}), cx.clone()).await.unwrap();
        let list = Project.run(json!({"action": "list"}), cx).await.unwrap();
        assert!(list["projects"].as_array().unwrap().is_empty());
        assert!(repo.join("Cargo.toml").exists());
    }
}
