// Pure fold of the `trunk` decoder kind (P25Trunk records) into what the
// trunk calls pane shows: the system identity, calls on air now, and
// recent calls. The kind also carries the voice helpers' own dsd-fme
// records (`t: "dsd"`); only the tracker's (`t: "trunk"`) count.

export interface TrunkRecord {
  t?: string;
  event?: string;
  wacn?: string;
  sysid?: string;
  nac?: string;
  rfss?: number;
  site?: number;
  tg?: number;
  src?: number;
  ch?: string;
  freq_hz?: number;
  slot?: number;
  enc?: boolean;
  emergency?: boolean;
  kind?: string;
  duration_s?: number;
  voice?: 'clear' | 'encrypted' | 'unverified';
  voiced_s?: number;
  path?: string;
  text?: string;
  /** Names from the operator's RadioReference export (server `trs`). */
  tg_name?: string;
  tg_desc?: string;
  tg_tag?: string;
  tg_group?: string;
  /** Listed encrypted in the directory. */
  tg_enc?: boolean;
  site_name?: string;
  /** Priority tier from the follower's rules: 0 emergency, 1, 2, 3 (all
   *  else); `lockout` = recorded, never played. */
  tier?: number;
  lockout?: boolean;
  /** dsd-fme's own system report (`t: 'dsd'`, `event: 'system'`). */
  system?: { sysid?: string; rfss?: number; site_id?: number };
}

/** A store record (`data` is the block's JSON, untyped on the wire). */
export interface Seen {
  seq: number;
  at_ms: number;
  data: unknown;
}

export interface Call {
  key: string;
  tg: number;
  /** Alpha tag (`SJFD Dispatch`) and `agency · description`, when the
   * directory knows the talkgroup. */
  name?: string;
  about?: string;
  tier?: number;
  lockout: boolean;
  src?: number;
  freqHz?: number;
  /** 1-based TDMA slot, for display. */
  slot?: number;
  kind: string;
  /** `true` encrypted, `false` known clear, `undefined` not known yet. */
  enc?: boolean;
  emergency: boolean;
  startedMs: number;
  endedMs?: number;
  durationS?: number;
  voice?: TrunkRecord['voice'];
  voicedS?: number;
  /** Bare WAV file name, for `/api/trunk/audio/<file>`. */
  file?: string;
}

export interface TrunkPicture {
  system?: TrunkRecord;
  onAir: Call[];
  recent: Call[];
  /** Talkgroups seen encrypted at least once. */
  encTalkgroups: Set<number>;
}

const callKey = (d: TrunkRecord) => `${d.tg}/${d.ch ?? ''}`;

function base(d: TrunkRecord, atMs: number): Call {
  return {
    key: callKey(d),
    tg: d.tg ?? 0,
    name: d.tg_name,
    about: [d.tg_group, d.tg_desc, d.tg_tag].filter(Boolean).join(' · ') || undefined,
    tier: d.tier,
    lockout: d.lockout === true,
    src: d.src,
    freqHz: d.freq_hz,
    slot: d.slot === undefined ? undefined : d.slot + 1,
    kind: d.kind ?? 'group',
    enc: d.enc ?? (d.tg_enc ? true : undefined),
    emergency: d.emergency === true,
    startedMs: atMs,
  };
}

/** `recentMax` most recent ended calls, newest first. */
export function foldTrunk(records: ReadonlyArray<Seen>, recentMax = 50): TrunkPicture {
  let system: TrunkRecord | undefined;
  // dsd-fme (the voice helper) also reports the system it hears — a
  // fallback until the native control-channel decoder's own `system`
  // record is in view.
  let dsdSystem: TrunkRecord | undefined;
  const live = new Map<string, Call>();
  const ended: Call[] = [];
  const encTalkgroups = new Set<number>();
  for (const r of records) {
    const d = (r.data ?? {}) as TrunkRecord;
    if (d.t === 'dsd' && d.event === 'system') {
      const s = d.system;
      dsdSystem = {
        t: 'trunk',
        event: 'system',
        sysid: s?.sysid,
        rfss: s?.rfss,
        site: s?.site_id,
        text: d.text,
      };
      continue;
    }
    if (d.t !== 'trunk') continue;
    if (d.enc === true && d.tg !== undefined) encTalkgroups.add(d.tg);
    switch (d.event) {
      case 'system':
        system = d;
        break;
      case 'call':
        live.set(callKey(d), base(d, r.at_ms));
        break;
      case 'end': {
        const k = callKey(d);
        const start = live.get(k);
        live.delete(k);
        ended.push({
          ...(start ?? base(d, r.at_ms - (d.duration_s ?? 0) * 1000)),
          src: d.src ?? start?.src,
          enc: d.enc ?? start?.enc,
          endedMs: r.at_ms,
          durationS: d.duration_s,
          voice: d.voice,
          voicedS: d.voiced_s,
          file: d.path?.split('/').pop(),
        });
        break;
      }
    }
  }
  const mark = (c: Call): Call =>
    c.enc === undefined && encTalkgroups.has(c.tg) ? { ...c, enc: true } : c;
  return {
    system: system ?? dsdSystem,
    onAir: [...live.values()].map(mark).sort((a, b) => a.startedMs - b.startedMs),
    recent: ended.slice(-recentMax).reverse().map(mark),
    encTalkgroups,
  };
}

/** `770.83125` (MHz, 5 decimals) or `?`. */
export function mhz(hz: number | undefined): string {
  return hz === undefined ? '?' : (hz / 1e6).toFixed(5);
}

/** Priority chip: P1 / P2 (tier 3 has none; emergency is its own badge),
 *  LOCK for a lockout. */
export function prioChip(
  tier: number | undefined,
  lockout: boolean,
): { text: string; cls: string } | null {
  if (lockout) return { text: 'LOCK', cls: 'bg-slate-800 text-slate-400' };
  if (tier === 1) return { text: 'P1', cls: 'bg-amber-900/60 text-amber-300' };
  if (tier === 2) return { text: 'P2', cls: 'bg-sky-900/60 text-sky-300' };
  return null;
}

/** One `trunk_text` record (server call_transcribe: a recorded clear
 *  call, transcribed whole by the offline model). */
export interface CallText {
  speech_quality?: {
    label: 'empty' | 'fragment' | 'review' | 'candidate';
    reasons: string[];
    words: number;
    verified: false;
  };
  t?: string;
  file?: string;
  tg?: number;
  tg_name?: string;
  tg_desc?: string;
  tg_tag?: string;
  tg_group?: string;
  tier?: number;
  lockout?: boolean;
  emergency?: boolean;
  duration_s?: number;
  voiced_s?: number;
  started_ms?: number;
  ended_ms?: number;
  text?: string;
}

/** Transcripts newest first; `query` (case-insensitive) keeps those whose
 *  text, talkgroup name, agency or number contain it. */
export function filterTexts(records: ReadonlyArray<Seen>, query: string): CallText[] {
  const q = query.trim().toLowerCase();
  const out: CallText[] = [];
  for (let i = records.length - 1; i >= 0; i--) {
    const d = (records[i].data ?? {}) as CallText;
    if (d.t !== 'trunk_text') continue;
    if (q) {
      const hay = [d.text, d.tg_name, d.tg_group, d.tg_desc, String(d.tg ?? '')]
        .join(' ')
        .toLowerCase();
      if (!hay.includes(q)) continue;
    }
    out.push(d);
  }
  return out;
}
