# Halo

A personal "Jarvis" for Windows 11, written in Rust and powered by Google Gemini.
Plan and roadmap: [docs/IMPLEMENTATION_PLAN.md](docs/IMPLEMENTATION_PLAN.md).

**Status: Phase 1 (brain).** An always-on daemon (tray icon, local gateway) with a Gemini agent that
can read, list and search your files and run PowerShell commands (after you approve them), plus the
`halo` CLI to chat with it. It shows what every request costs. No HUD yet: that is Phase 2.

## Layout

| Path | What |
|---|---|
| `crates/halo-core` | paths, config store (TOML, atomic save, corrupt-file recovery), the Gemini key in Credential Manager, errors |
| `crates/halo-protocol` | JSON-RPC 2.0 messages, methods and events between the daemon and its clients |
| `crates/halo-client` | async client for the gateway (used by the CLI, the HUD later, and tests) |
| `crates/halo-gemini` | Gemini REST client: SSE streaming, function calling, thought signatures, retries, prices |
| `crates/halo-tools` | the tools (`list_dir`, `find_files`, `read_file`, `search_text`, `run_shell`) and their safety tiers |
| `crates/halo-agent` | the agent loop: sessions, approvals, cancel, step and cost limits, session log, cost ledger |
| `apps/daemon` | `halo-daemon`: gateway on `127.0.0.1`, event bus, agent, single instance, logs, tray icon |
| `apps/cli` | `halo`: `chat`, `ask`, `key`, `cost`, `start`, `stop`, `ping`, `info`, `events`, `logs` |

## Talk to Halo

Halo needs a Gemini API key (free tier available): get one at <https://aistudio.google.com/apikey>.
Open the **Halo** shortcut and paste it when asked, or run `halo key set`. It is stored in Windows
Credential Manager (`Halo/GeminiApiKey`), never in a file. `GEMINI_API_KEY` in the environment overrides it.

```powershell
halo ask list the 10 biggest files in Downloads
halo chat           # conversation; /new starts over, /cost shows today's spend, /exit leaves
halo cost           # today's estimated spend and the model's prices
halo key status     # halo key remove deletes it
```

Reading is allowed; `run_shell` asks first (`Allow? [y/N]`). Ctrl+C cancels a running request.
Each answer ends with its steps, tokens (and how many were cached) and estimated cost.

Limits live in the config (`%APPDATA%\Halo\config.toml`):

```toml
[gemini]
model = "gemini-3.8-flash"
thinking_level = "low"        # minimal | low | medium | high | xhigh (the model decides which it accepts)

[agent]
max_steps = 25                # model calls per request
max_cost_per_run_usd = 0.50   # a request stops past this
max_cost_per_day_usd = 3.00   # no new request once today passes this
```

Costs are estimates from Gemini's token counts and the paid-tier prices; on the free tier you pay nothing.

## Requirements

- Rust stable. Either toolchain works:
  - **GNU** (`stable-x86_64-pc-windows-gnu` + MinGW-w64 on `PATH`), used on the dev machine, or
  - **MSVC** (`stable-x86_64-pc-windows-msvc` + Visual Studio Build Tools "Desktop development with C++"), used in CI.

## Install (use it day to day)

Double-click **`gerar-app-halo.cmd`**. It builds the release, installs Halo to
`%LOCALAPPDATA%\Programs\Halo\`, creates a **Halo** shortcut on the Desktop and in the Start menu, and
starts it. Run it again after pulling new code to update.

Opening the **Halo** shortcut starts Halo if needed and shows its status. Halo itself lives in the system
tray (cyan ring): right-click it for logs, config, "Start with Windows" and Quit.

## Run from source

```powershell
cargo build --workspace
.\target\debug\halo.exe start     # starts halo-daemon in the background (tray icon appears)
.\target\debug\halo.exe ping
.\target\debug\halo.exe chat
.\target\debug\halo.exe info
.\target\debug\halo.exe events    # watch events live
.\target\debug\halo.exe logs -f
.\target\debug\halo.exe stop
```

Run the daemon in the foreground instead: `cargo run -p halo-daemon -- --no-tray` (Ctrl+C to stop).

Use a separate, throwaway instance (its own config, logs and gateway) by setting `HALO_HOME`:

```powershell
$env:HALO_HOME = "$env:TEMP\halo-dev"; .\target\debug\halo.exe start
```

## Test

```powershell
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

## Where things live

| What | Where |
|---|---|
| Config | `%APPDATA%\Halo\config.toml` |
| Logs (daily, 14 days kept) | `%LOCALAPPDATA%\Halo\logs\` |
| Gateway address + token (while running) | `%LOCALAPPDATA%\Halo\run\gateway.json` |
| Conversations (one JSONL per session: messages, tool calls, approvals, costs) | `%LOCALAPPDATA%\Halo\sessions\` |
| Daily cost totals | `%LOCALAPPDATA%\Halo\costs.json` |
| Gemini API key | Windows Credential Manager, `Halo/GeminiApiKey` |

`HALO_LOG=debug` raises the log level without touching the config.
