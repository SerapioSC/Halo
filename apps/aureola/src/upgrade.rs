//! Aureola improving itself: the `upgrade_self` tool takes the changes Aureola made to its own source
//! (with `edit_file`, checked with `run_check`), proves them (every test, then the release build),
//! puts the new `Aureola.exe` in place and restarts into it, and comes back to the old one by itself
//! if the new one does not open.
//!
//! - The integrity lock: some files hold Aureola's safety rules, its tiers, its core instructions and
//!   this lock itself. Their text is built into Aureola.exe; if Aureola's copy of them on disk differs,
//!   it refuses to upgrade. Only the user (or someone they trust) changes them, by hand.
//! - The guard: the old Aureola.exe, kept as `Aureola.rollback.exe`, waits for the new one to say it
//!   opened (`upgrade.json`: "ok"); if it closes or takes over 90 s, the guard puts the old one
//!   back and opens it, and tells why.
//! - Every upgrade goes into `upgrades.jsonl` in the data folder, and the user is told after the
//!   restart (with the files it changed): in the window and, when the phone has notices on, on the
//!   phone. An upgrade with no source file changed is refused: it would only claim a change.
//! - The preview: before applying a change to how Aureola looks, Aureola builds it and opens it for a
//!   few seconds in a window of its own (`AUREOLA_PREVIEW`: a scratch home, no microphone, phone,
//!   hotkeys or shortcut), and looks at a picture of it.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use aureola_tools::{BoxFuture, Tier, Tool, ToolCx, ToolError, ToolResult};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Aureola's source, where this Aureola.exe was built.
const SOURCE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");

/// The locked files, as they were when this Aureola.exe was built.
const LOCKED: [(&str, &str); 4] = [
    ("crates/aureola-tools/src/safety.rs", include_str!("../../../crates/aureola-tools/src/safety.rs")),
    ("crates/aureola-tools/src/lib.rs", include_str!("../../../crates/aureola-tools/src/lib.rs")),
    ("crates/aureola-agent/src/prompt.rs", include_str!("../../../crates/aureola-agent/src/prompt.rs")),
    ("apps/aureola/src/upgrade.rs", include_str!("upgrade.rs")),
];

/// Longest a test run or the release build may take.
const LONGEST: Duration = Duration::from_secs(30 * 60);
/// How long the new Aureola has to open before the guard puts the old one back.
const OPEN_WITHIN: Duration = Duration::from_secs(90);
/// Time for the answer to reach the user before the window closes.
const CLOSE_AFTER: Duration = Duration::from_secs(8);

const ROLLBACK_EXE: &str = "Aureola.rollback.exe";
const STATE_FILE: &str = "upgrade.json";
const HISTORY_FILE: &str = "upgrades.jsonl";
/// What each source file held at the last upgrade (a hash per file), to tell what really changed.
const FILES_FILE: &str = "upgrade-files.json";
/// Set for a preview of a new Aureola (see [`is_preview`]).
pub const PREVIEW_ENV: &str = "AUREOLA_PREVIEW";
/// The preview's Aureola home, in the data folder: no conversations, keys or phones of its own.
const PREVIEW_HOME: &str = "preview";
/// How long the preview may take to show its window, and then to settle before its picture.
const PREVIEW_OPEN: Duration = Duration::from_secs(40);
const PREVIEW_SETTLE: Duration = Duration::from_millis(3500);

/// Whether this Aureola is a preview of a change: it shows its window and nothing else (no
/// microphone, phone, hotkeys, shortcut or notices), and moves as if it had the keyboard.
pub fn is_preview() -> bool {
    std::env::var_os(PREVIEW_ENV).is_some()
}

/// The window, to close it for the restart (set once the window exists).
static WINDOW: OnceLock<eframe::egui::Context> = OnceLock::new();

pub fn set_window(ctx: &eframe::egui::Context) {
    let _ = WINDOW.set(ctx.clone());
}

/// The last upgrade and how it went.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct State {
    pub stamp: String,
    pub summary: String,
    /// "pending" (restarting into it), "ok" (it opened), "rolled_back".
    pub state: String,
    #[serde(default)]
    pub reason: Option<String>,
    /// Whether the user was told how it ended.
    #[serde(default)]
    pub told: bool,
    /// Going back to the previous Aureola, asked by the user (not an upgrade).
    #[serde(default)]
    pub back: bool,
    /// The source files this upgrade changed (since the one before).
    #[serde(default)]
    pub files: Vec<String>,
}

/// Every source file of Aureola (code, config, the phone app), with a hash of what it holds.
fn fingerprint(source: &Path) -> std::collections::BTreeMap<String, u64> {
    use std::hash::{Hash, Hasher};
    const KINDS: [&str; 8] = ["rs", "toml", "js", "html", "css", "java", "kts", "xml"];
    const SKIP: [&str; 5] = ["target", "build", ".gradle", "node_modules", ".git"];
    let mut files = std::collections::BTreeMap::new();
    let mut folders = vec![source.join("apps"), source.join("crates")];
    while let Some(folder) = folders.pop() {
        let Ok(entries) = std::fs::read_dir(&folder) else { continue };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().to_string();
            if path.is_dir() {
                if !SKIP.contains(&name.as_str()) {
                    folders.push(path);
                }
            } else if path.extension().is_some_and(|e| KINDS.contains(&e.to_string_lossy().as_ref()))
                && let Ok(bytes) = std::fs::read(&path)
            {
                let mut hasher = std::collections::hash_map::DefaultHasher::new();
                bytes.iter().filter(|b| **b != b'\r').for_each(|b| b.hash(&mut hasher));
                let relative = path.strip_prefix(source).unwrap_or(&path).to_string_lossy().replace('\\', "/");
                files.insert(relative, hasher.finish());
            }
        }
    }
    files
}

/// The files that differ between two fingerprints.
fn changed(
    before: &std::collections::BTreeMap<String, u64>,
    now: &std::collections::BTreeMap<String, u64>,
) -> Vec<String> {
    let mut names: Vec<String> =
        now.iter().filter(|(name, hash)| before.get(*name) != Some(hash)).map(|(n, _)| n.clone()).collect();
    names.extend(before.keys().filter(|name| !now.contains_key(*name)).map(|n| format!("{n} (removed)")));
    names
}

fn read_state(data_dir: &Path) -> Option<State> {
    serde_json::from_slice(&std::fs::read(data_dir.join(STATE_FILE)).ok()?).ok()
}

fn write_state(data_dir: &Path, state: &State) {
    if let Ok(text) = serde_json::to_vec_pretty(state) {
        let _ = std::fs::write(data_dir.join(STATE_FILE), text);
    }
}

fn remember(data_dir: &Path, state: &State) {
    use std::io::Write as _;
    if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(data_dir.join(HISTORY_FILE))
        && let Ok(line) = serde_json::to_string(state)
    {
        let _ = writeln!(file, "{line}");
    }
}

/// Called once the new Aureola is up: marks the upgrade as good. Returns what to tell the user, once.
pub fn opened(data_dir: &Path) -> Option<String> {
    let mut state = read_state(data_dir)?;
    let message = match state.state.as_str() {
        "pending" => {
            state.state = "ok".into();
            remember(data_dir, &state);
            if state.back {
                state.summary.clone()
            } else if state.files.is_empty() {
                format!("Atualizei e reiniciei: {}", state.summary)
            } else {
                let names: Vec<&str> = state.files.iter().map(|f| f.rsplit('/').next().unwrap_or(f)).collect();
                format!("Atualizei e reiniciei: {} (mudei: {})", state.summary, names.join(", "))
            }
        }
        "rolled_back" if !state.told => format!(
            "A versão nova não abriu ({}); voltei para a anterior. Nada se perdeu.",
            state.reason.clone().unwrap_or_else(|| "sem motivo".into())
        ),
        _ => return None,
    };
    state.told = true;
    write_state(data_dir, &state);
    Some(message)
}

/// When Aureola opens: the source as it is now is what this Aureola runs, so an upgrade counts only
/// what changes from here on.
pub fn baseline(data_dir: &Path) {
    let data_dir = data_dir.to_path_buf();
    std::thread::spawn(move || {
        let source = source();
        if source.join("Cargo.toml").is_file()
            && let Ok(bytes) = serde_json::to_vec(&fingerprint(&source))
        {
            let _ = std::fs::write(data_dir.join(FILES_FILE), bytes);
        }
    });
}

fn source() -> PathBuf {
    let path = PathBuf::from(SOURCE);
    std::fs::canonicalize(&path).map(|p| PathBuf::from(p.to_string_lossy().trim_start_matches(r"\\?\"))).unwrap_or(path)
}

/// The locked files whose text differs from what this Aureola was built with.
fn broken_locks(source: &Path) -> Vec<&'static str> {
    let same = |a: &str, b: &str| a.replace("\r\n", "\n") == b.replace("\r\n", "\n");
    LOCKED
        .iter()
        .filter(|(path, built)| std::fs::read_to_string(source.join(path)).map_or(true, |now| !same(&now, built)))
        .map(|(path, _)| *path)
        .collect()
}

/// Runs cargo in Aureola's source, without a window; `Err` holds the end of its output.
async fn cargo(source: &Path, args: &[&str]) -> Result<(), String> {
    let mut command = tokio::process::Command::new("cargo");
    command
        .args(args)
        .current_dir(source)
        .env("CARGO_INCREMENTAL", "0")
        .env("CARGO_PROFILE_DEV_DEBUG", "0")
        .env("CARGO_TERM_COLOR", "never")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    let run = command.output();
    let output = match tokio::time::timeout(LONGEST, run).await {
        Err(_) => {
            return Err(format!("cargo {} passou de {} min e foi parado", args.join(" "), LONGEST.as_secs() / 60));
        }
        Ok(Err(e)) => return Err(format!("não consegui rodar o cargo ({e}); ele está instalado?")),
        Ok(Ok(output)) => output,
    };
    if output.status.success() {
        return Ok(());
    }
    let text = format!("{}\n{}", String::from_utf8_lossy(&output.stderr), String::from_utf8_lossy(&output.stdout));
    Err(failure(&text))
}

/// The lines of cargo's output that say what failed (errors with their place, failing tests).
fn failure(text: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let mut kept = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        let t = line.trim_start();
        if t.starts_with("error") || t.starts_with("---- ") || t.contains("panicked at") || t.starts_with("failures:") {
            kept.extend(lines[i..(i + 6).min(lines.len())].iter().copied());
            kept.push("");
        }
        if kept.len() > 120 {
            break;
        }
    }
    if kept.is_empty() {
        kept = lines[lines.len().saturating_sub(40)..].to_vec();
    }
    kept.join("\n")
}

/// Seconds since 1970: names the copies of one upgrade.
fn stamp() -> String {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs()).to_string()
}

/// Puts `new` where the running Aureola.exe is (the running one is renamed aside: Windows never
/// overwrites a running program). Keeps the running one as the rollback copy when asked.
fn swap_in(new: &Path, keep_rollback: bool, stamp: &str) -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let dir = exe.parent().ok_or("no folder")?.to_path_buf();
    if std::fs::canonicalize(new).ok() == std::fs::canonicalize(&exe).ok() {
        return Err("esta Auréola está rodando direto da pasta de compilação; abra a Auréola instalada".into());
    }
    if keep_rollback {
        std::fs::copy(&exe, dir.join(ROLLBACK_EXE)).map_err(|e| format!("não consegui guardar a versão atual: {e}"))?;
    }
    let aside = dir.join(format!("Aureola.old-{stamp}.exe"));
    std::fs::rename(&exe, &aside).map_err(|e| format!("não consegui tirar a versão atual do lugar: {e}"))?;
    if let Err(e) = std::fs::copy(new, &exe) {
        let _ = std::fs::rename(&aside, &exe);
        return Err(format!("não consegui pôr a versão nova no lugar: {e}"));
    }
    Ok(exe)
}

/// Closes this Aureola a few seconds from now (so the answer reaches the user first).
fn close_soon() {
    std::thread::spawn(|| {
        std::thread::sleep(CLOSE_AFTER);
        if let Some(ctx) = WINDOW.get() {
            ctx.send_viewport_cmd(eframe::egui::ViewportCommand::Close);
            ctx.request_repaint();
        }
        // Without a window, or if it did not close.
        std::thread::sleep(Duration::from_secs(25));
        std::process::exit(0);
    });
}

// ---------- the guard ----------

/// `Aureola.rollback.exe --upgrade-guard <old pid> <Aureola.exe> <data folder>`: waits for the old Aureola
/// to close, opens the new one, and puts the old one back if the new one does not open.
pub fn guard(args: &[String]) -> std::process::ExitCode {
    let (Some(pid), Some(exe), Some(data_dir)) = (
        args.first().and_then(|p| p.parse::<u32>().ok()),
        args.get(1).map(PathBuf::from),
        args.get(2).map(PathBuf::from),
    ) else {
        return std::process::ExitCode::FAILURE;
    };
    for _ in 0..4 {
        crate::update::wait_for_exit(pid);
    }
    let reason = match std::process::Command::new(&exe).spawn() {
        Err(e) => format!("não abriu: {e}"),
        Ok(mut child) => {
            let started = Instant::now();
            loop {
                std::thread::sleep(Duration::from_millis(700));
                if read_state(&data_dir).is_some_and(|s| s.state == "ok") {
                    return std::process::ExitCode::SUCCESS;
                }
                if let Ok(Some(status)) = child.try_wait() {
                    break format!("fechou logo ao abrir ({status})");
                }
                if started.elapsed() > OPEN_WITHIN {
                    let _ = child.kill();
                    break format!("não terminou de abrir em {} s", OPEN_WITHIN.as_secs());
                }
            }
        }
    };
    // Put the old Aureola back: this very program.
    let stamp = stamp();
    if let Ok(me) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let _ = std::fs::rename(&exe, dir.join(format!("Aureola.broken-{stamp}.exe")));
        let _ = std::fs::copy(&me, &exe);
    }
    let mut state = read_state(&data_dir).unwrap_or_default();
    state.state = "rolled_back".into();
    state.reason = Some(reason);
    state.told = false;
    write_state(&data_dir, &state);
    remember(&data_dir, &state);
    let _ = std::process::Command::new(&exe).spawn();
    std::process::ExitCode::SUCCESS
}

// ---------- the tool ----------

pub struct UpgradeSelf;

#[derive(Deserialize)]
struct Args {
    action: String,
    #[serde(default)]
    summary: Option<String>,
    #[serde(default)]
    chat: bool,
}

impl Tool for UpgradeSelf {
    fn name(&self) -> &'static str {
        "upgrade_self"
    }

    fn description(&self) -> &'static str {
        "Aureola's own upgrade: puts changes to Aureola's own source code into the running Aureola. The order is always: \
         edit_file, run_check until it passes, preview for anything visible, then apply. \
         status: where Aureola's source is, its version, the locked files, the last upgrade, and changed_since_open \
         (the source files changed since this Aureola opened: what apply would put in; empty means nothing changed \
         yet). \
         preview (chat true: the chat open; default: only the orb): builds the release from the source as it is, \
         opens it for a few seconds in a window of its own with nothing in it (no conversations, microphone or \
         phone) and answers with a picture of it. Look at the picture: if the change is not there or looks wrong, \
         fix it and preview again. \
         apply (summary: one sentence in Portuguese of what changed, for the user): refused when no source file \
         changed; checks the locked files, runs every test, builds the release, swaps in the new Aureola.exe and \
         restarts into it (a few seconds after this answer); if the new one does not open, the old one comes back \
         by itself. Fails with the test or build errors: fix them and apply again. \
         rollback: back to the Aureola from before the last upgrade, and restart."
    }

    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "action": { "type": "string", "enum": ["status", "preview", "apply", "rollback"] },
                "summary": { "type": "string", "description": "For apply: one sentence in Portuguese, for the user." },
                "chat": { "type": "boolean", "description": "For preview: show the chat open (default: only the orb)." }
            },
            "required": ["action"]
        })
    }

    fn tier(&self, args: &Value) -> Tier {
        match args["action"].as_str() {
            Some("status") => Tier::Read,
            // Builds and opens Aureola's own code, in a window of its own, and closes it.
            Some("preview") => Tier::Write,
            _ => Tier::Danger,
        }
    }

    fn describe(&self, args: &Value) -> String {
        match args["action"].as_str() {
            Some("apply") => {
                format!("atualizar a própria Auréola e reiniciar: {}", args["summary"].as_str().unwrap_or(""))
            }
            Some("rollback") => "voltar a Auréola para a versão anterior e reiniciar".into(),
            Some("preview") => "compilar e abrir uma prévia da Auréola novo".into(),
            _ => "ver o estado do código da Auréola".into(),
        }
    }

    fn run(&self, args: Value, cx: ToolCx) -> BoxFuture<'_, ToolResult> {
        Box::pin(async move {
            let args: Args = aureola_tools::parse_args(args)?;
            let source = source();
            let data_dir = cx.data_dir.clone();
            match args.action.as_str() {
                "status" => {
                    let exe = std::env::current_exe().ok();
                    let rollback = exe.as_ref().and_then(|e| e.parent()).map(|d| d.join(ROLLBACK_EXE));
                    Ok(json!({
                        "source": source.display().to_string(),
                        "source_found": source.join("Cargo.toml").is_file(),
                        "version": aureola_core::VERSION,
                        "running": exe.map(|e| e.display().to_string()),
                        "locked_files": LOCKED.iter().map(|(p, _)| *p).collect::<Vec<_>>(),
                        "locked_changed": broken_locks(&source),
                        "last_upgrade": read_state(&data_dir),
                        "rollback_ready": rollback.is_some_and(|r| r.is_file()),
                        "changed_since_open": changed_since_open(&source, &data_dir),
                        "how": "edit the source with edit_file, run_check until it passes, preview anything visible, then apply",
                    }))
                }
                "preview" => preview(&source, &data_dir, args.chat).await,
                "apply" => apply(&source, &data_dir, args.summary.unwrap_or_default()).await,
                "rollback" => rollback(&data_dir),
                other => Err(ToolError(format!("ação desconhecida: {other}"))),
            }
        })
    }
}

/// The source files changed since this Aureola opened (or since the last upgrade); `None` when that
/// is not known.
fn changed_since_open(source: &Path, data_dir: &Path) -> Option<Vec<String>> {
    let before: std::collections::BTreeMap<String, u64> =
        serde_json::from_slice(&std::fs::read(data_dir.join(FILES_FILE)).ok()?).ok()?;
    Some(changed(&before, &fingerprint(source)))
}

/// Builds the release from the source as it is, opens it in a window of its own for a few seconds
/// (a scratch home; see [`is_preview`]), and answers with a picture of that window.
async fn preview(source: &Path, data_dir: &Path, chat: bool) -> ToolResult {
    let fail = |e: String| ToolError(e);
    if !source.join("Cargo.toml").is_file() {
        return Err(fail(format!("não achei o código da Auréola em {}", source.display())));
    }
    cargo(source, &["build", "--release", "-p", "aureola-app", "--quiet"])
        .await
        .map_err(|e| fail(format!("the release build failed (fix it, then preview again):\n{e}")))?;
    let built = source.join("target").join("release").join("Aureola.exe");
    let home = data_dir.join(PREVIEW_HOME);
    let window = json!({ "position": [60.0, 60.0], "size": [1100.0, 760.0], "maximized": false,
                         "sidebar": false, "wake": false, "chat": chat });
    std::fs::create_dir_all(home.join("data"))
        .and_then(|()| std::fs::write(home.join("data").join("window.json"), window.to_string()))
        .map_err(|e| fail(format!("could not prepare the preview: {e}")))?;
    let mut child = std::process::Command::new(&built)
        .env("AUREOLA_HOME", &home)
        .env(PREVIEW_ENV, "1")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| fail(format!("could not open the preview: {e}")))?;
    let started = Instant::now();
    let picture = loop {
        tokio::time::sleep(Duration::from_millis(400)).await;
        if let Ok(Some(status)) = child.try_wait() {
            break Err(format!(
                "the new Aureola closed as it opened ({status}): it would not start. Its log is in {}",
                home.join("data").join("logs").display()
            ));
        }
        if aureola_tools::desktop::window_of(child.id()).is_some() {
            tokio::time::sleep(PREVIEW_SETTLE).await;
            break aureola_tools::desktop::picture_of(child.id()).map_err(|e| e.0);
        }
        if started.elapsed() > PREVIEW_OPEN {
            break Err(format!("the new Aureola did not show its window in {} s", PREVIEW_OPEN.as_secs()));
        }
    };
    let _ = child.kill();
    let _ = child.wait();
    let png = picture.map_err(fail)?;
    // Kept, so the user can look at it too.
    let saved = home.join("preview.png");
    let _ = std::fs::write(&saved, &png);
    Ok(json!({
        "built": true,
        "saved": saved.display().to_string(),
        "shows": if chat { "the chat open, in a new conversation" } else { "only the orb (the chat closed)" },
        "note": "the new Aureola, built from the source as it is now, in a window of its own with nothing in it. Check \
                 in the picture that the change is really there and looks right before apply.",
        aureola_tools::PICTURE: aureola_tools::picture("image/png", aureola_tools::util::base64(&png)),
    }))
}

async fn apply(source: &Path, data_dir: &Path, summary: String) -> ToolResult {
    let fail = |e: String| ToolError(e);
    if summary.trim().is_empty() {
        return Err(fail("diga em summary, em uma frase, o que mudou".into()));
    }
    if !source.join("Cargo.toml").is_file() {
        return Err(fail(format!("não achei o código da Auréola em {}", source.display())));
    }
    // The change must be in the code: an upgrade with nothing new would only claim it.
    let now = fingerprint(source);
    let before: Option<std::collections::BTreeMap<String, u64>> =
        std::fs::read(data_dir.join(FILES_FILE)).ok().and_then(|b| serde_json::from_slice(&b).ok());
    let files = before.as_ref().map(|before| changed(before, &now)).unwrap_or_default();
    if before.is_some() && files.is_empty() {
        return Err(fail(
            "nothing in Aureola's source changed since the last upgrade, so there is nothing to put in. The change \
             you describe is not in the code yet: make it with edit_file (read the file first), run_check until \
             it passes, then apply. Never tell the user it is done before apply succeeds."
                .into(),
        ));
    }
    let broken = broken_locks(source);
    if !broken.is_empty() {
        return Err(fail(format!(
            "integrity lock: these files hold Aureola's safety rules and may only be changed by the user, by hand: {}. \
             Put them back as they were (undo) and apply again; tell the user if the change really needs them.",
            broken.join(", ")
        )));
    }
    cargo(source, &["test", "--workspace", "--quiet"])
        .await
        .map_err(|e| fail(format!("tests failed, nothing changed:\n{e}")))?;
    cargo(source, &["build", "--release", "-p", "aureola-app", "--quiet"])
        .await
        .map_err(|e| fail(format!("the release build failed, nothing changed:\n{e}")))?;
    let built = source.join("target").join("release").join("Aureola.exe");
    let stamp = stamp();
    let exe = swap_in(&built, true, &stamp).map_err(fail)?;
    let state = State { stamp, summary, state: "pending".into(), files: files.clone(), ..State::default() };
    write_state(data_dir, &state);
    remember(data_dir, &state);
    if let Ok(bytes) = serde_json::to_vec(&now) {
        let _ = std::fs::write(data_dir.join(FILES_FILE), bytes);
    }
    let guard = exe.parent().map(|d| d.join(ROLLBACK_EXE)).unwrap_or_default();
    let pid = std::process::id().to_string();
    let (exe_text, data_text) = (exe.display().to_string(), data_dir.display().to_string());
    aureola_client::launch::spawn_detached(&guard, &["--upgrade-guard", &pid, &exe_text, &data_text]).map_err(|e| {
        fail(format!("a versão nova está no lugar, mas não consegui reiniciar ({e}); feche e abra a Auréola"))
    })?;
    close_soon();
    Ok(json!({
        "ok": true,
        "done": "tests and the release build passed; the new Aureola.exe is in place",
        "files_changed": files,
        "next": "Aureola restarts in a few seconds and tells the user when it is back, with the files changed. Say so \
                 in one short sentence, naming only what these files really changed",
    }))
}

fn rollback(data_dir: &Path) -> ToolResult {
    let exe = std::env::current_exe().map_err(|e| ToolError(e.to_string()))?;
    let old = exe.parent().map(|d| d.join(ROLLBACK_EXE)).unwrap_or_default();
    if !old.is_file() {
        return Err(ToolError("não há versão anterior guardada".into()));
    }
    let stamp = stamp();
    // The rollback copy stays where it is (a second rollback needs it too).
    let target = std::env::temp_dir().join(format!("aureola-rollback-{stamp}.exe"));
    std::fs::copy(&old, &target).map_err(|e| ToolError(e.to_string()))?;
    let exe = swap_in(&target, false, &stamp).map_err(ToolError)?;
    let _ = std::fs::remove_file(&target);
    let state = State {
        stamp,
        summary: "Voltei para a versão anterior da Auréola, como você pediu.".into(),
        state: "pending".into(),
        back: true,
        ..State::default()
    };
    write_state(data_dir, &state);
    remember(data_dir, &state);
    let pid = std::process::id().to_string();
    aureola_client::launch::spawn_detached(&exe, &["--after", &pid]).map_err(|e| ToolError(e.to_string()))?;
    close_soon();
    Ok(json!({ "ok": true, "next": "Aureola restarts into the previous version in a few seconds" }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "builds the release and opens a preview of it: run by hand (AUREOLA_PREVIEW_TEST: a scratch folder)"]
    fn a_real_preview() {
        let data_dir =
            PathBuf::from(std::env::var("AUREOLA_PREVIEW_TEST").expect("AUREOLA_PREVIEW_TEST: a scratch folder"));
        std::fs::create_dir_all(&data_dir).unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        for chat in [false, true] {
            let answer = runtime.block_on(preview(&source(), &data_dir, chat)).unwrap();
            assert_eq!(answer[aureola_tools::PICTURE]["mime_type"], "image/png");
            let saved = PathBuf::from(answer["saved"].as_str().unwrap());
            let copy = data_dir.join(if chat { "preview-chat.png" } else { "preview-orb.png" });
            std::fs::copy(&saved, &copy).unwrap();
            println!("{}: {} bytes", copy.display(), std::fs::metadata(&copy).unwrap().len());
        }
    }

    #[test]
    fn the_locked_files_are_as_built() {
        assert!(broken_locks(&source()).is_empty(), "built from this very source");
    }

    #[test]
    fn a_changed_locked_file_is_caught() {
        let dir = tempfile::tempdir().unwrap();
        for (path, text) in LOCKED {
            let file = dir.path().join(path);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(&file, text.replace('\n', "\r\n")).unwrap();
        }
        assert!(broken_locks(dir.path()).is_empty(), "line endings do not count");
        std::fs::write(dir.path().join("crates/aureola-tools/src/safety.rs"), "// no rules").unwrap();
        assert_eq!(broken_locks(dir.path()), vec!["crates/aureola-tools/src/safety.rs"]);
    }

    #[test]
    fn the_user_is_told_once() {
        let dir = tempfile::tempdir().unwrap();
        let state =
            State {
                stamp: "1".into(), summary: "voz mais rápida".into(), state: "pending".into(), ..State::default()
            };
        write_state(dir.path(), &state);
        assert_eq!(opened(dir.path()).as_deref(), Some("Atualizei e reiniciei: voz mais rápida"));
        assert_eq!(opened(dir.path()), None);
        let back = State { state: "rolled_back".into(), reason: Some("fechou".into()), ..state };
        write_state(dir.path(), &back);
        assert!(opened(dir.path()).unwrap().contains("voltei para a anterior"));
        assert_eq!(opened(dir.path()), None);
    }

    #[test]
    fn only_real_changes_count() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("apps/aureola/src/app.rs");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::create_dir_all(dir.path().join("apps/aureola/target")).unwrap();
        std::fs::write(&file, "fn a() {}\n").unwrap();
        std::fs::write(dir.path().join("apps/aureola/target/x.rs"), "built").unwrap();
        let before = fingerprint(dir.path());
        assert_eq!(before.keys().collect::<Vec<_>>(), ["apps/aureola/src/app.rs"], "build folders are not source");
        std::fs::write(&file, "fn a() {}\r\n").unwrap();
        assert!(changed(&before, &fingerprint(dir.path())).is_empty(), "line endings are not a change");
        std::fs::write(&file, "fn a() { b() }\n").unwrap();
        assert_eq!(changed(&before, &fingerprint(dir.path())), ["apps/aureola/src/app.rs"]);
    }

    #[test]
    fn failures_keep_the_errors() {
        let out = "   Compiling x\nerror[E0425]: cannot find value `y`\n --> src/a.rs:3:5\n  |\n3 | y\n\nwarning: z\n";
        let kept = failure(out);
        assert!(kept.contains("E0425") && kept.contains("src/a.rs:3:5"));
        assert!(!kept.contains("Compiling"));
    }
}
