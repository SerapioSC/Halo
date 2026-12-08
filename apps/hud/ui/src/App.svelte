<script lang="ts">
  import { getCurrentWindow } from "@tauri-apps/api/window";
  import { onMount, tick } from "svelte";

  import { api, on } from "./lib/api";
  import KeySetup from "./lib/KeySetup.svelte";
  import Orb from "./lib/Orb.svelte";
  import { hud } from "./lib/store.svelte";
  import { t, toolName, usd } from "./lib/text";
  import Timeline from "./lib/Timeline.svelte";

  let draft = $state("");
  let input: HTMLTextAreaElement | undefined = $state();
  let panel: HTMLElement | undefined = $state();
  let scroller: HTMLElement | undefined = $state();
  let content: HTMLElement | undefined = $state();

  const needsKey = $derived(hud.status.connected && hud.key !== null && !hud.key.configured);

  const statusLine = $derived.by(() => {
    if (!hud.status.connected) return hud.connecting ? t.connecting : t.offline;
    switch (hud.activity.state) {
      case "approval":
        return t.waitingApproval;
      case "acting":
        return hud.activity.step ? `${toolName(hud.activity.step.tool)}: ${hud.activity.step.summary}` : t.thinking;
      case "thinking":
        return t.thinking;
      case "writing":
        return t.writing;
      default:
        return "";
    }
  });

  onMount(() => {
    void hud.start();
    void on.shown(() => void tick().then(() => input?.focus()));
  });

  // Tell Rust whether Halo is working, so a hidden HUD does not exit mid-run.
  $effect(() => {
    void api.busy(hud.busy);
  });

  // The window follows the panel's natural height (the timeline scrolls past the screen's limit).
  $effect(() => {
    if (!panel || !content || !scroller || hud.mode !== "panel") return;
    let frame = 0;
    let last = 0;
    const measure = () => {
      cancelAnimationFrame(frame);
      frame = requestAnimationFrame(() => {
        if (!panel || !scroller || !content) return;
        // Header, borders and footer; plus the scroller's top padding, the content, and the
        // window's 10 px margin on each side.
        const chrome = panel.offsetHeight - scroller.clientHeight;
        const wanted = Math.ceil(chrome + 14 + content.offsetHeight + 20);
        if (Math.abs(wanted - last) >= 1) {
          last = wanted;
          void api.fit(wanted);
        }
      });
    };
    const observer = new ResizeObserver(measure);
    observer.observe(panel);
    observer.observe(content);
    measure();
    return () => {
      observer.disconnect();
      cancelAnimationFrame(frame);
    };
  });

  function grow() {
    if (!input) return;
    input.style.height = "auto";
    input.style.height = `${Math.min(input.scrollHeight, 132)}px`;
  }

  async function submit(text = draft) {
    if (await hud.send(text)) {
      draft = "";
      await tick();
      grow();
      scroller?.scrollTo({ top: 0 });
    }
  }

  function onInputKey(event: KeyboardEvent) {
    if (event.key === "Enter" && !event.shiftKey && !event.ctrlKey && !event.isComposing) {
      event.preventDefault();
      void submit();
    }
  }

  function onKey(event: KeyboardEvent) {
    if (hud.mode !== "panel") return;
    if (event.key === "Escape") {
      event.preventDefault();
      if (hud.approval) void hud.answer(false);
      else if (draft) draft = "";
      else void hud.dismiss();
    } else if (event.key === "Enter" && event.ctrlKey && hud.approval) {
      event.preventDefault();
      void hud.answer(true);
    } else if (event.ctrlKey && event.key.toLowerCase() === "n") {
      event.preventDefault();
      hud.newConversation();
      input?.focus();
    } else if (event.ctrlKey && event.key === ".") {
      event.preventDefault();
      void hud.stop();
    }
  }

  // The mini orb: a click opens the panel, a drag moves it (and Halo remembers where).
  let press: { x: number; y: number } | null = null;
  function miniDown(event: PointerEvent) {
    if (event.button === 0) press = { x: event.screenX, y: event.screenY };
  }
  async function miniMove(event: PointerEvent) {
    if (!press || Math.hypot(event.screenX - press.x, event.screenY - press.y) < 4) return;
    press = null;
    await getCurrentWindow().startDragging();
    await api.miniMoved();
  }
  function miniUp() {
    if (press) void api.panel();
    press = null;
  }

  function noMenu(event: MouseEvent) {
    const target = event.target as HTMLElement;
    if (!target.closest("textarea, input")) event.preventDefault();
  }
</script>

<svelte:window onkeydown={onKey} oncontextmenu={noMenu} />

{#if hud.mode === "mini"}
  <button
    class="mini"
    aria-label={t.openPanel}
    title={t.openPanel}
    onpointerdown={miniDown}
    onpointermove={miniMove}
    onpointerup={miniUp}
    oncontextmenu={() => api.hide()}
  >
    <Orb phase={hud.orb} size={96} />
  </button>
{:else}
  <main class="panel" bind:this={panel}>
    <header class="bar">
      <Orb phase={hud.orb} size={64} />
      <div class="field">
        <!-- svelte-ignore a11y_autofocus -->
        <textarea
          bind:this={input}
          bind:value={draft}
          oninput={grow}
          onkeydown={onInputKey}
          rows="1"
          placeholder={t.placeholder}
          aria-label={t.placeholder}
          disabled={!hud.status.connected || needsKey}
          autofocus
        ></textarea>
        {#if statusLine || hud.busy}
          <div class="status">
            <span class="line" class:alert={hud.activity.state === "approval"}>{statusLine}</span>
            {#if hud.busy}
              <button class="stop" onclick={() => hud.stop()} title={t.stopHint}>{t.stop}</button>
            {/if}
          </div>
        {/if}
      </div>
      <nav class="actions">
        <button onclick={() => (hud.newConversation(), input?.focus())} title={t.newConversationHint} aria-label={t.newConversation}>
          <svg viewBox="0 0 16 16" aria-hidden="true"><path d="M8 3v10M3 8h10" /></svg>
        </button>
        <button onclick={() => api.mini()} title={t.toCorner} aria-label={t.toCorner}>
          <svg viewBox="0 0 16 16" aria-hidden="true"><path d="M4 4l8 8M12 6.5V12H6.5" /></svg>
        </button>
        <button onclick={() => api.hide()} title={t.close} aria-label={t.close}>
          <svg viewBox="0 0 16 16" aria-hidden="true"><path d="M4 4l8 8M12 4l-8 8" /></svg>
        </button>
      </nav>
    </header>

    <div class="scroll" bind:this={scroller}>
      <div bind:this={content}>
        {#if !hud.status.connected && !hud.connecting}
          <section class="offline">
            {#if hud.status.error}<p>{hud.status.error}</p>{/if}
            <button onclick={() => api.startDaemon()}>{t.startHalo}</button>
          </section>
        {:else if needsKey}
          <KeySetup />
        {:else if hud.turns.length > 0}
          <Timeline turns={hud.turns} />
        {:else if hud.status.connected}
          <ul class="examples" aria-label={t.emptyTitle}>
            {#each t.examples as example (example)}
              <li><button onclick={() => submit(example)}>{example}</button></li>
            {/each}
          </ul>
        {/if}
        {#if hud.notice}<p class="notice" role="alert">{hud.notice}</p>{/if}
      </div>
    </div>

    {#if hud.cost}
      <footer>
        <span>{t.today(usd(hud.cost.today_usd), usd(hud.cost.max_per_day_usd))}</span>
        <span>{hud.cost.model}</span>
      </footer>
    {/if}
  </main>
{/if}

<style>
  .panel {
    margin: 10px;
    max-height: calc(100vh - 20px);
    display: flex;
    flex-direction: column;
    background: var(--panel);
    border: 1px solid var(--line);
    border-radius: 18px;
    box-shadow:
      0 0 0 1px rgba(0, 0, 0, 0.5),
      0 6px 10px rgba(0, 0, 0, 0.35);
    overflow: hidden;
    animation: bloom 0.18s ease-out;
  }
  @keyframes bloom {
    from {
      opacity: 0;
      transform: translateY(-6px) scale(0.985);
    }
  }

  .bar {
    display: flex;
    align-items: flex-start;
    gap: 14px;
    padding: 14px 14px 10px 16px;
    flex: none;
  }
  .field {
    flex: 1;
    min-width: 0;
    min-height: 64px;
    display: flex;
    flex-direction: column;
    justify-content: center;
  }
  textarea {
    display: block;
    width: 100%;
    resize: none;
    border: none;
    background: transparent;
    color: var(--paper);
    font: 400 19px/1.35 var(--ui);
    padding: 0;
    outline: none;
    caret-color: var(--cyan);
    max-height: 132px;
  }
  textarea::placeholder {
    color: var(--mist);
    opacity: 0.75;
  }
  textarea:disabled {
    opacity: 0.5;
  }
  .status {
    display: flex;
    align-items: center;
    gap: 10px;
    min-height: 22px;
    margin-top: 4px;
  }
  .line {
    flex: 1;
    min-width: 0;
    font: 400 12.5px/1.5 var(--ui);
    color: var(--cyan);
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .line.alert {
    color: var(--amber);
  }
  .stop {
    flex: none;
    font: 700 12px var(--ui);
    color: var(--paper);
    background: transparent;
    border: 1px solid var(--line-strong);
    border-radius: 6px;
    padding: 2px 10px;
    cursor: pointer;
  }

  .actions {
    display: flex;
    gap: 2px;
    flex: none;
  }
  .actions button {
    width: 30px;
    height: 30px;
    border-radius: 8px;
    border: none;
    background: transparent;
    color: var(--mist);
    cursor: pointer;
    display: grid;
    place-items: center;
  }
  .actions button:hover {
    color: var(--paper);
    background: var(--ink-2);
  }
  .actions svg {
    width: 15px;
    height: 15px;
    fill: none;
    stroke: currentColor;
    stroke-width: 1.5;
    stroke-linecap: round;
    stroke-linejoin: round;
  }

  .scroll {
    flex: 1 1 auto;
    min-height: 0;
    overflow-y: auto;
    border-top: 1px solid var(--line);
    padding-top: 14px;
  }

  .examples {
    list-style: none;
    margin: 0;
    padding: 0 26px 14px 94px;
  }
  .examples button {
    background: none;
    border: none;
    padding: 5px 0;
    color: var(--mist);
    font: 400 13.5px/1.4 var(--ui);
    text-align: left;
    cursor: pointer;
  }
  .examples button:hover {
    color: var(--paper);
  }

  .offline {
    padding: 0 26px 16px 94px;
    font: 400 13px/1.5 var(--ui);
    color: var(--mist);
  }
  .offline p {
    margin: 0 0 10px;
    overflow-wrap: anywhere;
  }
  .offline button {
    background: var(--cyan);
    color: var(--ink);
    border: none;
    border-radius: 8px;
    padding: 7px 14px;
    font: 700 13px var(--ui);
    cursor: pointer;
  }

  .notice {
    margin: 0 26px 14px 30px;
    font: 400 12.5px/1.5 var(--ui);
    color: var(--fault);
    overflow-wrap: anywhere;
  }

  footer {
    flex: none;
    display: flex;
    justify-content: space-between;
    gap: 16px;
    padding: 8px 18px 10px 30px;
    border-top: 1px solid var(--line);
    font: 400 11.5px/1.4 var(--ui);
    color: var(--mist);
    font-variant-numeric: tabular-nums;
  }

  .mini {
    width: 100vw;
    height: 100vh;
    display: grid;
    place-items: center;
    background: transparent;
    border: none;
    padding: 0;
    border-radius: 50%;
    cursor: pointer;
  }

  button:focus-visible,
  textarea:focus-visible {
    outline: 2px solid var(--cyan);
    outline-offset: 2px;
  }
  textarea:focus-visible {
    outline: none;
  }

  @media (prefers-reduced-motion: reduce) {
    .panel {
      animation: none;
    }
  }
</style>
