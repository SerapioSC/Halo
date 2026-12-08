# Halo

A personal "Jarvis" for Windows 11, written in Rust and powered by Google Gemini.
Plan and roadmap: [docs/IMPLEMENTATION_PLAN.md](docs/IMPLEMENTATION_PLAN.md).

**Status: Phase 0 (foundation).** An always-on daemon with a tray icon and a local gateway, plus the `halo` CLI.
No AI yet: Gemini arrives in Phase 1.

## Layout

| Path | What |
|---|---|
| `crates/halo-core` | paths, config store (TOML, atomic save, corrupt-file recovery), errors |
| `crates/halo-protocol` | JSON-RPC 2.0 messages, methods and events between the daemon and its clients |
| `crates/halo-client` | async client for the gateway (used by the CLI, the HUD later, and tests) |
| `apps/daemon` | `halo-daemon`: gateway on `127.0.0.1`, event bus, single instance, logs, tray icon |
| `apps/cli` | `halo`: `start`, `stop`, `ping`, `info`, `events`, `logs` |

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

`HALO_LOG=debug` raises the log level without touching the config.
