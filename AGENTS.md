# AGENTS.md: a guide for AI assistants working on Auréola

Read this before changing anything. `README.md` is the user's manual (what Aureola does), and
`docs/IMPLEMENTATION_PLAN.md` is the design history: the numbered sections that code comments cite
(§5, §13…) and one entry per feature. This file covers how to work here.

## What Aureola is

Auréola is a Christian personal assistant for Windows 11, in the spirit of Jarvis, written in Rust. It began as a
copy of Halo (github.com/SerapioSC/Halo) with a new name, personality (`prompt.rs`), look (graphite with a soft gold accent, the
golden border in `border.rs`, the opening in `intro.rs`), the devotional (`devotional.rs`) and the volume by time of
day (`habits.rs`). Code and docs say "Aureola" (no accent: paths, exe, crates); what the user sees says "Auréola",
and she is feminine in Portuguese ("a Auréola"). It is one ordinary
window, `Aureola.exe`, made with egui/eframe 0.38. Aureola's brain runs inside the same process: an agent
loop on Gemini (with Claude, OpenAI or DeepSeek as alternatives) that uses tools on the PC. Aureola can:

- click, type, launch programs and read windows;
- use its own embedded browser (WebView2);
- read and write files and run the shell;
- control volume, media and power;
- keep reminders, watch things and give a morning brief;
- remember things in an Obsidian vault.

It also has voice (dictation, wake word, speech) and a phone app (`apps/android`, a PWA/TWA with Web Push).

**Hard product rules** (the user insists on them):

- Aureola is a real native app: one Rust window. No web-view shell for the UI, no overlay app, no installer.
  It updates itself in place.
- Aureola's browser is embedded (its own WebView2 panel). Never drive the user's Chrome or Edge. Logins go through
  `ask_user` buttons.
- The user speaks Brazilian Portuguese. Talk to them in pt-BR. Code, comments and docs stay in English.
  Strings the user sees in Aureola are in pt-BR (`apps/aureola/src/text.rs`).

## The layout

| Path | What it is |
|---|---|
| `crates/aureola-core` | paths, config (`config.toml`), secrets, hotkeys, time math, crash-safe writes |
| `crates/aureola-protocol` | JSON-RPC 2.0 over WebSocket: methods and events (`RunStarted`, `TextDelta`, `RunFinished`…) |
| `crates/aureola-client` | async client for the gateway (window, CLI, phone server) |
| `crates/aureola-gemini` | own REST client for Gemini (streaming, thought signatures, pricing, speech), plus adapters for Claude, OpenAI and DeepSeek (`providers.rs`) |
| `crates/aureola-tools` | the `Tool` trait, `Registry`, safety tiers; desktop (UI Automation, screenshots), files, shell, git, system (volume, media, power, clipboard, processes) |
| `crates/aureola-agent` | the agent loop and everything decided without the model (see below) |
| `crates/aureola-build` | build-script helpers (manifest, icon) |
| `apps/daemon` | the brain as a library: agent and local gateway; a 10-second tick (reminders, watches, morning brief) |
| `apps/aureola` | `Aureola.exe`: window (`app.rs`), browser, voice, phone server and push, hotkeys, attachments, the Task Scheduler alarm, self-upgrade |
| `apps/cli` | a terminal chat client |
| `apps/android` | the phone app (Gradle) |

Inside `aureola-agent`, `Agent::run` tries these in order before calling a model:

1. `instant.rs`: everyday orders ("volume 30", "abre o YouTube"; "volume no máximo" goes through `habits.rs`);
2. `devotional.rs` / `morning.rs` / `watch.rs` / `reminders.rs`: orders understood on the PC (the devotional first);
3. `commands.rs`: commands Aureola learned after seeing them twice (`Comandos.md` in the vault);
4. "grava esse comando".

What these at-once paths do:

- They emit the same events as a model run.
- They spend no quota.
- They push plain text into the history: no function-call parts, which Gemini 3 would want signed.

Messages with attached files (`attach.rs`) always go to the model.

Aureola also starts some runs by itself: reminders, "Bom dia" and watch notices. They go through
`Agent::announce` with a client label. `aureola_agent::is_notice` tells which labels are notices. The window
says those out loud and flashes, and phones get a push.

## Building and testing

The toolchain is `stable-x86_64-pc-windows-gnu`. The shell is Windows PowerShell 5.1.

```powershell
$env:CARGO_INCREMENTAL='0'; $env:CARGO_PROFILE_DEV_DEBUG='0'
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build --release -p aureola-app      # target\release\Aureola.exe
```

Clippy must be clean with `-D warnings` (the lints are in the workspace `Cargo.toml`). Every feature lands with
tests:

- unit tests next to the code;
- agent behaviour in `crates/aureola-agent/tests/agent.rs`, against a scripted fake Gemini (`harness*`, `text_reply`, `h.requests()`);
- gateway tests in `apps/daemon/tests`.

Tests that touch the real PC or network are `#[ignore]` and run by hand. Examples: Task Scheduler, a
real screenshot, Open-Meteo.

## Rules for changes

- **Gemini quota is limited.** Flash-Lite's free tier is the largest (about 500 requests a day); others allow about 20. Never test with the real Gemini, and
  never send messages from a test instance. Use the fake servers. Prefer features that work without the model.
- **Locked files.** `upgrade.rs` checks some files by `include_str!` (the integrity lock on Aureola's safety
  rules). Don't edit them unless the user asks:
  - `crates/aureola-tools/src/safety.rs`
  - `crates/aureola-tools/src/lib.rs`
  - `crates/aureola-agent/src/prompt.rs`
  - `apps/aureola/src/upgrade.rs`
- **Edit files as UTF-8 without BOM, with LF line endings.** In PowerShell, never use
  `Get-Content`/`Set-Content` to rewrite source: they break accents. Use
  `[IO.File]::ReadAllText` / `WriteAllText` with `New-Object Text.UTF8Encoding $false`, or an editor tool.
- **Don't commit or push unless the user says so.** Finish the work locally. Pushing is publishing: ask first.
- **Secrets are the user's.** Never type passwords, API keys or tokens, and never ask for them. The user pastes
  keys into Aureola's keys panel themselves.
- **No new downloads** (SDKs, tools, crates the lockfile doesn't have) without asking.
- **Deleting the user's files:** ask first, and use the Recycle Bin.
- Comments explain why, in plain English. Keep the existing style: small modules, `//!` headers that say what the
  module is for, and no needless abstraction.

## Installing a build for the user

1. Check that Aureola is not running (`Get-Process Aureola`). If it is, the user clicks "Atualizar" in Aureola instead.
2. Rename `%LOCALAPPDATA%\Programs\Aureola\Aureola.exe` to `Aureola.old-<yyyyMMddHHmmss>.exe`.
3. Copy `target\release\Aureola.exe` in its place and compare the hashes.
4. Leave the `Aureola.old-*`, `Aureola.previous-*` and `Aureola.rollback.exe` files alone.

Don't launch the user's real Aureola from an assistant's shell. Some assistant shells (MSIX-packaged apps)
see a private, virtualized copy of `AppData`. Aureola started from there writes to the wrong place.

## Where Aureola keeps things

The data folder is `%LOCALAPPDATA%\Aureola` (see `aureola_core::Paths`). Inside it:

| File or folder | What it holds |
|---|---|
| `config.toml` | the user's config |
| `sessions/` | conversation logs |
| `reminders.json` | reminders |
| `watches.json` | watches |
| `morning.json` | morning brief: on or off, the city, the last day |
| `commands-seen.json` | commands seen once, toward learning |
| `attachments/` | pasted pictures and screen pictures, removed after 30 days |
| `browser/` | the WebView2 profile |
| `window.json` | window state |
| `run/gateway.json` | the gateway's port and token |

The Obsidian vault is the user's old "Jarvis" vault, renamed. Aureola writes `Comandos.md`, `Lembretes.md` and a diary
there. Tests use a scratch copy, never the real vault.

## How features are made

1. Talk it through with the user (in pt-BR), agree on the behaviour, and get a clear yes.
2. Write a short design in `docs/superpowers/specs/YYYY-MM-DD-<name>-design.md`. Add a plan in
   `docs/superpowers/plans/` when it has several steps.
3. Implement it with tests, run fmt, clippy and the tests, then do a release build and install it.
4. Add a section to `README.md` (for the user) and an entry to `docs/IMPLEMENTATION_PLAN.md` (for developers).
5. Tell the user, in pt-BR, what works, what was not tested for real, and what was committed (nothing,
   unless the user asked for commits).

## Status (2026-12-11)

Auréola was made from Halo's `main` of 2026-12-11 (everything listed in Halo's AGENTS.md as done), plus:

- the Christian personality (`prompt.rs`, and the seed `Perfil/Personalidade.md` in `memory.rs`);
- the devotional (`devotional.rs`): reading plans, today's chapter from bible-api.com (Almeida), "já li", the
  streak, the evening nudge (`Devocional` is a notice), the verse of the day (also in the "Bom dia");
- the volume by time of day (`habits.rs`, wired in `Agent::instant`);
- minimal graphite and gold: `theme.rs`, the orb drawn as a halo ring only (`orb.rs`), `backdrop.rs`, the golden
  border (`border.rs`), the opening (`intro.rs`), new icons;
- hotkey Alt+Shift+Space, so it can run beside Halo.

Never tested on a real PC yet (built and tested by CI only): the opening, the border, the icon, the devotional's
real fetch from bible-api.com, the wake word "Auréola".
