<script lang="ts" module>
  import type { Component } from 'svelte';

  export interface PaneBarItem {
    id: string;
    label: string;
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    icon: Component<any>;
    /** A live count (aircraft, stations, …) — shown as a pill. */
    badge?: number | null;
    title?: string;
  }
</script>

<script lang="ts">
  // A captioned segmented icon bar — the visible, discoverable way to
  // switch what a pane shows (and the radio mode). One button per option
  // the active preset offers, so the bar itself says what's available:
  // a new decoder view appears as a new icon, with a count once data
  // arrives. The active option always shows its label; the rest show
  // theirs on wide screens and as a tooltip.

  interface Props {
    caption: string;
    items: PaneBarItem[];
    selected: string;
    disabled?: boolean;
    onpick: (id: string) => void;
  }
  let { caption, items, selected, disabled = false, onpick }: Props = $props();
</script>

<div class="flex items-center gap-1" class:opacity-50={disabled}>
  <span class="text-[9px] font-semibold uppercase tracking-wider text-[color:var(--color-muted)]">
    {caption}
  </span>
  <div
    class="flex overflow-hidden rounded border border-slate-600"
    role="radiogroup"
    aria-label={caption}
  >
    {#each items as it (it.id)}
      {@const Icon = it.icon}
      {@const on = it.id === selected}
      <button
        type="button"
        role="radio"
        aria-checked={on}
        class="relative flex items-center gap-1 border-r border-slate-700 px-2 py-0.5 text-[11px] text-slate-300 last:border-r-0 hover:bg-slate-700 disabled:opacity-50"
        class:bar-on={on}
        title={it.title ?? it.label}
        aria-label={it.label}
        {disabled}
        onclick={() => onpick(it.id)}
      >
        <Icon size={15} stroke={1.75} />
        <span class:hidden={!on} class="lg:inline">{it.label}</span>
        {#if it.badge}
          <span
            class="rounded-full bg-sky-700/70 px-1 font-mono text-[9px] leading-tight text-sky-100"
          >
            {it.badge > 999 ? '999+' : it.badge}
          </span>
        {/if}
      </button>
    {/each}
  </div>
</div>

<style>
  .bar-on {
    background: rgba(125, 211, 252, 0.15);
    color: #f1f5f9;
    box-shadow: inset 0 -2px 0 rgb(56 189 248);
  }
</style>
