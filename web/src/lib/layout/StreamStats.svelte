<script lang="ts">
  // Display-stream stats — the top of the FLOW pane (moved off the
  // toolbar): FFT frames per second (the display pipeline is alive) and
  // total WebSocket bytes per second (IQ, audio, control — every
  // multiplexed stream), as 1 Hz rolling rates.

  import { pipeline } from '$lib/pipeline.svelte';

  let frameRate = $state(0);
  let wsBwBps = $state(0);

  $effect(() => {
    const c = pipeline.client;
    const fftSid = pipeline.uiSinks.fft?.stream_id;
    if (!c || fftSid === undefined) {
      frameRate = 0;
      wsBwBps = 0;
      return;
    }
    let frames = 0;
    let windowStart = performance.now();
    let lastBytes = c.bytesReceived;
    const unsub = c.subscribe(fftSid, () => {
      frames += 1;
    });
    const timer = setInterval(() => {
      const now = performance.now();
      const dt = (now - windowStart) / 1000;
      const bytesNow = c.bytesReceived;
      frameRate = dt > 0 ? frames / dt : 0;
      wsBwBps = dt > 0 ? Math.max(0, bytesNow - lastBytes) / dt : 0;
      frames = 0;
      lastBytes = bytesNow;
      windowStart = now;
    }, 1000);
    return () => {
      clearInterval(timer);
      unsub();
    };
  });

  function fmtBw(bps: number): string {
    if (bps >= 1e6) return `${(bps / 1e6).toFixed(1)} MB/s`;
    if (bps >= 1e3) return `${(bps / 1e3).toFixed(1)} kB/s`;
    return `${Math.round(bps)} B/s`;
  }
</script>

<section class="border-b border-slate-800 px-2 py-1.5" aria-label="Display stream">
  <div
    class="mb-1 text-[10px] font-semibold uppercase tracking-wider text-[color:var(--color-muted)]"
  >
    Display stream
  </div>
  <div class="flex gap-4 font-mono text-[11px] text-slate-300">
    <span title="FFT frames per second reaching this tab">
      {pipeline.wsStatus === 'open' ? frameRate.toFixed(1) : '—'} fps
    </span>
    <span title="All WebSocket traffic into this tab">
      {pipeline.wsStatus === 'open' ? fmtBw(wsBwBps) : '—'}
    </span>
  </div>
</section>
