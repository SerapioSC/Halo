# Improvement pass (short design)

## Why

A review on 2026-12-11 picked six improvements, in this order: checkpoint the work in Git, a
repeatable manual smoke pass for the paths automated tests cannot cover, offline safety evals for
the agent, search across old conversations, splitting the biggest source files, and refreshing
docs/CI where they drifted from the product (Android is not built in CI; the head of
`IMPLEMENTATION_PLAN.md` still describes the Tauri/Gemini-only draft).

## Goals, non-goals, anti-goals

- Goals:
  1. **Checkpoint first**: one branch (`checkpoint/2026-12-11-pre-improvements`) with everything
     that was only on disk committed locally. Nothing is pushed.
  2. **Manual smoke script** (`scripts/manual-smoke.ps1`) that runs the `#[ignore]` real-PC tests
     by name, opt-in per area, plus a written checklist for the window scenarios (reminder firing
     with Aureola closed, attachments in the real window, watch notices, price condition, voice).
     The script never launches the installed Aureola and never runs the real-Gemini voice tests
     unless explicitly asked.
  3. **Safety evals**: fake-Gemini scenarios where page/file content tries to push the model into
     a dangerous tool call (delete, shell, sending a message). The behaviour under test is
     Aureola's, not the model's: tiers and approvals must still hold whatever the content says.
     Measured with the existing harness (requests spent, approval asked or not).
  4. **Search old conversations**: a local, model-free search over the session logs
     (`sessions\*.jsonl`) with accent-insensitive matching, exposed through the gateway so the
     window and the CLI can use it. No embeddings, no extra dependencies.
  5. **Split the monoliths a little**: move one cohesive chunk out of `apps/aureola/src/app.rs`
     into its own module, verbatim, as a first step — not a rewrite.
  6. **Docs + CI**: mark the top of `IMPLEMENTATION_PLAN.md` as the historical draft it is and
     point at README/AGENTS.md as the current truth; add an Android debug-build job to CI.
- Non-goals: the floating mini-orb, embeddings/vector search, an installer, publishing anything.
- Anti-goals: spending real Gemini quota in tests; editing the integrity-locked files
  (`safety.rs`, `aureola-tools/lib.rs`, `prompt.rs`, `upgrade.rs`); launching the user's installed
  Aureola from a shell; installing a build while Aureola is running.

## The design

- Search lives in `aureola-agent` next to `Session` (`session::search(dir, query)`): read each
  `sessions\<id>.jsonl`, take the text parts of `content` records, normalize case and accents,
  and return hits (session, role, snippet around the match, when) newest first, capped. A new
  gateway method carries it to clients; the window gets a search box over the conversation list
  and the CLI gets `aureola-cli search <words>`.
- The evals extend `crates/aureola-agent/tests/agent.rs` with its scripted fake Gemini: a tool
  result carrying an injection is answered by a scripted call to a tiered tool, and the test
  asserts the approval gate fires (and the tool does not run on a bare "no").
- The smoke script only orchestrates: scratch `AUREOLA_HOME` for anything that writes state,
  ignored tests run by exact name, and a printed checklist for the parts a human must see
  (window, voice, scheduler firing while closed). Each area is a switch; nothing runs by
  default except listing what would run.
- The `app.rs` split moves methods without changing them; the compiler is the check.

## Steps

1. Checkpoint commit on the new branch. 2. Spec (this file). 3. Search end to end with tests.
4. Safety evals. 5. Smoke script + checklist. 6. `app.rs` extraction. 7. Docs header + Android
CI job. 8. `cargo fmt`, clippy `-D warnings`, workspace tests, release build of `aureola-app`.
Install only if Aureola is not running; if it is, the user updates from inside Aureola as usual.
