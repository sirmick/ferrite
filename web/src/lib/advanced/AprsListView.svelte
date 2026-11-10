<script lang="ts">
  // APRS station list — the right-pane companion to the APRS map.
  // Selection (callsign) is shared through the store with the map.

  import { aprs, type AprsStation } from '$lib/aprs/store.svelte';
  import DecodeTable from '$lib/viz/DecodeTable.svelte';

  const fix = (v: number | null) => (v === null ? '—' : v.toFixed(3));
  const columns = [
    { key: 'id' as const, label: 'Station' },
    { key: 'kind' as const, label: 'Type' },
    { key: 'lat' as const, label: 'Lat', numeric: true, format: (s: AprsStation) => fix(s.lat) },
    { key: 'lon' as const, label: 'Lon', numeric: true, format: (s: AprsStation) => fix(s.lon) },
    {
      key: 'text' as const,
      label: 'Comment / text',
      format: (s: AprsStation) => s.name ?? s.text ?? '',
    },
    { key: 'msgs' as const, label: 'n', numeric: true, format: (s: AprsStation) => `${s.msgs}` },
  ];
</script>

<div
  class="flex h-full w-full min-h-0 flex-col border-l border-slate-800 bg-[color:var(--color-bg)]"
>
  <header class="panel-head">
    <span>
      <span class="rounded-sm bg-sky-900/50 px-1 font-mono text-sky-300">Stations</span>
      <span class="ml-2 text-[color:var(--color-muted)]">{aprs.stations.length}</span>
    </span>
  </header>
  <div class="min-h-0 flex-1">
    <DecodeTable
      {columns}
      rows={aprs.stations}
      selectedId={aprs.selected}
      onselect={(id) => (aprs.selected = id)}
      defaultSort={{ key: 'msgs', dir: 'desc' }}
      placeholder="listening for APRS… (144.39 NA / 144.80 EU)"
    />
  </div>
</div>
