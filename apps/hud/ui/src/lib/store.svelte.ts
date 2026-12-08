// The HUD's state. Events from the daemon go through `conversation.apply`; everything the page
// shows derives from here.

import { api, message, on, type Mode, type Status } from "./api";
import { activity, apply, empty, load, pendingApproval, turns, type Activity } from "./conversation";
import type { CostSummary } from "./protocol/CostSummary";
import type { EventEnvelope } from "./protocol/EventEnvelope";
import type { KeyStatus } from "./protocol/KeyStatus";

/** A conversation untouched for longer than this is not reopened; the HUD starts a new one. */
const RESUME_WITHIN_MS = 8 * 60 * 60 * 1000;

class Hud {
  status = $state<Status>({ connected: false, last_seq: null, daemon_version: null, error: null });
  /** True until the first connection attempt has an answer. */
  connecting = $state(true);
  mode = $state<Mode>("hidden");
  key = $state<KeyStatus | null>(null);
  cost = $state<CostSummary | null>(null);
  conversation = $state(empty());
  /** The last thing that went wrong in the page (a refused message…), shown under the input. */
  notice = $state<string | null>(null);
  sending = $state(false);

  turns = $derived(turns(this.conversation));
  activity = $derived(activity(this.conversation));
  approval = $derived(pendingApproval(this.conversation));
  busy = $derived(this.activity.turn?.status === "running");
  orb = $derived<Activity | "offline">(this.status.connected ? this.activity.state : "offline");

  /** Live events that arrive while a transcript loads; applied after it. */
  #buffer: EventEnvelope[] | null = null;

  async start(): Promise<void> {
    await on.event((e) => this.#onEvent(e));
    await on.status((s) => void this.#onStatus(s));
    await on.mode((m) => (this.mode = m));
    await on.dismiss(() => void this.dismiss());
    this.mode = await api.mode();
    const status = await api.status();
    if (status.connected || status.error) await this.#onStatus(status);
  }

  async #onStatus(status: Status): Promise<void> {
    const wasConnected = this.status.connected;
    this.status = status;
    this.connecting = false;
    if (status.connected && !wasConnected) await this.#resync();
  }

  #onEvent(envelope: EventEnvelope): void {
    if (this.#buffer) {
      this.#buffer.push(envelope);
      return;
    }
    this.#apply(envelope);
  }

  #apply(envelope: EventEnvelope): void {
    apply(this.conversation, envelope, envelope.at_ms);
    if (envelope.type === "run_finished" && this.cost) this.cost.today_usd = envelope.today_usd;
    if (
      envelope.type === "approval_requested" &&
      this.mode === "hidden" &&
      this.conversation.runs[envelope.run_id]?.sessionId === this.conversation.sessionId
    ) {
      // Halo is waiting for you: at least show the orb.
      void api.mini();
    }
  }

  /** After (re)connecting: key, cost, and the conversation to show, then the live events. */
  async #resync(): Promise<void> {
    this.#buffer = [];
    try {
      const [key, cost, list] = await Promise.all([api.keyStatus(), api.costSummary(), api.sessions()]);
      this.key = key;
      this.cost = cost;
      const known = this.conversation.sessionId;
      const pick =
        list.sessions.find((s) => s.session_id === known) ??
        (known === null ? list.sessions.find((s) => Date.now() - s.updated_ms < RESUME_WITHIN_MS) : undefined);
      let after = this.status.last_seq ?? 0;
      if (pick) {
        const transcript = await api.transcript(pick.session_id);
        load(this.conversation, pick.session_id, transcript.events);
        after = transcript.last_seq;
      } else if (known !== null) {
        // The daemon restarted and forgot it: start fresh.
        this.conversation = empty();
      }
      for (const envelope of this.#buffer) if (envelope.seq > after) this.#apply(envelope);
    } catch (e) {
      this.notice = message(e);
      for (const envelope of this.#buffer ?? []) this.#apply(envelope);
    } finally {
      this.#buffer = null;
    }
  }

  async send(text: string): Promise<boolean> {
    const trimmed = text.trim();
    if (!trimmed || this.sending) return false;
    this.sending = true;
    this.notice = null;
    try {
      const sent = await api.send(this.conversation.sessionId, trimmed);
      this.conversation.sessionId = sent.session_id;
      return true;
    } catch (e) {
      const text = message(e);
      if (text.includes("unknown conversation")) {
        // The daemon restarted: this message starts a new conversation.
        this.conversation = empty();
        this.sending = false;
        return this.send(trimmed);
      }
      this.notice = text;
      return false;
    } finally {
      this.sending = false;
    }
  }

  async answer(approve: boolean): Promise<void> {
    const step = this.approval;
    if (!step?.approvalId) return;
    try {
      await api.respondApproval(step.approvalId, approve);
    } catch (e) {
      this.notice = message(e);
    }
  }

  async stop(): Promise<void> {
    const turn = this.activity.turn;
    if (turn?.status !== "running") return;
    try {
      await api.cancel(turn.runId);
    } catch (e) {
      this.notice = message(e);
    }
  }

  newConversation(): void {
    this.conversation.sessionId = null;
    this.notice = null;
  }

  async saveKey(key: string): Promise<boolean> {
    try {
      this.key = await api.saveKey(key);
      this.notice = null;
      return this.key.configured;
    } catch (e) {
      this.notice = message(e);
      return false;
    }
  }

  /** Esc or the hotkey while the panel is in front: to the corner while Halo works, else away. */
  async dismiss(): Promise<void> {
    if (this.busy) await api.mini();
    else await api.hide();
  }
}

export const hud = new Hud();
