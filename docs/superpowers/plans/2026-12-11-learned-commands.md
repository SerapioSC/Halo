# Learned Commands Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Sentences done the same way twice are written to `Comandos.md` and replayed without the model.

**Architecture:** `aureola-agent::commands` owns the note and the candidates; `Agent::run` replays a learned
command before the model loop and records eligible runs after it.

**Tech Stack:** Rust, serde_json. No new crates.

**Spec:** `docs/superpowers/specs/2026-12-11-learned-commands-design.md`

## Global Constraints

- Nothing committed until the user says so.
- Approvals and tiers are never skipped (every step goes through `call_tools`).

## Review Focus

- A heading edited in Obsidian with accents or capitals still matches.
- A note with the user's own text outside the blocks keeps it when a block is added or replaced.
- A run that only looked (no action step) is never recorded.
- A replay whose step fails ends in the model's answer, not an error.
- Different steps the second time replace the candidate, not learn.

---

### Task 1: `commands` module

**Files:** Create `crates/aureola-agent/src/commands.rs`; `instant::normalize` becomes `pub`.

**Interfaces:** `Step { tool: String, args: Value }`, `Learned { said: String, steps: Vec<Step>, answer: String }`,
`Commands::new(note: PathBuf, seen: PathBuf)`, `find(&self, text) -> Option<Learned>`,
`saw(&self, text, steps, answer) -> bool` (true when learned now), `learn(&self, text, steps, answer)`,
`recordable(tool, args, tier) -> bool`, `pub const MODEL: &str = "comando gravado"`.

- [ ] Tests: the second identical `saw` writes the block and `find("Abre o LoL!")` returns it; different steps
  do not learn; user text outside blocks survives `learn`; replacing a block keeps one block; `recordable`
  refuses `power shutdown` and `browser_click`.

### Task 2: replay and record in `Agent::run`

- [ ] Tests (agent.rs): a run with `launch` done twice by the scripted model learns (note has the block); the
  third send makes no request and answers the stored line; a failing replay goes to the model; "grava esse
  comando" after one run learns it.

### Task 3: chat label, docs, checks, install

- [ ] `text::LEARNED`, README, IMPLEMENTATION_PLAN; fmt, clippy, tests, release build, install by rename.
