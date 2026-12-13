<script lang="ts">
  // Trunk transcript — the main-pane reading view for trunk following:
  // every recorded clear call, transcribed whole by the daemon's offline
  // model (Parakeet, the `trunk_text` kind), newest first:
  //
  //   19:16:27  P1  SJFD Dispatch   11.1 s ▶
  //             Engine from San Jose, your call is a Charlie response for a
  //             female patient with difficulty breathing…
  //
  // Overlapping calls are transcribed separately, so each keeps its own
  // line. The filter matches the text, talkgroup name, agency or number.

  import { decoders } from '$lib/decoders/store.svelte';
  import { resetJournal } from '$lib/decoders/journal';
  import { groupColour } from '$lib/transcript/palette';
  import { filterTexts, prioChip, type CallText } from '$lib/trunk/calls';

  let query = $state('');
  let calls = $derived(filterTexts(decoders.kind('trunk_text').recent, query));

  const hms = (ms: number | undefined) =>
    ms === undefined ? '' : new Date(ms).toLocaleTimeString([], { hour12: false });
  const about = (c: CallText) =>
    [`TG ${c.tg}`, c.tg_group, c.tg_desc, c.tg_tag].filter(Boolean).join(' — ');

  let playing: { file: string; audio: HTMLAudioElement } | null = $state(null);
  function play(c: CallText): void {
    if (!c.file) return;
    playing?.audio.pause();
    if (playing?.file === c.file) {
      playing = null;
      return;
    }
    const audio = new Audio(`/api/trunk/audio/${encodeURIComponent(c.file)}`);
    audio.onended = () => (playing = null);
    void audio.play();
    playing = { file: c.file, audio };
  }
</script>

<div class="flex h-full w-full min-h-0 flex-col bg-[color:var(--color-bg)]">
  <header class="panel-head gap-2">
    <span class="shrink-0 rounded-sm bg-sky-900/50 px-1 font-mono text-sky-300"
      >Trunk transcript</span
    >
    <input
      class="min-w-0 flex-1 rounded border border-slate-700 bg-slate-900 px-1.5 py-0 text-[11px] normal-case text-slate-200 placeholder:text-slate-600"
      placeholder="filter: words, talkgroup, agency…"
      bind:value={query}
    />
    <span class="shrink-0 text-[10px] text-[color:var(--color-muted)]">{calls.length}</span>
    <button
      type="button"
      class="rounded border border-slate-700 px-1.5 py-0 text-[10px] leading-none normal-case text-slate-300 hover:border-slate-500 hover:text-slate-100 disabled:opacity-40"
      disabled={calls.length === 0}
      title="Clear the transcripts"
      onclick={() => resetJournal('trunk_text')}>Reset</button
    >
  </header>

  <div class="min-h-0 flex-1 overflow-y-auto py-1 text-[12px] leading-snug">
    {#each calls as c (c.file ?? `${c.tg}/${c.ended_ms}`)}
      {@const pr = prioChip(c.tier, c.lockout === true)}
      <div class="border-l-[3px] px-2 py-1" style:border-color={groupColour(String(c.tg))}>
        <div class="flex items-center gap-2 font-mono text-[11px]">
          <span class="shrink-0 text-slate-500">{hms(c.started_ms ?? c.ended_ms)}</span>
          {#if c.speech_quality}
            <span
              class="shrink-0 text-[10px] text-slate-400"
              title={['Unverified speech recognition', ...c.speech_quality.reasons].join(' · ')}
              >{c.speech_quality.label}</span
            >
          {/if}
          {#if c.emergency}
            <span class="rounded-sm bg-rose-900/70 px-1 text-[9px] text-rose-200">EMRG</span>
          {:else if pr}
            <span class="rounded-sm px-1 text-[9px] {pr.cls}">{pr.text}</span>
          {/if}
          <span class="min-w-0 truncate" style:color={groupColour(String(c.tg))} title={about(c)}
            >{c.tg_name ?? `TG ${c.tg}`}</span
          >
          <span class="shrink-0 text-slate-600">{c.duration_s?.toFixed(1) ?? '?'} s</span>
          {#if c.file}
            <button
              type="button"
              class="shrink-0 text-sky-300 hover:text-sky-100"
              title="play the call"
              onclick={() => play(c)}>{playing?.file === c.file ? '■' : '▶'}</button
            >
          {/if}
        </div>
        {#if c.text}
          <div class="pl-[4.5rem] text-slate-200">{c.text}</div>
        {:else}
          <div class="pl-[4.5rem] text-slate-600 italic">(no words recognised)</div>
        {/if}
      </div>
    {:else}
      <div class="px-2 py-1 text-slate-600">
        {query
          ? 'no transcript matches'
          : 'no calls transcribed yet — clear calls appear here a moment after they end'}
      </div>
    {/each}
  </div>
</div>
