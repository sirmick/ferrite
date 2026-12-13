<script lang="ts">
  // Advanced view for ADS-B — the station map, in the main pane. The
  // aircraft list is its own right-pane view (AdsbListView); selection
  // (ICAO) is shared through the store, coupling the two both ways.

  import { adsb } from '$lib/adsb/store.svelte';
  import StationMap from '$lib/viz/StationMap.svelte';

  // Aircraft come from the always-connected decoder mirror (kind `adsb`)
  // — no per-view WS attach.

  function onReset(): void {
    adsb.reset();
  }

  let positioned = $derived(adsb.stations.length);
</script>

<div class="flex h-full w-full min-h-0 flex-col bg-[color:var(--color-bg)]">
  <header class="panel-head">
    <span>
      <span class="rounded-sm bg-sky-900/50 px-1 font-mono text-sky-300">ADS-B</span>
      <span class="ml-2 text-[color:var(--color-muted)]">
        {adsb.aircraft.length} aircraft · {positioned} positioned
      </span>
    </span>
    <button
      type="button"
      class="rounded border border-slate-700 px-1.5 py-0 text-[10px] leading-none normal-case text-slate-300 hover:border-slate-500 hover:text-slate-100 disabled:opacity-40"
      disabled={adsb.aircraft.length === 0}
      title="Clear the aircraft list + tracks (otherwise persists across view toggles)"
      onclick={onReset}
    >
      Reset
    </button>
  </header>

  <div class="min-h-0 flex-1">
    <StationMap
      stations={adsb.stations}
      trails={adsb.trails}
      selectedId={adsb.selected}
      onselect={(id) => (adsb.selected = id)}
      storageKey="ferrite.map.adsb"
    />
  </div>
</div>

<style></style>
