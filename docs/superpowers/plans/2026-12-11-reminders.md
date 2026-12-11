# Reminders Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Reminders and scheduled tasks that fire at their time, even when Aureola was closed.

**Architecture:** `aureola-agent::reminders` (store, time math, phrase parser, tool, `Lembretes.md`), firing in
`Agent` ticked by the daemon, a `Waker` trait implemented by the app with `schtasks`.

**Tech Stack:** Rust; `schtasks.exe` with XML. No new crates.

**Spec:** `docs/superpowers/specs/2026-12-11-reminders-design.md`

## Global Constraints

- No task is registered unless the app runs from its install folder and is not a preview.
- Nothing committed until the user says so.

## Review Focus

- "me lembra às 18h …" said at 19h: tomorrow 18:00, not now.
- A repeat fired late (Aureola was closed for two days): said once, next time in the future.
- "toda segunda às 9h" on a Monday at 10h: next Monday.
- Cancelling the only matching reminder removes its task; an ambiguous cancel goes to the model.
- A reminder due while a run is going in the same conversation is not lost (each firing has its own conversation).

---

### Task 1: store, time and parser (`crates/aureola-agent/src/reminders.rs`)

**Interfaces:** `Reminder`, `Kind { Say, Ask }`, `Repeat { Once, Daily, Weekdays, Weekly(u8) }`,
`next_time(repeat, hour, minute, now, offset) -> i64`, `parse(text, now, offset) -> Option<Order>` with
`Order { Add(Draft), List, Cancel(String) }`, `Reminders::open(path, note, waker, offset_fn)`, `add`, `cancel`,
`list`, `take_due(now) -> (Vec<Reminder>, Vec<Reminder>)`, `resync()`, `trait Waker`.

- [ ] Tests: the Review Focus time cases; parser cases for each phrase family; `take_due` removes once
  reminders and moves repeats; the waker sees set/clear; `Lembretes.md` lists them.

### Task 2: agent firing, on-PC orders and the tool

- [ ] Tests (agent.rs): "me lembra daqui a 1 minuto de X" makes no request and answers; `fire_due` at that time
  emits a Lembrete run with the text; an ask reminder sends its text to the model with `client = "Lembrete"`;
  "quais são meus lembretes" lists.

### Task 3: daemon tick, app waker, window/voice/phone, docs, install

- [ ] Daemon: `DaemonOptions.waker`, tick every 10 s, missed on start. App: `schtasks` waker (install folder,
  not preview), speak + flash on Lembrete runs, phone notice. README, IMPLEMENTATION_PLAN, checks, install.
