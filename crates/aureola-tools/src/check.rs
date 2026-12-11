//! `run_check`: builds, tests or lints a project and says what failed, as a list of problems with
//! file and line (Rust, TypeScript, C#, Go, Python, gcc-style tools), plus the end of the output.
//! The project kind is found from its files; a command of the model's own replaces the guess.
//! This is the "run" half of the fix loop: run, read the first problem, edit, run again.

use std::path::Path;
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};

use crate::shell::powershell;
use crate::util::{clip, resolve_path};
use crate::{BoxFuture, Tier, Tool, ToolCx, ToolError, ToolResult, parse_args};

/// Problems listed per run.
const MAX_PROBLEMS: usize = 15;
/// The end of the output kept.
const TAIL_BYTES: usize = 6 * 1024;

pub struct RunCheck;

#[derive(Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
#[serde(rename_all = "snake_case")]
pub enum Check {
    #[default]
    Build,
    Test,
    Lint,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RunCheckArgs {
    path: String,
    #[serde(default)]
    check: Check,
    /// A command of the model's own, run in `path` (PowerShell).
    #[serde(default)]
    command: Option<String>,
    #[serde(default)]
    timeout_secs: Option<u64>,
}

impl Tool for RunCheck {
    fn name(&self) -> &'static str {
        "run_check"
    }

    fn description(&self) -> &'static str {
        "Build, test or lint a code project and get back whether it passed, the problems found (file, line, \
         message; the first one is usually the cause) and the end of the output. The command is chosen from the \
         project's files (Cargo.toml: cargo; package.json: npm scripts; go.mod: go; *.sln/*.csproj: dotnet; \
         pyproject.toml/requirements.txt: pytest, compileall, ruff); pass command to run another one. Use it in \
         the fix loop: run, read the code at the first problem, fix it with edit_file, run again."
    }

    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "path": {"type": "string", "description": "The project folder."},
                "check": {"type": "string", "enum": ["build", "test", "lint"], "description": "Default build."},
                "command": {"type": "string", "description": "Run this PowerShell command in the folder instead of the guessed one."},
                "timeout_secs": {"type": "integer", "minimum": 10, "maximum": 1800, "description": "Default 600."}
            },
            "required": ["path"]
        })
    }

    fn tier(&self, args: &Value) -> Tier {
        // It runs the project's code (build scripts, tests).
        match args["command"].as_str() {
            Some(command) => crate::safety::shell_tier(command).max(Tier::Danger),
            None => Tier::Danger,
        }
    }

    fn describe(&self, args: &Value) -> String {
        match args["command"].as_str() {
            Some(command) => command.to_string(),
            None => format!("{} {}", args["check"].as_str().unwrap_or("build"), args["path"].as_str().unwrap_or("?")),
        }
    }

    fn run(&self, args: Value, cx: ToolCx) -> BoxFuture<'_, ToolResult> {
        Box::pin(async move {
            let args: RunCheckArgs = parse_args(args)?;
            let root = resolve_path(&args.path, &cx.home);
            if !root.is_dir() {
                return Err(ToolError(format!("{} is not a folder", root.display())));
            }
            let command = match args.command.filter(|c| !c.trim().is_empty()) {
                Some(command) => command,
                None => guess(&root, args.check).ok_or_else(|| {
                    ToolError(format!(
                        "Aureola does not know how to {} this project; pass command (e.g. the one in its README)",
                        match args.check {
                            Check::Build => "build",
                            Check::Test => "test",
                            Check::Lint => "lint",
                        }
                    ))
                })?,
            };
            let timeout = Duration::from_secs(args.timeout_secs.unwrap_or(600).clamp(10, 1800));
            let started = std::time::Instant::now();
            let Some(ran) = powershell(&command, &root, timeout).await? else {
                return Ok(json!({
                    "command": command,
                    "passed": false,
                    "timed_out": true,
                    "error": format!("it did not finish within {} s and was stopped", timeout.as_secs()),
                }));
            };
            let output = match (ran.stdout.is_empty(), ran.stderr.is_empty()) {
                (_, true) => ran.stdout,
                (true, false) => ran.stderr,
                (false, false) => format!("{}\n{}", ran.stdout, ran.stderr),
            };
            let passed = ran.exit_code == Some(0);
            let problems = problems(&output, &root);
            let errors = problems.iter().filter(|p| p["severity"] == "error").count();
            let (tail, _) = clip(tail(&output, TAIL_BYTES), TAIL_BYTES);
            Ok(json!({
                "command": command,
                "passed": passed,
                "exit_code": ran.exit_code,
                "seconds": started.elapsed().as_secs(),
                "errors": errors,
                "warnings": problems.len() - errors,
                "problems": problems.into_iter().take(MAX_PROBLEMS).collect::<Vec<_>>(),
                "summary": summary(&output),
                "output_end": tail,
            }))
        })
    }
}

/// The command for `check` in the project at `root`, from its files.
pub fn guess(root: &Path, check: Check) -> Option<String> {
    let has = |name: &str| root.join(name).exists();
    let any_ext = |ext: &str| {
        std::fs::read_dir(root)
            .into_iter()
            .flatten()
            .flatten()
            .any(|e| e.path().extension().is_some_and(|x| x.eq_ignore_ascii_case(ext)))
    };
    if has("Cargo.toml") {
        return Some(
            match check {
                Check::Build => "cargo build --all-targets --color never",
                Check::Test => "cargo test --color never",
                Check::Lint => "cargo clippy --all-targets --color never -- -D warnings",
            }
            .into(),
        );
    }
    if has("package.json") {
        let scripts: Vec<String> = std::fs::read_to_string(root.join("package.json"))
            .ok()
            .and_then(|text| serde_json::from_str::<Value>(&text).ok())
            .and_then(|v| v["scripts"].as_object().map(|s| s.keys().cloned().collect()))
            .unwrap_or_default();
        let script = match check {
            Check::Build => ["build", "typecheck", "compile"].iter().find(|s| scripts.iter().any(|x| x == *s)),
            Check::Test => ["test"].iter().find(|s| scripts.iter().any(|x| x == *s)),
            Check::Lint => ["lint", "check"].iter().find(|s| scripts.iter().any(|x| x == *s)),
        };
        return match (script, check) {
            (Some(script), _) => Some(format!("npm run {script} --silent")),
            (None, Check::Build) if has("tsconfig.json") => Some("npx --no-install tsc --noEmit --pretty false".into()),
            _ => None,
        };
    }
    if has("go.mod") {
        return Some(
            match check {
                Check::Build => "go build ./...",
                Check::Test => "go test ./...",
                Check::Lint => "go vet ./...",
            }
            .into(),
        );
    }
    if any_ext("sln") || any_ext("slnx") || any_ext("csproj") || any_ext("fsproj") {
        return match check {
            Check::Build => Some("dotnet build -nologo -clp:NoSummary".into()),
            Check::Test => Some("dotnet test -nologo".into()),
            Check::Lint => Some("dotnet format --verify-no-changes".into()),
        };
    }
    if has("pyproject.toml") || has("requirements.txt") || has("setup.py") {
        return Some(
            match check {
                Check::Build => "python -m compileall -q .",
                Check::Test => "python -m pytest -q",
                Check::Lint => "python -m ruff check .",
            }
            .into(),
        );
    }
    None
}

/// The last `max` bytes of `text`, from a line start.
fn tail(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let mut start = text.len() - max;
    while !text.is_char_boundary(start) {
        start += 1;
    }
    let from = text[start..].find('\n').map_or(start, |i| start + i + 1);
    &text[from..]
}

/// Result lines worth seeing first ("test result: …", "N passed", "Build FAILED").
fn summary(output: &str) -> Vec<String> {
    output
        .lines()
        .map(str::trim)
        .filter(|l| {
            let lower = l.to_ascii_lowercase();
            lower.starts_with("test result:")
                || lower.starts_with("error: could not compile")
                || lower.starts_with("tests:")
                || lower.starts_with("build failed")
                || lower.starts_with("build succeeded")
                || lower.contains(" passed")
                    && (lower.contains(" failed") || lower.starts_with('=') || lower.contains(" in "))
                || lower.starts_with("failed ") && lower.contains("::")
                || lower.starts_with("--- fail:")
                || lower.starts_with("fail\t")
        })
        .take(12)
        .map(str::to_string)
        .collect()
}

/// Problems with a place in the code, from compiler and test output of the common tools.
pub fn problems(output: &str, root: &Path) -> Vec<Value> {
    let mut found: Vec<Value> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut push = |file: &str, line: u32, column: Option<u32>, severity: &str, message: &str| {
        let file = file.trim().trim_start_matches("./").replace('/', std::path::MAIN_SEPARATOR_STR);
        let message = message.trim();
        if file.is_empty() || message.is_empty() || !seen.insert((file.clone(), line, message.to_string())) {
            return;
        }
        let exists = root.join(&file).exists() || Path::new(&file).is_absolute();
        if !exists && !file.contains(['.', '\\', '/']) {
            return;
        }
        found.push(json!({"file": file, "line": line, "column": column, "severity": severity, "message": message}));
    };

    let lines: Vec<&str> = output.lines().collect();
    // Rust: "error[E0308]: mismatched types" then "  --> src/main.rs:4:18".
    let mut pending: Option<(&str, String)> = None;
    for (i, raw) in lines.iter().enumerate() {
        let line = raw.trim_end();
        let trimmed = line.trim_start();
        if let Some((severity, message)) = rust_heading(trimmed) {
            pending = Some((severity, message));
            continue;
        }
        if let Some(place) = trimmed.strip_prefix("--> ")
            && let Some((severity, message)) = pending.take()
            && let Some((file, line_no, column)) = colon_place(place)
        {
            push(file, line_no, column, severity, &message);
            continue;
        }
        // Rust test panics: "thread 'tests::x' panicked at src/lib.rs:10:5:" then the message.
        if let Some(rest) = trimmed.strip_prefix("thread '")
            && let Some(at) = rest.find("' panicked at ")
        {
            let place = rest[at + "' panicked at ".len()..].trim_end_matches(':');
            if let Some((file, line_no, column)) = colon_place(place) {
                let message = lines.get(i + 1).map_or("panicked", |m| m.trim());
                push(file, line_no, column, "error", &format!("test {} panicked: {message}", &rest[..at]));
            }
            continue;
        }
        // MSBuild / tsc: "src\a.cs(12,5): error CS1002: ; expected [x.csproj]".
        if let Some((file, line_no, column, severity, message)) = paren_place(trimmed) {
            push(file, line_no, column, severity, message.split(" [").next().unwrap_or(message));
            continue;
        }
        // Python: '  File "app/x.py", line 3, in <module>' (the last frame counts), then the error.
        if let Some(rest) = trimmed.strip_prefix("File \"")
            && let Some((file, rest)) = rest.split_once("\", line ")
        {
            let line_no = rest.split(|c: char| !c.is_ascii_digit()).next().and_then(|n| n.parse().ok());
            let error = lines[i + 1..]
                .iter()
                .map(|l| l.trim())
                .find(|l| !l.is_empty() && !l.starts_with("File \"") && l.contains(':') && !l.starts_with('^'))
                .filter(|l| l.split(':').next().is_some_and(|k| k.ends_with("Error") || k.ends_with("Exception")));
            if let (Some(line_no), Some(error)) = (line_no, error)
                && !file.contains("site-packages")
                && !file.starts_with('<')
            {
                push(file, line_no, None, "error", error);
            }
            continue;
        }
        // gcc, go, eslint (unix), many others: "file:line:col: error: message" or "file:line: message".
        if let Some((file, line_no, column, severity, message)) = gnu_place(trimmed) {
            push(file, line_no, column, severity, message);
        }
    }
    // Errors first, in the order they came.
    found.sort_by_key(|p| p["severity"] != "error");
    found
}

/// `error[E0308]: mismatched types` → ("error", "E0308: mismatched types").
fn rust_heading(line: &str) -> Option<(&'static str, String)> {
    let (severity, rest) = match line.strip_prefix("error") {
        Some(rest) => ("error", rest),
        None => ("warning", line.strip_prefix("warning")?),
    };
    let (code, message) = if let Some(rest) = rest.strip_prefix('[') {
        let (code, message) = rest.split_once("]: ")?;
        (Some(code), message)
    } else {
        (None, rest.strip_prefix(": ")?)
    };
    // Summaries, not problems.
    if message.starts_with("could not compile")
        || message.contains("warnings emitted")
        || message.contains("warning emitted")
    {
        return None;
    }
    Some((severity, code.map_or_else(|| message.to_string(), |c| format!("{c}: {message}"))))
}

/// `src/main.rs:4:18` (a drive letter allowed) → file, line, column.
fn colon_place(place: &str) -> Option<(&str, u32, Option<u32>)> {
    let place = place.trim();
    let (head, last) = place.rsplit_once(':')?;
    let last_n: u32 = last.trim().parse().ok()?;
    match head.rsplit_once(':') {
        Some((file, line)) if line.trim().parse::<u32>().is_ok() && file.len() > 1 => {
            Some((file, line.trim().parse().ok()?, Some(last_n)))
        }
        _ if head.len() > 1 => Some((head, last_n, None)),
        _ => None,
    }
}

/// `path(12,5): error CODE: message` → file, line, column, severity, message.
fn paren_place(line: &str) -> Option<(&str, u32, Option<u32>, &'static str, &str)> {
    let open = line.find('(')?;
    let close = open + line[open..].find("): ")?;
    let file = &line[..open];
    if file.is_empty() || file.contains(' ') && !file.contains(['\\', '/']) {
        return None;
    }
    let mut numbers = line[open + 1..close].split(',').map(|n| n.trim().parse::<u32>());
    let line_no = numbers.next()?.ok()?;
    let column = numbers.next().and_then(Result::ok);
    let rest = &line[close + 3..];
    let (severity, message) = severity_of(rest)?;
    Some((file, line_no, column, severity, message))
}

/// `file:line:col: error: message`, `file:line: warning: message` or `file:line:col: message`.
fn gnu_place(line: &str) -> Option<(&str, u32, Option<u32>, &'static str, &str)> {
    // Skip a drive letter's colon when looking for the place.
    let skip =
        if line.len() > 2 && line.as_bytes()[1] == b':' && line.as_bytes()[0].is_ascii_alphabetic() { 2 } else { 0 };
    let mut parts = line[skip..].splitn(4, ':');
    let file = &line[..skip + parts.next()?.len()];
    let line_no: u32 = parts.next()?.trim().parse().ok()?;
    let third = parts.next()?;
    let (column, rest) = match third.trim().parse::<u32>() {
        Ok(column) => (Some(column), parts.next()?),
        Err(_) => (None, &line[line.find(third)?..]),
    };
    if file.contains(' ') && !file.contains(['\\', '/']) || !file.contains('.') {
        return None;
    }
    let rest = rest.trim();
    match severity_of(rest) {
        Some(found) => Some((file, line_no, column, found.0, found.1)),
        // go and friends say no severity: an error.
        None if column.is_some() => Some((file, line_no, column, "error", rest)),
        None => None,
    }
}

/// `error CS1002: ; expected` / `error: x` / `warning TS6133: y` → severity, message.
fn severity_of(rest: &str) -> Option<(&'static str, &str)> {
    let rest = rest.trim();
    for (word, severity) in [("error", "error"), ("fatal error", "error"), ("warning", "warning")] {
        if let Some(after) = rest.strip_prefix(word) {
            let after = after.trim_start();
            if let Some(message) = after.strip_prefix(':') {
                return Some((severity, message.trim()));
            }
            // "error CS1002: message": keep the code.
            if let Some((code, _)) = after.split_once(':')
                && !code.is_empty()
                && !code.contains(' ')
            {
                return Some((severity, after));
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        std::fs::write(dir.path().join("src").join("main.rs"), "").unwrap();
        dir
    }

    #[test]
    fn reads_rust_errors_and_test_panics() {
        let dir = root();
        let output = "   Compiling demo v0.1.0\nerror[E0308]: mismatched types\n --> src/main.rs:4:18\n  |\n4 |     let x: u32 = \"a\";\n\nwarning: unused variable: `y`\n --> src/main.rs:2:9\n\nerror: could not compile `demo` (bin \"demo\") due to 1 previous error\n\nthread 'tests::adds' panicked at src/main.rs:10:5:\nassertion `left == right` failed\ntest result: FAILED. 0 passed; 1 failed\n";
        let found = problems(output, dir.path());
        assert_eq!(found.len(), 3, "{found:#?}");
        assert_eq!(found[0]["message"], "E0308: mismatched types");
        assert_eq!(found[0]["line"], 4);
        assert_eq!(found[0]["column"], 18);
        assert_eq!(found[0]["file"], format!("src{}main.rs", std::path::MAIN_SEPARATOR));
        assert!(found[1]["message"].as_str().unwrap().contains("panicked: assertion"), "{found:#?}");
        assert_eq!(found[2]["severity"], "warning");
        let summary = summary(output);
        assert!(summary.iter().any(|l| l.starts_with("test result: FAILED")), "{summary:?}");
    }

    #[test]
    fn reads_msbuild_tsc_gcc_go_and_python() {
        let dir = root();
        let output = r#"Program.cs(12,5): error CS1002: ; expected [C:\x\app.csproj]
src/app.ts(3,7): error TS2322: Type 'string' is not assignable to type 'number'.
main.c:7:3: warning: unused variable 'z'
./pkg/server.go:21:2: undefined: handler
Traceback (most recent call last):
  File "app/main.py", line 3, in <module>
    import nope
  File "app/util.py", line 9, in helper
    raise ValueError("bad")
ValueError: bad
"#;
        let found = problems(output, dir.path());
        let messages: Vec<&str> = found.iter().map(|p| p["message"].as_str().unwrap()).collect();
        assert!(messages.contains(&"CS1002: ; expected"), "{messages:?}");
        assert!(messages.iter().any(|m| m.starts_with("TS2322")), "{messages:?}");
        assert!(messages.contains(&"undefined: handler"), "{messages:?}");
        assert!(messages.contains(&"ValueError: bad"), "{messages:?}");
        assert!(messages.contains(&"unused variable 'z'"), "{messages:?}");
        assert_eq!(found.last().unwrap()["severity"], "warning");
        let go = found.iter().find(|p| p["message"] == "undefined: handler").unwrap();
        assert_eq!(go["line"], 21);
    }

    #[test]
    fn ignores_lines_that_only_look_like_places() {
        let dir = root();
        let output = "Finished at 10:42:01\nhttp://localhost:8080/x\n   Compiling a v0.1.0\nRunning 3 tests\n";
        assert!(problems(output, dir.path()).is_empty(), "{:?}", problems(output, dir.path()));
    }

    #[test]
    fn guesses_commands_from_project_files() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(guess(dir.path(), Check::Build), None);
        std::fs::write(dir.path().join("package.json"), r#"{"scripts": {"build": "tsc", "test": "vitest"}}"#).unwrap();
        assert_eq!(guess(dir.path(), Check::Build).as_deref(), Some("npm run build --silent"));
        assert_eq!(guess(dir.path(), Check::Lint), None);
        std::fs::write(dir.path().join("Cargo.toml"), "[package]").unwrap();
        assert!(guess(dir.path(), Check::Test).unwrap().starts_with("cargo test"));
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn runs_a_command_and_reports_problems() {
        let dir = root();
        let cx = ToolCx::new(dir.path().to_path_buf(), dir.path().to_path_buf());
        let out = RunCheck
            .run(
                json!({"path": dir.path().display().to_string(),
                       "command": "Write-Output 'src/main.rs:3:1: error: expected item'; exit 1"}),
                cx,
            )
            .await
            .unwrap();
        assert_eq!(out["passed"], false);
        assert_eq!(out["errors"], 1);
        assert_eq!(out["problems"][0]["line"], 3);
    }
}
