// Dev only (`npm run dev` opened in a normal browser, outside Tauri): a scripted daemon, so every
// state of the HUD can be seen and styled without Gemini. Never part of a release build.
//   ?mode=mini       the mini orb
//   ?scene=approval  start on a permission request
//   ?scene=key       the API key setup
//   ?scene=offline   no connection

import type { Mode, Status } from "./api";
import type { CostSummary } from "./protocol/CostSummary";
import type { Event } from "./protocol/Event";
import type { EventEnvelope } from "./protocol/EventEnvelope";
import type { KeyStatus } from "./protocol/KeyStatus";

type Handler<T> = (value: T) => void;
const handlers = { event: [] as Handler<EventEnvelope>[], status: [] as Handler<Status>[], mode: [] as Handler<Mode>[] };

// The real window is transparent over the desktop; stand in for a wallpaper.
document.documentElement.style.background = "linear-gradient(135deg, #24384d, #5b6b78 55%, #c9b9a3)";

const params = new URLSearchParams(location.search);
const scene = params.get("scene");
let mode: Mode = (params.get("mode") as Mode | null) ?? "panel";
let seq = 100;
let session: string | null = null;
let today = 0.0123;
const waiting = new Map<string, (approve: boolean) => void>();
/** Events of the demo conversation, served as its transcript (tests the HUD's reopen path). */
const log: Event[] = [];

function emit(event: Event) {
  log.push(event);
  const envelope = { seq: ++seq, at_ms: Date.now(), ...event } as EventEnvelope;
  for (const h of handlers.event) h(envelope);
}

const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));

async function stream(run: string, text: string) {
  for (const piece of text.match(/.{1,14}/gs) ?? []) {
    emit({ type: "text_delta", run_id: run, text: piece });
    await sleep(35);
  }
}

async function tool(run: string, call: string, name: string, summary: string, args: object, note: string, ms: number) {
  emit({ type: "tool_call_started", run_id: run, call_id: call, tool: name, summary, args: args as never });
  await sleep(ms);
  emit({ type: "tool_call_finished", run_id: run, call_id: call, tool: name, ok: true, summary: note });
}

async function run(runId: string, text: string) {
  emit({ type: "run_started", run_id: runId, session_id: session!, model: "gemini-3.8-flash", text });
  await sleep(700);
  const risky = /apag|delet|remov|limp/i.test(text);
  if (risky || scene === "approval") {
    const call = `${runId}-c1`;
    const command = 'Get-ChildItem "$env:USERPROFILE\\Downloads" -Filter *.tmp | Remove-Item';
    emit({ type: "tool_call_started", run_id: runId, call_id: call, tool: "run_shell", summary: command, args: { command } });
    const approval = `${runId}-a1`;
    emit({ type: "approval_requested", run_id: runId, approval_id: approval, call_id: call, tool: "run_shell", summary: command, args: { command } });
    const approved = await new Promise<boolean>((resolve) => waiting.set(approval, resolve));
    emit({ type: "approval_resolved", run_id: runId, approval_id: approval, approved });
    if (approved) await sleep(900);
    emit({ type: "tool_call_finished", run_id: runId, call_id: call, tool: "run_shell", ok: approved, summary: approved ? "exit 0" : "declined by the user" });
    await sleep(500);
    await stream(runId, approved ? "Pronto: apaguei **14 arquivos .tmp** de Downloads (312 MB liberados)." : "Tudo bem, não apaguei nada.");
  } else {
    await tool(runId, `${runId}-c1`, "list_dir", "C:\\Users\\voce\\Downloads", {}, "184 entries", 260);
    await tool(runId, `${runId}-c2`, "find_files", "* em Downloads, maiores primeiro", {}, "50 files", 1100);
    await sleep(400);
    await stream(
      runId,
      "Estes são os 10 maiores arquivos em **Downloads**:\n\n| Arquivo | Tamanho |\n|---|---|\n| ubuntu-26.04-desktop-amd64.iso | 6,1 GB |\n| gravacao-reuniao.mp4 | 2,4 GB |\n| backup-fotos-2025.zip | 1,9 GB |\n| VisualStudioSetup.exe | 4,2 MB |\n\nO ISO do Ubuntu sozinho ocupa mais da metade. Quer que eu [abra a pasta](https://example.com) ou apague os instaladores antigos?",
    );
  }
  today += 0.0039;
  emit({
    type: "run_finished",
    run_id: runId,
    session_id: session!,
    outcome: "done",
    message: null,
    steps: 3,
    usage: { input: 3210, cached: 1024, output: 412, thoughts: 96 },
    cost_usd: 0.0039,
    today_usd: today,
  });
}

let runs = 0;
export const demoApi = {
  status: async (): Promise<Status> =>
    scene === "offline"
      ? { connected: false, last_seq: null, daemon_version: null, error: "the Halo daemon is not running" }
      : { connected: true, last_seq: seq, daemon_version: "0.1.0", error: null },
  startDaemon: async () => {},
  send: async (sessionId: string | null, text: string) => {
    session = sessionId ?? `s-demo${Date.now()}`;
    const runId = `r-demo${++runs}`;
    void run(runId, text);
    return { session_id: session, run_id: runId };
  },
  respondApproval: async (approvalId: string, approve: boolean) => {
    waiting.get(approvalId)?.(approve);
    return waiting.delete(approvalId);
  },
  cancel: async () => true,
  costSummary: async (): Promise<CostSummary> => ({
    day: "2026-12-08",
    today_usd: today,
    today_runs: 4,
    max_per_run_usd: 0.5,
    max_per_day_usd: 3,
    model: "gemini-3.8-flash",
    price: { input: 0.75, output: 3.75, cached_input: 0.075 },
  }),
  keyStatus: async (): Promise<KeyStatus> =>
    scene === "key"
      ? { configured: false, source: null, masked: null }
      : { configured: true, source: "credential_manager", masked: "AIza…9xQk" },
  saveKey: async (): Promise<KeyStatus> => ({ configured: true, source: "credential_manager", masked: "AIza…9xQk" }),
  sessions: async () => ({
    sessions: session
      ? [{ session_id: session, title: "demo", started_ms: Date.now(), updated_ms: Date.now(), runs: 1, running: true }]
      : [],
  }),
  transcript: async (sessionId: string) => ({ session_id: sessionId, events: [...log], last_seq: seq }),
  openUrl: async (url: string) => void window.open(url, "_blank"),
  panel: async () => setMode("panel"),
  mini: async () => setMode("mini"),
  hide: async () => setMode("hidden"),
  fit: async () => {},
  miniMoved: async () => {},
  busy: async () => {},
  mode: async () => mode,
};

function setMode(next: Mode) {
  mode = next;
  for (const h of handlers.mode) h(next);
  if (next === "hidden") setTimeout(() => setMode("panel"), 1500);
}

export const demoOn = {
  event: async (h: Handler<EventEnvelope>) => (handlers.event.push(h), () => {}),
  status: async (h: Handler<Status>) => (handlers.status.push(h), () => {}),
  mode: async (h: Handler<Mode>) => (handlers.mode.push(h), () => {}),
  shown: async () => () => {},
  dismiss: async () => () => {},
};

// Already running when the HUD opens: it must redraw it from the transcript, then follow live.
if (scene === "approval") void demoApi.send(null, "Apague os arquivos temporários de Downloads");
