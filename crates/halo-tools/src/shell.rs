//! `run_shell`: one PowerShell command, with a timeout. Risky ([`Tier::Danger`]); catastrophic
//! commands are refused (see [`crate::safety::shell_tier`]).

use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::AsyncReadExt;

use crate::util::{clip, resolve_path};
use crate::{BoxFuture, Tier, Tool, ToolCx, ToolError, ToolResult, parse_args};

/// Output kept per stream (head and tail).
const MAX_OUTPUT_BYTES: usize = 16 * 1024;

pub struct RunShell;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RunShellArgs {
    command: String,
    #[serde(default)]
    cwd: Option<String>,
    #[serde(default)]
    timeout_secs: Option<u64>,
}

impl Tool for RunShell {
    fn name(&self) -> &'static str {
        "run_shell"
    }

    fn description(&self) -> &'static str {
        "Run one Windows PowerShell 5.1 command and return its exit code and output. Prefer the dedicated tools \
         when they can do the job: they are safer (delete_path uses the Recycle Bin, changes can be undone). Never \
         use this to delete files permanently, and never to send messages or mail."
    }

    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "command": {"type": "string", "description": "PowerShell code to run."},
                "cwd": {"type": "string", "description": "Working folder (default: the user's profile folder)."},
                "timeout_secs": {"type": "integer", "minimum": 1, "maximum": 600, "description": "Default 60."}
            },
            "required": ["command"]
        })
    }

    fn tier(&self, args: &Value) -> Tier {
        crate::safety::shell_tier(args["command"].as_str().unwrap_or_default())
    }

    fn describe(&self, args: &Value) -> String {
        args["command"].as_str().unwrap_or("?").to_string()
    }

    fn run(&self, args: Value, cx: ToolCx) -> BoxFuture<'_, ToolResult> {
        Box::pin(async move {
            let args: RunShellArgs = parse_args(args)?;
            if args.command.trim().is_empty() {
                return Err(ToolError("command is empty".into()));
            }
            let cwd = args.cwd.as_deref().map_or_else(|| cx.home.clone(), |c| resolve_path(c, &cx.home));
            let timeout = Duration::from_secs(args.timeout_secs.unwrap_or(60).clamp(1, 600));
            let Some(ran) = powershell(&args.command, &cwd, timeout).await? else {
                return Ok(json!({
                    "timed_out": true,
                    "error": format!("the command did not finish within {} s and was stopped", timeout.as_secs()),
                }));
            };
            let (stdout, stdout_clipped) = clip(&ran.stdout, MAX_OUTPUT_BYTES);
            let (stderr, stderr_clipped) = clip(&ran.stderr, MAX_OUTPUT_BYTES);
            Ok(json!({
                "exit_code": ran.exit_code,
                "stdout": stdout,
                "stderr": stderr,
                "clipped": stdout_clipped || stderr_clipped,
                "cwd": cwd.display().to_string(),
            }))
        })
    }
}

/// What a finished program left.
pub(crate) struct Ran {
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

/// Runs one PowerShell command in `cwd`, UTF-8 output whatever the console code page. `None` when
/// it did not finish within `timeout` (it is stopped).
pub(crate) async fn powershell(command: &str, cwd: &Path, timeout: Duration) -> Result<Option<Ran>, ToolError> {
    // No progress bars in the output.
    let script = format!(
        "$ProgressPreference='SilentlyContinue'; [Console]::OutputEncoding=[System.Text.Encoding]::UTF8; {command}"
    );
    run_program(
        "powershell.exe",
        &["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", &script],
        cwd,
        &[],
        timeout,
    )
    .await
}

/// Runs `program` with `args` (no shell in between) in `cwd`, with `env` added. `None` when it did
/// not finish within `timeout` (it is stopped).
pub(crate) async fn run_program(
    program: &str,
    args: &[&str],
    cwd: &Path,
    env: &[(&str, &str)],
    timeout: Duration,
) -> Result<Option<Ran>, ToolError> {
    let mut command = tokio::process::Command::new(program);
    command
        .args(args)
        .current_dir(cwd)
        .envs(env.iter().copied())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        // Stopping the run (cancel, timeout) kills the command too.
        .kill_on_drop(true);
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }

    let mut child = command.spawn().map_err(|e| ToolError(format!("could not start {program}: {e}")))?;
    let mut stdout = child.stdout.take().expect("piped stdout");
    let mut stderr = child.stderr.take().expect("piped stderr");
    let read_out = async {
        let mut buf = Vec::new();
        let _ = stdout.read_to_end(&mut buf).await;
        buf
    };
    let read_err = async {
        let mut buf = Vec::new();
        let _ = stderr.read_to_end(&mut buf).await;
        buf
    };
    let finished = tokio::time::timeout(timeout, async { tokio::join!(read_out, read_err, child.wait()) }).await;
    let Ok((out, err, status)) = finished else { return Ok(None) };
    let status = status.map_err(|e| ToolError(format!("{program} failed: {e}")))?;
    Ok(Some(Ran {
        exit_code: status.code(),
        stdout: String::from_utf8_lossy(&out).trim_end().to_string(),
        stderr: String::from_utf8_lossy(&err).trim_end().to_string(),
    }))
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[tokio::test]
    async fn runs_powershell_and_captures_utf8() {
        let dir = tempfile::tempdir().unwrap();
        let cx = ToolCx::new(dir.path().to_path_buf(), dir.path().to_path_buf());
        let out = RunShell.run(json!({"command": "Write-Output 'olá'; exit 3"}), cx).await.unwrap();
        assert_eq!(out["exit_code"], 3);
        assert_eq!(out["stdout"], "olá");
    }

    #[tokio::test]
    async fn timeouts_stop_the_command() {
        let dir = tempfile::tempdir().unwrap();
        let cx = ToolCx::new(dir.path().to_path_buf(), dir.path().to_path_buf());
        let out = RunShell.run(json!({"command": "Start-Sleep -Seconds 30", "timeout_secs": 1}), cx).await.unwrap();
        assert_eq!(out["timed_out"], true);
    }

    #[test]
    fn is_risky_and_refuses_catastrophes() {
        assert_eq!(RunShell.tier(&json!({"command": "Get-Date"})), Tier::Danger);
        assert_eq!(RunShell.tier(&json!({"command": "Format-Volume -DriveLetter D"})), Tier::Forbidden);
    }
}
