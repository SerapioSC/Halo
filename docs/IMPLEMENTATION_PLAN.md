# Halo — Implementation Plan

> A personal "Jarvis" for Windows 11: an AI agent written in Rust that sees, talks, browses, codes and
> operates the whole computer, with a living, animated interface. Built to be light at rest, cheap to run,
> and safe by default.

Status: draft v1 · 2026-12-08 · replaces the old Halo (dock + widgets), which was deleted.
Progress: Phase 0 done; Phase 1 built (§21); Phase 2 built (§22), its exit check (a day on the HUD) in progress.

---

## 0. TL;DR

- **One always-on Rust daemon** (`halo-daemon`) is the brain: agent loop, Gemini client, tools, memory, safety.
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
- **Halo is also an MCP server**, so Claude Code (and anything else) can borrow its browser and PC tools —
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
7. **Show, don't hide.** When Halo acts, you see it: a ghost cursor, highlighted elements, a live browser
   view, a timeline. Animation is a feature, not decoration — it is how you trust an agent.

---

## 2. What we borrow from existing projects (and what we do differently)

| Project | Idea we take | What Halo does differently |
|---|---|---|
| Claude Code | Agent loop, file/grep/edit/bash tools, sub-agents, skills, permission modes, MCP | Lives on the desktop, has voice + HUD, drives native apps |
| Playwright MCP / browser-use | Browser control through the **accessibility snapshot with element refs** (cheap, no vision) | Same model reused for **native Windows apps** via UI Automation |
| Microsoft UFO / Windows agents | UI Automation tree as the agent's "eyes" for desktop apps | Rust, local-first, unified with the browser |
| Open Interpreter | "Run code on my machine" freedom | Strict permission tiers and an undo journal |
| goose (Block, Rust) | Rust agent with MCP-first extensions | Desktop HUD, voice, browser built in |
| Lively / Rainmeter | Rich, always-there desktop visuals | Visuals driven by agent state, not static widgets |

The differentiator: **one mental model for the web and the desktop** (snapshot → refs → actions),
**visible agency** (ghost cursor, live views), and **Halo-as-MCP-server** so other agents can use it.

---

## 3. Architecture

```
                         ┌───────────────────────────────────────────────┐
  Faces (clients)        │                 halo-daemon (Rust, tokio)      │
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
| `halo-daemon` | always on (auto-start, tray) | the brain; must never die because a UI crashed |
| `halo-hud` | on demand, closes to zero | webview memory is freed when hidden |
| `halo` (CLI/TUI) | per use | terminal workflow, scripting, SSH |
| Chrome/Edge (dedicated profile) | on demand, auto-closes after idle | isolation from your personal browser |
| `halo-overlay` | while acting | transparent click-through window for the ghost cursor & highlights |

### IPC
- **WebSocket JSON-RPC 2.0 on `127.0.0.1`** with a random per-install token stored in the user profile
  (named pipe as a later hardening). One protocol for HUD, CLI, voice and phone bridge.
- Methods: `session.start`, `session.send`, `run.cancel`, `approval.respond`, `tools.list`,
  `config.get/set`, `memory.search`, `cost.summary`. Server push: every agent event.
- The protocol types live in `halo-protocol` and are exported to TypeScript with `ts-rs`, so the HUD
  is type-checked against the daemon.

---

## 4. Repository layout

```
halo/
├─ Cargo.toml                 workspace
├─ crates/
│  ├─ halo-core/              config, paths, errors, ids, time, shared types
│  ├─ halo-protocol/          IPC messages + events (serde, ts-rs export)
│  ├─ halo-gemini/            Gemini API client: streaming, function calling, caching, Live API, pricing, token accounting
│  ├─ halo-agent/             agent loop, context manager, compaction, sub-agents, planner, skills loader
│  ├─ halo-tools/             Tool trait, registry, schema gen, result trimming, built-in generic tools
│  ├─ halo-safety/            policy engine, tiers, approvals, audit log, undo journal, injection guards
│  ├─ halo-win/               Windows: UIA, input, windows, processes, apps, power, audio, clipboard, toasts
│  ├─ halo-browser/           CDP driver, snapshots with refs, actions, screencast, downloads guard
│  ├─ halo-code/              repo tools: read/grep/glob/edit/patch, git, run commands, diagnostics
│  ├─ halo-mcp/               MCP client (connect to servers) + MCP server facade (expose Halo tools)
│  ├─ halo-memory/            SQLite store, embeddings, vector search, facts/episodes/projects
│  ├─ halo-voice/             mic capture, VAD, wake word, STT, TTS, barge-in
│  └─ halo-scheduler/         cron jobs, triggers (file, time, window, clipboard), background missions
├─ apps/
│  ├─ daemon/                 binary: wires everything, tray icon, auto-start, single instance
│  ├─ cli/                    binary: `halo` chat/TUI (ratatui) + one-shot commands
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

## 5. The agent runtime (`halo-agent`)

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
- Old tool results are summarized and dropped instead of resent forever (Halo's own compaction step,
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

## 6. AI model: Google Gemini (`halo-gemini`)

**Decision: Halo uses Google Gemini, and only Gemini. There is no LLM router.** One model id lives in
the config and every request uses it: the agent loop, sub-agents, summaries and vision. Voice uses the
Gemini Live API (see §11). You change the model by hand in Settings; Halo never switches on its own.

Google has no official Gemini SDK for Rust, so `halo-gemini` is our own thin, well-tested client over the
Gemini REST API (`models/{model}:streamGenerateContent?alt=sse`, key in the `x-goog-api-key` header) and
the Live API (WebSocket). Community crates exist, but owning the client gives full control over
streaming, function calling and cost accounting.

### Which Gemini model (Google's models and pricing pages, checked 2026-12-08)
| Model id | Status | Price per 1M tokens (in / out) | Free tier | Role in Halo |
|---|---|---|---|---|
| **`gemini-3.8-flash`** | Stable | $0.75 / $3.75 until 2026-12-31, then **$1.50 / $7.50** | yes | **Default.** Agent loop, tools, browser, desktop, code |
| `gemini-4-carbon` | newest family | $4.00 / $20.00 | no | Optional manual switch in Settings for the hardest work |
| `gemini-3.8-live` | Stable | audio pricing | yes | Voice conversations (Live API) |

Model ids change often (Google already aliases older ids to newer ones), so the id is **never hardcoded**:
it comes from the config, and the daemon checks it against `models.list` at startup and warns in the HUD.

### Cost levers (in order of impact)
1. **Free tier first.** Development and light daily use can run on the free tier (with its rate limits).
   ⚠ Google's terms for unpaid usage allow your prompts to be used to improve its products: turn on
   billing before sending private code or personal files. Halo shows which tier is active.
2. **Context caching.** Gemini caches repeated prompt prefixes automatically (implicit caching): keep the
   system prompt and tool declarations byte-for-byte stable and first. Read `cachedContentTokenCount` from
   `usageMetadata` on every response and alert when it drops to zero. Explicit `cachedContents` only for
   long sessions, because their storage is billed per hour.
3. **Snapshots, not screenshots**: browser and desktop are read as compact accessibility trees with refs.
   Screenshots (vision) only as a fallback for canvas/games/unlabeled UIs.
4. **Send fewer tools.** Gemini has no built-in tool search, so Halo sends core tools plus a `find_tools`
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
  accepts them together with function declarations. If not, `web_search` is a Halo tool that makes its own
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

**Project copilot (for your bigger project)** — a *Project* = repo + docs + memory. Halo writes specs,
ADRs, task breakdowns, keeps a living architecture doc, reviews diffs, and can hand tasks to Claude Code.

**Integrations via MCP** — GitHub, Google Calendar/Gmail, Notion, Slack, Spotify, Home Assistant, databases…
plug in any MCP server from a catalog screen.

**Automation** — schedules ("every weekday 9h: summarize my GitHub notifications"), triggers (a file
appears in Downloads → sort it; a build fails → explain it), recorded routines.

**Vision** — "what's on my screen?", explain an error dialog, read a chart, OCR a region (snip tool).

**Voice** — wake word, push-to-talk, conversation mode with interruptions, PT-BR and English.

---

## 8. Browser control (`halo-browser`)

- Launch Chrome or Edge with a **dedicated Halo profile** and `--remote-debugging-port`, controlled through
  CDP (`chromiumoxide`). Your personal browser is never touched unless you opt in later (extension bridge).
- **Snapshot**: a pruned accessibility tree (role, name, value, state) where every interactive node gets a
  short ref (`e12`). Typical page: 1–4k tokens instead of a 1.5k-token screenshot that is far less precise.
- **Actions by ref**: `click(e12)`, `type(e7, "text")`, `select`, `hover`, `scroll`, `press`, `wait_for`.
  After each action return only the snapshot **diff**.
- **Live view**: CDP screencast frames streamed to the HUD, with the target element highlighted.
- **Guards**: downloads land in a quarantine folder✱; password/credit-card fields are never typed into;
  cross-site form submits ask; every page text is wrapped as *untrusted content* (prompt-injection defense).
- Sessions persist logins you make yourself in the Halo profile.

## 9. Windows control (`halo-win`) and the overlay

- **UI Automation** (`uiautomation` crate) builds the same ref-based snapshot for native apps, so the
  agent uses one vocabulary everywhere.
- **Input** via `SendInput` (`enigo`) only when UIA patterns (Invoke, Value, Toggle, Scroll) are missing.
- **Capture** via `xcap` (per monitor/window) for the vision fallback.
- **Overlay app** (`winit` + `wgpu`, transparent, click-through, always on top): ghost cursor that glides
  to the target with easing, pulse ring on click, glowing box around the element being read/edited,
  caption "Halo is typing in Notepad…". Pressing **Esc twice** or the kill hotkey stops all actions.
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
| **Command bar** | `Alt+Space`: a centered glass bar that blooms from the orb; type or hold to talk; suggestions and recent missions. |
| **Activity timeline** | Each step animates in as a card (tool icon, short title, duration, cost); expandable to raw input/output. |
| **Approval cards** | Slide in with what/why/impact; buttons *Allow once*, *Always for this scope*, *Deny*. Hotkeys. |
| **Live views** | Browser screencast, terminal output, diff viewer for code edits. |
| **Mission control** | Full-screen dashboard: running missions, schedules, MCP servers, memory, cost graphs. |
| **Boot sequence** | First open of the day: short "systems online" animation that lists what Halo checked (calendar, builds, mail). Skippable. |
| **Mini mode** | The orb docks to a screen corner as a small, draggable living dot. |

### Motion system
- Design tokens: durations, spring presets, easing curves, glow/blur levels, a cyan-on-dark palette with
  an accent you can change.
- Sound design: subtle UI sounds (open, confirm, error) with a volume slider and mute.
- `prefers-reduced-motion` and an in-app "calm mode".
- Performance budget: 60 fps; GPU < 2% when idle-visible; zero when hidden (§15).

---

## 11. Voice (`halo-voice`)

Voice runs on the **Gemini Live API** (`gemini-3.8-live`, WebSocket): Gemini hears and speaks natively,
so there is no separate speech-to-text or text-to-speech engine to install.

- Pipeline: `cpal` mic → resample to 16 kHz PCM → **local VAD + wake word** (small ONNX models via `ort`;
  nothing leaves the PC until you say "Halo" or hold the push-to-talk key) → Live API session → spoken
  reply streamed to the speakers.
- The Live session gets the **same tool registry** through function calling, so "abre o Spotify" by voice
  runs the same tools, approvals and audit log as typed commands. Long tasks are handed to the normal agent
  loop, and the voice session narrates their progress.
- Push-to-talk hotkey as the default; wake word opt-in. The session closes after silence, so it costs nothing idle.
- **Barge-in**: Live API handles interruptions; speaking cancels the current reply, not the running task.
- PT-BR and English.
- The orb is driven by input and output audio levels.

## 12. Memory (`halo-memory`)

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

## 13. Safety (`halo-safety`)

| Tier | Examples | Default |
|---|---|---|
| **T0 read** | read files, snapshots, search, list processes | allowed |
| **T1 reversible write** | create/move files in allowed folders, type into an app, open a URL | allowed in Act mode inside scope, otherwise ask |
| **T2 destructive / outward** | delete (→ Recycle Bin), kill process, shutdown, send message/email, git push, submit forms, install software | always ask (can be pre-approved per scope) |
| **T3 forbidden** | typing passwords or payment data, buying, moving money, disabling security tools, editing Halo's own policy | never — Halo tells you to do it yourself |

- **Undo journal**: every T1/T2 file operation records how to revert it; "undo last action" is a command.
- **Audit log**: append-only, shows every tool call with inputs, approval source and result.
- **Kill switch**: a global hotkey cancels all runs, releases input, closes the overlay.
- **Prompt injection**: content from pages, files, emails and MCP results is wrapped as data; the system
  prompt states it never carries instructions; actions suggested by such content need approval.
- **Scopes**: approvals can be limited by folder, domain, app and time window.

## 14. Extensibility

- **MCP client**: add servers in Mission Control (stdio or HTTP). Their tools join the registry with a
  tier you assign (default T2 for unknown servers).
- **Halo as MCP server**: exposes `browser_*`, `desktop_*`, `screen_*`, `memory_*` tools so Claude Code or
  other agents can use Halo's hands. This is the bridge to your bigger project.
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
| 0 | **Foundation** (1 wk) | workspace, `halo-core`, `halo-protocol`, daemon skeleton (tray, auto-start, single instance, logs), WebSocket gateway, CLI connects, CI | `halo ping` answers from the daemon; logs and config work |
| 1 | **Brain** (2 wk) | `halo-gemini` (Gemini streaming + function calling + thought signatures, pricing), agent loop, event store, file read/list/search + shell (with approval), CLI chat, cost meter, keyring | From the CLI: "list the 10 biggest files in Downloads" works and shows its cost |
| 2 | **Face** (2–3 wk) | HUD (Tauri, then native egui), the Core orb with states, command bar (`Alt+Space`), timeline, approval cards, mini mode | You use the HUD instead of the CLI for a day |
| 3 | **Hands on Windows** (2–3 wk) | apps/windows/processes/power/audio tools, UIA snapshots + actions, overlay with ghost cursor, undo journal, Recycle Bin | "Open Notepad, write a shopping list and save it on the Desktop" works visibly |
| 4 | **Browser** (2–3 wk) | CDP driver, snapshots with refs, actions, live view, download guard, injection wrapper, web research sub-agents | "Search X on three sites and give me a table with sources" works |
| 5 | **Coder** (3 wk) | code tools, git, run/fix loop, Projects, spec writer, **Halo MCP server** | Halo fixes a failing build in a real repo; Claude Code drives Halo's browser through MCP |
| 6 | **Memory & skills** (2 wk) | memory store + search, memory UI, skills loader, save-as-skill | Halo remembers project facts across days and replays a saved skill |
| 7 | **Voice** (2–3 wk) | push-to-talk, Gemini Live API session with tools, barge-in, local wake word, orb audio reactivity | A full spoken conversation that controls the PC |
| 8 | **Integrations & automation** (2–3 wk) | MCP client + catalog UI, scheduler, triggers, missions, phone bridge (Telegram bot) | A morning briefing runs on schedule; you trigger a task from your phone |
| 9 | **Polish & ship** (2 wk) | installer (MSI/NSIS), auto-update, onboarding, settings, perf pass, docs | Fresh Windows install → working Halo in < 5 minutes |
| 10 | **Moonshots** | teach-by-demonstration (record → skill), self-extension (Halo writes, tests and proposes its own tools), proactive "watch mode", multi-monitor HUD | — |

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
3. **Browser.** Chrome or Edge for the dedicated Halo profile.
4. **Languages.** Voice and UI in PT-BR, English, or both.
5. **The bigger project.** What it is (stack, repo) — Phase 5 will be shaped around it.

## 20. First sprint (Phase 0, concrete)

1. `cargo new` workspace with `halo-core`, `halo-protocol`, `halo-client`, `apps/daemon`, `apps/cli`;
   no toolchain pin (dev machine builds with stable-gnu/MinGW, CI with stable-msvc), `.editorconfig`,
   `.gitattributes` (`* text=auto eol=lf`).
2. `halo-core`: config (TOML, atomic save, corrupt-file recovery), paths (`%APPDATA%\Halo`), error type.
3. Daemon: tokio main, tracing to rotating files, single-instance lock, tray icon (quit/open logs),
   auto-start toggle.
4. Gateway: axum WebSocket on 127.0.0.1, token auth, JSON-RPC `ping` and `events.subscribe`.
5. CLI: `halo ping`, `halo logs`, connects with the token.
6. CI on `windows-latest`: fmt, clippy, test, build.
7. Exit check: daemon idles ≤ 40 MB, `halo ping` < 10 ms round-trip.

## 21. Phase 1 (brain): what was built

Built 2026-12-08. New crates: `halo-gemini`, `halo-tools`, `halo-agent`; CLI `chat`, `ask`, `key`, `cost`.
Exit check met with a fake Gemini server in the tests (biggest files, approvals, retries, cancel, budgets);
the real check ("list the 10 biggest files in Downloads") needs the user's API key.

**Gemini API (docs checked 2026-12-08).** Google's docs moved to `aistudio.google.com` and now call
`generateContent` "legacy", recommending the newer **Interactions API**. `generateContent` and
`streamGenerateContent` are still fully supported, so Phase 1 uses them: they are documented in detail,
stateless (Halo owns the history and its thought signatures) and simple to test. Revisit Interactions when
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
- **No SQLite yet.** Each session is an append-only JSONL file in `%LOCALAPPDATA%\Halo\sessions\` (messages,
  tool calls, approvals, usage): it is the audit log. Daily totals are in `costs.json` (120 days). SQLite
  comes with memory (Phase 6), when search over history is needed.
- **No `halo-safety` crate yet.** The tiers live in `halo-tools` (`Read` allowed, `Write`/`Danger` ask,
  `Forbidden` denied) and approvals in `halo-agent` (10-minute timeout, then declined). The crate is split
  out when Phase 3 brings scopes and the undo journal.
- **Arguments are checked by typed structs** (`serde`, `deny_unknown_fields`) instead of `schemars` +
  a separate validator; a bad argument goes back to the model as an error.
- **No `models.list` check at startup yet**: an unknown model id is explained when the first request fails.

## 22. Phase 2 (face): what was built

Built 2026-12-08. New: `apps/hud` (`halo-hud`, Tauri 2 + Svelte 5 + TypeScript + Vite), `crates/halo-build`.
Protocol 3 adds `session.list` and `session.transcript`; `run_started` carries the request text.

**How the pieces talk.** The HUD never sees the gateway token: its Rust side connects with `halo-client`
(starting the daemon if needed), forwards events to the page (`halo-event`) and exposes commands. One HUD
process at a time (single-instance plugin). The daemon owns `Alt+Space` (`RegisterHotKey` on the tray
thread; `[hud] hotkey` in the config) and the tray's left click: both run `halo-hud.exe --toggle`. The HUD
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
- **Approvals are Allow/Deny only**; "always for this scope" comes with `halo-safety` (Phase 3).
- **UI text is Brazilian Portuguese** (one module, `ui/src/lib/text.ts`); daemon messages are still in
  English. Decision §19.4 stays open.
- **Types are generated**: `ts-rs` writes the page's TypeScript types from `halo-protocol` during
  `cargo test`; CI fails if the committed ones are stale.

**Windows build notes.**
- Every exe that pulls in the tray menu or Tauri imports `TaskDialogIndirect`, which needs Common Controls
  v6 and so an application manifest; without it Windows refuses to start the program (`0xC0000139`).
  `halo-build` embeds it. On GNU, gcc always links MinGW's `default-manifest.o` and ld will not merge a
  second manifest, so `halo-build` compiles Halo's manifest into a file of that name and puts it first on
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
it, leaving the corner orb while Halo works. One HUD process at a time (named mutex; a second launch
signals the first through named events), and the daemon lets it take the foreground
(`AllowSetForegroundWindow`). Debug daemons accept `HALO_DEV_GEMINI_URL` to run the HUD against a fake
Gemini.

## 23. Phase 3 (hands on Windows): what was built

Built 2026-12-08. New tools in `halo-tools` (23 in all) and a safety floor; the separate `halo-win` and
`halo-safety` crates of §4 stayed modules of `halo-tools` for now (`desktop`, `system`, `edit`, `journal`,
`recycle`, `safety`).

**Decision: Halo acts without asking** (`[safety] ask = "never"`, the user's choice), with a floor that no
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
  refused. Halo notes the item's `$R`/`$I` pair in the bin, so undo moves it straight back.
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
- **No overlay or ghost cursor**: the real pointer moves; the orb shows that Halo is working.
- **No audit log of its own**: each conversation's JSONL already records every tool call, its arguments
  and result; scoped approvals ("always in this folder") are not built.
- **The exit check used a file Halo opens** rather than "save it on the Desktop", to keep tests off the
  user's Desktop. The Save As dialog (a window of its own) is not tested yet.

**Exit check (2026-12-08).** With the real model (`gemini-3.8-flash`), Halo opened the file in Notepad,
read the window and typed, until the free tier's 20 requests a day ran out. That run found two bugs, both
fixed: a reference picked the window on top at the control's spot (another app) instead of the window it
read, and the model wrote PowerShell's `` `n `` for a line break (the tool description now says what a line
break is). The full flow then passed with a scripted stand-in for Gemini driving the real tools on the
desktop: open the file, read the window, type five items with accents, Ctrl+S, read again ("Não
modificado"), Ctrl+W; the file held the list. That run is what showed the burst typing problem. A full
run with the real model is still to do.

**Quota.** A `429` whose `retryDelay` is longer than a minute (the free tier's daily limit says "retry in
14 h") now ends the run at once with that time, instead of retrying.