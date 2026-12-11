# AGENTS.md: a guide for AI assistants working on Halo

Read this before changing anything. `README.md` is the user's manual (what Halo does), and
`docs/IMPLEMENTATION_PLAN.md` is the design history: the numbered sections that code comments cite
(§5, §13…) and one entry per feature. This file covers how to work here.

## What Halo is

Halo is a personal assistant for Windows 11, in the spirit of Jarvis, written in Rust. It is one ordinary
window, `Halo.exe`, made with egui/eframe 0.38. Halo's brain runs inside the same process: an agent
loop on Gemini (with Claude, OpenAI or DeepSeek as alternatives) that uses tools on the PC. Halo can:

- click, type, launch programs and read windows;
- use its own embedded browser (WebView2);
- read and write files and run the shell;
- control volume, media and power;
- keep reminders, watch things and give a morning brief;
- remember things in an Obsidian vault.

It also has voice (dictation, wake word, speech) and a phone app (`apps/android`, a PWA/TWA with Web Push).

**Hard product rules** (the user insists on them):

- Halo is a real native app: one Rust window. No web-view shell for the UI, no overlay app, no installer.
  It updates itself in place.
- Halo's browser is embedded (its own WebView2 panel). Never drive the user's Chrome or Edge. Logins go through
  `ask_user` buttons.
- The user speaks Brazilian Portuguese. Talk to them in pt-BR. Code, comments and docs stay in English.
  Strings the user sees in Halo are in pt-BR (`apps/halo/src/text.rs`).

## The layout

| Path | What it is |
|---|---|
| `crates/halo-core` | paths, config (`config.toml`), secrets, hotkeys, time math, crash-safe writes |
| `crates/halo-protocol` | JSON-RPC 2.0 over WebSocket: methods and events (`RunStarted`, `TextDelta`, `RunFinished`…) |
| `crates/halo-client` | async client for the gateway (window, CLI, phone server) |
| `crates/halo-gemini` | own REST client for Gemini (streaming, thought signatures, pricing, speech), plus adapters for Claude, OpenAI and DeepSeek (`providers.rs`) |
| `crates/halo-tools` | the `Tool` trait, `Registry`, safety tiers; desktop (UI Automation, screenshots), files, shell, git, system (volume, media, power, clipboard, processes) |
| `crates/halo-agent` | the agent loop and everything decided without the model (see below) |
| `crates/halo-build` | build-script helpers (manifest, icon) |
| `apps/daemon` | the brain as a library: agent and local gateway; a 10-second tick (reminders, watches, morning brief) |
| `apps/halo` | `Halo.exe`: window (`app.rs`), browser, voice, phone server and push, hotkeys, attachments, the Task Scheduler alarm, self-upgrade |
| `apps/cli` | a terminal chat client |
| `apps/android` | the phone app (Gradle) |

Inside `halo-agent`, `Agent::run` tries these in order before calling a model:

1. `instant.rs`: everyday orders ("volume 30", "abre o YouTube");
2. `morning.rs` / `watch.rs` / `reminders.rs`: orders understood on the PC;
3. `commands.rs`: commands Halo learned after seeing them twice (`Comandos.md` in the vault);
4. "grava esse comando".

What these at-once paths do:

- They emit the same events as a model run.
- They spend no quota.
- They push plain text into the history: no function-call parts, which Gemini 3 would want signed.

Messages with attached files (`attach.rs`) always go to the model.

Halo also starts some runs by itself: reminders, "Bom dia" and watch notices. They go through
`Agent::announce` with a client label. `halo_agent::is_notice` tells which labels are notices. The window
says those out loud and flashes, and phones get a push.

## Building and testing

The toolchain is `stable-x86_64-pc-windows-gnu`. The shell is Windows PowerShell 5.1.

```powershell
$env:CARGO_INCREMENTAL='0'; $env:CARGO_PROFILE_DEV_DEBUG='0'
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build --release -p halo-app      # target\release\Halo.exe
```

Clippy must be clean with `-D warnings` (the lints are in the workspace `Cargo.toml`). Every feature lands with
tests:

- unit tests next to the code;
- agent behaviour in `crates/halo-agent/tests/agent.rs`, against a scripted fake Gemini (`harness*`, `text_reply`, `h.requests()`);
- gateway tests in `apps/daemon/tests`.

Tests that touch the real PC or network are `#[ignore]` and run by hand. Examples: Task Scheduler, a
real screenshot, Open-Meteo.

## Rules for changes

- **Gemini quota is tiny.** The free tier allows about 20 requests a day. Never test with the real Gemini, and
  never send messages from a test instance. Use the fake servers. Prefer features that work without the model.
- **Locked files.** `upgrade.rs` checks some files by `include_str!` (the integrity lock on Halo's safety
  rules). Don't edit them unless the user asks:
  - `crates/halo-tools/src/safety.rs`
  - `crates/halo-tools/src/lib.rs`
  - `crates/halo-agent/src/prompt.rs`
  - `apps/halo/src/upgrade.rs`
- **Edit files as UTF-8 without BOM, with LF line endings.** In PowerShell, never use
  `Get-Content`/`Set-Content` to rewrite source: they break accents. Use
  `[IO.File]::ReadAllText` / `WriteAllText` with `New-Object Text.UTF8Encoding $false`, or an editor tool.
- **Don't commit or push unless the user says so.** Finish the work locally. Pushing is publishing: ask first.
- **Secrets are the user's.** Never type passwords, API keys or tokens, and never ask for them. The user pastes
  keys into Halo's keys panel themselves.
- **No new downloads** (SDKs, tools, crates the lockfile doesn't have) without asking.
- **Deleting the user's files:** ask first, and use the Recycle Bin.
- Comments explain why, in plain English. Keep the existing style: small modules, `//!` headers that say what the
  module is for, and no needless abstraction.

## Installing a build for the user

1. Check that Halo is not running (`Get-Process Halo`). If it is, the user clicks "Atualizar" in Halo instead.
2. Rename `%LOCALAPPDATA%\Programs\Halo\Halo.exe` to `Halo.old-<yyyyMMddHHmmss>.exe`.
3. Copy `target\release\Halo.exe` in its place and compare the hashes.
4. Leave the `Halo.old-*`, `Halo.previous-*` and `Halo.rollback.exe` files alone.

Don't launch the user's real Halo from an assistant's shell. Some assistant shells (MSIX-packaged apps)
see a private, virtualized copy of `AppData`. Halo started from there writes to the wrong place.

## Where Halo keeps things

The data folder is `%LOCALAPPDATA%\Halo` (see `halo_core::Paths`). Inside it:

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

The Obsidian vault is the user's old "Jarvis" vault, renamed. Halo writes `Comandos.md`, `Lembretes.md` and a diary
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

Done and installed:

- instant commands and learned commands;
- reminders and scheduled tasks (Windows Task Scheduler opens Halo for them);
- showing things to Halo: drag, paste, the paperclip, "olha minha tela" on Ctrl+Alt+S, and the whole-screen picture;
- the "Bom dia" morning brief (weather from Open-Meteo);
- watching downloads, folders, programs and sites.
- text snippets (`Atalhos.md`) and PC health (report, cleaning temporary files, disk and memory alerts).
- search across old conversations (sidebar box + `halo-cli search`, accent/case-insensitive, no model);
- the 2026-12-11 improvement pass: a Git checkpoint of everything that was only on disk, offline safety evals
  for injected content, the manual smoke script and checklist (`scripts/manual-smoke.ps1`,
  `docs/MANUAL_SMOKE.md`), the orb screen split out of `app.rs` (`app/orb_body.rs`), and an Android
  debug-build job in CI. Everything is on `main` (and pushed) as of 2026-12-11.
- Gemini defaults switched to Flash-Lite first (`gemini-3.5-flash-lite`, 500 free requests/day, `minimal`
  thinking downgraded per model where rejected, per-model quota in the keys panel) — code and the user's
  live config alike.
- the floating mini-orb (`mini_orb.rs`: title-bar button, click restores, drag remembers the spot).

Agreed and not started yet: nothing. The next feature is talked through first (see "How features are made").

Never tested with the real model or by voice, because the quota is small:

- a reminder firing while Halo is closed;
- attachments in the real window;
- notices from watches;
- the price condition on a site.
