<script lang="ts">
  // ADS-B aircraft list — the right-pane companion to the ADS-B map.
  // Selection (ICAO) is shared through the store, so a row and the map
  // triangle highlight each other across panes.

  import { adsb, type Aircraft } from '$lib/adsb/store.svelte';
  import DecodeTable from '$lib/viz/DecodeTable.svelte';

  const columns = [
    {
      key: 'flight' as const,
      label: 'Flight',
      format: (a: Aircraft) => a.flight || '—',
      // FlightAware tracks by flight ident (the ADS-B callsign, e.g.
      // UAL123). Only link when we actually have one.
      href: (a: Aircraft) =>
        a.flight.trim()
          ? `https://www.flightaware.com/live/flight/${encodeURIComponent(a.flight.trim())}`
          : null,
    },
    {
      key: 'id' as const,
      label: 'ICAO',
      // Look up the airframe (registration, type, photos) by its 24-bit
      // ICAO hex address.
      href: (a: Aircraft) =>
        a.id ? `https://www.planespotters.net/hex/${encodeURIComponent(a.id.toUpperCase())}` : null,
    },
    {
      key: 'alt' as const,
      label: 'Alt ft',
      numeric: true,
      format: (a: Aircraft) => (a.alt ? a.alt.toLocaleString() : '—'),
    },
    {
      key: 'gs' as const,
      label: 'GS kt',
      numeric: true,
      format: (a: Aircraft) => (a.gs ? `${a.gs}` : '—'),
    },
    {
      key: 'trk' as const,
      label: 'Trk',
      numeric: true,
      format: (a: Aircraft) => (a.lat === null ? '—' : `${a.trk}°`),
    },
    { key: 'msgs' as const, label: 'Msgs', numeric: true, format: (a: Aircraft) => `${a.msgs}` },
    { key: 'age' as const, label: 'Age', numeric: true, format: (a: Aircraft) => `${a.age}s` },
  ];
</script>

<div
  class="flex h-full w-full min-h-0 flex-col border-l border-slate-800 bg-[color:var(--color-bg)]"
>
  <header class="panel-head">
    <span>
      <span class="rounded-sm bg-sky-900/50 px-1 font-mono text-sky-300">Aircraft</span>
      <span class="ml-2 text-[color:var(--color-muted)]">{adsb.aircraft.length}</span>
    </span>
  </header>
  <div class="min-h-0 flex-1">
    <DecodeTable
      {columns}
      rows={adsb.aircraft}
      selectedId={adsb.selected}
      onselect={(id) => (adsb.selected = id)}
      defaultSort={{ key: 'alt', dir: 'desc' }}
      placeholder="listening for aircraft… (needs line-of-sight + 1090 MHz)"
    />
  </div>
</div>
