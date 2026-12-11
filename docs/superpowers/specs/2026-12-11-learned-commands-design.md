# Learned commands (short design)

## Why

The user repeats the same orders ("abre o lol", "modo trabalho"). Each one costs a Gemini request and some
thinking. Aureola should learn them: once a sentence has been done the same way twice, it is written down in one
note of the vault and done straight away from then on, without the model.

## Goals, non-goals, anti-goals

- Goals: learn after 2 identical successful runs of the same sentence; one note, `Comandos.md`, readable and
  editable in Obsidian; replay without the model; "grava esse comando" learns the last run at once; when a
  replay fails the model takes over, and a new way that works twice replaces the old one.
- Non-goals: sentences with variable parts; fuzzy matching; usage counts.
- Anti-goals: replaying steps that depend on what was seen (clicks on a page); skipping approvals.

## Approaches

1. **Learn and replay on the PC, in the brain (picked)**: free and instant, same path as instant commands.
2. Let Gemini decide what to save, with a tool: costs requests, the very thing to avoid.
3. Match similar sentences: could run the wrong command.

## The design

- Recordable: every non-reading step (`Tier::Read` steps are dropped) is a `Tier::Write` call of `launch`,
  `browser_open`, `volume`, `media`, `power` (lock, screen_off), `press_keys`, `type_text`, `window`,
  `clipboard`, and every step succeeded; at least one step; no `ask_user` or `research`.
- First time: kept as a candidate in `data_dir/commands-seen.json`. Second time with the same steps: written to
  `Comandos.md` (vault root; Aureola's data folder without a vault), one block per command: `## <sentence>`, a line
  `- <tool> <json args>` per step, `> <answer>` (the model's answer, one line). The heading is matched after the
  same normalizing as instant commands.
- Replay: steps one at a time through `call_tools` (same events, tiers, approvals); `RunStarted.model =
  "comando gravado"`; answer = the stored line; plain-text history; no request. A failed step hands the sentence
  to the model.
- "grava esse comando" / "grava isso" / "salva esse comando": records the previous exchange of the conversation
  at once, or says why it cannot.
- The chat shows "Comando gravado, sem gastar cota" under such answers.
