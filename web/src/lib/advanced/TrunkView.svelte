<script lang="ts">
  // Trunk following — the right-pane companion to the waterfall in the
  // trunk mode. Who's talking on the system right now, and what was said
  // lately, from the `trunk` decoder kind (P25Trunk):
  //
  //   P25 BEE00·5E4 · site 1-2 · NAC 5E2
  //   ON AIR
  //   ┃ EMS DISP ← 13200417   770.83125 S1   CLEAR   0:06
  //   ┃ 7 SJPD 1 ← 13200017   770.55625 S2   ENC     0:02
  //   RECENT
  //   ┃ 12:04:31 EMS DISP  6.5 s  voice 4.2 s  ▶
  //
  // Talkgroup names (hover: number, agency, description) come from the
  // operator's RadioReference export, stamped on by the daemon.
  //
  // The left rule is the talkgroup's colour (first-seen order, shared
  // with every view in the tab). Clear calls that were recorded play
  // from the daemon (`/api/trunk/audio/<file>`).

  import { decoders } from '$lib/decoders/store.svelte';
  import { resetJournal } from '$lib/decoders/journal';
  import { groupColour } from '$lib/transcript/palette';
  import { foldTrunk, mhz, type Call } from '$lib/trunk/calls';

  let picture = $derived(foldTrunk(decoders.kind('trunk').recent));
  let sys = $derived(picture.system);

  // A one-second tick for the on-air timers.
  let now = $state(Date.now());
  $effect(() => {
    const id = setInterval(() => (now = Date.now()), 1000);
    return () => clearInterval(id);
  });

  const clock = (s: number) =>
    `${Math.floor(s / 60)}:${String(Math.floor(s % 60)).padStart(2, '0')}`;
  const hms = (ms: number) => new Date(ms).toLocaleTimeString([], { hour12: false });

  const tgTitle = (c: Call) =>
    [`${c.kind === 'private' ? 'unit' : 'TG'} ${c.tg}`, c.about].filter(Boolean).join(' — ');

  /** Priority chip: P1 / P2 (tier 3 has none), LOCK for a lockout. */
  function prio(c: Call): { text: string; cls: string } | null {
    if (c.lockout) return { text: 'LOCK', cls: 'bg-slate-800 text-slate-400' };
    if (c.tier === 1) return { text: 'P1', cls: 'bg-amber-900/60 text-amber-300' };
    if (c.tier === 2) return { text: 'P2', cls: 'bg-sky-900/60 text-sky-300' };
    return null;
  }

  function badge(c: Call): { text: string; cls: string } {
    if (c.enc === true) return { text: 'ENC', cls: 'text-rose-400' };
    if (c.enc === false || c.voice === 'clear') return { text: 'CLEAR', cls: 'text-emerald-400' };
    return { text: '—', cls: 'text-slate-500' };
  }

  let playing: { key: string; audio: HTMLAudioElement } | null = $state(null);
  function play(c: Call): void {
    if (!c.file) return;
    playing?.audio.pause();
    const key = `${c.key}/${c.endedMs}`;
    if (playing?.key === key) {
      playing = null;
      return;
    }
    const audio = new Audio(`/api/trunk/audio/${encodeURIComponent(c.file)}`);
    audio.onended = () => (playing = null);
    void audio.play();
    playing = { key, audio };
  }
</script>

<div
  class="flex h-full w-full min-h-0 flex-col border-l border-slate-800 bg-[color:var(--color-bg)]"
>
  <header class="panel-head">
    <span class="min-w-0 truncate">
      <span class="rounded-sm bg-sky-900/50 px-1 font-mono text-sky-300">Trunk</span>
      {#if sys}
        <span class="ml-2 font-mono text-[color:var(--color-muted)]" title={sys.text}>
          P25 {sys.wacn ?? '?'}·{sys.sysid ?? '?'} · site {sys.rfss ?? '?'}-{sys.site ??
            '?'}{sys.site_name ? ` ${sys.site_name}` : ''} · NAC {sys.nac ?? '?'}
        </span>
      {:else}
        <span class="ml-2 text-[color:var(--color-muted)]">waiting for the control channel…</span>
      {/if}
    </span>
    <button
      type="button"
      class="rounded border border-slate-700 px-1.5 py-0 text-[10px] leading-none normal-case text-slate-300 hover:border-slate-500 hover:text-slate-100 disabled:opacity-40"
      disabled={picture.recent.length === 0 && picture.onAir.length === 0}
      title="Clear the call log"
      onclick={() => resetJournal('trunk')}>Reset</button
    >
  </header>

  <div class="min-h-0 flex-1 overflow-y-auto py-1 font-mono text-[11px] leading-snug">
    <div class="px-2 pb-0.5 pt-1 text-[10px] uppercase tracking-wide text-slate-500">
      On air · {picture.onAir.length}
    </div>
    {#each picture.onAir as c (c.key)}
      {@const b = badge(c)}
      {@const pr = prio(c)}
      <div
        class="flex gap-2 border-l-[3px] px-2 py-px text-slate-200"
        style:border-color={groupColour(String(c.tg))}
      >
        <span class="w-8 shrink-0 text-center"
          >{#if pr}<span class="rounded-sm px-1 text-[9px] {pr.cls}">{pr.text}</span>{/if}</span
        >
        <span
          class="w-32 shrink-0 truncate"
          style:color={groupColour(String(c.tg))}
          title={tgTitle(c)}
        >
          {c.kind === 'private' ? `unit ${c.tg}` : (c.name ?? `TG ${c.tg}`)}
        </span>
        <span class="min-w-0 flex-1 truncate text-slate-400" title="source unit">
          ← {c.src ?? '?'}
        </span>
        <span class="shrink-0 text-slate-500">{mhz(c.freqHz)}{c.slot ? ` S${c.slot}` : ''}</span>
        <span class="w-10 shrink-0 text-right {b.cls}">{c.emergency ? 'EMRG' : b.text}</span>
        <span class="w-9 shrink-0 text-right text-slate-400"
          >{clock(Math.max(0, (now - c.startedMs) / 1000))}</span
        >
      </div>
    {:else}
      <div class="px-2 py-px text-slate-600">no calls in progress</div>
    {/each}

    <div class="px-2 pb-0.5 pt-2 text-[10px] uppercase tracking-wide text-slate-500">
      Recent · {picture.recent.length}
    </div>
    {#each picture.recent as c (`${c.key}/${c.endedMs}`)}
      {@const b = badge(c)}
      {@const pr = prio(c)}
      <div
        class="flex gap-2 border-l-[3px] px-2 py-px"
        class:text-slate-300={c.voice === 'clear'}
        class:text-slate-500={c.voice !== 'clear'}
        style:border-color={groupColour(String(c.tg))}
      >
        <span class="shrink-0 text-slate-600">{hms(c.endedMs ?? c.startedMs)}</span>
        <span class="w-8 shrink-0 text-center"
          >{#if pr}<span class="rounded-sm px-1 text-[9px] {pr.cls}">{pr.text}</span>{/if}</span
        >
        <span
          class="w-32 shrink-0 truncate"
          style:color={groupColour(String(c.tg))}
          title={tgTitle(c)}>{c.name ?? `TG ${c.tg}`}</span
        >
        <span class="min-w-0 flex-1 truncate">{c.durationS?.toFixed(1) ?? '?'} s</span>
        <span class="w-10 shrink-0 text-right {b.cls}">{b.text}</span>
        {#if c.file}
          <button
            type="button"
            class="w-5 shrink-0 text-sky-300 hover:text-sky-100"
            title={`play ${c.voicedS ?? '?'} s of speech`}
            onclick={() => play(c)}>{playing?.key === `${c.key}/${c.endedMs}` ? '■' : '▶'}</button
          >
        {:else}
          <span class="w-5 shrink-0"></span>
        {/if}
      </div>
    {:else}
      <div class="px-2 py-px text-slate-600">no calls yet</div>
    {/each}
  </div>
</div>
