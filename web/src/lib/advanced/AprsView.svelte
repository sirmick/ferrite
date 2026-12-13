<script lang="ts">
  // Advanced view for APRS — the station map over a live packet console
  // (status / messages / raw frames), in the main pane. The station list
  // is its own right-pane view (AprsListView); selection (callsign) is
  // shared through the store.

  import { aprs } from '$lib/aprs/store.svelte';
  import StationMap from '$lib/viz/StationMap.svelte';
  import TextConsole from '$lib/viz/TextConsole.svelte';
  import Split from '$lib/layout/Split.svelte';

  // APRS frames come from the always-connected decoder mirror (kind
  // `aprs`) — no per-view WS attach.

  function onReset(): void {
    aprs.reset();
  }

  let positioned = $derived(aprs.mapStations.length);
</script>

<div class="flex h-full w-full min-h-0 flex-col bg-[color:var(--color-bg)]">
  <header class="panel-head">
    <span>
      <span class="rounded-sm bg-sky-900/50 px-1 font-mono text-sky-300">APRS</span>
      <span class="ml-2 text-[color:var(--color-muted)]">
        {aprs.stations.length} stations · {positioned} positioned
      </span>
    </span>
    <button
      type="button"
      class="rounded border border-slate-700 px-1.5 py-0 text-[10px] leading-none normal-case text-slate-300 hover:border-slate-500 hover:text-slate-100 disabled:opacity-40"
      disabled={aprs.stations.length === 0 && aprs.lines.length === 0}
      title="Clear stations + console (otherwise persists across view toggles)"
      onclick={onReset}
    >
      Reset
    </button>
  </header>

  <div class="min-h-0 flex-1">
    <Split direction="column" defaultFraction={0.7} storageKey="ferrite.split.advanced-aprs-main">
      {#snippet a()}
        <div class="h-full min-h-0">
          <StationMap
            stations={aprs.mapStations}
            trails={aprs.trails}
            selectedId={aprs.selected}
            onselect={(id) => (aprs.selected = id)}
            storageKey="ferrite.map.aprs"
          />
        </div>
      {/snippet}
      {#snippet b()}
        <div class="flex h-full min-h-0 flex-col border-t border-slate-800">
          <div
            class="px-2 py-0.5 text-[10px] uppercase tracking-wide text-[color:var(--color-muted)]"
          >
            Packet console
          </div>
          <div class="min-h-0 flex-1">
            <TextConsole lines={aprs.lines} placeholder="no packets yet…" />
          </div>
        </div>
      {/snippet}
    </Split>
  </div>
</div>

<style></style>
