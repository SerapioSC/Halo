// The conversation on screen is a pure function of the daemon's events: live ones, and the
// transcript replayed when the HUD opens. `apply` folds one event into the state.

import type { Event } from "./protocol/Event";
import type { JsonValue } from "./protocol/serde_json/JsonValue";
import type { RunOutcome } from "./protocol/RunOutcome";
import type { TokenUsage } from "./protocol/TokenUsage";

export type ToolState = "running" | "waiting" | "ok" | "error" | "denied";

export type ToolStep = {
  kind: "tool";
  callId: string;
  tool: string;
  summary: string;
  args: JsonValue;
  state: ToolState;
  /** The result note or the error. */
  note: string | null;
  approvalId: string | null;
  startedAt: number | null;
  finishedAt: number | null;
};

export type TextStep = { kind: "text"; text: string };

export type Step = ToolStep | TextStep;

export type Turn = {
  runId: string;
  sessionId: string;
  text: string;
  model: string;
  steps: Step[];
  status: "running" | RunOutcome;
  message: string | null;
  result: { steps: number; usage: TokenUsage; cost: number | null } | null;
  /** Gemini is busy: when Halo tries again (ms since epoch). */
  retryAt: number | null;
  startedAt: number | null;
  finishedAt: number | null;
};

export type Conversation = {
  /** The conversation shown; `null` before the first message. */
  sessionId: string | null;
  /** Every run seen, of any conversation (the CLI may run others), by id. */
  runs: Record<string, Turn>;
  /** Run ids in the order they started. */
  order: string[];
};

export function empty(): Conversation {
  return { sessionId: null, runs: {}, order: [] };
}

/** Turns of the shown conversation, newest first. */
export function turns(c: Conversation): Turn[] {
  const shown: Turn[] = [];
  for (let i = c.order.length - 1; i >= 0; i--) {
    const turn = c.runs[c.order[i]];
    if (turn && c.sessionId !== null && turn.sessionId === c.sessionId) shown.push(turn);
  }
  return shown;
}

function toolStep(turn: Turn, callId: string): ToolStep | undefined {
  for (const step of turn.steps) if (step.kind === "tool" && step.callId === callId) return step;
  return undefined;
}

/**
 * Folds `event` into `c` (mutates it). `at` is when it happened (ms), or `null` when replaying a
 * transcript, which has no times.
 */
export function apply(c: Conversation, event: Event, at: number | null): void {
  if (event.type === "run_started") {
    if (!c.runs[event.run_id]) c.order.push(event.run_id);
    c.runs[event.run_id] = {
      runId: event.run_id,
      sessionId: event.session_id,
      text: event.text,
      model: event.model,
      steps: [],
      status: "running",
      message: null,
      result: null,
      retryAt: null,
      startedAt: at,
      finishedAt: null,
    };
    return;
  }
  if (!("run_id" in event)) return;
  const turn = c.runs[event.run_id];
  if (!turn) return;

  switch (event.type) {
    case "gemini_waiting":
      turn.retryAt = (at ?? Date.now()) + event.delay_ms;
      break;
    case "text_delta": {
      turn.retryAt = null;
      const last = turn.steps[turn.steps.length - 1];
      if (last?.kind === "text") last.text += event.text;
      else turn.steps.push({ kind: "text", text: event.text });
      break;
    }
    case "tool_call_started":
      turn.retryAt = null;
      turn.steps.push({
        kind: "tool",
        callId: event.call_id,
        tool: event.tool,
        summary: event.summary,
        args: event.args,
        state: "running",
        note: null,
        approvalId: null,
        startedAt: at,
        finishedAt: null,
      });
      break;
    case "approval_requested": {
      const step = toolStep(turn, event.call_id);
      if (step) {
        step.state = "waiting";
        step.approvalId = event.approval_id;
        step.summary = event.summary;
      }
      break;
    }
    case "approval_resolved":
      for (const step of turn.steps) {
        if (step.kind === "tool" && step.approvalId === event.approval_id) {
          step.state = event.approved ? "running" : "denied";
          if (event.approved && at !== null) step.startedAt = at;
        }
      }
      break;
    case "tool_call_finished": {
      const step = toolStep(turn, event.call_id);
      if (step) {
        if (step.state !== "denied") step.state = event.ok ? "ok" : "error";
        step.note = event.summary || null;
        step.finishedAt = at;
      }
      break;
    }
    case "run_finished":
      turn.status = event.outcome;
      turn.message = event.message;
      turn.result = { steps: event.steps, usage: event.usage, cost: event.cost_usd };
      turn.retryAt = null;
      turn.finishedAt = at;
      for (const step of turn.steps) {
        if (step.kind === "tool" && (step.state === "running" || step.state === "waiting")) {
          step.state = "error";
          step.finishedAt = at;
        }
      }
      break;
  }
}

/** Replaces what is known about `sessionId` with a transcript, and shows it. */
export function load(c: Conversation, sessionId: string, events: Event[]): void {
  for (const id of c.order) {
    if (c.runs[id]?.sessionId === sessionId) delete c.runs[id];
  }
  c.order = c.order.filter((id) => c.runs[id]);
  c.sessionId = sessionId;
  for (const event of events) apply(c, event, null);
}

export type Activity = "idle" | "thinking" | "writing" | "acting" | "approval" | "error";

/** What the orb shows, from the newest turn of the shown conversation. */
export function activity(c: Conversation): { state: Activity; turn: Turn | null; step: ToolStep | null } {
  const turn = turns(c)[0] ?? null;
  if (!turn) return { state: "idle", turn: null, step: null };
  if (turn.status !== "running") {
    return { state: turn.status === "failed" || turn.status === "limit" ? "error" : "idle", turn, step: null };
  }
  let running: ToolStep | null = null;
  for (const step of turn.steps) {
    if (step.kind !== "tool") continue;
    if (step.state === "waiting") return { state: "approval", turn, step };
    if (step.state === "running") running = step;
  }
  if (running) return { state: "acting", turn, step: running };
  const last = turn.steps[turn.steps.length - 1];
  return { state: last?.kind === "text" ? "writing" : "thinking", turn, step: null };
}

/** The approval waiting in the shown conversation, if any. */
export function pendingApproval(c: Conversation): ToolStep | null {
  for (const turn of turns(c)) {
    if (turn.status !== "running") continue;
    for (const step of turn.steps) if (step.kind === "tool" && step.state === "waiting") return step;
  }
  return null;
}

/** Steps split into runs of text and runs of tool calls, for drawing. */
export function groups(steps: Step[]): ({ kind: "text"; text: string } | { kind: "tools"; steps: ToolStep[] })[] {
  const out: ({ kind: "text"; text: string } | { kind: "tools"; steps: ToolStep[] })[] = [];
  for (const step of steps) {
    const last = out[out.length - 1];
    if (step.kind === "text") out.push({ kind: "text", text: step.text });
    else if (last?.kind === "tools") last.steps.push(step);
    else out.push({ kind: "tools", steps: [step] });
  }
  return out;
}
