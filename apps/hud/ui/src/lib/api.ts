// Typed calls into the HUD's Rust side (apps/hud/src). Protocol types are generated from Rust.

import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

import type { CostSummary } from "./protocol/CostSummary";
import type { EventEnvelope } from "./protocol/EventEnvelope";
import type { KeyStatus } from "./protocol/KeyStatus";
import type { SendResult } from "./protocol/SendResult";
import type { SessionList } from "./protocol/SessionList";
import type { Transcript } from "./protocol/Transcript";

export type Mode = "panel" | "mini" | "hidden";

export type Status = {
  connected: boolean;
  last_seq: number | null;
  daemon_version: string | null;
  error: string | null;
};

const tauri = {
  status: () => invoke<Status>("status"),
  startDaemon: () => invoke<void>("start_daemon"),
  send: (sessionId: string | null, text: string) => invoke<SendResult>("send", { sessionId, text }),
  respondApproval: (approvalId: string, approve: boolean) =>
    invoke<boolean>("respond_approval", { approvalId, approve }),
  cancel: (runId: string) => invoke<boolean>("cancel", { runId }),
  costSummary: () => invoke<CostSummary>("cost_summary"),
  keyStatus: () => invoke<KeyStatus>("key_status"),
  saveKey: (key: string) => invoke<KeyStatus>("save_key", { key }),
  sessions: () => invoke<SessionList>("sessions"),
  transcript: (sessionId: string) => invoke<Transcript>("transcript", { sessionId }),
  openUrl: (url: string) => invoke<void>("open_url", { url }),

  panel: () => invoke<void>("hud_panel"),
  mini: () => invoke<void>("hud_mini"),
  hide: () => invoke<void>("hud_hide"),
  fit: (height: number) => invoke<void>("hud_fit", { height }),
  miniMoved: () => invoke<void>("hud_mini_moved"),
  busy: (busy: boolean) => invoke<void>("hud_busy", { busy }),
  mode: () => invoke<Mode>("hud_mode"),
};

const tauriOn = {
  event: (handler: (e: EventEnvelope) => void): Promise<UnlistenFn> =>
    listen<EventEnvelope>("halo-event", (e) => handler(e.payload)),
  status: (handler: (s: Status) => void): Promise<UnlistenFn> =>
    listen<Status>("halo-status", (e) => handler(e.payload)),
  mode: (handler: (m: Mode) => void): Promise<UnlistenFn> => listen<Mode>("hud-mode", (e) => handler(e.payload)),
  shown: (handler: () => void): Promise<UnlistenFn> => listen("hud-shown", () => handler()),
  dismiss: (handler: () => void): Promise<UnlistenFn> => listen("hud-dismiss", () => handler()),
};

// `npm run dev` opened in a plain browser: a scripted daemon (src/lib/demo.ts) instead of Tauri.
// `import.meta.env.DEV` is false in release builds, so the demo is not even bundled there.
const demo = import.meta.env.DEV && !("__TAURI_INTERNALS__" in window) ? await import("./demo") : null;

export const api: typeof tauri = demo ? demo.demoApi : tauri;
export const on: typeof tauriOn = demo ? (demo.demoOn as typeof tauriOn) : tauriOn;

/** Error text from a failed command. */
export function message(error: unknown): string {
  return typeof error === "string" ? error : error instanceof Error ? error.message : String(error);
}
