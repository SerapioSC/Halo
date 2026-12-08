<script lang="ts">
  import { api } from "./api";
  import { hud } from "./store.svelte";
  import { t } from "./text";

  const KEY_PAGE = "https://aistudio.google.com/apikey";
  let key = $state("");
  let saving = $state(false);

  async function save(event: SubmitEvent) {
    event.preventDefault();
    if (!key.trim() || saving) return;
    saving = true;
    if (await hud.saveKey(key)) key = "";
    saving = false;
  }
</script>

<section class="setup">
  <h2>{t.keyTitle}</h2>
  <p>{t.keyBody}</p>
  <button class="link" type="button" onclick={() => api.openUrl(KEY_PAGE)}>{t.keyGet}</button>
  <form onsubmit={save}>
    <!-- svelte-ignore a11y_autofocus -->
    <input
      type="password"
      bind:value={key}
      placeholder={t.keyPlaceholder}
      autocomplete="off"
      spellcheck="false"
      aria-label={t.keyPlaceholder}
      autofocus
    />
    <button type="submit" disabled={!key.trim() || saving}>{t.keySave}</button>
  </form>
</section>

<style>
  .setup {
    padding: 6px 26px 18px 30px;
  }
  h2 {
    margin: 0 0 6px;
    font: 700 15px/1.4 var(--ui);
    color: var(--paper);
  }
  p {
    margin: 0 0 10px;
    font: 400 13.5px/1.55 var(--read);
    color: var(--mist);
    max-width: 60ch;
  }
  .link {
    background: none;
    border: none;
    padding: 0;
    margin-bottom: 14px;
    color: var(--cyan);
    font: 400 13px var(--ui);
    text-decoration: underline;
    text-underline-offset: 3px;
    cursor: pointer;
  }
  form {
    display: flex;
    gap: 10px;
  }
  input {
    flex: 1;
    min-width: 0;
    background: var(--ink-2);
    border: 1px solid var(--line);
    border-radius: 8px;
    padding: 9px 12px;
    color: var(--paper);
    font: 400 13px var(--mono);
  }
  input:focus {
    outline: none;
    border-color: var(--cyan);
  }
  form button {
    background: var(--cyan);
    color: var(--ink);
    border: none;
    border-radius: 8px;
    padding: 0 14px;
    font: 700 13px var(--ui);
    cursor: pointer;
  }
  form button:disabled {
    opacity: 0.4;
    cursor: default;
  }
</style>
