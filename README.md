# Halo

A personal "Jarvis" for Windows 11, written in Rust and powered by Google Gemini.
Plan and roadmap: [docs/IMPLEMENTATION_PLAN.md](docs/IMPLEMENTATION_PLAN.md).

**Status: Phase 2 (face).** Halo includes a desktop HUD, an always-on daemon (tray icon and local gateway), and the `halo` CLI.
The Gemini agent can read, list and search your files and run PowerShell commands after you approve
them. It shows what every request costs.

## Layout

| Path | What |
|---|---|
| `crates/halo-core` | paths, config store (TOML, atomic save, corrupt-file recovery), the Gemini key in Credential Manager, errors |
| `crates/halo-protocol` | JSON-RPC 2.0 messages, methods and events between the daemon and its clients |
| `crates/halo-client` | async client for the gateway (used by the CLI and HUD) |
| `crates/halo-gemini` | Gemini REST client: SSE streaming, function calling, thought signatures, retries, prices |
| `crates/halo-tools` | the tools (`list_dir`, `find_files`, `read_file`, `search_text`, `run_shell`) and their safety tiers |
| `crates/halo-agent` | the agent loop: sessions, approvals, cancel, step and cost limits, session log, cost ledger |
| `apps/daemon` | `halo-daemon`: gateway on `127.0.0.1`, event bus, agent, single instance, logs, tray icon |
| `apps/hud` | `halo-hud`: the HUD window (Tauri 2); its page is in `apps/hud/ui` (Svelte 5, TypeScript, Vite) |
| `crates/halo-build` | build-script helper: the Windows application manifest every exe needs |
| `apps/cli` | `halo`: `chat`, `ask`, `key`, `cost`, `start`, `stop`, `ping`, `info`, `events`, `logs` |

## Talk to Halo

Halo needs a Gemini API key (free tier available): get one at <https://aistudio.google.com/apikey>.
Open the **Halo** shortcut and paste it into the HUD when asked, or run `halo key set`. It is stored in Windows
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

## The HUD

**Alt+Space** opens and closes the HUD from anywhere (so does a left click on the tray icon). Type a
request and press Enter; Shift+Enter adds a line. The orb shows what Halo is doing: breathing when idle,
rings while thinking, ripples while running a tool, amber when it needs your permission, grey when the
daemon is off.

| Key | Does |
|---|---|
| Enter | send |
| Esc | deny a pending permission, else clear the text, else close the HUD |
| Ctrl+Enter | allow a pending permission |
| Ctrl+. | stop the running request |
| Ctrl+N | new conversation |

The arrow button sends the HUD to a small orb in the corner (drag it anywhere; click it to reopen).
Closing the HUD during a request also leaves the orb, and a permission request pops it up even when
the HUD is closed. Reopening the HUD redraws the last conversation (from the last 8 hours).

The hotkey is in the config; `"off"` turns it off. If another app already owns the key (PowerToys Run
uses Alt+Space), the log says so: pick another one.

```toml
[hud]
hotkey = "Alt+Space"          # e.g. "Ctrl+Alt+H", "Win+Shift+Space", "F9", or "off"
```
## Requirements

- Rust stable. Either toolchain works:
  - **GNU** (`stable-x86_64-pc-windows-gnu` + MinGW-w64 on `PATH`), used on the dev machine, or
  - **MSVC** (`stable-x86_64-pc-windows-msvc` + Visual Studio Build Tools "Desktop development with C++"), used in CI.
- Node.js and npm (used to build the HUD).

## Install (use it day to day)

Double-click **`gerar-app-halo.cmd`**. It builds the HUD and release binaries, installs Halo to
`%LOCALAPPDATA%\Programs\Halo\`, creates a **Halo** shortcut on the Desktop and in the Start menu, and
opens the HUD. Run it again after pulling new code to update.

Opening the **Halo** shortcut shows the HUD and starts the daemon if needed. The daemon lives in the
system tray (cyan ring): right-click it for the HUD, logs, config, "Start with Windows" and Quit.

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

Open the HUD directly with `.\target\debug\halo-hud.exe` (it starts the daemon if needed). Build its
page first (`npm ci` and `npm run build` in `apps\hud\ui`): the exe embeds `apps\hud\ui\dist`.

Work on the HUD's look with hot reload:

```powershell
npm --prefix apps\hud\ui run dev                  # http://localhost:5174
cargo run -p halo-hud --no-default-features       # the window, loading the page from Vite
```

Opened in a normal browser, the dev page runs against a scripted demo daemon instead (no Gemini):
`?scene=approval`, `?scene=key`, `?scene=offline`, `?mode=mini`, `?scene=orbs` (every orb state).
The TypeScript types in `apps\hud\ui\src\lib\protocol` are generated from the Rust protocol by
`cargo test` (ts-rs): commit them when they change.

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
npm --prefix apps\hud\ui run check
```

## Where things live

| What | Where |
|---|---|
| Config | `%APPDATA%\Halo\config.toml` |
| Logs (daily, 14 days kept) | `%LOCALAPPDATA%\Halo\logs\` |
| Gateway address + token (while running) | `%LOCALAPPDATA%\Halo\run\gateway.json` |
| Conversations (one JSONL per session: messages, tool calls, approvals, costs) | `%LOCALAPPDATA%\Halo\sessions\` |
| Daily cost totals | `%LOCALAPPDATA%\Halo\costs.json` |
| HUD state (mini orb position) | `%LOCALAPPDATA%\Halo\hud.json` |
| Gemini API key | Windows Credential Manager, `Halo/GeminiApiKey` |

`HALO_LOG=debug` raises the log level without touching the config.
