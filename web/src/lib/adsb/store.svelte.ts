// ADS-B view store — now a thin adapter over the decoder mirror.
//
// `AdsbDemod`/aircraft_spot emit a ~1 Hz per-aircraft snapshot
// (aircraft_spot.rs), wired to `ui:adsb` → the server `DecoderStore`
// (kind `adsb`, Upsert-by-ICAO which also keeps a capped frame log in
// `recent`), mirrored over the event bus. This keeps the original
// surface: `aircraft` (table), `stations` (map markers), `trails` (recent
// flight paths). Staleness pruning runs locally off each record's
// timestamp (the server's TTL expiry lands in P4).

import { decoders } from '$lib/decoders/store.svelte';
import type { MapStation, MapTrail } from '$lib/viz/StationMap.svelte';

export interface Aircraft {
  id: string;
  flight: string;
  lat: number | null;
  lon: number | null;
  alt: number;
  gs: number;
  trk: number;
  msgs: number;
  age: number;
  seenMs: number;
}

interface AdsbRec {
  icao?: string;
  flight?: string;
  lat?: number;
  lon?: number;
  alt?: number;
  gs?: number;
  trk?: number;
  msgs?: number;
  age?: number;
  /** Server-accumulated position track (last 20 `[lon,lat]` fixes). */
  track?: [number, number][];
}

// Drop an aircraft absent from the snapshot this long.
const STALE_MS = 60_000;

const aircraftD = $derived.by<Aircraft[]>(() => {
  const now = Date.now();
  return Object.values(decoders.kind('adsb').current)
    .filter((r) => now - r.at_ms < STALE_MS)
    .map((r) => {
      const o = r.data as AdsbRec;
      return {
        id: o.icao ?? r.key ?? '',
        flight: typeof o.flight === 'string' ? o.flight : '',
        lat: typeof o.lat === 'number' ? o.lat : null,
        lon: typeof o.lon === 'number' ? o.lon : null,
        alt: typeof o.alt === 'number' ? o.alt : 0,
        gs: typeof o.gs === 'number' ? o.gs : 0,
        trk: typeof o.trk === 'number' ? o.trk : 0,
        msgs: typeof o.msgs === 'number' ? o.msgs : 0,
        age: typeof o.age === 'number' ? o.age : 0,
        seenMs: r.at_ms,
      };
    });
});

const stationsD = $derived.by<MapStation[]>(() =>
  aircraftD
    .filter((a) => a.lat !== null && a.lon !== null)
    .map((a) => ({
      id: a.id,
      call: a.flight || a.id,
      lat: a.lat as number,
      lon: a.lon as number,
      kind: 'aircraft' as const,
      heading: a.trk,
    })),
);

// Flight paths — read straight off the server-accumulated `track` the
// store folds into each aircraft's current record (last 20 `[lon,lat]`
// fixes, dedup + cap done server-side). One source of truth shared by
// every browser tab + MCP; survives reloads.
const trailsD = $derived.by<MapTrail[]>(() => {
  const out: MapTrail[] = [];
  for (const r of Object.values(decoders.kind('adsb').current)) {
    const o = r.data as AdsbRec;
    const id = o.icao ?? r.key;
    if (!id || !Array.isArray(o.track) || o.track.length < 2) continue;
    out.push({ id, path: o.track });
  }
  return out;
});

// Selection (ICAO / callsign), shared by the map (main pane) and the
// list (right pane) so picking either highlights the other.
let selectedS = $state<string | null>(null);

export const adsb = {
  get selected(): string | null {
    return selectedS;
  },
  set selected(id: string | null) {
    selectedS = id;
  },
  get aircraft(): Aircraft[] {
    return aircraftD;
  },
  get stations(): MapStation[] {
    return stationsD;
  },
  get trails(): MapTrail[] {
    return trailsD;
  },
  attach(_client?: unknown, _streamId?: unknown): void {},
  detach(): void {},
  reset(): void {
    selectedS = null;
    void fetch('/api/state/adsb/reset', { method: 'POST' }).catch(() => {});
  },
};
