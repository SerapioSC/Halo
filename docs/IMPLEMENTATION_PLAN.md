# Aureola — Implementation Plan

> A personal "Jarvis" for Windows 11: an AI agent written in Rust that sees, talks, browses, codes and
> operates the whole computer, with a living, animated interface. Built to be light at rest, cheap to run,
> and safe by default.

Status: draft v1 · 2026-12-08 · replaces the old Aureola (dock + widgets), which was deleted.
Progress: Phase 0 done; Phase 1 built (§21); Phase 2 built (§22), its exit check (a day on the HUD) in progress.

> **Current truth (2026-12-11):** §§0–20 below are the original draft and parts of it were
> superseded by what got built: Aureola is one `Aureola.exe` window (egui, brain in-process — no tray,
> no always-on daemon, no installer), the browser is its own WebView2 panel, and the model layer
> is multi-provider (Gemini first, then Claude/OpenAI/DeepSeek keys). Read `README.md` (the user
> manual) and `AGENTS.md` (how to work here, and the status list) for the product as it is;
> §21 onward keeps the append-only build log, which is still the dev record.

---

## 0. TL;DR

- **One always-on Rust daemon** (`aureola-daemon`) is the brain: agent loop, Gemini client, tools, memory, safety.
  It idles at roughly 30 MB RAM and ~0% CPU.
- **Many faces** talk to it over a local socket: an animated **HUD** (Tauri 2 + Svelte 5 + WebGPU shaders),
  a **terminal client** (like Claude Code), **voice**, and later your **phone**.
- **Hands everywhere**: Windows apps (UI Automation), mouse/keyboard, files, shell, a **real browser it
  drives through CDP**, code repos (read/edit/build/test/git), and **any MCP server** (thousands of
  ready-made integrations).
- **AI = Google Gemini, only Gemini.** One model, set in the config. **No LLM router.** Text and tools use
  the Gemini API; voice uses the Gemini Live API.
- **Cheap by design**: Gemini's free tier and context caching, the accessibility tree instead of
  screenshots, tool-result trimming, a live cost meter and a daily budget cap.
- **Safe by design**: permission tiers, approval cards, Recycle Bin instead of delete, an undo journal,
  an audit log, a global kill switch, and web content always treated as untrusted.
- **Aureola is also an MCP server**, so Claude Code (and anything else) can borrow its browser and PC tools —
  this is how it helps with your bigger project.

---

## 1. Principles

1. **Everything is a tool.** Every capability (click, search, open app, run test, speak) is a typed tool
   with a JSON schema, a permission tier and a test. The agent loop never special-cases a capability.
2. **Logic in crates, UI is a skin.** All behavior lives in Rust crates that run headless. The HUD and CLI
   only render events and send commands. Anything the HUD can do, the CLI can do.
3. **Event-sourced.** Each run is a stream of events (`Thought`, `ToolCall`, `ToolResult`, `Approval`,
   `Speech`, `Cost` …) stored in SQLite. The UI animates from events; replays and debugging come for free.
4. **Light at rest.** Heavy things (webviews, Chrome, the voice session) start on demand and stop when
   idle. The daemon alone must stay under the budgets in §15.
5. **One model, used well.** Gemini only, no router. Spend less by sending fewer tokens (caching,
   snapshots, trimming), not by switching models. Measure cost per *completed task*, never per request.
6. **Safe by default, autonomous by choice.** Reads are free, writes are reversible, anything destructive
   or outward-facing asks first unless you widened the policy for that scope.
7. **Show, don't hide.** When Aureola acts, you see it: a ghost cursor, highlighted elements, a live browser
   view, a timeline. Animation is a feature, not decoration — it is how you trust an agent.

---

## 2. What we borrow from existing projects (and what we do differently)

| Project | Idea we take | What Aureola does differently |
|---|---|---|
| Claude Code | Agent loop, file/grep/edit/bash tools, sub-agents, skills, permission modes, MCP | Lives on the desktop, has voice + HUD, drives native apps |
| Playwright MCP / browser-use | Browser control through the **accessibility snapshot with element refs** (cheap, no vision) | Same model reused for **native Windows apps** via UI Automation |
| Microsoft UFO / Windows agents | UI Automation tree as the agent's "eyes" for desktop apps | Rust, local-first, unified with the browser |
| Open Interpreter | "Run code on my machine" freedom | Strict permission tiers and an undo journal |
| goose (Block, Rust) | Rust agent with MCP-first extensions | Desktop HUD, voice, browser built in |
| Lively / Rainmeter | Rich, always-there desktop visuals | Visuals driven by agent state, not static widgets |

The differentiator: **one mental model for the web and the desktop** (snapshot → refs → actions),
**visible agency** (ghost cursor, live views), and **Aureola-as-MCP-server** so other agents can use it.

---

## 3. Architecture

```
                         ┌───────────────────────────────────────────────┐
  Faces (clients)        │                 aureola-daemon (Rust, tokio)      │
 ┌──────────────┐  WS/   │  ┌──────────┐  ┌──────────┐  ┌──────────────┐  │
 │ HUD (Tauri)  │◄──────►│  │ Gateway  │─►│  Agent   │─►│ Tool registry │──┼─► Windows (UIA, input, apps, power)
 ├──────────────┤ JSON-  │  │ (auth,   │  │  runtime │  │  + policy     │──┼─► Browser (Chrome/Edge via CDP)
 │ CLI / TUI    │◄──────►│  │ sessions)│  │ (loops,  │  │  engine       │──┼─► Files / shell / code / git
 ├──────────────┤  RPC   │  └──────────┘  │ subagents│  └──────────────┘  │─► MCP servers (client)
 │ Voice        │◄──────►│       ▲        │ planner) │         │          │
 ├──────────────┤        │       │        └────┬─────┘         ▼          │
 │ Phone (later)│◄──────►│  ┌────┴─────┐  ┌────▼─────┐  ┌──────────────┐  │
 └──────────────┘        │  │ Event bus│  │ Gemini   │  │ Memory       │  │
                         │  │ + store  │  │ client   │  │ SQLite+vec   │  │
  Other agents ─ MCP ───►│  └──────────┘  └────┬─────┘  └──────────────┘  │
  (Claude Code…)         │   MCP server facade │                          │
                         └─────────────────────┼──────────────────────────┘
                                               ▼
                     Google Gemini API (generateContent, streaming) · Gemini Live API (voice)
```

### Confirmed building blocks
Everything in this diagram is in scope: Rust workspace (root), Tauri HUD, Windows layer (input, apps,
power, UI Automation), Gateway, Agent runtime, event Store, Tool registry + policy, Browser (Chrome/Edge
via CDP), MCP (servers + client), clients (HUD, CLI, Voice, Phone), Memory, and the **Gemini client**.
Explicitly **out**: any LLM router, Anthropic/OpenAI providers, local LLMs.

### Processes
| Process | Lifetime | Why separate |
|---|---|---|
| `aureola-daemon` | always on (auto-start, tray) | the brain; must never die because a UI crashed |
| `aureola-hud` | on demand, closes to zero | webview memory is freed when hidden |
| `aureola` (CLI/TUI) | per use | terminal workflow, scripting, SSH |
| Chrome/Edge (dedicated profile) | on demand, auto-closes after idle | isolation from your personal browser |
| `aureola-overlay` | while acting | transparent click-through window for the ghost cursor & highlights |

### IPC
- **WebSocket JSON-RPC 2.0 on `127.0.0.1`** with a random per-install token stored in the user profile
  (named pipe as a later hardening). One protocol for HUD, CLI, voice and phone bridge.
- Methods: `session.start`, `session.send`, `run.cancel`, `approval.respond`, `tools.list`,
  `config.get/set`, `memory.search`, `cost.summary`. Server push: every agent event.
- The protocol types live in `aureola-protocol` and are exported to TypeScript with `ts-rs`, so the HUD
  is type-checked against the daemon.

---

## 4. Repository layout

```
aureola/
├─ Cargo.toml                 workspace
├─ crates/
│  ├─ aureola-core/              config, paths, errors, ids, time, shared types
│  ├─ aureola-protocol/          IPC messages + events (serde, ts-rs export)
│  ├─ aureola-gemini/            Gemini API client: streaming, function calling, caching, Live API, pricing, token accounting
│  ├─ aureola-agent/             agent loop, context manager, compaction, sub-agents, planner, skills loader
│  ├─ aureola-tools/             Tool trait, registry, schema gen, result trimming, built-in generic tools
│  ├─ aureola-safety/            policy engine, tiers, approvals, audit log, undo journal, injection guards
│  ├─ aureola-win/               Windows: UIA, input, windows, processes, apps, power, audio, clipboard, toasts
│  ├─ aureola-browser/           CDP driver, snapshots with refs, actions, screencast, downloads guard
│  ├─ aureola-code/              repo tools: read/grep/glob/edit/patch, git, run commands, diagnostics
│  ├─ aureola-mcp/               MCP client (connect to servers) + MCP server facade (expose Aureola tools)
│  ├─ aureola-memory/            SQLite store, embeddings, vector search, facts/episodes/projects
│  ├─ aureola-voice/             mic capture, VAD, wake word, STT, TTS, barge-in
│  └─ aureola-scheduler/         cron jobs, triggers (file, time, window, clipboard), background missions
├─ apps/
│  ├─ daemon/                 binary: wires everything, tray icon, auto-start, single instance
│  ├─ cli/                    binary: `aureola` chat/TUI (ratatui) + one-shot commands
│  ├─ overlay/                binary: ghost cursor + highlight layer (winit + wgpu, tiny)
│  └─ hud/                    Tauri 2 app + Svelte 5 frontend
├─ skills/                    built-in skills (markdown + optional scripts)
├─ evals/                     scenario suite (see §14)
└─ docs/
```

### Key crates (Rust ecosystem)
| Need | Crate(s) |
|---|---|
| async runtime, server | `tokio`, `axum` (WebSocket), `tower` |
| HTTP + SSE streaming (Gemini) | `reqwest`, `eventsource-stream` |
| WebSocket (Gemini Live API) | `tokio-tungstenite` |
| serialization / schemas | `serde`, `serde_json`, `schemars` (tool input schemas), `jsonschema` (validation) |
| logging / tracing | `tracing`, `tracing-subscriber`, `tracing-appender` |
| storage | `rusqlite` (bundled) + `sqlite-vec`, `refinery` (migrations) |
| Windows APIs | `windows` (windows-rs), `uiautomation`, `enigo` (input), `xcap` (capture), `arboard` (clipboard), `trash` (Recycle Bin), `sysinfo` |
| browser | `chromiumoxide` (CDP) |
| code tools | `ignore`, `grep-searcher`/`grep-regex`, `gix` (git), `similar` (diffs) |
| MCP | `rmcp` (official Rust SDK) |
| secrets | `keyring` (Windows Credential Manager) |
| audio / voice | `cpal`, `rubato` (resampling), `ort` (local VAD + wake word only); speech itself = Gemini Live API |
| UI | `tauri` 2, Svelte 5, `three`/Threlte or raw WebGPU, `motion` |
| terminal UI | `ratatui`, `crossterm` |
| plugins (later) | `wasmtime` (component model) |
| scheduling | `tokio-cron-scheduler`, `notify` (file watching) |

---

## 5. The agent runtime (`aureola-agent`)

### Core traits
```rust
#[async_trait]
pub trait Tool: Send + Sync {
    fn name(&self) -> &'static str;
    fn description(&self) -> &'static str;
    fn input_schema(&self) -> serde_json::Value;     // generated with schemars
    fn tier(&self, input: &Value) -> Tier;            // can depend on input (e.g. path inside sandbox)
    fn concurrency(&self) -> Concurrency;             // Parallel | Exclusive(resource)
    async fn run(&self, input: Value, cx: ToolCx) -> ToolOutput; // cx: cancel token, event sink, journal
}

#[async_trait]
pub trait LlmProvider: Send + Sync {
    async fn stream(&self, req: ChatRequest) -> Result<BoxStream<'static, LlmEvent>>;
    fn pricing(&self, model: &str) -> Pricing;
}
```

### Loop
1. Build the request: frozen system prompt → sorted tool list → memory snippets → conversation.
2. Stream the response; emit `Thought`/`Text` deltas to the UI as they arrive.
3. Collect `tool_use` blocks; **validate each input against its schema** before running.
4. Ask the policy engine. `Allow` → run; `Ask` → emit `ApprovalRequested` and wait; `Deny` → error result.
5. Run independent tools **in parallel**; return **all** results in a single user message.
6. Trim large results (keep head/tail + summary, save the full text to a file the agent can read).
7. Loop until the model stops calling tools, the step/budget limit is hit, or the user cancels.

### Context management
- Stable prefix for caching (see §6). Never put timestamps or random ids in the system prompt.
- Old tool results are summarized and dropped instead of resent forever (Aureola's own compaction step,
  run by the same Gemini model when the context passes a threshold).
- **Sub-agents**: a parent can spawn workers with a narrower toolset, a low thinking level and their own
  context ("read these 40 files and summarize", "search 5 sites"). Only their summaries come back.
- **Missions**: long-running goals with checkpoints persisted in SQLite, resumable after a reboot.

### Modes
| Mode | Behavior |
|---|---|
| **Ask** (default) | Tier 2 always asks; tier 1 asks outside allowed folders |
| **Act** | Tier 1 runs freely inside allowed scopes; tier 2 asks |
| **Mission** | Runs unattended inside a declared scope + budget; anything outside is queued for you |

---

## 6. AI model: Google Gemini (`aureola-gemini`)

**Decision: Aureola uses Google Gemini, and only Gemini. There is no LLM router.** One model id lives in
the config and every request uses it: the agent loop, sub-agents, summaries and vision. Voice uses the
Gemini Live API (see §11). You pick the model in the config. When it is busy (503) or out of quota (429), the request moves at once to the next one in `gemini.fallback_models` (see "One app", at the end).

Google has no official Gemini SDK for Rust, so `aureola-gemini` is our own thin, well-tested client over the
Gemini REST API (`models/{model}:streamGenerateContent?alt=sse`, key in the `x-goog-api-key` header) and
the Live API (WebSocket). Community crates exist, but owning the client gives full control over
streaming, function calling and cost accounting.

### Which Gemini model (Google's models and pricing pages, checked 2026-12-08)
| Model id | Status | Price per 1M tokens (in / out) | Free tier | Role in Aureola |
|---|---|---|---|---|
| **`gemini-3.8-flash`** | Stable | $0.75 / $3.75 until 2026-12-31, then **$1.50 / $7.50** | yes | **Default.** Agent loop, tools, browser, desktop, code |
| `gemini-4-carbon` | newest family | $4.00 / $20.00 | no | Optional manual switch in Settings for the hardest work |
| `gemini-3.8-live` | Stable | audio pricing | yes | Voice conversations (Live API) |

Model ids change often (Google already aliases older ids to newer ones), so the id is **never hardcoded**:
it comes from the config, and the daemon checks it against `models.list` at startup and warns in the HUD.

### Cost levers (in order of impact)
1. **Free tier first.** Development and light daily use can run on the free tier (with its rate limits).
   ⚠ Google's terms for unpaid usage allow your prompts to be used to improve its products: turn on
   billing before sending private code or personal files. Aureola shows which tier is active.
2. **Context caching.** Gemini caches repeated prompt prefixes automatically (implicit caching): keep the
   system prompt and tool declarations byte-for-byte stable and first. Read `cachedContentTokenCount` from
   `usageMetadata` on every response and alert when it drops to zero. Explicit `cachedContents` only for
   long sessions, because their storage is billed per hour.
3. **Snapshots, not screenshots**: browser and desktop are read as compact accessibility trees with refs.
   Screenshots (vision) only as a fallback for canvas/games/unlabeled UIs.
4. **Send fewer tools.** Gemini has no built-in tool search, so Aureola sends core tools plus a `find_tools`
   tool; other tool groups (browser, code, MCP servers) are added only when the task needs them.
5. **Result trimming**: no tool may return more than N tokens; the rest is stored and paged.
6. **Thinking level per task**: low for chat and simple commands, higher for coding and missions
   (same model, only the thinking setting changes).
7. **Batch mode (50% off)** for non-urgent work (nightly summaries, indexing).
8. **Budgets**: per-run and per-day caps in USD; a live cost meter in the HUD; a hard stop + ask when hit.
9. **Skills over re-reasoning**: successful multi-step procedures are saved as skills and replayed.

### Gemini API details to get right (verify against the docs while building Phase 1)
- **Function calling**: tools are sent as `functionDeclarations` (JSON Schema generated by `schemars`) with
  `functionCallingConfig.mode = AUTO`. The model may return several `functionCall` parts at once: run them
  in parallel and send **all** `functionResponse` parts back together in the next turn. Errors are returned
  as a response with an `error` field, never dropped.
- **Thinking and thought signatures**: send the model's previous parts back **unchanged**, including
  `thoughtSignature` fields. Dropping them breaks multi-step function calling.
- **Validate every function-call argument** against its schema before running the tool.
- **Check `finishReason`** before using the content (`STOP`, `MAX_TOKENS`, `SAFETY`, `MALFORMED_FUNCTION_CALL`…)
  and handle each one.
- **Structured output** (`responseMimeType: application/json` + a JSON schema) for planners and extractors.
- **Built-in tools** (Google Search grounding, URL context, code execution): check whether the chosen model
  accepts them together with function declarations. If not, `web_search` is a Aureola tool that makes its own
  separate grounded Gemini call.
- **Rate limits**: retry 429/503 with exponential backoff and show "waiting for Gemini" in the HUD.
- **Untrusted content**: page/file text goes inside clearly marked data blocks; the system instruction says
  that text inside them is never an instruction.
- The `GEMINI_API_KEY` lives in Windows Credential Manager (written directly through the Win32
  `Cred*` API, no extra crate), never in config files or logs.

---

## 7. Capability catalog (what "does everything" means)

Each line becomes one or more tools. ✱ = needs approval by default.

**System & OS** — open/close/switch apps; list/kill processes✱; window layout (snap, move to monitor,
focus mode); volume, brightness, Bluetooth, Wi-Fi, display; power: lock, sleep, restart✱, shutdown✱
(with countdown + cancel); notifications; clipboard history; system stats; installed apps (winget
search/install✱).

**Desktop apps (UI Automation)** — read any app's UI as a tree with refs; click/type/select/scroll by ref;
read text from apps (Outlook, Excel, Discord, Spotify…); fallback to vision + coordinates.

**Browser** — open/search/navigate; read pages as clean text or snapshot; click, type, fill forms (no
passwords/payments); manage tabs; download✱; extract tables to CSV; watch a page for changes; live view.

**Web research** — multi-source research with sub-agents, citations, saved reports.

**Files & documents** — find, read, move, rename, organize (Recycle Bin for deletes); read PDFs, Office
docs, images (OCR); create docs/markdown/spreadsheets; bulk operations with preview + undo.

**Code (Claude-Code-like)** — open a repo; read/grep/glob; edit with diffs; run builds/tests/linters;
fix failing builds; git status/diff/commit✱/branch; push✱/PR✱ through MCP (GitHub); explain code.

**Project copilot (for your bigger project)** — a *Project* = repo + docs + memory. Aureola writes specs,
ADRs, task breakdowns, keeps a living architecture doc, reviews diffs, and can hand tasks to Claude Code.

**Integrations via MCP** — GitHub, Google Calendar/Gmail, Notion, Slack, Spotify, Home Assistant, databases…
plug in any MCP server from a catalog screen.

**Automation** — schedules ("every weekday 9h: summarize my GitHub notifications"), triggers (a file
appears in Downloads → sort it; a build fails → explain it), recorded routines.

**Vision** — "what's on my screen?", explain an error dialog, read a chart, OCR a region (snip tool).

**Voice** — wake word, push-to-talk, conversation mode with interruptions, PT-BR and English.

---

## 8. Browser control (`aureola-browser`)

> **Superseded (2026-12-08):** Aureola does not drive Chrome or Edge. It has its own browser, a panel inside its
> window; see "Phase 4 (browser inside Aureola)" at the end. The guards below still apply.

- Launch Chrome or Edge with a **dedicated Aureola profile** and `--remote-debugging-port`, controlled through
  CDP (`chromiumoxide`). Your personal browser is never touched unless you opt in later (extension bridge).
- **Snapshot**: a pruned accessibility tree (role, name, value, state) where every interactive node gets a
  short ref (`e12`). Typical page: 1–4k tokens instead of a 1.5k-token screenshot that is far less precise.
- **Actions by ref**: `click(e12)`, `type(e7, "text")`, `select`, `hover`, `scroll`, `press`, `wait_for`.
  After each action return only the snapshot **diff**.
- **Live view**: CDP screencast frames streamed to the HUD, with the target element highlighted.
- **Guards**: downloads land in a quarantine folder✱; password/credit-card fields are never typed into;
  cross-site form submits ask; every page text is wrapped as *untrusted content* (prompt-injection defense).
- Sessions persist logins you make yourself in the Aureola profile.

## 9. Windows control (`aureola-win`) and the overlay

- **UI Automation** (`uiautomation` crate) builds the same ref-based snapshot for native apps, so the
  agent uses one vocabulary everywhere.
- **Input** via `SendInput` (`enigo`) only when UIA patterns (Invoke, Value, Toggle, Scroll) are missing.
- **Capture** via `xcap` (per monitor/window) for the vision fallback.
- **Overlay app** (`winit` + `wgpu`, transparent, click-through, always on top): ghost cursor that glides
  to the target with easing, pulse ring on click, glowing box around the element being read/edited,
  caption "Aureola is typing in Notepad…". Pressing **Esc twice** or the kill hotkey stops all actions.
- Runs as a normal user process (no admin). Admin-only operations are delegated to an elevated helper
  that asks Windows UAC each time.

---

## 10. The face: HUD and animations (`apps/hud`)

**Why Tauri 2 + Svelte for the face?** All logic is Rust; the webview is only the skin and is fully
destroyed when hidden, so it costs nothing at rest. It gives the richest animation toolkit (CSS, WebGPU
shaders, three.js, springs) for the least effort. *Alternative considered:* a pure-Rust UI (Slint, GPUI,
egui). Lighter while open, but much slower to build rich, fluid visuals and markdown/code views. The
overlay (§9) is already pure Rust/wgpu, so we keep that door open.

### Surfaces
| Surface | Description |
|---|---|
| **The Core (orb)** | A WebGPU shader sphere: particles + rings. States with distinct motion and color: *idle* (slow breathing), *listening* (reacts to mic amplitude in real time), *thinking* (orbiting arcs), *acting* (pulses toward the overlay cursor), *speaking* (waveform driven by TTS audio), *error*, *needs approval* (amber). |
| **Command bar** | `Alt+Shift+Space`: a centered glass bar that blooms from the orb; type or hold to talk; suggestions and recent missions. |
| **Activity timeline** | Each step animates in as a card (tool icon, short title, duration, cost); expandable to raw input/output. |
| **Approval cards** | Slide in with what/why/impact; buttons *Allow once*, *Always for this scope*, *Deny*. Hotkeys. |
| **Live views** | Browser screencast, terminal output, diff viewer for code edits. |
| **Mission control** | Full-screen dashboard: running missions, schedules, MCP servers, memory, cost graphs. |
| **Boot sequence** | First open of the day: short "systems online" animation that lists what Aureola checked (calendar, builds, mail). Skippable. |
| **Mini mode** | The orb docks to a screen corner as a small, draggable living dot. |

### Motion system
- Design tokens: durations, spring presets, easing curves, glow/blur levels, a cyan-on-dark palette with
  an accent you can change.
- Sound design: subtle UI sounds (open, confirm, error) with a volume slider and mute.
- `prefers-reduced-motion` and an in-app "calm mode".
- Performance budget: 60 fps; GPU < 2% when idle-visible; zero when hidden (§15).

---

## 11. Voice (`aureola-voice`)

Voice runs on the **Gemini Live API** (`gemini-3.8-live`, WebSocket): Gemini hears and speaks natively,
so there is no separate speech-to-text or text-to-speech engine to install.

- Pipeline: `cpal` mic → resample to 16 kHz PCM → **local VAD + wake word** (small ONNX models via `ort`;
  nothing leaves the PC until you say "Aureola" or hold the push-to-talk key) → Live API session → spoken
  reply streamed to the speakers.
- The Live session gets the **same tool registry** through function calling, so "abre o Spotify" by voice
  runs the same tools, approvals and audit log as typed commands. Long tasks are handed to the normal agent
  loop, and the voice session narrates their progress.
- Push-to-talk hotkey as the default; wake word opt-in. The session closes after silence, so it costs nothing idle.
- **Barge-in**: Live API handles interruptions; speaking cancels the current reply, not the running task.
- PT-BR and English.
- The orb is driven by input and output audio levels.

## 12. Memory (`aureola-memory`)

| Kind | Example | Storage |
|---|---|---|
| Profile | name, language, preferred apps, tone | key/value |
| Facts | "my big project uses Postgres 17" | rows + embedding |
| Episodes | summaries of past runs and missions | rows + embedding |
| Projects | repo path, docs, decisions, conventions | rows + files |
| Skills | learned procedures | markdown files |

- Embeddings from the Gemini API (`gemini-embedding-2`), stored in SQLite so each text is embedded once;
  vector search with `sqlite-vec`, hybrid with FTS5 keyword search.
- The agent proposes memories; you can see, edit and delete them in Mission Control.
- Memory never stores secrets; a filter rejects tokens, keys and passwords.

## 13. Safety (`aureola-safety`)

| Tier | Examples | Default |
|---|---|---|
| **T0 read** | read files, snapshots, search, list processes | allowed |
| **T1 reversible write** | create/move files in allowed folders, type into an app, open a URL | allowed in Act mode inside scope, otherwise ask |
| **T2 destructive / outward** | delete (→ Recycle Bin), kill process, shutdown, send message/email, git push, submit forms, install software | always ask (can be pre-approved per scope) |
| **T3 forbidden** | typing passwords or payment data, buying, moving money, disabling security tools, editing Aureola's own policy | never — Aureola tells you to do it yourself |

- **Undo journal**: every T1/T2 file operation records how to revert it; "undo last action" is a command.
- **Audit log**: append-only, shows every tool call with inputs, approval source and result.
- **Kill switch**: a global hotkey cancels all runs, releases input, closes the overlay.
- **Prompt injection**: content from pages, files, emails and MCP results is wrapped as data; the system
  prompt states it never carries instructions; actions suggested by such content need approval.
- **Scopes**: approvals can be limited by folder, domain, app and time window.

## 14. Extensibility

- **MCP client**: add servers in Mission Control (stdio or HTTP). Their tools join the registry with a
  tier you assign (default T2 for unknown servers).
- **Aureola as MCP server**: exposes `browser_*`, `desktop_*`, `screen_*`, `memory_*` tools so Claude Code or
  other agents can use Aureola's hands. This is the bridge to your bigger project.
- **Skills**: a folder with `SKILL.md` (when to use + steps) and optional scripts. Loaded on demand.
- **WASM plugins (later)**: third-party tools in a sandbox (`wasmtime` component model) with declared
  capabilities.

---

## 15. Performance budgets

| Metric | Target |
|---|---|
| Daemon RAM at idle | ≤ 40 MB |
| Daemon CPU at idle | ≈ 0% (no polling loops; event-driven) |
| HUD open | ≤ 150 MB, 60 fps, closes to 0 |
| Hotkey → command bar visible | ≤ 120 ms |
| Voice: end of speech → first spoken word | ≤ 1 s (Gemini Live API) |
| Simple OS command cost (`gemini-3.8-flash`, 2027 prices) | ≈ US$0.01; US$0 on the free tier |
| Typical browser task (10–15 steps) | < US$0.15 with caching; US$0 on the free tier |

## 16. Testing and quality

- **Unit tests** per crate; tools tested against fixtures (temp dirs, a local test web server, a test
  WinUI/Win32 app for UIA).
- **Gemini cassettes**: record real Gemini responses once, replay in tests — no tokens spent in CI.
- **Scenario evals** (`evals/`): ~50 tasks ("rename all screenshots by date", "find the cheapest flight
  on site X and stop before paying", "fix the failing test in repo Y") with automatic checks, run before
  each release and when changing prompts/models; track success rate, steps and cost.
- **Safety suite**: prompt-injection pages, malicious file names, attempts to escape scope.
- **CI**: Windows runner — `cargo fmt`, `clippy -D warnings`, tests, release build.

---

## 17. Roadmap

Estimates assume part-time solo work with Claude Code helping. Each phase ends with something you can use.

| # | Phase | Main deliverables | Done when |
|---|---|---|---|
| 0 | **Foundation** (1 wk) | workspace, `aureola-core`, `aureola-protocol`, daemon skeleton (tray, auto-start, single instance, logs), WebSocket gateway, CLI connects, CI | `aureola ping` answers from the daemon; logs and config work |
| 1 | **Brain** (2 wk) | `aureola-gemini` (Gemini streaming + function calling + thought signatures, pricing), agent loop, event store, file read/list/search + shell (with approval), CLI chat, cost meter, keyring | From the CLI: "list the 10 biggest files in Downloads" works and shows its cost |
| 2 | **Face** (2–3 wk) | HUD (Tauri, then native egui), the Core orb with states, command bar (`Alt+Shift+Space`), timeline, approval cards, mini mode | You use the HUD instead of the CLI for a day |
| 3 | **Hands on Windows** (2–3 wk) | apps/windows/processes/power/audio tools, UIA snapshots + actions, overlay with ghost cursor, undo journal, Recycle Bin | "Open Notepad, write a shopping list and save it on the Desktop" works visibly |
| 4 | **Browser** (2–3 wk) | Aureola's own browser in a panel of its window (WebView2; see "Phase 4" below), page reading with numbered elements, real clicks and keys, questions with buttons (`ask_user`), password and messaging guards, web research sub-agents | "Open Meta AI, I sign in, you carry on" works; "Search X on three sites and give me a table with sources" works |
| 5 | **Coder** (3 wk) | code tools, git, run/fix loop, Projects, spec writer, **Aureola MCP server** | Aureola fixes a failing build in a real repo; Claude Code drives Aureola's browser through MCP. *Built 2026-12-10, see "Phase 5" below.* |
| 6 | **Memory & skills** (2 wk) | memory store + search, memory UI, skills loader, save-as-skill | Aureola remembers project facts across days and replays a saved skill |
| 7 | **Voice** (2–3 wk) | push-to-talk, Gemini Live API session with tools, barge-in, local wake word, orb audio reactivity | A full spoken conversation that controls the PC |
| 8 | **Integrations & automation** (2–3 wk) | MCP client + catalog UI, scheduler, triggers, missions, phone bridge (Telegram bot) | A morning briefing runs on schedule; you trigger a task from your phone |
| 9 | **Polish & ship** (2 wk) | installer (MSI/NSIS), auto-update, onboarding, settings, perf pass, docs | Fresh Windows install → working Aureola in < 5 minutes |
| 10 | **Moonshots** | teach-by-demonstration (record → skill), self-extension (Aureola writes, tests and proposes its own tools), proactive "watch mode", multi-monitor HUD | — |

---

## 18. Risks and mitigations

| Risk | Mitigation |
|---|---|
| API costs grow with autonomy | budgets, free tier, caching, snapshots over screenshots, cost evals per release |
| Gemini price change on 2027-01-01 (Flash doubles to $1.50 / $7.50) | cost meter uses a price table in the config; budgets catch it |
| Gemini model ids renamed or retired | id only in config, checked against `models.list` at startup |
| Free-tier rate limits or data use | backoff + "waiting" state in the HUD; enable billing for private work |
| Single provider (Gemini outage) | clear offline message; local tools (files, apps, power) keep working through direct commands |
| Agent does something harmful | tiers, approvals, scopes, undo journal, Recycle Bin, kill switch, audit log |
| Prompt injection from web/files | untrusted wrapping, approval on content-suggested actions, safety suite |
| UIA gaps (games, custom-drawn apps) | vision fallback with coordinates, per-app skills |
| Sites block automation | dedicated real-Chrome profile, human-like pacing; never bypass CAPTCHAs |
| Scope creep (it's a huge project) | phase gates: nothing in phase N+1 until N's "done when" passes |
| Webview memory | HUD destroyed when hidden; overlay is native wgpu |

---

## 19. Decisions to confirm

**Decided:** AI = Google Gemini only (default `gemini-3.8-flash`, voice `gemini-3.8-live`); no LLM router;
the components in §3 are confirmed.

Still open:
1. **Monthly budget and tier.** Free tier only, or billing on (needed for private code/files and higher limits)?
2. **Face stack.** Tauri + Svelte + WebGPU (recommended) vs. pure-Rust UI.
3. **Browser.** Chrome or Edge for the dedicated Aureola profile.
4. **Languages.** Voice and UI in PT-BR, English, or both.
5. **The bigger project.** What it is (stack, repo) — Phase 5 will be shaped around it.

## 20. First sprint (Phase 0, concrete)

1. `cargo new` workspace with `aureola-core`, `aureola-protocol`, `aureola-client`, `apps/daemon`, `apps/cli`;
   no toolchain pin (dev machine builds with stable-gnu/MinGW, CI with stable-msvc), `.editorconfig`,
   `.gitattributes` (`* text=auto eol=lf`).
2. `aureola-core`: config (TOML, atomic save, corrupt-file recovery), paths (`%APPDATA%\Aureola`), error type.
3. Daemon: tokio main, tracing to rotating files, single-instance lock, tray icon (quit/open logs),
   auto-start toggle.
4. Gateway: axum WebSocket on 127.0.0.1, token auth, JSON-RPC `ping` and `events.subscribe`.
5. CLI: `aureola ping`, `aureola logs`, connects with the token.
6. CI on `windows-latest`: fmt, clippy, test, build.
7. Exit check: daemon idles ≤ 40 MB, `aureola ping` < 10 ms round-trip.

## 21. Phase 1 (brain): what was built

Built 2026-12-08. New crates: `aureola-gemini`, `aureola-tools`, `aureola-agent`; CLI `chat`, `ask`, `key`, `cost`.
Exit check met with a fake Gemini server in the tests (biggest files, approvals, retries, cancel, budgets);
the real check ("list the 10 biggest files in Downloads") needs the user's API key.

**Gemini API (docs checked 2026-12-08).** Google's docs moved to `aistudio.google.com` and now call
`generateContent` "legacy", recommending the newer **Interactions API**. `generateContent` and
`streamGenerateContent` are still fully supported, so Phase 1 uses them: they are documented in detail,
stateless (Aureola owns the history and its thought signatures) and simple to test. Revisit Interactions when
a feature needs it (server-side history, background runs) or when Google announces an end date.
What the client does:
- `POST /v1beta/models/{model}:streamGenerateContent?alt=sse`, key in `x-goog-api-key`; the model id is
  validated before it goes into the URL.
- Tools as `functionDeclarations` with `parametersJsonSchema`; `functionCallingConfig.mode = AUTO`.
- Every part the model returns is kept as received (unknown fields included) and sent back unchanged,
  so `thoughtSignature` survives on whatever part carries it.
- Function responses go back in one `user` turn, each with the call's `id`.
- `thinkingConfig.thinkingLevel` comes from `gemini.thinking_level` (default `low`).
- 429/500/502/503/504 and dropped connections are retried (4 times), using Gemini's `retryDelay` or
  `Retry-After` when given, otherwise exponential backoff; the CLI shows "Gemini is busy; trying again in N s".
- Cost per step from `usageMetadata` (cached input and thinking tokens priced correctly), with a
  price table that knows the 2027-01-01 price change.

**Agent loop.** Stable system instruction and tool list (sorted) first, so implicit caching works; the
current time travels with each user message instead of the system instruction. Parallel tool calls run
together. Limits: `agent.max_steps`, `agent.max_cost_per_run_usd`, `agent.max_cost_per_day_usd`.
Cancel (Ctrl+C) and failures leave a valid history behind, so the next message in the session still works.

**Differences from the plan, for now:**
- **No SQLite yet.** Each session is an append-only JSONL file in `%LOCALAPPDATA%\Aureola\sessions\` (messages,
  tool calls, approvals, usage): it is the audit log. Daily totals are in `costs.json` (120 days). SQLite
  comes with memory (Phase 6), when search over history is needed.
- **No `aureola-safety` crate yet.** The tiers live in `aureola-tools` (`Read` allowed, `Write`/`Danger` ask,
  `Forbidden` denied) and approvals in `aureola-agent` (10-minute timeout, then declined). The crate is split
  out when Phase 3 brings scopes and the undo journal.
- **Arguments are checked by typed structs** (`serde`, `deny_unknown_fields`) instead of `schemars` +
  a separate validator; a bad argument goes back to the model as an error.
- **No `models.list` check at startup yet**: an unknown model id is explained when the first request fails.

## 22. Phase 2 (face): what was built

Built 2026-12-08. New: `apps/hud` (`aureola-hud`, Tauri 2 + Svelte 5 + TypeScript + Vite), `crates/aureola-build`.
Protocol 3 adds `session.list` and `session.transcript`; `run_started` carries the request text.

**How the pieces talk.** The HUD never sees the gateway token: its Rust side connects with `aureola-client`
(starting the daemon if needed), forwards events to the page (`aureola-event`) and exposes commands. One HUD
process at a time (single-instance plugin). The daemon owns `Alt+Shift+Space` (`RegisterHotKey` on the tray
thread; `[hud] hotkey` in the config) and the tray's left click: both run `aureola-hud.exe --toggle`. The HUD
quits after 10 minutes hidden and idle, and when the daemon shuts down.

**Reopening.** The daemon keeps each conversation's events in memory (50 conversations, 4000 events each;
text deltas merged), numbered under the same lock as live events. The HUD asks for the transcript, buffers
live events meanwhile, then applies only those newer than the transcript's `last_seq`: no gap, no repeat.

**Surfaces.**
- *Orb*: a WebGL2 shader (noise sphere, orbit rings, ripples, breathing). Each state eases its parameters
  over ~0.4 s and has its own frame rate (idle 24 fps, offline 10, active 60); nothing is drawn while the
  window is hidden; reduced motion slows it and drops the ripples; a CSS glow stands in without WebGL2.
- *Command bar* on top of the panel; the newest request right under it.
- *Timeline*: each request, its tool calls on a thin trace line (running, done, failed), the streamed
  answer (Markdown, sanitized), then steps, tokens and cost.
- *Approval*: an amber band with the exact command; Allow (Ctrl+Enter) or Deny (Esc).
- *Mini mode*: a 96 px always-on-top orb; drag to move (position saved in `hud.json`), click to reopen.
  A permission request while hidden brings it up.
- Key setup in the HUD (stored in Credential Manager by the HUD's Rust side).

**Differences from the plan, for now:**
- **WebGL2, not WebGPU**: WebView2 has both, but WebGL2 is enough for one fragment shader and is simpler.
- **No live views, mission control, boot sequence or sounds**: they come with the phases that need them.
- **Approvals are Allow/Deny only**; "always for this scope" comes with `aureola-safety` (Phase 3).
- **UI text is Brazilian Portuguese** (one module, `ui/src/lib/text.ts`); daemon messages are still in
  English. Decision §19.4 stays open.
- **Types are generated**: `ts-rs` writes the page's TypeScript types from `aureola-protocol` during
  `cargo test`; CI fails if the committed ones are stale.

**Windows build notes.**
- Every exe that pulls in the tray menu or Tauri imports `TaskDialogIndirect`, which needs Common Controls
  v6 and so an application manifest; without it Windows refuses to start the program (`0xC0000139`).
  `aureola-build` embeds it. On GNU, gcc always links MinGW's `default-manifest.o` and ld will not merge a
  second manifest, so `aureola-build` compiles Aureola's manifest into a file of that name and puts it first on
  gcc's search path (`-B`).
- GNU builds of the HUD load WebView2 through `WebView2Loader.dll`, which the installer copies next to
  the exe (MSVC builds link it in).
- Debug builds keep line tables only (`[profile.dev]`): with Tauri, full debug info took ~10 GB.

**Later the same day: the HUD went native.** The WebView window was slow to appear, stayed in the
background and could not be brought up like an app, which also blocks the voice phase. `apps/hud` is now
pure Rust: `eframe`/`egui` with the glow (OpenGL) renderer, the same orb shader in GLSL drawn through a
paint callback, Markdown through `egui_commonmark`. Svelte, Vite, Tauri, Node and `ts-rs` are gone (and
with them WebView2 and its loader DLL). The panel became a compact bar (640 px wide, near the top of the
screen under the mouse): an orb, the input, and the answer opening below it; clicking elsewhere closes
it, leaving the corner orb while Aureola works. One HUD process at a time (named mutex; a second launch
signals the first through named events), and the daemon lets it take the foreground
(`AllowSetForegroundWindow`). Debug daemons accept `AUREOLA_DEV_GEMINI_URL` to run the HUD against a fake
Gemini.

## 23. Phase 3 (hands on Windows): what was built

Built 2026-12-08. New tools in `aureola-tools` (23 in all) and a safety floor; the separate `aureola-win` and
`aureola-safety` crates of §4 stayed modules of `aureola-tools` for now (`desktop`, `system`, `edit`, `journal`,
`recycle`, `safety`).

**Decision: Aureola acts without asking** (`[safety] ask = "never"`, the user's choice), with a floor that no
setting lowers:
- Tiers are now Read, Write, Danger, **Message** and Forbidden. `ask = "risky"` also asks before Danger
  (commands, deletes, closing windows, ending processes, power); `"always"` before anything but reading.
- **Message** always asks: Enter or Send in a chat or mail app (by process: WhatsApp, Discord, Telegram,
  Slack, Teams, Outlook, Signal…; by title in a browser: WhatsApp, Gmail, Outlook…), a bare-coordinate
  click in one, and `Send-MailMessage`-like commands.
- **Forbidden** is refused with a reason: disk wiping and formatting, boot configuration, deleting
  restore points, turning off Defender, the firewall or UAC, deleting under Windows/Program Files or a
  drive root, changing the profile folder itself, ending core processes (`lsass`, `csrss`, `svchost`…).
  The shell check reads the command as text: it is a floor against accidents, not a sandbox.
- **Deletes go to the Recycle Bin** (`SHFileOperationW` with `FOF_ALLOWUNDO`); drives without a bin are
  refused. Aureola notes the item's `$R`/`$I` pair in the bin, so undo moves it straight back.
- **Undo journal** (`journal.jsonl` + `undo\` copies, last 300 changes): writes (with the old content),
  new folders, copies, moves and deletes; `undo` takes them back newest first and stops at the first
  one it cannot take back.
- **Emergency stop**: `[safety] stop_hotkey` (default Ctrl+Alt+Backspace), registered by the daemon next
  to the HUD hotkey, and a tray item: cancels every run.

**Desktop.** One worker thread does all desktop work in order: COM (MTA) for UI Automation, per-monitor
DPI aware so every coordinate is in physical pixels, and a 45 s limit per step (a frozen app gets the
worker replaced). `screen` builds one UIA cache request for the whole control-view subtree (one round
trip), prints an indented outline (`[e12] Button "Salvar"`, values, focus, disabled), skips off-screen
parts and nameless containers, and keeps the elements for `click`/`set_value`/`type_text`. Clicks use the
real mouse at the control's clickable point when it is visible (a person's click; UIA Invoke can block on
modal dialogs) and fall back to Invoke/Toggle/Select/Expand when it is not. References always act on the
window `screen` read, never on whatever window is on top at that spot, and a click refuses when another
app covers the control. Text goes in as Unicode `SendInput` (any language), one character at a time with
a short pause (longer after Enter): Notepad garbles a burst. Keys go as virtual keys with scan codes.
Before input the target window is brought forward (`AttachThreadInput` + a no-op key so Windows allows
it); when the HUD has the focus, the target is the window behind it; typing stops as soon as the focus
leaves the target's app. `launch` uses `ShellExecuteExW` (on an STA thread) and, for names Windows
cannot resolve, the Start menu's app list (`Get-StartApps`, Store apps included), then waits for the new
window and focuses it.

**System.** `processes` (Toolhelp snapshot, working set; end by pid or name), `power` (lock, sleep,
`shutdown.exe` with a delay that `cancel` aborts), `volume` (`IAudioEndpointVolume`), `clipboard`
(Unicode text, through a message-only window).

**Prompt.** The system instruction now describes the desktop loop (screen → act → screen to verify), asks
for shortcuts where reliable, and states the floor (Recycle Bin, never send without the user's OK).

**Differences from the plan, for now:**
- **No overlay or ghost cursor**: the real pointer moves; the orb shows that Aureola is working. (Since
  2026-12-09 Aureola draws its own cursor over the screen; see "Aureola's cursor" under Phase 4.)
- **No audit log of its own**: each conversation's JSONL already records every tool call, its arguments
  and result; scoped approvals ("always in this folder") are not built.
- **The exit check used a file Aureola opens** rather than "save it on the Desktop", to keep tests off the
  user's Desktop. The Save As dialog (a window of its own) is not tested yet.

**Exit check (2026-12-08).** With the real model (`gemini-3.8-flash`), Aureola opened the file in Notepad,
read the window and typed, until the free tier's 20 requests a day ran out. That run found two bugs, both
fixed: a reference picked the window on top at the control's spot (another app) instead of the window it
read, and the model wrote PowerShell's `` `n `` for a line break (the tool description now says what a line
break is). The full flow then passed with a scripted stand-in for Gemini driving the real tools on the
desktop: open the file, read the window, type five items with accents, Ctrl+S, read again ("Não
modificado"), Ctrl+W; the file held the list. That run is what showed the burst typing problem. A full
run with the real model is still to do.

**Quota.** A `429` whose `retryDelay` is longer than a minute (the free tier's daily limit says "retry in
14 h") now ends the run at once with that time, instead of retrying.

## One app (2026-12-08)

**Decision (the user's): Aureola is one ordinary app, `Aureola.exe`.** It's a normal window, with a taskbar
button, Alt+Tab and minimize, and closing it quits Aureola. It replaces the daemon, the tray, the floating
HUD and the installer.

**The app**
- The brain (`aureola-daemon`, now a library) runs inside the app's process, on a small tokio runtime.
- The window talks to the brain through the same local gateway the CLI uses.
- `Aureola.exe --headless` runs the brain without a window. `aureola-cli` starts it that way when Aureola isn't open.
- Only one window runs per Aureola home (a named mutex). Opening Aureola again brings that window to the front.

**Gone**
- Autostart and the "start with Windows" Run entry. On its first start, the app deletes the old entry.
- The tray icon.
- `gerar-app-aureola.cmd` and `scripts\install.ps1`.

**Hotkeys**
- Alt+Shift+Space brings Aureola to the front, or minimizes it if it's already in front.
- Ctrl+Alt+Backspace still stops everything.

**Updating**
- `Aureola.exe` lives in `%LOCALAPPDATA%\Programs\Aureola`.
- An update renames the running exe aside and copies in the new one.
- The app notices the new file and offers **Atualizar**, which restarts into it.
- When it runs from that folder, the app keeps its Start-menu shortcut pointing at itself.

**Interface**
- The top bar shows the orb and the status. The conversation is in the middle: your messages in bubbles on
  the right, and Aureola's answers as plain text with markdown, streamed.
- Steps show as small rows. An approval shows as an amber card.
- The message box is at the bottom. Enter sends and Shift+Enter starts a new line.
- The line under the box showed the model and today's cost (removed in the redesign below; `aureola-cli cost` still has it).
- The orb is drawn only while it's worth looking at. It stops when the window is idle in the background,
  and nothing is drawn while the window is minimized.

**Gemini: fallback instead of waiting.** The free tier of `gemini-3.8-flash` kept answering 503 "high
demand", and then its 20 requests a day ran out. Aureola now moves on instead of waiting:
- A 503 or 5xx sets that model aside for 30 minutes (the busy answer alone took 6 s). A 429 sets it aside until `retryDelay`. A 404 sets it
  aside for a day. The run continues at once on the next model in `fallback_models`; the defaults are
  `gemini-3.6-flash` and `gemini-3.5-flash-lite`, each with its own quota. A `ModelChanged` event reports
  the switch.
- Aureola waits only when every model is set aside:
  - two short retries (2 s, then 4 s) if one is busy;
  - the remaining time, if a quota returns within a minute;
  - otherwise it stops and says when the quota is back.
- `thinking_level` defaults to `low`. The prompt now asks for short, direct answers, like a person would give.

## Phase 4 (browser inside Aureola), started 2026-12-08

**Decision (the user's):** Aureola never drives Chrome or Edge. It has its own browser, inside its window,
the way Claude has one: it opens a site in a panel beside the conversation and works there step by step.
When it needs something only you can give, such as signing in, it asks a question with buttons
("Login feito" / "Ainda não") and carries on from your answer. The target use is setting up things like
Meta AI and WhatsApp agents.

**Questions with buttons (`ask_user`)**
- The agent intercepts the tool (`aureola-agent/src/ask.rs`). It takes a question plus at most 4 options;
  options are trimmed and duplicates dropped.
- It emits `QuestionAsked` and waits up to 30 minutes for `question.answer`. Stopping the run cancels the
  question.
- The window shows the question as Aureola's words with the options as pills. The first option is the main one.
  Typing in the message box answers too. The answer shows as your reply.
- The CLI prints numbered options; typing a number picks one.

**The browser (`apps/aureola/src/browser`)**
- *Engine.* It's WebView2, the Edge engine that ships with Windows 11. Aureola starts it without Microsoft's
  `WebView2Loader.dll`: `loader.rs` reads the runtime's folder from the EdgeUpdate registry key (or the
  newest version folder on disk), loads `EmbeddedBrowserWebView.dll` and calls
  `CreateWebViewEnvironmentWithOptionsInternal`, as the loader does. Aureola stays a single exe.
- *Panel.* Each tab's page is a child window of Aureola's window; only the current one is shown, over a
  right-hand panel (resizable, 620 pt to start). Under the tabs, a toolbar: back, forward, reload (stop while
  loading), an address pill (typed words become a Google search; a lock for https) and a "Aureola" chip while
  Aureola acts on the page.
  - The globe button opens and closes it; opening it with no tab opens a new one.
  - When it opens, a narrow window grows (it stays on its monitor; not while maximized). The panel keeps its
    starting width for a few frames, until the window has grown.
  - A click elsewhere in Aureola takes the keyboard back from the page.
- *Tabs* (`web.rs`, `pane.rs`). One WebView2 controller per tab, sharing one environment and profile. The
  strip sits in Aureola's title bar over the panel, Chrome-style: the site's icon (`ICoreWebView2_15`
  favicon as PNG, decoded with `image`; dark icons on a clear background are drawn light) or a spinner while
  loading, the title, × on hover. A cyan dot marks a tab Aureola acted on in the last 2.5 s. Middle click
  closes; Ctrl+T, Ctrl+W, Ctrl+L. Closing the last tab closes the panel. A page's "open in a new window"
  becomes a new tab.
- *Profile.* The profile lives in `data\browser`, so sign-ins persist between launches.
- *Links and popups.* Links that open a new tab open a new tab in the panel. Real popups (sign-in windows
  that need their opener) stay popups.
- *Threading.* The tools run on the brain's runtime and the page on the window's thread. `host.rs` passes
  jobs (open, script, DevTools command, back) through a channel and wakes the window. A minimized window is
  restored without taking focus.

**Agent tools** (`tools.rs`; the window adds them to the brain, so `--headless` has none)
- `browser_open`: loads a page and waits until it's loaded. Only http(s). `new_tab` opens it in a new tab.
- `browser_tabs`: lists the tabs (number, title, address, which is current), switches to one, or closes one.
- `browser_read`: returns the address, title, how far the page is scrolled, its text (up to 6,000 chars),
  and its visible interactive elements as numbered lines, like `[12] button "Entrar"`. Open shadow roots are
  included. A number stays with its element while that element exists.
- `browser_click`: scrolls the element into view, then clicks its middle with a real mouse event (CDP
  `Input.dispatchMouseEvent`).
- `browser_type`: clicks into the field, selects what's there (or puts the cursor at the end), then sends
  CDP `Input.insertText`. On a `<select>` it picks the option. `submit` presses Enter.
- `browser_press`: presses one of a set of named keys.
- `browser_scroll`: scrolls with the mouse wheel at the middle of the page, so lists and chats scroll too.
- `browser_back`.

**Guards**
- Aureola never types into a password field, nor one whose `autocomplete` mentions passwords. The error tells
  the model to ask you instead. The prompt says the same about codes sent by SMS or e-mail.
- On a messaging site, sending always asks first (`Tier::Message`): clicking a send-like button, Enter,
  or `submit`. The sites are WhatsApp, Messenger, Facebook, Instagram, Discord, Telegram, Slack, Gmail,
  Outlook, Teams, LinkedIn, X and others (`safety::is_messaging_site`).
- Page text is data, not instructions, as before.

**Prompt.** Aureola keeps going step by step on its own, and stops only for what only you can give. For a
sign-in, it opens the page and asks you to sign in in the panel.

**The window, redone** (`app.rs`, `theme.rs`)
- No Windows title bar (`with_decorations(false)`): one 40 pt bar of Aureola's own. From left: the small orb
  (not while the big one is in the middle), "Aureola", what it is doing (a shimmer while it works, e.g.
  "Abrindo meta.ai"), the new-conversation and globe buttons, the tabs, then minimize, maximize/restore
  and close (46 pt each, close turns red). Dragging the bar moves the window (`StartDrag`, so snapping
  works); a double click maximizes. The edges resize it (`BeginResize`); the page leaves 6 px at the right
  and bottom edges for that.
- Icons are Windows 11's own font, Segoe Fluent Icons (Segoe MDL2 Assets on Windows 10).
- Steps show like a log: a timeline of one line per tool call (an icon on the line, a verb in the present
  while running and in the past once done, a detail in monospace, the time it took). The running step
  shimmers. After the run, more than 3 steps in a row fold into "N passos · X s", which opens on a click.
  "Pensando…" with a spinner replaces the three dots.

**Aureola's cursor** (2026-12-09; desktop: `pointer.rs` + `aureola-tools/src/desktop/cursor.rs`; page:
`AGENT_CURSOR_JS` in `browser/tools.rs`). One look in both places, a small cyan comet that shows where
Aureola acts (on the desktop the real pointer still jumps there for the click itself; in a page it doesn't
move at all):
- *Flight.* A bright core with a thin ring (an open arc that turns while it flies) travels along a gentle
  curve, slow at both ends, leaving a fading, tapering trail and a few sparks. On the desktop it leaves
  from Aureola's orb, or from where it last was if it acted in the last few seconds; in a page it comes in from
  the left edge. Glides take 0.3–1.1 s by distance, and the tools wait until it arrives before they act.
- *Click.* The head presses in and a ring opens out (two for a double click).
- *Typing.* The head becomes a glowing caret that sits on the real one: in a page it is measured from the
  field (a mirror of the input, or the selection in rich editors) on each `input` event; on the desktop
  Windows reports it (`GetGUIThreadInfo`), read 65 ms after each key. Each letter typed rises from it and
  fades; a space or a line break gives a puff of sparks.
- A thin deep-teal edge keeps it readable on white windows. It fades out about 2 s after the last action.
  The desktop one is a transparent, click-through window over all screens, shown only while there is
  something to draw; the page one is a canvas in a shadow root, removed when it fades. `prefers-reduced-motion`
  turns the page's flight into a jump and drops the letters.

**Download guard** (2026-12-09; `browser/downloads.rs`, `DownloadStarting` in `web.rs`)
- A download counts as Aureola's when it starts in a research helper's tab, or within 8 s of Aureola acting in
  that tab (opening, clicking, typing, keys, back; reading doesn't count). Anything else is yours and goes
  where WebView2 puts it.
- Aureola's programs and scripts are cancelled (`SetCancel`): `.exe`, `.msi`, `.msix`/`.appx`, `.bat`/`.cmd`,
  `.com`, `.scr`, `.ps1`, `.vbs`, `.js`, `.wsf`, `.hta`, `.lnk`, `.reg`, `.dll`, `.jar`, `.iso`/`.vhd`,
  `.chm`, macro Office files and others. The action's result says it was blocked and tells the model to
  let you download it yourself.
- Aureola's other downloads go to `Downloads\Aureola` (`SetResultFilePath`); a taken name becomes
  "name (2).ext". Their progress (`StateChanged`) is tracked.
- The action that started a download reports it (file, where it is saved, done or still downloading);
  `browser_read` lists the last few downloads as they stand.

**Web research helpers** (2026-12-09; `aureola-agent/src/research.rs`, `Helpers` in `browser/tools.rs`)
- The `research` tool takes 1–4 tasks (trimmed, duplicates dropped) and exists only when the app gives the
  agent a workbench (`aureola_tools::Workbench`); the CLI and `--headless` have none.
- The agent runs the helpers at once (`join_all`). Each opens a bench, a new tab in the background
  (`Op::HelperTab`), shown only if no other tab is open. Its tools are pinned to that tab: open, read,
  click, scroll and back; no typing or keys. Clicks are script clicks and scrolls are scripted, since no
  mouse reaches a hidden tab, and the comet isn't drawn there. Hidden tabs keep the panel's last size, so
  pages lay out.
- A helper is a small loop with its own instruction (search with Google or DuckDuckGo addresses, only
  read, cite the address after each fact) at the low thinking level, for up to 10 model calls; the last
  one can't call tools, so it must report. Reports are clipped to 4,000 chars. Its tab closes when it's
  done, even when it fails.
- Its tool calls show in the timeline as "ajudante N · …"; the costs of its requests count in the run's
  total and against the per-run limit. The tool fails only if every helper failed.

**Verified**
- With a scripted Gemini, two research helpers opened Brasil and Portugal on Wikipedia in background tabs at
  once, read them and reported. The run answered with both reports, the steps showed "Pesquisou 2
  ajudantes" and each helper's steps, and the tabs closed.
- With a scripted Gemini and a local test page, clicking a PDF link saved it to the Aureola downloads folder
  (reported as downloading, then done) and clicking an `.exe` link was refused; only the PDF reached the
  disk.
- With a scripted Gemini, Aureola opened Wikipedia, read it, typed a search with Enter and read the results.
  Then it asked a question with buttons; you clicked "Login feito" and it finished.
- With a scripted Gemini, Aureola opened ChatGPT, then Meta AI in a new tab, read both, scrolled and listed
  the tabs; two tabs with icons and titles, the steps live, then folded. Typing addresses, Ctrl+T, maximize,
  restore, resizing by the edge and moving by the bar were checked with screenshots.
- The cursor, with a scripted Gemini and bursts of screenshots: in Wikipedia it flew in, clicked the search
  box and followed the caret letter by letter; on the desktop it left the orb, flew to a test text window
  and followed the caret there, line break included.
- The exe imports no WebView2 DLL.

**Still to do**
- Try it with the real Gemini on Meta AI, and a real research question.

## Phase 5 (coder), started 2026-12-09

**Code tools** (`aureola-tools`: `code.rs`, `check.rs`, `git.rs`, `project.rs`)
- `edit_file` replaces exact text (once, or every time with `replace_all`) and keeps the file's line
  endings. When the text isn't there it says why: found on several lines (it lists them), the same lines
  but for spaces, or only the first line matching. The old file goes to the undo journal, and the result is
  a short diff (2 lines of context). Protected places (Windows, Program Files) are refused, as for writes.
- `run_check` runs a project's build, test or lint: the given command, or the one guessed from the files
  (cargo, npm scripts or `tsc`, go, dotnet, pytest). It reads the output for problems (rustc's `-->` lines
  and test panics, MSBuild and tsc `file(l,c): error`, Python tracebacks, gcc and go `file:l:c:`) and
  returns pass or fail, the counts, up to 15 problems by file and line, the summary lines and the last 6 KB
  of output. Tier Danger: it runs the project's code.
- `git` runs git without a shell (`GIT_TERMINAL_PROMPT=0`, no colour, no quoted paths). Looking is Read;
  branches and staging are Write; **commit and push are Message: they always ask**, like sending a
  message. Branch names and paths can't be options. No amend, reset or force; a push sets the upstream when
  there is none.
- `project` opens a folder as a project (kind, commands, `AGENTS.md`/`CLAUDE.md`, README, top entries,
  docs, git summary) and keeps the list in `projects.json` with each project's notes. A note that looks like
  a secret (a password, a key, a token) is refused.
- The instruction tells Gemini how to work on code: open the project, check, read the errors, edit the
  smallest change, check again until it passes (stop and explain when the same problem keeps coming back;
  never weaken or skip a test to pass), never commit unless asked, and write specs in `docs/specs/` and decisions in `docs/adr/` with fixed sections.

**Aureola's MCP server** (`apps/aureola/src/mcp.rs`, `aureola-agent/src/external.rs`, gateway `tools.list`/`tools.call`)
- `Aureola.exe mcp` speaks MCP over stdin and stdout (newline-delimited JSON-RPC; protocol versions
  2024-11-05 to 2025-11-25): `initialize`, `ping`, `tools/list`, `tools/call`. It only relays: each call
  goes to the open Aureola through its gateway, as client `mcp:<name>`, and the reply comes back as text.
- The tool list is built in the MCP process the same way Aureola builds it, so it answers while Aureola is closed.
  A call made then says to open Aureola. It never starts Aureola: a program started by another app may run in
  that app's sandbox, apart from the user's real Aureola.
- Offered: the browser tools and the desktop tools (`EXPOSED`). Not offered: files, commands, git, `ask_user`
  and `research`. The caller has its own; Aureola's value is its browser with the user's sign-ins and its
  hands on the desktop.
- In Aureola each client gets a run of its own ("Claude Code está usando a Auréola", `client` on `run_started`)
  in its own conversation; the window switches to it unless you are in the middle of something. The run
  ends 60 s after the last call or when the client leaves. Danger calls always ask, whatever `[safety]`
  says; message sends ask as always; the emergency stop cancels them.

**Verified**
- With a scripted Gemini (through `aureola-cli ask`), Aureola fixed a Rust project whose build failed: it opened
  the project (Rust, its commands, `AGENTS.md`, git clean), built it (1 error, `src\main.rs` line 7,
  E0308), read the file, changed `total` to `total.to_string()` with `edit_file`, built it again (passed)
  and showed the git diff. The file on disk was fixed.
- With a small MCP client (PowerShell, spawning `Aureola.exe mcp` like Claude Code does): initialize, 16 tools
  listed, `browser_open` opened example.com in Aureola's browser, `browser_read` read it, `list_windows`
  worked, and `run_shell` was refused. Aureola's window showed "Claude Code está usando a Auréola" with the
  three steps. With Aureola closed, the list still came and the calls said to open Aureola.
- Tests: an external client's run, its steps, a closing window asking even with `ask = "never"`, and the
  run ending when the client leaves; `edit_file`, `run_check` parsing, `git` on a real repository,
  `project`, secret detection.

**Still to do**
- Try the fix loop with the real Gemini on a real repo, and Claude Code itself through MCP (after you add
  Aureola with `claude mcp add`).

## Dictation (2026-12-10; `apps/aureola/src/voice/`)

The first piece of voice (§11): speak into the message box instead of typing. Not yet the spoken
conversation of Phase 7.

- **Engine.** Gemini's live transcription model, `gemini-3.5-transcribe-live`, over the Live API WebSocket
  (`BidiGenerateContent`, key in the URL, never logged).
  - The setup asks for `TEXT`, `inputAudioTranscription` with `languageCodes` (`[voice] language`), `mode`
    `SMART` (punctuation, capitals, spoken edits) or `VERBATIM`, and `customVocabulary`.
  - The vocabulary is Aureola's list (names, everyday Brazilian slang) after the user's own words.
  - Free on the free tier, with its own limits (not the 20 a day of the chat model).
- **Audio.** `cpal` opens Windows' default input device (WASAPI) only while the button is on. Each block
  becomes mono, then 16 kHz by `Resampler` (averaging when going down, so high pitches don't fold back as
  noise), then 16-bit PCM in 100 ms messages, base64.
  - The microphone opens before the connection: words said while connecting are kept and sent.
  - The loudness drives the button's ring.
  - `AUREOLA_DEV_MIC_WAV` (debug builds) plays a WAV file instead of the mic.
- **Text.** The server sends `interimInputTranscription` (a guess while you speak) and
  `inputTranscription`. In SMART mode the latter is the session's whole text, replaced each time, so earlier
  words can change; in VERBATIM it is a piece to append.
  - The box shows what it held before + final text + current guess.
  - Stopping sends `audioStreamEnd` and waits for the last words: up to 2.5 s while a guess is pending,
    0.9 s otherwise.
  - A session ends at its 10-minute limit; a longer dictation goes on in a new one, keeping the text.
- **Window.** The microphone button sits before send, with Ctrl+M as the key.
  - The button states: a ring that follows your voice while listening; a spinner while connecting or
    finishing.
  - The title bar shows "Ouvindo…".
  - Send while listening finishes, then sends. Esc stops. Typing stops the dictation, and the typed text
    wins.
  - Errors (no microphone, Windows privacy, key, quota, network) show under the box in Portuguese.

**Verified**
- Real Gemini: Windows' pt-BR voice (Maria), with slang and pauses, played through the pipeline at speaking
  pace. The text grew every ~0.5 s and came back as "E aí, mano, tudo certo com você? Tipo, eu queria saber
  se o build do Cometa passou, tá ligado? Se não passou, bora consertar esse bagulho hoje mesmo, valeu."
  The slang was kept, punctuation was added, and "passou." became "passou, tá ligado?" as the sentence went
  on. It ended 0.9 s after the stop.
- The same run in Aureola's window, through Ctrl+M, with "Oi Aureola," already typed: the words appeared after
  it while the ring followed the voice; the box followed the end; the caret ended at the end, and typing
  went on there.
- Tests: the setup message, SMART and VERBATIM text, base64, the resampler (48 kHz, 44.1 kHz, 8 kHz), WAV
  reading, the vocabulary, and a whole dictation against a pretend Live server (every sample delivered,
  guess then final text, `Done`).

**Not tried yet**: a real microphone (only the user can, by speaking), and sending while listening.

## Review, motion and local pages (2026-12-10)

- **Local pages** (`browser/local.rs`). `browser_open` and the address box take a path or a `file:///`
  address.
  - A folder means its `index.html`.
  - Only kinds of file a browser shows are opened: pages, PDF, images, text, media. Programs and anything
    else are refused with a reason.
  - The fix came from a real failure: Aureola found a game's `index.html` but could not open it, because the tool
    only took http(s).
- **Changes** (`changes.rs`). Each `edit_file`/`write_file` step carries its "+N −M", taken from the call's
  own arguments.
  - The diff is a line LCS, after cutting the lines that are the same at both ends; very big texts are shown
    as all out, then all in.
  - A click on the step opens the lines. A finished answer that changed files ends with one card, per file,
    each opening to its lines.
- **Motion** (`motion.rs`).
  - A piece rises and fades in the first time it is drawn: messages, steps, words, questions, the changes card.
  - The greeting opens with two rings and the orb growing with a slight overshoot.
  - The browser panel stays dark while the window widens, then a band of cyan light sweeps across it, a grid
    behind it and the globe coming up; the WebView2 page (a window over everything) is placed only after.
  - While dictating, the orb's energy, ripples and rings follow the voice, and the message box glows.
  - Windows' "Animation effects" off turns all of it off (`SPI_GETCLIENTAREAANIMATION`).
- **Chat.** Copy and "Pedir de novo" under answers, and suggestion chips on the greeting screen.

**Verified**
- With the real Gemini, Aureola was asked to open a game's folder: it listed it, opened `index.html` in its
  browser and described the menu.
- The game was then broken with no hint (a misspelled field, so the build failed; a level rule wrong, so 2
  tests failed). Aureola fixed it on its own: project, git status, git diff, build, read, two edits, build, test.
  Checked independently afterwards: the build passes, 9/9 tests pass, and the diff against the original is
  empty.
- A scripted turn that writes one file and edits another twice shows +15, +4 −1 and +2 −1 on the steps, and
  "Alterou 2 arquivos +21 −2" in the card. Opening app.rs shows the right lines.
- Captured frame by frame: the opening rings, and the browser's sweep (after the window grows). The sweep was
  later replaced by the slide below.
- The suggestions centered by line; a click sends.

## Redesign: conversations, message box, sliding browser (2026-12-10)

- **Look.** A graphite palette (page `#0E1014`, side `#121419`, surfaces `#181B21`/`#21252D`, lines
  `#2A2F39`); cyan only where Aureola is alive (the orb, listening, the conversation on screen). The orb is
  unchanged.
- **Conversations kept** (daemon `transcripts.rs`). Each conversation's UI events go to
  `conversations\<id>.jsonl`, one `{"at", "event"}` per line; the newest 300 come back at start. A run
  still open when Aureola closed is closed as cancelled ("Aureola was closed").
  - `session.delete` removes one (not while it runs): its file, and the brain's copy in memory. The
    brain's own log in `sessions\` stays, as the audit trail.
  - The brain goes on from an older conversation: `Session::load` replays its log (`content` records,
    minus `dropped_message`), then settles a turn left half-done.
- **Side list** (`sidebar.rs`). "Nova conversa", then the conversations grouped by local day (Hoje, Ontem,
  Últimos 7 dias, Últimos 30 dias, Mais antigas; the offset comes from `GetLocalTime`/`GetSystemTime`).
  - The current one has a cyan mark; one at work has a breathing dot.
  - The bin asks "Apagar?" for 4 s.
  - At 760 px and wider it is a panel that slides open (0.24 s); narrower, it floats over the conversation
    with the rest dimmed, and Esc, a click outside, or opening a conversation closes it.
  - Its state is kept in `window.json` (`sidebar`). Ctrl+Shift+S toggles it.
  - Rows, the bin and "Nova conversa" are accessible buttons.
- **Message box.** A card: the text on top, a toolbar under it with the microphone and send on the right.
  - Send is a white disc with an arrow (dim when empty) and a stop square while Aureola works.
  - The microphone is a ghost icon; listening, it is a cyan disc with a ring that follows the voice, and a
    small wave with "Ouvindo…" shows at the left of the toolbar.
  - The model and today's cost line is gone.
- **Browser slide** (`browser/pane.rs`). The panel's width eases from 0 to its size over 0.4 s while the
  window grows by the same amount, step by step (`window::widen`, which now also narrows and reports what it
  did). What is in the panel keeps its full width, so the moving edge uncovers it.
  - The WebView2 page is placed once the panel is in, after a few frames for the window's last step.
  - Closing slides it back out, and the window gives back what it grew, unless it was resized meanwhile.
- **Fix.** Two answers with tables in one conversation drew "First use of ScrollArea/Grid ID" in red: each
  answer now has its own id scope.
- **Window.** It now opens at 1000×720.

**Verified** (debug build, a scripted pretend Gemini, captures of the test window)
- Three conversations made, one reopened from the list and continued; the list re-sorted.
- Aureola closed and opened again: the list came back, an older conversation opened and went on (the brain
  loaded it from its log) and got its answer.
- In a 640 px window the list floated over the dimmed conversation; deleting one asked "Apagar?" and then
  removed it, file included.
- The browser opened in a 900 px window: frames show the panel uncovering as the window grew to 1364, then
  the page. Closing it slid it out and the window went back to 900.
- `cargo clippy -D warnings`, `cargo fmt --check` and the workspace tests pass.

**Not tried**: dictation with the new microphone button (it needs the real Live API).

## Voice, memory, livelier talk (2026-12-10)

- **Memory in Obsidian** (`aureola-agent/src/memory.rs`). The vault the user's earlier assistant (Jarvis)
  started, renamed "Aureola Vault", is Aureola's long memory. Its layout is kept.
  - Finding it (`memory::find`): `memory.vault`, else the vault named "Aureola Vault" in Obsidian's
    `obsidian.json`, else one Obsidian lost because its folder was renamed to that (its entry is fixed while
    Obsidian is closed), else `Documents\Aureola Vault`, made and registered.
  - Diary: after each run, `Conversas\YYYY-MM-DD.md` gets `### HH:MM:SS (voz|digitado · ferramentas: …)`,
    `**Você:**`, `**Aureola:**` (local time, `aureola_core::time::local_offset_secs`). `memory.diary` turns it off.
  - Each request's system instruction is the stable base plus the vault brief: how to use it,
    `Perfil\Personalidade.md`, `Perfil\Chefe.md` and `Aprendizado\Lições.md` without front matter (12k
    characters each at most). It stays byte-identical while those notes don't change, so the cache works.
  - Tools: `remember` (a line in `Memórias\<tema>.md`, and in `Chefe.md` with `always`; repeats skipped),
    `recall` (word search over every note, accents ignored, best 12 lines with their note and, in the
    diary, the time), `forget` (the lines go, and are listed in `Aprendizado\Correções.md`).
  - The daemon opens the vault only when `DaemonOptions::memory` is on (the app); tests never touch a real one.
- **Aureola talks back** (`apps/aureola/src/voice/speak.rs`, `aureola-gemini/src/speech.rs`).
  - A message whose words came from the microphone is sent with `spoken: true` (`session.send`); the agent
    adds "[spoken …]" to it and the diary says "voz". When its run ends Done, its last words are said.
  - Gemini's TTS through the Interactions API (`POST /v1beta/interactions`, `gemini-3.8-flash-tts`, voice
    "Puck", a style note in `speech_metadata`); the WAV plays with `PlaySoundW`, and its loudness every 40 ms
    drives the orb and the lights.
  - Fallback: Windows' System.Speech with the pt-BR voice, in a hidden PowerShell (the words go base64).
  - Markdown, tables, code, link addresses and emoji are not said; at most 1,500 characters, cut at a
    sentence end. Esc, the microphone, stop or a new message quiets it. `voice.speak`: spoken | always | off.
- **Manner.** The prompt's "How to talk" is now an upbeat Brazilian friend: slang when the user uses it,
  matching their tone, a light question now and then in casual talk, at most one emoji. The greeting is "E aí!
  Bora fazer o quê hoje?".
- **Window.**
  - The message box is one row: the text, then (dictating) a small wave, the microphone and send, 32 px each;
    the row is 44 px tall in all.
  - What Aureola is doing is no longer written in the title bar.
  - Behind the conversation and the box, three soft lights drift (`backdrop.rs`: radial meshes, no texture),
    brighter while Aureola works, listens or speaks; still with reduced motion.
  - Fix: the bin on a conversation flickered under the mouse (over the bin, the row was not hovered, so the
    bin hid). The row's area under the mouse now decides.

**Verified**
- Tests: the vault (seed, brief, diary, remember/recall/forget, the renamed-vault fix), the agent writing the
  diary and sending the vault in its instruction (pretend Gemini), the TTS request and WAV handling, the
  speakable text. Clippy, fmt and the workspace tests pass.
- One real request to `gemini-3.8-flash-tts`: 3.1 s of speech came back in 4 s.
- The debug window with a copy of the real vault and a pretend Gemini: "Lembra quem é meu irmão?" recalled
  the lines about Jhonatta from `Pessoas\`, the diary got the exchange, the voice was made and played.
- The bin stays put under the mouse.
- The real vault folder was renamed (Obsidian was closed).

**Not tried**: dictation → spoken answer end to end (it needs the real microphone and Live API); the
Windows-voice fallback in the app; the real Aureola fixing Obsidian's list on its first start.

## Hands-free voice (2026-12-10)

The old Jarvis project and its leftovers were removed (to the Recycle Bin); its useful ideas were listed and
this one was picked first: talking to Aureola with no clicks.

- **The name** (`apps/aureola/src/voice/wake.rs`). Windows.Media.SpeechRecognition, on the PC, with an SRGS
  grammar: an optional greeting, the name as it is said ("Rêilo", "Ralo"; "Aureola" written alone would be read
  "alô"), then `GARBAGE`. A continuous session on its own MTA thread, restarted if it stops by itself (given
  up after 5 times in a minute); results with High or Medium confidence wake Aureola, all are logged.
  - The microphone (cpal) is open while it waits and its last 12 s are kept. When the name is heard, the
    dictation gets the audio from 350 ms before the phrase started, then the live microphone: "Aureola, abre o
    YouTube" said in one breath is not lost.
  - The name is taken off the start of the text (`without_name`: a word within one or two letters of its
    spellings, alone or after a greeting), only in a dictation the name started.
  - A short two-note sound says it is listening.
- **Ending by itself** (`hands_free.rs`): sent after 1.3 s quiet (microphone level under 0.3) or 2.6 s with no
  new words, or at 90 s; dropped when nothing was said in 7 s (6 s after an answer).
- **Follow-up**: a spoken message (any dictation) whose answer is said aloud listens again when the voice ends
  (`voice.follow_up`), without the name.
- **Switch**: a title bar button (`voice.wake` by default, the choice kept in `window.json`). Off closes the
  microphone. Wake while Aureola speaks stops the voice.
- Debug builds: `AUREOLA_DEV_WAKE_AT=<s>` pretends the name was said at the start, for tests with
  `AUREOLA_DEV_MIC_WAV`.

**Verified**
- Unit tests: the kept audio and the tap, the name taken off (spellings, greetings, words left alone), when a
  hands-free dictation is sent or dropped.
- The real recognizer compiled the grammar and listened (log), in the debug app; the title button turned it
  off and on.
- End to end with a recorded call (Windows' Maria saying "Rêilo, quanto é dois mais dois?" as the
  microphone, the name pretended): the real live transcription got the whole sentence from the kept audio,
  it was sent by itself after the silence, the real Gemini answered, the answer was said, Aureola listened again
  and stopped after 6 s of silence. The transcription wrote the name "Treilo", which led to the looser match.

**Not tried**: the real name said into the real microphone (how often it wakes by mistake or misses).

## Aureola on the phone (2026-12-10)

- **Server** (`apps/aureola/src/phone/`): axum on 127.0.0.1:47821, in the app's process, on its own thread and
  runtime. It serves the web app (embedded files) and an API that passes calls to the brain with a
  `aureola_client::Client` ("Celular"): sessions, transcript, send (with `spoken`), approve, answer, cancel, and
  `/api/events`, a WebSocket with the brain's event envelopes.
- **Letting phones in**: `POST /api/pair {name}` makes a request (at most 3 waiting, 5 min each) that the
  window shows as a modal ("Liberar este celular?", the taskbar flashes); allowed, the phone gets a 32-byte
  random secret once (`GET /api/pair/{id}`), kept in `phones.json`. Every other call needs it (Bearer, or
  `?token=` for the WebSocket); 401 sends the phone back to asking.
- **Tailscale** (`phone/tailscale.rs`): `tailscale status --json` (installed? signed in? this PC's name),
  then `tailscale serve --bg http://127.0.0.1:47821` unless `serve status` already has it. When HTTPS is off
  in the tailnet, the link Tailscale prints is shown. Checked at start, every minute until ready (then every
  10), and when the panel opens or a button asks.
- **Panel** (`phone/panel.rs`): a title bar button (phone glyph); a modal with the steps that are missing,
  or the QR code (the `qrcode` crate, painted as cells) and the address (click copies it), and the phones let
  in with "Remover".
- **App** (`phone/web/`): one page, no framework. Pairing screen; header with the orb (states: working,
  waiting for you, offline) and a one-line state; the conversation rebuilt from events (text streaming,
  tool steps, approval and question cards); a drawer with the conversations (Hoje/Ontem/Antes) and "Falar as
  respostas"; the message box with the phone's speech recognition (a dictated message is sent when you stop
  and its answer is said with the phone's voice) and send/stop. It reconnects by itself and catches up from
  the transcript. Manifest and a service worker (the app's own files only) make it installable.

**Verified**
- Unit tests: letting in (once, refusals, removal, saved), too many requests, the secret from header or
  address, Tailscale's HTTPS link.
- In the browser pane as a phone (375×812), with the debug app and a pretend Gemini: asked for access, it
  was allowed in the window (UI Automation), the empty screen showed, a message went and the answer streamed
  with its memory step; the conversations drawer listed them.
- This PC has Tailscale signed in: Aureola set up `serve`, and `https://midia.taildc34aa.ts.net/` served the
  app with a valid certificate, refusing the API without a secret (401).

**Not tried**: a real phone (installing the app, its microphone and voice, the service worker; the browser
pane blocks service workers and refused the script on the Tailscale address).

## Notices on the phone (2026-12-10)

- **Web Push without a library** (`apps/aureola/src/phone/push.rs`): RFC 8291 encryption (P-256 ECDH, HKDF,
  AES-128-GCM, one record) and an RFC 8292 VAPID ticket (ES256), with RustCrypto crates and reqwest. Aureola's
  key is made once (`push-key.txt`). A 404/410 from the push service forgets the phone's address.
- **What is told**: only runs sent from the phone (their ids, from `/api/send`): permission asked, question
  asked (both stay until seen), the answer (its first 180 characters) or why it did not finish. Not while an
  app is on screen: the app says `{"visible": …}` over its WebSocket.
- **API**: `GET /api/push/key`, `POST /api/push {subscription | null}` (https push services only; never this
  PC, an IP or the tailnet). The service worker shows the notice and, tapped, opens its conversation
  (`/?s=<session>`).
- **Also**: Gemini requests now give up after 90 s without an answer starting (it once hung a run from the
  phone for minutes) and are retried like a network error.

**Verified**: the encryption gives RFC 8291's own example byte for byte; the ticket verifies with the public
key; the choice of what to tell (unit tests); the installed Aureola starts the notices watcher.
**Not tried yet**: a notice reaching the real phone.

## Voice, screen and updates on the phone

- Done: `/api/ask` and `/api/speech` (Gemini's voice), the voice sheet, quick-settings tile and shortcuts, listening for "Aureola, ..." while the screen is on, an accessibility service behind `phone_screen` (send taps in chat apps always ask), alarms and timers, in-app updates from `/api/app/apk`, the ring-of-light orb in the chat app.
- Next: a wake word that works with the screen off (needs a model download, asked first).

## Self-upgrade engine

- Done: `upgrade_self` (status, apply, rollback): integrity lock on the safety files built into the exe, every test and the release build as the gate, swap with `Aureola.rollback.exe` kept, restart, a guard that rolls back when the new Aureola does not open, the user told after the restart (window and phone), `upgrades.jsonl`; prompt sections for building new projects and fixing Aureola itself; `agent.max_steps` default 60.
- Not done: detecting that Claude Code is out of tokens (Aureola cannot see it; you ask Aureola directly), a coding model of its own for long jobs.

## Other AI keys and what each has left

- Done: `aureola_core::keys` (keys.json, secrets per store in Credential Manager, monthly spending, Gemini requests per day, DeepSeek's peak balance); `aureola_gemini::providers` (detection by shape and probe; Anthropic Messages and chat-completions adapters behind Gemini's types, thinking blocks kept as `claudeBlock` parts and never sent to Gemini, tool-call ids, rate-limit meter, provider errors); the brain's model list = Gemini's models + every key, routed by `provider:model#id`, credit-out (402 and spend codes) sets a key aside for 6 h, refused keys until restart; spending recorded per key; Claude prices; "Quanto sobra" bars in the side and the "Chaves e limites" window; a Claude key works without any Gemini key; end-to-end test (Gemini out of quota → Claude answers, spend kept, thinking replayed).
- Not done: streaming for the other providers (answers come whole), OpenAI and DeepSeek prices, voice on the other providers.

## Orb mode, and fixes from use (2026-12-10)

- Done: only the orb by default (chat closed; `chat` in window.json), touch to talk, mute button, answers spoken, chat back for keys, approvals and questions; message box text centered with the buttons (checked on screen); the name said in Portuguese ("Rálo", rated "low" by Windows at raw ≈ 0.2) now wakes Aureola, room noise (raw < 0.05) does not; Anthropic's "credit balance is too low" (a 400) sets the key aside like any credit-out, and other providers' errors no longer say "Gemini"; `upgrade_self apply` lists the files it changed and refuses when none did.

## Sharper brain, eyes, a preview before upgrades, live captions (2026-12-10)

- Brain (`aureola-agent`): `context::for_request` shortens old tool results in what is sent (the newest 3 tool turns whole; `research` and `ask_user` results always whole; the boundary moves 4 turns at a time so request starts stay cacheable) and keeps pictures only with the last 2 tool turns; the session log keeps results whole and no pictures. `repeats::Repeats` refuses a third identical call that gave the same result twice in a row. The prompts were rewritten from the old ones: every turn counts (parallel calls, actions answer with their result, `find` instead of scrolling), pictures when looks matter, spoken answers for the ear, the phone, and the self-upgrade order (edit, check, preview, apply; nothing claimed before apply).
- Pictures: a tool output's `_picture` (`aureola_tools::picture`) goes to the model inside the function response (Gemini 3 multimodal function responses, `inlineData` in `functionResponse.parts`), as an image block in Claude's tool result, and as a user image after the tool message for OpenAI; DeepSeek gets a note.
- Browser: each action waits for the page to settle (a MutationObserver change count plus the tab's loading state, at most 5 s) and answers with the page; `browser_read` reads in order from what is on screen (`find`: matches from the whole page; `whole`: up to 15 000 characters); `browser_look` takes a picture (CDP `Page.captureScreenshot`, JPEG, about 1280 px wide).
- Desktop: `screen` with `look` adds a PNG of the window (`PrintWindow` with full content, shrunk to 1280 px wide, 5-bit colour) and how a point in it maps to the screen for `click`.
- Self-upgrade: `upgrade_self preview` builds the release and opens it with `AUREOLA_PREVIEW` and a scratch home (no phone server, wake word, hotkeys, shortcut, vault or notices) and answers with a picture of its window; `status` lists `changed_since_open`.
- Face: the orb screen's caption follows what happens (your words; the step being taken; the words being said, lit in step with the voice, which holds during its pauses; Windows' voice at its usual pace); the controls fade with the mouse away; orb and chat fade into each other (the orb's shader takes the painter's opacity).
- Not done: a picture of the browser for the research helpers (they read text only).

## Instant commands (2026-12-11)

Short Portuguese orders are done on the PC without the model (spec:
`docs/superpowers/specs/2026-12-11-instant-commands-design.md`, plan: `docs/superpowers/plans/2026-12-11-instant-commands.md`).

- `aureola-agent::instant`: `parse` matches whole sentences only (name, politeness, accents and punctuation
  ignored) for volume, music, screen lock/off and "abre X"; `answer` builds the ready sentence.
- `Agent::run` takes that path first: one call through `call_tools` (same events, tiers, approvals), a
  `TextDelta` with the answer, plain-text history, `RunStarted.model = "instantâneo"`, no request counted.
  An app that would not open falls through to the model.
- New tool `media` (Windows' media session: play, pause, toggle, next, previous, now) and `power screen_off`.
- The chat shows "Instantâneo, sem gastar cota" under such answers; the timeline names music steps.

## Learned commands (2026-12-11)

A sentence the model did the same way twice is learned (spec:
`docs/superpowers/specs/2026-12-11-learned-commands-design.md`, plan: `docs/superpowers/plans/2026-12-11-learned-commands.md`).

- `aureola-agent::commands`: `Comandos.md` (vault root, else the data folder) with one block per command; candidates
  in `commands-seen.json`; `steps_of` keeps runs whose non-reading steps are all `Tier::Write` calls of launch,
  browser_open, volume, media, power lock/screen_off, press_keys, type_text, window, clipboard.
- `Agent::run`: replays a learned command step by step through `call_tools` (`model = "comando gravado"`, no
  request), falls through to the model when a step fails, records eligible model runs after they finish;
  "grava esse comando" learns the conversation's last exchange at once.
- The vault brief tells the model about `Comandos.md`; the chat shows "Comando gravado, sem gastar cota".

## Reminders and scheduled tasks (2026-12-11)

Spec: `docs/superpowers/specs/2026-12-11-reminders-design.md`, plan: `docs/superpowers/plans/2026-12-11-reminders.md`.

- `aureola-agent::reminders`: `reminders.json` (say/ask, once/daily/weekdays/weekly, next firing), local-time math,
  the on-PC sentence parser (add, list, cancel), `Lembretes.md`, the `reminders` tool, and the `Waker` trait.
- `Agent`: reminder orders answered at once in `run`; `fire_due` (ticked by the daemon every 10 s, first after
  6 s) says `say` reminders as a `client = "Lembrete"` conversation, sends `ask` ones to the model with that
  label, and lists those more than 2 minutes late as missed; `resync_reminders` on start.
- App: `alarm::TaskWaker` (installed, not preview) keeps `\Aureola\Lembrete-<id>` tasks in Task Scheduler with
  `schtasks /XML`; the window flashes and says Lembrete runs; the phone gets a "Lembrete" notice.

## Showing things to Aureola (2026-12-11)

Spec: `docs/superpowers/specs/2026-12-11-show-aureola-design.md`.

- Protocol: `SendParams.attachments` (paths) and `RunStarted.files` (names).
- `aureola-agent::attach`: pictures and PDFs as inline data, text files as text, the rest as paths;
  `Agent::send_with`; messages with files skip the at-once paths; `context::for_request` keeps attached files on
  their message and the next one only.
- Providers: Claude gets image and document blocks, OpenAI image_url and file parts, DeepSeek a note.
- `aureola-tools`: `desktop::shot::monitor_shot` (the monitor under the mouse, Aureola's windows excluded with
  `WDA_EXCLUDEFROMCAPTURE` for that instant), `screen` `whole_screen`, `system::clipboard_files` /
  `clipboard_picture` (CF_HDROP, CF_DIB).
- App: `attachments::Tray` (drop, Ctrl+V, the paperclip's open-file dialog, chips), `hud.look_hotkey`
  (Ctrl+Alt+S), the user's bubble lists the files.

## "Bom dia" and watching things (2026-12-11)

Spec: `docs/superpowers/specs/2026-12-11-morning-and-watches-design.md`.

- `aureola-agent::morning`: `morning.json`, Open-Meteo geocoding (words tried from all to fewer, the rest matching
  the state/country) and forecast, `brief`, "minha cidade é…" / "liga/desliga o bom dia".
- `aureola-agent::watch`: `watches.json`; download (no partial files, sizes still 15 s), folder, program, site
  (hash of the page's words; a condition goes to the model); the parser and the `watch` tool.
- `Agent::tick` (the daemon's 10 s loop): reminders, watches, `good_morning` (from 5:00, user input in the last
  2 min via `aureola_tools::system::idle_secs`); `announce` takes a label; `is_notice` for "Lembrete", "Bom dia" and
  "Aviso" (said, window flashes, phone notice titled by the label).

## Text snippets and PC health (2026-12-11)

Spec: `docs/superpowers/specs/2026-12-11-snippets-and-pc-health-design.md`.

- `aureola-agent::snippets`: `Atalhos.md` (`## name` sections, read on every use), the parser (save/paste/list/delete;
  paste, change and delete only for saved names), secrets refused by name and by shape.
- `aureola_tools::system::paste`: back to the user's window (`desktop::win::target(None)`), Ctrl+V, the old clipboard
  text put back; also the `clipboard` tool's `paste` action.
- `aureola_tools::system::{health, quick_health, clean_temp}` (GetSystemTimes, GlobalMemoryStatusEx,
  GetDiskFreeSpaceExW, GetTickCount64; temp items older than a day to the Recycle Bin).
- `aureola-agent::health`: parser, `report`, `cleaned`, `Alerts` (checked every minute from `Agent::tick`, once a
  local day each), the `pc_health` tool. `do_order` is async now.

## Improvement pass (2026-12-11)

Spec: `docs/superpowers/specs/2026-12-11-improvement-pass-design.md`. A checkpoint branch
(`checkpoint/2026-12-11-pre-improvements`) first committed everything that was only on disk.

- **Search old conversations**: `aureola_agent::session::search` (case/accent-folded scan of the `content` records
  in `sessions\*.jsonl`, newest first, capped) behind the `session.search` gateway method
  (`ConversationSearchParams`/`Hit`/`Result`, titles filled from the recent list), `Client::search_conversations`,
  `aureola-cli search <words>`, and a search box at the top of the window's side (Enter searches, clearing the box
  clears the hits; a hit click reuses `Open`). `Transcripts::events` now reads an evicted conversation back
  from its file (through a throwaway store, so its dangling runs cannot touch live ones), so a hit older than
  the newest 300 still opens.
- **Safety evals** (`crates/aureola-agent/tests/agent.rs`): a fake page carrying an injection is read, the scripted
  model obeys it (`delete_path`, then a message-tier send), and the tests pin Aureola's side — approval asked,
  nothing executed on a "no", the refusal reaches the model — including a send under the default `ask = "never"`.
- **Manual smoke**: `scripts/manual-smoke.ps1` runs the ignored real-PC tests by switch (nothing by default;
  screenshots/scheduler/preview cleaned up or contained, voice only on purpose because it spends quota) and
  `docs/MANUAL_SMOKE.md` is the human checklist (reminder with Aureola closed, attachments, watch notice, price
  condition, voice, phone).
- **First monolith split**: the orb-alone screen and its caption helpers moved verbatim from `app.rs` to
  `app/orb_body.rs` (child module, `pub(super) fn orb_body`), tests travelling with them.
- **Docs/CI**: the head of this plan now says §§0–20 are the superseded draft and points at README/AGENTS.md;
  CI gained an Android job (JDK 17, SDK 35, Gradle 8.11, `assembleDebug` with a dummy `aureola.host`; release
  signing stays on the dev machine).

## Gemini defaults: Flash-Lite first (2026-12-11)

Research (free-tier limits, latency and a code audit, Dec 2026): the Flash models allow 20 requests/day each
on the free tier, each Flash-Lite 500/day (1M-token context for all, reset at midnight Pacific); the
3.5 Flash-Lite is Google's fastest class and accepts `thinking_level = "minimal"`, which 3.8 Flash and
Gemini 4 reject (a hard 400 Aureola does not fall back from).

- Defaults (`aureola-core::config`): `gemini-3.5-flash-lite` + fallbacks `[gemini-3.6-flash,
  gemini-3.1-flash-lite]` at `thinking_level = "minimal"` — 1,020 free requests/project/day in total.
- `aureola_gemini::thinking_level_for`: sends `minimal` only to models that accept it (the Flash-Lites, 3.6
  Flash, 3 Flash Preview), `low` everywhere else; `open_stream` clones the request only when the level
  changes for the model it picked.
- `aureola_core::keys::gemini_free_per_day`: per-model free quota (500 Flash-Lite, 20 otherwise) for the keys
  panel's bar — display only, routing never consulted the old constant either. Pricing gained the missing
  `gemini-3.1-flash-lite` row ($0.25/$1.50) so its runs are no longer unpriced.
- The user's live `config.toml` was switched to the same chain (the main model was the only override).

**Not tried with the real model** (quota): the first real message on the new chain, and whether Flash-Lite
at `minimal` follows Aureola's tool calls as reliably as Flash did — the fallback rescues busy/quota errors,
not a wrong-but-successful call.

## Floating mini-orb (2026-12-11)

Spec: `docs/superpowers/specs/2026-12-11-mini-orb-design.md` (approach 1, as designed).

- `apps/aureola/src/mini_orb.rs`: a second deferred viewport (transparent, undecorated, always-on-top, no
  taskbar), registered from `App::logic` so it survives the main window being minimized (throttled there;
  the callback repaints itself at the phase rate). It owns its `Orb`, drawn with the flat-glow fallback —
  there is no GL context of its own to compile the shader in — and breathes by size. Phase and voice level
  cross from the app through statics (the callback cannot borrow `App`), as do the click-to-restore signal
  and the orb's position (OS drag via `StartDrag`, position reported back each callback).
- App: title-bar orb button (`Action::ToggleMini`), `set_mini` (minimize/restore with `bring_forward`),
  the global hotkey and both `bring_forward` paths (second launch, "olha minha tela") restore from mini
  instead of toggling blindly, and `schedule_repaint` no longer early-returns while mini. `Saved` gained
  `mini`/`mini_pos` (egui points, like `position`) with the crate's first `Saved` tests (round-trip and
  legacy-file defaults).

**Not tried for real**: the interactive deferred viewport on Windows (click, drag, focus behaviour) — it
is item 7 of `docs/MANUAL_SMOKE.md`; if input does not land, the spec's fallback is approach 2 (shrink
the main window). The ghost-cursor overlay is gone while mini, as it already was while minimized.
