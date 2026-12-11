# Instant Commands Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Short Portuguese orders ("volume 30", "pausa", "abre o Spotify") run at once on the PC, without a model request.

**Architecture:** `aureola-agent::instant::parse` turns a sentence into a tool call plus a ready answer; `Agent::run` takes that path before the model loop, through `call_tools` (same events, tiers, approvals). A new `media` tool (Windows' media session) and a `power screen_off` action cover what no tool did.

**Tech Stack:** Rust, `windows` 0.62.2 (`Media_Control`, `Foundation`; already in the lock, no download).

**Spec:** `docs/superpowers/specs/2026-12-11-instant-commands-design.md`

## Global Constraints

- No new crates; only features of crates already in `Cargo.lock`.
- Whole-sentence matches only: a sentence with anything more goes to the model.
- History gets plain text only (user text, ready answer): no function-call parts.
- Nothing is committed until the user says so (the user's rule for this work).

## Review Focus

- "Aureola, pausa a música por favor." (name, politeness, punctuation, accents) → pause.
- "abre o Spotify e toca rock" → not instant (goes to the model).
- "volume 150" → not instant (out of range).
- "abre um site de receitas" (more than three words after "abre") → not instant.
- "abre o NomeQueNãoExiste" → launch fails → the model takes it, as if instant never ran.

---

### Task 1: `media` tool and `power screen_off`

**Files:** Modify `crates/aureola-tools/src/system.rs`, `crates/aureola-tools/src/lib.rs` (register), `crates/aureola-tools/Cargo.toml` (features `Media_Control`, `Foundation`).

**Interfaces:** Produces tool `media`, args `{action: "play"|"pause"|"toggle"|"next"|"previous"|"now"}`; answers `{"done": action}` or, for `now`, `{"playing": bool, "title", "artist", "app"}` (`{"playing": false}` with no session). Tier: `now` Read, else Write. `power` gains `"screen_off"` (Tier Write), answers `{"done": "screen_off"}`.

- [ ] Test `media_tiers_and_schema`: `Media.tier(&json!({"action":"now"})) == Tier::Read`, `"pause"` → `Tier::Write`; schema enum lists the six actions. `Power.tier(&json!({"action":"screen_off"})) == Tier::Write`.
- [ ] Implement with `GlobalSystemMediaTransportControlsSessionManager::RequestAsync()?.join()`, `GetCurrentSession`, `Try*Async().join()`, inside `blocking`. Screen off: `PostMessageW(HWND_BROADCAST, WM_SYSCOMMAND, SC_MONITORPOWER, 2)`.
- [ ] `cargo test -p aureola-tools` passes.

### Task 2: `instant::parse`

**Files:** Create `crates/aureola-agent/src/instant.rs`; `pub mod instant;` in `lib.rs`.

**Interfaces:** `pub struct Command { pub tool: &'static str, pub args: Value, pub done: String, pub opens: bool }` and `pub fn parse(text: &str) -> Option<Command>`; `pub fn answer(command: &Command, output: &Value) -> String` (the ready sentence, using the output for `now`).

- [ ] Tests (one per Review Focus line, plus): "volume 30" → `volume {action:set, level:30}`; "aumenta o volume" → up; "muta" → mute; "próxima" → `media next`; "que música é essa?" → `media now`; "abre o youtube" → `browser_open {url:"https://www.youtube.com"}`; "abre o spotify" → `launch {app:"spotify"}`, `opens: true`; "bloqueia a tela" → `power lock`; "desliga a tela" → `power screen_off`; "o que é volume?" → None.
- [ ] Implement: normalize (lowercase, accents off, punctuation off, leading "aureola"/"ei aureola"/"ô aureola", trailing "por favor"/"pra mim"/"ai"), then exact phrase tables and two patterns (`volume (em|para|pra|no)? N (%|por cento)?`, `abre|abrir|abra (o|a|os|as)? X` with X of 1-3 words, no " e ").
- [ ] `cargo test -p aureola-agent instant` passes.

### Task 3: the instant run

**Files:** Modify `crates/aureola-agent/src/lib.rs` (`run`), `crates/aureola-agent/tests/agent.rs`.

- [ ] Test `an_instant_command_runs_without_the_model`: fake Gemini with no replies; send "volume 30" with a fake `volume` tool in the registry; run ends Done, `requests.len() == 0`, events have `ToolCallStarted{tool:"volume"}` and a `TextDelta`, session history = user text + model text.
- [ ] Test `an_open_that_fails_goes_to_the_model`: fake `launch` that errors; one scripted reply "ok"; one request made.
- [ ] Implement in `run`: when `instant::parse` matches and the tool is in the registry, `RunStarted.model = "instantâneo"`; `call_tools(.., Caller::Run)`; on error with `opens`, fall through to `steps`; else push user text + answer, emit `TextDelta`, outcome Done with `steps: 0`.
- [ ] `cargo test -p aureola-agent` passes.

### Task 4: finish

- [ ] README (Use it): the instant phrases; IMPLEMENTATION_PLAN entry.
- [ ] `cargo fmt --all`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, release build, install by rename.
