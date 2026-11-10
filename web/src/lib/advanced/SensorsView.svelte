<script lang="ts">
  // rtl_433 sensors — one row per device (latest reading, message count,
  // last heard), the right-pane companion to the rtl_433 journal.

  import { decoders } from '$lib/decoders/store.svelte';
  import DecodeTable from '$lib/viz/DecodeTable.svelte';
  import { foldSensors, type Sensor } from '$lib/rtl433/sensors';

  let rows = $derived(foldSensors(decoders.kind('rtl_433').recent));
  let selected: string | null = $state(null);

  // A one-second tick for the "last heard" ages.
  let now = $state(Date.now());
  $effect(() => {
    const id = setInterval(() => (now = Date.now()), 1000);
    return () => clearInterval(id);
  });
  const ago = (ms: number) => {
    const s = Math.max(0, Math.round((now - ms) / 1000));
    return s < 60 ? `${s}s` : s < 3600 ? `${Math.floor(s / 60)}m` : `${Math.floor(s / 3600)}h`;
  };

  const columns = [
    { key: 'model' as const, label: 'Model' },
    { key: 'dev' as const, label: 'ID' },
    { key: 'channel' as const, label: 'Ch' },
    {
      key: 'tempC' as const,
      label: '°C',
      numeric: true,
      format: (s: Sensor) => (s.tempC === null ? '—' : s.tempC.toFixed(1)),
    },
    {
      key: 'humidity' as const,
      label: 'RH%',
      numeric: true,
      format: (s: Sensor) => (s.humidity === null ? '—' : `${s.humidity}`),
    },
    { key: 'battery' as const, label: 'Batt' },
    { key: 'msgs' as const, label: 'n', numeric: true, format: (s: Sensor) => `${s.msgs}` },
    {
      key: 'lastMs' as const,
      label: 'Heard',
      numeric: true,
      format: (s: Sensor) => ago(s.lastMs),
    },
  ];
</script>

<div
  class="flex h-full w-full min-h-0 flex-col border-l border-slate-800 bg-[color:var(--color-bg)]"
>
  <header class="panel-head">
    <span>
      <span class="rounded-sm bg-sky-900/50 px-1 font-mono text-sky-300">Sensors</span>
      <span class="ml-2 text-[color:var(--color-muted)]">{rows.length}</span>
    </span>
  </header>
  <div class="min-h-0 flex-1">
    <DecodeTable
      {columns}
      {rows}
      selectedId={selected}
      onselect={(id) => (selected = id)}
      defaultSort={{ key: 'lastMs', dir: 'desc' }}
      placeholder="listening for 433 MHz sensors…"
    />
  </div>
</div>
