// FT8/FT4/WSPR view store — now a thin adapter over the decoder mirror.
//
// `Ft8Demod` (ft8/ft4 → kind `ft8`) and `WsprDemod` (→ kind `wspr`) emit
// newline-delimited spot records (digital_spot.rs). Both kinds are append
// logs in the server `DecoderStore`, mirrored over the event bus. This
// adapter unions them (the shared view shows all three modes, keyed by
// `t`) and keeps the original surface:
//   - `decodes`  — raw spot rows, newest last, capped (table)
//   - `stations` — latest known position per callsign (map markers)
//   - `links`    — operator-QTH → each heard station (map lines)
// The operator's own grid isn't in the stream — Ft8View feeds it via
// `setHomeGrid` (held module-locally).

import { decoders, type DecoderRecord } from '$lib/decoders/store.svelte';
import { gridToLatLon, type LatLon } from '$lib/geo/maidenhead';
import { locateCall } from '$lib/geo/callsign';

export type FtMode = 'ft8' | 'ft4' | 'wspr';

export interface FtDecode {
  id: string;
  t: FtMode;
  utc: number;
  de: string;
  dx: string | null;
  grid: string | null;
  snr: number;
  dt: number | null;
  freq: number;
  msg: string;
  pwr: number | null;
  drift: number | null;
  /** Amateur band the radio was on (`20m`), '' when unknown. */
  band: string;
}

export interface MapStation {
  id: string;
  call: string;
  lat: number;
  lon: number;
  /** `station` — heard directly; `heardof` — only seen as the other end
   *  of a QSO we heard (placed by callsign prefix, approximate). */
  kind: 'station' | 'heardof';
}
export interface MapLink {
  id: string;
  from: [number, number];
  to: [number, number];
  /** `path` QTH → heard station; `qso` between two heard stations;
   *  `qso-unheard` from a heard station to a partner we didn't hear. */
  kind: 'path' | 'qso' | 'qso-unheard';
}

/** Ham band for an RF frequency, '' outside them. */
export function bandOf(hz: number | undefined): string {
  if (!hz) return '';
  const m = hz / 1e6;
  const bands: Array<[number, number, string]> = [
    [1.8, 2.0, '160m'],
    [3.5, 4.0, '80m'],
    [5.3, 5.41, '60m'],
    [7.0, 7.3, '40m'],
    [10.1, 10.15, '30m'],
    [14.0, 14.35, '20m'],
    [18.068, 18.168, '17m'],
    [21.0, 21.45, '15m'],
    [24.89, 24.99, '12m'],
    [28.0, 29.7, '10m'],
    [50.0, 54.0, '6m'],
    [144.0, 148.0, '2m'],
  ];
  return bands.find(([lo, hi]) => m >= lo && m <= hi)?.[2] ?? '';
}

/** How far back (s, by the newest decode's UTC) QSO lines are drawn. */
const QSO_WINDOW_S = 30 * 60;

const MAX_DECODES = 1500;

let homeGrid = $state<string | null>(null);

function toDecode(r: DecoderRecord): FtDecode | null {
  const o = r.data as Partial<Record<keyof FtDecode, unknown>> & { t?: unknown };
  if (o.t !== 'ft8' && o.t !== 'ft4' && o.t !== 'wspr') return null;
  const de = typeof o.de === 'string' ? o.de : '';
  const utc = typeof o.utc === 'number' ? o.utc : 0;
  const freq = typeof o.freq === 'number' ? o.freq : 0;
  return {
    id: `${utc}:${de}:${freq}#${r.seq}`,
    t: o.t,
    utc,
    de,
    dx: typeof o.dx === 'string' ? o.dx : null,
    grid: typeof o.grid === 'string' ? o.grid : null,
    snr: typeof o.snr === 'number' ? o.snr : 0,
    dt: typeof o.dt === 'number' ? o.dt : null,
    freq,
    msg: typeof o.msg === 'string' ? o.msg : '',
    pwr: typeof o.pwr === 'number' ? o.pwr : null,
    drift: typeof o.drift === 'number' ? o.drift : null,
    band: bandOf(r.ctx?.listen_hz),
  };
}

// Union the ft8 + wspr append logs, ordered by store seq, capped.
const decodesD = $derived.by<FtDecode[]>(() => {
  const rows = [...decoders.kind('ft8').recent, ...decoders.kind('wspr').recent]
    .sort((a, b) => a.seq - b.seq)
    .map(toDecode)
    .filter((d): d is FtDecode => d !== null);
  return rows.length > MAX_DECODES ? rows.slice(rows.length - MAX_DECODES) : rows;
});

// Callsigns we decoded ourselves (the sender of some decode).
const heardD = $derived(new Set(decodesD.map((d) => d.de).filter(Boolean)));

// Best position per heard callsign: its own grid when it sent one, else
// its callsign prefix (approximate).
const heardPosD = $derived.by<Map<string, LatLon>>(() => {
  const grids = new Map<string, string>();
  for (const d of decodesD) if (d.de && d.grid) grids.set(d.de, d.grid);
  const out = new Map<string, LatLon>();
  for (const call of heardD) {
    const g = grids.get(call);
    const p = (g && gridToLatLon(g)) || locateCall(call);
    if (p) out.set(call, p);
  }
  return out;
});

// Recent decodes (QSO lines are only drawn for the last half hour).
const recentD = $derived.by<FtDecode[]>(() => {
  const newest = decodesD.at(-1)?.utc ?? 0;
  return decodesD.filter((d) => newest - d.utc <= QSO_WINDOW_S);
});

// Partners we only know of: the `dx` of a recent decode we never heard.
const heardOfD = $derived.by<Map<string, LatLon>>(() => {
  const out = new Map<string, LatLon>();
  for (const d of recentD) {
    if (!d.dx || heardD.has(d.dx) || out.has(d.dx)) continue;
    const p = locateCall(d.dx);
    if (p) out.set(d.dx, p);
  }
  return out;
});

const stationsD = $derived.by<MapStation[]>(() => [
  ...[...heardPosD].map(([call, p]) => ({
    id: call,
    call,
    lat: p.lat,
    lon: p.lon,
    kind: 'station' as const,
  })),
  ...[...heardOfD].map(([call, p]) => ({
    id: call,
    call,
    lat: p.lat,
    lon: p.lon,
    kind: 'heardof' as const,
  })),
]);

// QSO lines: each heard station → the partner it was working, recent
// decodes only, one line per pair.
const qsoLinksD = $derived.by<MapLink[]>(() => {
  const out = new Map<string, MapLink>();
  for (const d of recentD) {
    if (!d.de || !d.dx) continue;
    const a = heardPosD.get(d.de);
    const heard = heardD.has(d.dx);
    const b = heard ? heardPosD.get(d.dx) : heardOfD.get(d.dx);
    if (!a || !b) continue;
    const key = [d.de, d.dx].sort().join('~');
    if (out.has(key)) continue;
    out.set(key, {
      id: `qso:${key}`,
      from: [a.lon, a.lat],
      to: [b.lon, b.lat],
      kind: heard ? 'qso' : 'qso-unheard',
    });
  }
  return [...out.values()];
});

// Selected callsign, shared by the map (main pane) and the decode list
// (side pane) so picking either highlights the other.
let selectedCallS = $state<string | null>(null);

export const ft8 = {
  get selectedCall(): string | null {
    return selectedCallS;
  },
  set selectedCall(call: string | null) {
    selectedCallS = call;
  },
  get decodes(): FtDecode[] {
    return decodesD;
  },
  get homeGrid(): string | null {
    return homeGrid;
  },
  setHomeGrid(grid: string | null): void {
    homeGrid = grid && grid.trim() ? grid.trim().toUpperCase() : null;
  },
  get home(): (LatLon & { call: string }) | null {
    if (!homeGrid) return null;
    const p = gridToLatLon(homeGrid);
    return p ? { ...p, call: homeGrid } : null;
  },
  get stations(): MapStation[] {
    return stationsD;
  },
  get heardOf(): number {
    return heardOfD.size;
  },
  get links(): MapLink[] {
    const h = this.home;
    const paths: MapLink[] = h
      ? [...heardPosD].map(([call, p]) => ({
          id: `${h.call}-${call}`,
          from: [h.lon, h.lat] as [number, number],
          to: [p.lon, p.lat] as [number, number],
          kind: 'path' as const,
        }))
      : [];
    return [...paths, ...qsoLinksD];
  },

  attach(_client?: unknown, _streamId?: unknown): void {},
  detach(): void {},
  reset(): void {
    selectedCallS = null;
    void fetch('/api/state/ft8/reset', { method: 'POST' }).catch(() => {});
    void fetch('/api/state/wspr/reset', { method: 'POST' }).catch(() => {});
  },
};
