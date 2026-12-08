<script lang="ts">
  import { api } from "./api";
  import { groups, type ToolStep, type Turn } from "./conversation";
  import { render } from "./markdown";
  import { hud } from "./store.svelte";
  import { runSummary, seconds, t, toolName } from "./text";

  let { turns }: { turns: Turn[] } = $props();

  // A clock for the durations of running steps; it only ticks while something runs.
  let clock = $state(Date.now());
  $effect(() => {
    if (!hud.busy) return;
    const timer = setInterval(() => (clock = Date.now()), 250);
    return () => clearInterval(timer);
  });

  function duration(step: ToolStep): string | null {
    if (step.startedAt === null) return null;
    const end = step.finishedAt ?? (step.state === "running" ? clock : null);
    return end === null ? null : seconds(Math.max(0, end - step.startedAt));
  }

  /** Links in answers open in the browser, never inside the HUD. */
  function openLinks(event: MouseEvent) {
    const link = (event.target as HTMLElement).closest("a");
    if (!link) return;
    event.preventDefault();
    const href = link.getAttribute("href");
    if (href) void api.openUrl(href).catch((e) => (hud.notice = String(e)));
  }

  function command(step: ToolStep): string | null {
    const args = step.args as Record<string, unknown> | null;
    return step.tool === "run_shell" && args && typeof args.command === "string" ? args.command : null;
  }
</script>

<!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
<div class="timeline" onclick={openLinks}>
  {#each turns as turn, i (turn.runId)}
    <article class="turn" class:older={i > 0}>
      <h2 class="request">{turn.text}</h2>

      {#each groups(turn.steps) as group, g (g)}
        {#if group.kind === "text"}
          <div class="answer" class:streaming={turn.status === "running" && g === groups(turn.steps).length - 1}>
            {@html render(group.text)}
          </div>
        {:else}
          <ol class="trace">
            {#each group.steps as step (step.callId)}
              <li class="step" data-state={step.state}>
                <span class="node" aria-hidden="true"></span>
                <div class="line">
                  <span class="tool">{toolName(step.tool)}</span>
                  <span class="what">{step.summary}</span>
                  {#if duration(step)}<span class="time">{duration(step)}</span>{/if}
                </div>
                {#if step.state === "waiting"}
                  <div class="approval" role="alertdialog" aria-label={t.approvalTitle(step.tool)}>
                    <p class="ask">{t.approvalTitle(step.tool)}</p>
                    {#if command(step)}<pre class="command">{command(step)}</pre>{/if}
                    <div class="choices">
                      <button class="deny" onclick={() => hud.answer(false)}>
                        {t.deny} <kbd>{t.denyHint}</kbd>
                      </button>
                      <button class="allow" onclick={() => hud.answer(true)}>
                        {t.allow} <kbd>{t.allowHint}</kbd>
                      </button>
                    </div>
                  </div>
                {:else if step.state === "denied"}
                  <p class="note">{t.denied}</p>
                {:else if step.state === "error" && step.note}
                  <p class="note">{step.note}</p>
                {/if}
              </li>
            {/each}
          </ol>
        {/if}
      {/each}

      {#if turn.status === "running" && turn.retryAt}
        <p class="waiting">{t.geminiBusy(Math.max(1, Math.ceil((turn.retryAt - clock) / 1000)))}</p>
      {/if}

      {#if turn.status === "cancelled"}
        <p class="end">{t.cancelled}</p>
      {:else if turn.status === "failed" || turn.status === "limit"}
        <p class="end fault">{turn.message}</p>
      {/if}
      {#if turn.result && turn.result.steps > 0}
        <p class="cost">
          {runSummary(
            turn.result.steps,
            turn.result.usage.input + turn.result.usage.output + turn.result.usage.thoughts,
            turn.result.usage.cached,
            turn.result.cost,
          )}
        </p>
      {/if}
    </article>
  {/each}
</div>

<style>
  .timeline {
    display: flex;
    flex-direction: column;
    gap: 22px;
    padding: 4px 26px 18px 30px;
  }

  .request {
    margin: 0 0 10px;
    font: 700 15px/1.45 var(--ui);
    color: var(--paper);
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }
  .older .request {
    color: var(--mist);
    font-weight: 400;
  }

  /* The spine: Halo's actions in order. */
  .trace {
    list-style: none;
    margin: 0 0 12px;
    padding: 0 0 0 18px;
    border-left: 1px solid var(--line);
  }
  .step {
    position: relative;
    padding: 3px 0;
  }
  .node {
    position: absolute;
    left: -22px;
    top: 9px;
    width: 7px;
    height: 7px;
    border-radius: 50%;
    background: var(--cyan-dim);
  }
  .step[data-state="running"] .node {
    background: var(--cyan);
    box-shadow: 0 0 0 0 var(--cyan);
    animation: beat 1.1s ease-out infinite;
  }
  .step[data-state="waiting"] .node {
    background: var(--amber);
    animation: beat-amber 1.4s ease-out infinite;
  }
  .step[data-state="error"] .node {
    background: var(--fault);
  }
  .step[data-state="denied"] .node {
    background: transparent;
    border: 1px solid var(--amber);
  }
  @keyframes beat {
    to {
      box-shadow: 0 0 0 7px transparent;
    }
  }
  @keyframes beat-amber {
    from {
      box-shadow: 0 0 0 0 var(--amber);
    }
    to {
      box-shadow: 0 0 0 8px transparent;
    }
  }

  .line {
    display: flex;
    gap: 10px;
    align-items: baseline;
    font: 400 13px/1.5 var(--ui);
    min-width: 0;
  }
  .tool {
    color: var(--paper);
    flex: none;
  }
  .what {
    color: var(--mist);
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .time {
    flex: none;
    color: var(--mist);
    font-variant-numeric: tabular-nums;
  }
  .note {
    margin: 2px 0 0;
    font: 400 12.5px/1.45 var(--ui);
    color: var(--fault);
    overflow-wrap: anywhere;
  }
  .step[data-state="denied"] .note {
    color: var(--amber);
  }

  /* The one full-width interruption: Halo needs a yes or no. */
  .approval {
    margin: 8px 0 6px -40px;
    padding: 12px 14px 12px 40px;
    border-radius: 12px;
    background: var(--amber-wash);
    border: 1px solid var(--amber-line);
  }
  .ask {
    margin: 0 0 8px;
    font: 700 13.5px/1.4 var(--ui);
    color: var(--amber);
  }
  .command {
    margin: 0 0 10px;
    padding: 8px 10px;
    border-radius: 8px;
    background: var(--ink);
    color: var(--paper);
    font: 400 12.5px/1.5 var(--mono);
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    max-height: 160px;
    overflow: auto;
  }
  .choices {
    display: flex;
    gap: 10px;
    justify-content: flex-end;
  }
  .choices button {
    font: 700 13px var(--ui);
    border-radius: 8px;
    padding: 7px 12px;
    cursor: pointer;
    border: 1px solid transparent;
  }
  .deny {
    background: transparent;
    color: var(--paper);
    border-color: var(--line-strong);
  }
  .allow {
    background: var(--amber);
    color: var(--ink);
  }
  kbd {
    font: 400 11px var(--ui);
    opacity: 0.7;
    margin-left: 6px;
  }

  /* Halo's answer: set for reading. */
  .answer {
    font: 400 14px/1.6 var(--read);
    color: var(--paper);
    max-width: 62ch;
    overflow-wrap: anywhere;
  }
  .answer :global(p) {
    margin: 0 0 0.7em;
  }
  .answer :global(:last-child) {
    margin-bottom: 0;
  }
  .answer :global(ul),
  .answer :global(ol) {
    margin: 0 0 0.7em;
    padding-left: 1.3em;
  }
  .answer :global(li) {
    margin: 0.15em 0;
  }
  .answer :global(code) {
    font: 400 12.5px var(--mono);
    background: var(--ink-2);
    padding: 1px 4px;
    border-radius: 4px;
  }
  .answer :global(pre) {
    background: var(--ink-2);
    padding: 10px 12px;
    border-radius: 8px;
    overflow: auto;
  }
  .answer :global(pre code) {
    background: none;
    padding: 0;
  }
  .answer :global(a) {
    color: var(--cyan);
  }
  .answer :global(table) {
    border-collapse: collapse;
    margin: 0 0 0.7em;
    font-variant-numeric: tabular-nums;
  }
  .answer :global(th),
  .answer :global(td) {
    border-bottom: 1px solid var(--line);
    padding: 4px 12px 4px 0;
    text-align: left;
  }
  .answer :global(h1),
  .answer :global(h2),
  .answer :global(h3) {
    font: 700 14px/1.4 var(--ui);
    margin: 0.9em 0 0.4em;
  }
  .streaming > :global(:last-child)::after {
    content: "";
    display: inline-block;
    width: 7px;
    height: 1em;
    margin-left: 2px;
    vertical-align: text-bottom;
    background: var(--cyan);
    animation: caret 1s steps(2) infinite;
  }
  @keyframes caret {
    50% {
      opacity: 0;
    }
  }

  .waiting,
  .end,
  .cost {
    margin: 10px 0 0;
    font: 400 12px/1.5 var(--ui);
    color: var(--mist);
  }
  .waiting {
    color: var(--amber);
  }
  .fault {
    color: var(--fault);
  }

  @media (prefers-reduced-motion: reduce) {
    .step .node,
    .streaming > :global(:last-child)::after {
      animation: none !important;
    }
  }
</style>
