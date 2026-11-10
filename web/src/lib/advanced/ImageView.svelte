<script lang="ts">
  // Decoded pictures (WEFAX charts; SSTV later) — the left-pane content
  // for image presets. Each chart is one `image` record (keyed by id,
  // start / phased / progress / end folded together); its PNG is written
  // by the decoder under <captures>/images/<mode>/ and fetched from
  // `/api/images/<mode>/<file>`, re-fetched as it grows.
  //
  // Display corrections, applied on a canvas (the PNG on disk stays as
  // received; "Download" saves the corrected view):
  //   • rotate — 90° steps (NOAA sends some charts sideways)
  //   • skew   — px of horizontal drift per 100 rows (residual slant)
  //   • shift  — horizontal phase, wrapping (a mis-locked left edge)

  import { decoders } from '$lib/decoders/store.svelte';

  type Chart = {
    id: string;
    mode: string;
    event: string;
    lines: number;
    width: number;
    path: string | null;
    slant_ppm?: number;
  };

  let charts = $derived(
    Object.values(decoders.kind('image').current)
      .map((r) => r.data as unknown as Chart)
      .filter((c) => c && c.id)
      .sort((a, b) => Number(b.id) - Number(a.id)),
  );

  let pickedId: string | null = $state(null);
  let chart = $derived(charts.find((c) => c.id === pickedId) ?? charts[0] ?? null);

  let rotation = $state(0); // degrees, multiple of 90
  let skew = $state(0); // px per 100 rows
  let shift = $state(0); // px

  let img: HTMLImageElement | null = $state(null);
  let canvas: HTMLCanvasElement | undefined = $state();

  const fileOf = (p: string) => p.split('/').pop() ?? p;
  let url = $derived(
    chart?.path
      ? `/api/images/${encodeURIComponent(chart.mode)}/${encodeURIComponent(fileOf(chart.path))}?v=${chart.lines}`
      : null,
  );

  // (Re)load the PNG whenever its URL changes (a new chart, or more lines).
  $effect(() => {
    if (!url) {
      img = null;
      return;
    }
    const i = new Image();
    i.onload = () => (img = i);
    i.src = url;
  });

  // Paint: per-row shift (phase + skew) with horizontal wrap, then rotate.
  $effect(() => {
    const c = canvas;
    const src = img;
    const rot = ((rotation % 360) + 360) % 360;
    const k = skew;
    const s = shift;
    if (!c || !src) return;
    const w = src.naturalWidth;
    const h = src.naturalHeight;
    const flat = document.createElement('canvas');
    flat.width = w;
    flat.height = h;
    const f = flat.getContext('2d');
    if (!f) return;
    for (let y = 0; y < h; y++) {
      const off = ((Math.round(s + (y * k) / 100) % w) + w) % w;
      // Row y, shifted left by `off` with wrap: two slices.
      f.drawImage(src, off, y, w - off, 1, 0, y, w - off, 1);
      if (off > 0) f.drawImage(src, 0, y, off, 1, w - off, y, off, 1);
    }
    const sideways = rot === 90 || rot === 270;
    c.width = sideways ? h : w;
    c.height = sideways ? w : h;
    const g = c.getContext('2d');
    if (!g) return;
    g.save();
    g.translate(c.width / 2, c.height / 2);
    g.rotate((rot * Math.PI) / 180);
    g.drawImage(flat, -w / 2, -h / 2);
    g.restore();
  });

  function download(): void {
    if (!canvas || !chart) return;
    const a = document.createElement('a');
    a.href = canvas.toDataURL('image/png');
    a.download = `${chart.mode}-${chart.id}-corrected.png`;
    a.click();
  }

  function reset(): void {
    rotation = 0;
    skew = 0;
    shift = 0;
  }

  const when = (id: string) =>
    new Date(Number(id)).toLocaleString([], {
      hour12: false,
      month: 'short',
      day: 'numeric',
      hour: '2-digit',
      minute: '2-digit',
    });
  const status = (c: Chart) =>
    c.event === 'end'
      ? `${c.lines} lines`
      : c.event === 'start'
        ? 'start tone…'
        : c.event === 'phased'
          ? 'phasing…'
          : `painting · ${c.lines}`;
</script>

<div class="flex h-full w-full min-h-0 flex-col bg-[color:var(--color-bg)]">
  <header class="panel-head flex flex-wrap items-center gap-2">
    <span class="rounded-sm bg-sky-900/50 px-1 font-mono text-sky-300">Images</span>
    {#if charts.length}
      <select
        class="rounded bg-slate-800 px-1 text-xs"
        value={chart?.id}
        onchange={(e) => (pickedId = (e.currentTarget as HTMLSelectElement).value)}
      >
        {#each charts as c (c.id)}
          <option value={c.id}>{c.mode} · {when(c.id)} · {status(c)}</option>
        {/each}
      </select>
      <button
        type="button"
        class="rounded border border-slate-700 px-1.5 py-0 text-[10px] leading-none normal-case text-slate-300 hover:border-slate-500 hover:text-slate-100"
        title="Rotate left"
        onclick={() => (rotation -= 90)}>⟲</button
      >
      <button
        type="button"
        class="rounded border border-slate-700 px-1.5 py-0 text-[10px] leading-none normal-case text-slate-300 hover:border-slate-500 hover:text-slate-100"
        title="Rotate right"
        onclick={() => (rotation += 90)}>⟳</button
      >
      <label class="flex items-center gap-1 text-xs" title="Horizontal drift per 100 rows (slant)">
        skew
        <input type="range" min="-60" max="60" step="0.5" bind:value={skew} class="w-28" />
        <span class="w-10 font-mono">{skew}</span>
      </label>
      <label class="flex items-center gap-1 text-xs" title="Horizontal phase (left edge)">
        shift
        <input
          type="range"
          min="0"
          max={chart?.width ?? 1810}
          step="1"
          bind:value={shift}
          class="w-28"
        />
      </label>
      <button
        type="button"
        class="rounded border border-slate-700 px-1.5 py-0 text-[10px] leading-none normal-case text-slate-300 hover:border-slate-500 hover:text-slate-100"
        onclick={reset}>reset</button
      >
      <button
        type="button"
        class="rounded border border-slate-700 px-1.5 py-0 text-[10px] leading-none normal-case text-slate-300 hover:border-slate-500 hover:text-slate-100"
        onclick={download}>download</button
      >
      {#if chart?.slant_ppm}
        <span class="text-xs text-[color:var(--color-muted)]"
          >slant {chart.slant_ppm} ppm (auto)</span
        >
      {/if}
    {:else}
      <span class="text-[color:var(--color-muted)]"
        >no pictures yet — a chart begins with its start tone</span
      >
    {/if}
  </header>
  <div class="min-h-0 flex-1 overflow-auto p-2">
    {#if chart && !chart.path}
      <p class="text-sm text-[color:var(--color-muted)]">{status(chart)}</p>
    {/if}
    <canvas bind:this={canvas} class="max-w-full [image-rendering:pixelated]"></canvas>
  </div>
</div>
