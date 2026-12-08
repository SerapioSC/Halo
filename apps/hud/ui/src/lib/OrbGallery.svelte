<!-- Dev only (`?scene=orbs`): every state of the orb, large, to judge the shader. -->
<script lang="ts">
  import Orb, { type OrbState } from "./Orb.svelte";

  const states: OrbState[] = ["idle", "thinking", "writing", "acting", "approval", "error", "offline"];
</script>

<div class="gallery">
  {#each states as phase (phase)}
    <figure>
      <Orb {phase} size={180} />
      <figcaption>{phase}</figcaption>
    </figure>
  {/each}
</div>

<style>
  .gallery {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
    padding: 12px;
    background: var(--ink);
    min-height: 100%;
    box-sizing: border-box;
  }
  figure {
    margin: 0;
    text-align: center;
    color: var(--mist);
    font: 400 12px var(--ui);
  }
</style>
