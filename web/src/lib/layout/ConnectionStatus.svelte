<script lang="ts">
  // Connection status — the top of the LOGS pane: each link from the
  // radio to this tab, with its state in words (moved off the toolbar,
  // where three bare dots said little and took space).

  import { colour, healthNow, healthRows, verb } from './health.svelte';

  let rows = $derived(healthRows(healthNow()));
</script>

<section class="border-b border-slate-800 px-2 py-1.5" aria-label="Connection status">
  <div
    class="mb-1 text-[10px] font-semibold uppercase tracking-wider text-[color:var(--color-muted)]"
  >
    Connection
  </div>
  <ul class="grid grid-cols-2 gap-x-3 gap-y-0.5 text-[11px]">
    {#each rows as r (r.key)}
      <li class="flex items-center gap-1.5" title="{r.label}: {verb(r.state)}">
        <span class="dot" style:background-color={colour(r.state)}></span>
        <span class="text-slate-300">{r.label}</span>
        <span class="ml-auto text-[color:var(--color-muted)]">{verb(r.state)}</span>
      </li>
    {/each}
  </ul>
</section>

<style>
  .dot {
    display: inline-block;
    width: 0.55rem;
    height: 0.55rem;
    flex: none;
    border-radius: 9999px;
    box-shadow: 0 0 0 1px rgba(255, 255, 255, 0.05);
  }
</style>
