<script lang="ts">
  // Advanced view shared by FT8 / FT4 / WSPR — the station map, in the
  // main pane. The decode list is its own side-pane view (Ft8ListView);
  // selection (callsign) is shared through the store, so clicking a row
  // highlights its station here and clicking a station highlights its
  // latest row there. The map never recentres on selection.

  import { clientControls } from '$lib/control/clientStore.svelte';
  import { ft8 } from '$lib/ft8/store.svelte';
  import StationMap, { type MapStation } from '$lib/viz/StationMap.svelte';

  // Spots come from the always-connected decoder mirror (kinds `ft8` +
  // `wspr`, unioned in the store) — no per-view WS attach.

  // Operator QTH grid comes from client settings, not the stream.
  $effect(() => {
    ft8.setHomeGrid(clientControls.get('client.station.grid'));
  });

  // The only thing that clears the long-lived log. Also drops the
  // current selection so the now-empty table/map aren't left
  // referencing a vanished callsign.
  function onReset(): void {
    ft8.reset();
  }

  // Mode is per-session (one preset); WSPR vs FT8/FT4 labels the header.
  let mode = $derived(ft8.decodes.at(-1)?.t ?? 'ft8');

  // Home marker rides alongside the decoded stations.
  let mapStations = $derived.by<MapStation[]>(() => {
    const h = ft8.home;
    const base = ft8.stations;
    return h
      ? [...base, { id: '__home__', call: h.call, lat: h.lat, lon: h.lon, kind: 'home' as const }]
      : base;
  });

  let modeLabel = $derived(mode.toUpperCase());
</script>

<div class="flex h-full w-full min-h-0 flex-col bg-[color:var(--color-bg)]">
  <header class="panel-head">
    <span>
      <span class="rounded-sm bg-sky-900/50 px-1 font-mono text-sky-300">{modeLabel}</span>
      <span class="ml-2 text-[color:var(--color-muted)]">
        {ft8.decodes.length} decodes · {ft8.stations.length - ft8.heardOf} heard · {ft8.heardOf}
        heard-of
      </span>
    </span>
    <span class="flex items-center gap-2">
      {#if !ft8.home}
        <span
          class="text-[10px] text-[color:var(--color-muted)]"
          title="Set your Maidenhead grid in settings to draw contact lines from your QTH"
        >
          no home grid — set <code>client.station.grid</code>
        </span>
      {/if}
      <button
        type="button"
        class="rounded border border-slate-700 px-1.5 py-0 text-[10px] leading-none normal-case text-slate-300 hover:border-slate-500 hover:text-slate-100 disabled:opacity-40"
        disabled={ft8.decodes.length === 0}
        title="Clear the decode log + station map (the log otherwise persists across view toggles and ft8/ft4/wspr switches)"
        onclick={onReset}
      >
        Reset
      </button>
    </span>
  </header>

  <div class="relative min-h-0 flex-1">
    <!-- What the marks mean: heard directly vs only known as the other
         end of a QSO (placed by callsign prefix, approximate). -->
    <div
      class="pointer-events-none absolute bottom-2 left-2 z-10 flex flex-col gap-0.5 rounded bg-slate-950/80 px-2 py-1 text-[10px] text-slate-300"
    >
      <span><span class="mr-1 inline-block h-2 w-2 rounded-full bg-sky-400"></span>heard</span>
      <span
        ><span class="mr-1 inline-block h-2 w-2 rounded-full border border-amber-400"
        ></span>heard-of (prefix, approx.)</span
      >
      <span><span class="mr-1 inline-block h-0.5 w-3 bg-blue-500 align-middle"></span>our path</span
      >
      <span
        ><span class="mr-1 inline-block h-0.5 w-3 bg-emerald-400 align-middle"></span>QSO, both
        heard</span
      >
      <span
        ><span class="mr-1 inline-block w-3 border-t border-dashed border-amber-400 align-middle"
        ></span>QSO with someone we didn't hear</span
      >
    </div>
    <StationMap
      stations={mapStations}
      links={ft8.links}
      selectedId={ft8.selectedCall}
      onselect={(id) => (ft8.selectedCall = id)}
      storageKey="ferrite.map.ft8"
      defaultView={{ center: [0, 25], zoom: 1.2 }}
      autoFitDefault={false}
    />
  </div>
</div>

<style></style>
