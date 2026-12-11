//! `Aureola.exe mcp`: Aureola as an MCP server (Model Context Protocol, over stdin/stdout), so another
//! agent, Claude Code for one, can use Aureola's browser and desktop tools:
//!
//! ```text
//! claude mcp add aureola -- "%LOCALAPPDATA%\Programs\Aureola\Aureola.exe" mcp
//! ```
//!
//! This process only relays: each call goes to the open Aureola through its gateway (`tools.call`),
//! which runs it in Aureola's window under Aureola's rules (the user sees every step; risky ones wait for
//! their OK). The tool list is known without Aureola; a call made while Aureola is closed says to open it.
//! Aureola is never started from here: a program started by another app may run in that app's
//! sandbox and keep its data apart from the user's real Aureola.

use std::sync::Arc;
use std::time::Duration;

use aureola_client::{Client, ClientError};
use aureola_core::Paths;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{Mutex, mpsc};

/// Protocol versions spoken, newest first.
const VERSIONS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
/// A call may wait for the user's approval in Aureola's window.
const CALL_TIMEOUT: Duration = Duration::from_secs(30 * 60);

const INSTRUCTIONS: &str = "Aureola is the user's assistant app on this Windows PC. These tools act through it, visibly: \
browser_* in Aureola's own browser (a panel in Aureola's window, with the sign-ins the user made there), the others on the \
Windows desktop. Every call shows in Aureola's window, and risky ones (closing or launching apps, sending messages) wait \
for the user's approval there. Read before acting: browser_read numbers a page's elements ([12]); screen does the \
same for a window. Never type passwords: ask the user to sign in in Aureola's browser themselves.";

pub fn run() -> std::process::ExitCode {
    let runtime = match tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build() {
        Ok(runtime) => runtime,
        Err(e) => {
            eprintln!("aureola mcp: no runtime: {e}");
            return std::process::ExitCode::FAILURE;
        }
    };
    match runtime.block_on(serve()) {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("aureola mcp: {e:#}");
            std::process::ExitCode::FAILURE
        }
    }
}

struct Server {
    paths: Paths,
    tools: Vec<Value>,
    /// Who is calling, from `initialize` ("Claude Code").
    label: std::sync::Mutex<String>,
    client: Mutex<Option<Arc<Client>>>,
    out: mpsc::UnboundedSender<String>,
}

async fn serve() -> anyhow::Result<()> {
    let (out, mut out_rx) = mpsc::unbounded_channel::<String>();
    let writer = tokio::spawn(async move {
        let mut stdout = tokio::io::stdout();
        while let Some(line) = out_rx.recv().await {
            if stdout.write_all(line.as_bytes()).await.is_err() || stdout.write_all(b"\n").await.is_err() {
                break;
            }
            let _ = stdout.flush().await;
        }
    });
    let server = Arc::new(Server {
        paths: Paths::resolve()?,
        tools: tool_list(),
        label: std::sync::Mutex::new("Outro programa".into()),
        client: Mutex::new(None),
        out,
    });
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    while let Some(line) = lines.next_line().await? {
        if line.trim().is_empty() {
            continue;
        }
        let server = server.clone();
        // Calls can take long (a page loading, an approval): each one on its own.
        tokio::spawn(async move { server.handle(&line).await });
    }
    drop(server);
    let _ = writer.await;
    Ok(())
}

impl Server {
    async fn handle(&self, line: &str) {
        // Some clients (.NET's redirected stdin among them) start the stream with a byte-order mark.
        let line = line.trim_start_matches('\u{feff}');
        let message: Value = match serde_json::from_str(line) {
            Ok(message) => message,
            Err(e) => {
                return self
                    .send(json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": e.to_string()}}));
            }
        };
        let Some(id) = message.get("id").cloned() else { return }; // a notification
        let method = message["method"].as_str().unwrap_or_default();
        let params = &message["params"];
        let result = match method {
            "initialize" => Ok(self.initialize(params)),
            "ping" => Ok(json!({})),
            "tools/list" => Ok(json!({"tools": self.tools})),
            "tools/call" => Ok(self.call(params).await),
            _ => Err(json!({"code": -32601, "message": format!("method not found: {method}")})),
        };
        self.send(match result {
            Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
            Err(error) => json!({"jsonrpc": "2.0", "id": id, "error": error}),
        });
    }

    fn send(&self, message: Value) {
        let _ = self.out.send(message.to_string());
    }

    fn initialize(&self, params: &Value) -> Value {
        let wanted = params["protocolVersion"].as_str().unwrap_or_default();
        let version = VERSIONS.iter().find(|v| **v == wanted).unwrap_or(&VERSIONS[0]);
        let info = &params["clientInfo"];
        let label = info["title"].as_str().map(str::to_string).or_else(|| info["name"].as_str().map(pretty));
        if let Some(label) = label.filter(|l| !l.trim().is_empty()) {
            *self.label.lock().expect("label lock") = label;
        }
        json!({
            "protocolVersion": version,
            "capabilities": {"tools": {"listChanged": false}},
            "serverInfo": {"name": "aureola", "title": "Aureola", "version": aureola_core::VERSION},
            "instructions": INSTRUCTIONS,
        })
    }

    async fn call(&self, params: &Value) -> Value {
        let name = params["name"].as_str().unwrap_or_default();
        let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
        if !self.tools.iter().any(|t| t["name"] == name) {
            return failure(format!("Aureola has no tool named {name:?}"));
        }
        // A Aureola restarted since the last call: connect again once.
        for attempt in 0..2 {
            let client = match self.connect().await {
                Ok(client) => client,
                Err(ClientError::NotRunning | ClientError::Timeout) => {
                    return failure(
                        "Aureola is not open. Ask the user to open Aureola (Start menu), then try again.".to_string(),
                    );
                }
                Err(e) => return failure(format!("could not reach Aureola: {e}")),
            };
            match client.call_tool(name, args.clone(), CALL_TIMEOUT).await {
                Ok(result) => {
                    let text = serde_json::to_string_pretty(&result.output).unwrap_or_default();
                    return json!({"content": [{"type": "text", "text": text}], "isError": !result.ok});
                }
                Err(ClientError::Closed) if attempt == 0 => {
                    *self.client.lock().await = None;
                }
                Err(ClientError::Timeout) => {
                    return failure("Aureola did not finish in 30 minutes (an approval nobody answered?)".into());
                }
                Err(e) => return failure(format!("Aureola: {e}")),
            }
        }
        failure("the connection to Aureola keeps closing; is Aureola restarting?".into())
    }

    async fn connect(&self) -> Result<Arc<Client>, ClientError> {
        let mut slot = self.client.lock().await;
        if let Some(client) = slot.as_ref() {
            return Ok(client.clone());
        }
        let label = self.label.lock().expect("label lock").clone();
        let client = Arc::new(Client::connect_discovered(&self.paths, &format!("mcp:{label}")).await?);
        *slot = Some(client.clone());
        Ok(client)
    }
}

fn failure(text: String) -> Value {
    json!({"content": [{"type": "text", "text": text}], "isError": true})
}

/// `claude-code` → `Claude Code`.
fn pretty(name: &str) -> String {
    name.split(['-', '_', ' '])
        .filter(|w| !w.is_empty())
        .map(|w| {
            let mut chars = w.chars();
            chars.next().map(|c| c.to_uppercase().collect::<String>() + chars.as_str()).unwrap_or_default()
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// The tools Aureola offers to other programs, as MCP lists them. Built here, the same way Aureola builds
/// them, so the list is there even while Aureola is closed.
fn tool_list() -> Vec<Value> {
    let (host, _jobs) = crate::browser::Host::new();
    let mut registry = aureola_tools::Registry::builtin();
    for tool in crate::browser::tools(&host) {
        registry.add_shared(tool);
    }
    registry
        .specs()
        .into_iter()
        .filter(|spec| aureola_agent::external::EXPOSED.contains(&spec.name))
        .map(|spec| {
            let place =
                if spec.name.starts_with("browser_") { "In Aureola's browser. " } else { "On the Windows desktop. " };
            json!({
                "name": spec.name,
                "description": format!("{place}{}", spec.description),
                "inputSchema": spec.schema,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_read_like_names() {
        assert_eq!(pretty("claude-code"), "Claude Code");
        assert_eq!(pretty("cursor"), "Cursor");
    }

    #[test]
    fn offers_the_browser_and_desktop_but_not_files_or_shell() {
        let tools = tool_list();
        let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert!(names.contains(&"browser_open") && names.contains(&"browser_read"), "{names:?}");
        assert!(!names.contains(&"run_shell") && !names.contains(&"write_file") && !names.contains(&"ask_user"));
        #[cfg(windows)]
        assert!(names.contains(&"screen") && names.contains(&"click"), "{names:?}");
        for tool in &tools {
            assert_eq!(tool["inputSchema"]["type"], "object", "{tool}");
        }
    }
}
