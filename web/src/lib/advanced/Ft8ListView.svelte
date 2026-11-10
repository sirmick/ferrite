<script lang="ts">
  // FT8 / FT4 / WSPR decode list — the side-pane companion to the
  // station map. Selection (callsign) is shared through the store: a row
  // highlights its station on the map, a station its latest row here.

  import { ft8, type FtDecode } from '$lib/ft8/store.svelte';
  import DecodeTable from '$lib/viz/DecodeTable.svelte';

  // Most-recent row for the selected call drives the table highlight
  // + scroll-into-view (the map is keyed by callsign directly).
  let tableSelId = $derived.by(() => {
    if (!ft8.selectedCall) return null;
    let id: string | null = null;
    for (const d of ft8.decodes) if (d.de === ft8.selectedCall) id = d.id;
    return id;
  });
  function onTableSelect(id: string | null): void {
    ft8.selectedCall = id ? (ft8.decodes.find((d) => d.id === id)?.de ?? null) : null;
  }

  // Mode is per-session (one preset). Derive it from the stream so
  // the columns match (WSPR has power/drift + no DX; FT8/FT4 have a
  // DX call). Default to ft8 until the first decode lands.
  let mode = $derived(ft8.decodes.at(-1)?.t ?? 'ft8');

  // Look a callsign up on QRZ.com (hashed / garbled calls get no link).
  const qrz = (call: string | null) =>
    call && /^[A-Z0-9/]*\d[A-Z0-9/]*$/.test(call) && call.length >= 3
      ? `https://www.qrz.com/db/${encodeURIComponent(call)}`
      : null;
  const hms = (utc: number) => (utc ? new Date(utc * 1000).toISOString().slice(11, 19) : '—');
  const snr = (d: FtDecode) => (d.snr > 0 ? `+${d.snr}` : `${d.snr}`);

  let columns = $derived([
    { key: 'utc' as const, label: 'UTC', numeric: true, format: (d: FtDecode) => hms(d.utc) },
    // Mode + band it was heard on — short, so it fits the side pane.
    {
      key: 'band' as const,
      label: 'Mode',
      format: (d: FtDecode) => `${d.t.toUpperCase()}${d.band ? ` ${d.band}` : ''}`,
    },
    { key: 'snr' as const, label: 'dB', numeric: true, format: snr },
    {
      key: 'dt' as const,
      label: 'DT',
      numeric: true,
      format: (d: FtDecode) => (d.dt === null ? '—' : d.dt.toFixed(1)),
    },
    {
      key: 'freq' as const,
      label: 'Freq',
      numeric: true,
      format: (d: FtDecode) => `${Math.round(d.freq)}`,
    },
    {
      key: 'de' as const,
      label: 'Call',
      format: (d: FtDecode) => d.de || '—',
      href: (d: FtDecode) => qrz(d.de),
    },
    ...(mode === 'wspr'
      ? [
          {
            key: 'pwr' as const,
            label: 'dBm',
            numeric: true,
            format: (d: FtDecode) => (d.pwr === null ? '—' : `${d.pwr}`),
          },
          {
            key: 'drift' as const,
            label: 'Drift',
            numeric: true,
            format: (d: FtDecode) => (d.drift === null ? '—' : `${d.drift}`),
          },
        ]
      : [
          {
            key: 'dx' as const,
            label: 'To',
            format: (d: FtDecode) => d.dx ?? '—',
            href: (d: FtDecode) => qrz(d.dx),
          },
        ]),
    { key: 'msg' as const, label: 'Message', format: (d: FtDecode) => d.msg },
  ]);
</script>

<div
  class="flex h-full w-full min-h-0 flex-col border-l border-slate-800 bg-[color:var(--color-bg)]"
>
  <header class="panel-head">
    <span>
      <span class="rounded-sm bg-sky-900/50 px-1 font-mono text-sky-300">Decodes</span>
      <span class="ml-2 text-[color:var(--color-muted)]">{ft8.decodes.length}</span>
    </span>
  </header>
  <div class="min-h-0 flex-1">
    <DecodeTable
      {columns}
      rows={ft8.decodes}
      selectedId={tableSelId}
      onselect={onTableSelect}
      defaultSort={{ key: 'utc', dir: 'desc' }}
      placeholder="waiting for the next slot…"
    />
  </div>
</div>
