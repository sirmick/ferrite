<script lang="ts">
  // APRS station list — the right-pane companion to the APRS map.
  // Selection (callsign) is shared through the store with the map.

  import { aprs, type AprsStation } from '$lib/aprs/store.svelte';
  import DecodeTable from '$lib/viz/DecodeTable.svelte';

  // When it was last heard: time today, date + time before that.
  const heard = (ms: number) => {
    const d = new Date(ms);
    const today = new Date().toDateString() === d.toDateString();
    return today
      ? d.toLocaleTimeString([], { hour12: false })
      : d.toLocaleString([], {
          month: 'short',
          day: 'numeric',
          hour: '2-digit',
          minute: '2-digit',
          hour12: false,
        });
  };
  // A station's APRS history, map and raw packets.
  const aprsFi = (s: AprsStation) => `https://aprs.fi/#!call=a%2F${encodeURIComponent(s.id)}`;
  const columns = [
    { key: 'id' as const, label: 'Station', href: aprsFi },
    {
      key: 'seenMs' as const,
      label: 'Heard',
      numeric: true,
      format: (s: AprsStation) => heard(s.seenMs),
    },
    { key: 'kind' as const, label: 'Type' },
    {
      key: 'text' as const,
      label: 'Comment / text',
      format: (s: AprsStation) => s.name ?? s.text ?? '',
    },
    { key: 'msgs' as const, label: 'n', numeric: true, format: (s: AprsStation) => `${s.msgs}` },
  ];
  // Position and path live in the row tooltip (they rarely need a column).
  const rowTitle = (s: AprsStation) =>
    [
      s.lat !== null && s.lon !== null ? `${s.lat.toFixed(4)}, ${s.lon.toFixed(4)}` : 'no position',
      s.path ? `via ${s.path}` : '',
    ]
      .filter(Boolean)
      .join(' · ');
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
      defaultSort={{ key: 'seenMs', dir: 'desc' }}
      {rowTitle}
      placeholder="listening for APRS… (144.39 NA / 144.80 EU)"
    />
  </div>
</div>
