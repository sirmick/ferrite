// Pipeline health, shared by the LOGS Connection widget and the LOGS tab
// dot: is the input source moving samples, and are the server and
// browser schedulers reporting (flowdiag freshness)?

import { pipeline } from '$lib/pipeline.svelte';
import { flow } from '$lib/logs/flowStore.svelte';

export type DotState = 'ok' | 'stale' | 'down' | 'idle';

const FRESH_MS = 2_000;
const STALE_MS = 5_000;

function freshness(side: 'node' | 'browser', now: number): DotState {
  if (pipeline.status !== 'running') return 'idle';
  const at = side === 'node' ? flow.node?.lastUpdate : flow.browser?.lastUpdate;
  if (!at) return 'down';
  const dt = now - at;
  if (dt < FRESH_MS) return 'ok';
  if (dt < STALE_MS) return 'stale';
  return 'down';
}

function sourceHealth(now: number): DotState {
  if (pipeline.status !== 'running') return 'idle';
  const node = flow.node;
  if (!node || now - node.lastUpdate > STALE_MS) return 'down';
  return node.blocks.some((b) => b.outputs.some((p) => p.sps > 0)) ? 'ok' : 'stale';
}

function socket(): DotState {
  return pipeline.wsStatus === 'open' ? 'ok' : pipeline.status === 'running' ? 'down' : 'idle';
}

export interface HealthRow {
  key: string;
  label: string;
  state: DotState;
}

/** Every link, in signal order. */
export function healthRows(now: number): HealthRow[] {
  return [
    { key: 'source', label: 'Input source', state: sourceHealth(now) },
    { key: 'node', label: 'Server scheduler', state: freshness('node', now) },
    { key: 'browser', label: 'Browser scheduler', state: freshness('browser', now) },
    { key: 'ws', label: 'WebSocket', state: socket() },
  ];
}

const RANK: Record<DotState, number> = { idle: 0, ok: 1, stale: 2, down: 3 };

/** The worst state across the links. */
export function worstOf(rows: HealthRow[]): DotState {
  return rows.reduce<DotState>((w, r) => (RANK[r.state] > RANK[w] ? r.state : w), 'idle');
}

export function colour(s: DotState): string {
  switch (s) {
    case 'ok':
      return '#34d399'; // emerald
    case 'stale':
      return '#facc15'; // amber
    case 'down':
      return '#f87171'; // rose
    default:
      return '#475569'; // slate-600
  }
}

export function verb(s: DotState): string {
  switch (s) {
    case 'ok':
      return 'healthy';
    case 'stale':
      return 'stalled';
    case 'down':
      return 'no signal';
    default:
      return 'idle (not running)';
  }
}

/** A 2 Hz clock for freshness checks; `$state`-backed. */
let nowS = $state(Date.now());
let ticking = false;
export function healthNow(): number {
  if (!ticking && typeof window !== 'undefined') {
    ticking = true;
    setInterval(() => (nowS = Date.now()), 500);
  }
  return nowS;
}
