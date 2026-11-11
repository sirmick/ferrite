// Trunk following over REST: the trunked-system directory (the
// operator's RadioReference exports, `GET /api/trunk/systems`) and
// entering a site from it (`POST /api/trunk`).

import { ApiError } from './errors';
import { gridToLatLon } from '$lib/geo/maidenhead';
import type { BandEntry, BandGroup } from '$lib/presets/bands';

export interface DirectorySite {
  rfss: number | null;
  site: number;
  name: string;
  county: string;
  lat: number | null;
  lon: number | null;
  control_hz: number[];
}

export interface DirectorySystem {
  sid: string;
  name: string;
  type: string;
  location: string;
  p25: boolean;
  followable: boolean;
  bound: boolean;
  talkgroups: number;
  talkgroups_enc: number;
  sites: DirectorySite[];
}

export interface Directory {
  bound: string | null;
  systems: DirectorySystem[];
}

export async function fetchDirectory(): Promise<Directory> {
  const r = await fetch('/api/trunk/systems');
  if (!r.ok) throw new ApiError(r.status, `trunk systems failed (${r.status})`);
  return (await r.json()) as Directory;
}

/** Enter (or move) trunk following onto a directory site — its control
 *  channels and a window over its voice channels. Takes the radio. */
export async function followSite(site: string, system: string): Promise<unknown> {
  const r = await fetch('/api/trunk', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ site, system, force: true }),
  });
  if (!r.ok) {
    const text = await r.text();
    throw new ApiError(r.status, `follow ${site} failed (${r.status}): ${text}`);
  }
  return r.json();
}

/** "Silicon Valley Regional Communications System (SVRCS)" → "SVRCS";
 *  "Bay Area Rapid Transit (BART) P25" → "BART"; else the name. */
export function shortSystemName(name: string): string {
  return name.match(/\(([^)]+)\)/)?.[1] ?? name;
}

function km(a: { lat: number; lon: number }, b: { lat: number; lon: number }): number {
  const r = (d: number) => (d * Math.PI) / 180;
  const h =
    Math.sin(r(b.lat - a.lat) / 2) ** 2 +
    Math.cos(r(a.lat)) * Math.cos(r(b.lat)) * Math.sin(r(b.lon - a.lon) / 2) ** 2;
  return 2 * 6371 * Math.asin(Math.sqrt(h));
}

/** Sites farther than this from the station grid are left out (a
 *  statewide system lists 80+). */
export const NEAR_KM = 150;

/** The Bands panel's "Trunked systems" group: one entry per followable
 *  P25 site near the station (all of them without a grid), nearest
 *  first within each system. */
export function trunkBandGroup(dir: Directory, grid: string | null): BandGroup | null {
  const home = grid ? gridToLatLon(grid) : null;
  const entries: BandEntry[] = [];
  for (const sys of dir.systems.filter((s) => s.followable)) {
    const sites = sys.sites
      .filter((s) => s.control_hz.length > 0)
      .map((s) => ({
        s,
        d: home && s.lat !== null && s.lon !== null ? km(home, { lat: s.lat, lon: s.lon }) : null,
      }))
      .filter(({ d }) => d === null || d <= NEAR_KM)
      .sort((a, b) => (a.d ?? 0) - (b.d ?? 0));
    for (const { s } of sites) {
      entries.push({
        label: `${shortSystemName(sys.name || sys.sid)} · ${s.name}`,
        hz: s.control_hz[0],
        mode: 'TRUNK',
        trunk: { system: sys.sid, site: s.name },
      });
    }
  }
  return entries.length ? { name: 'Trunked systems (your directory)', entries } : null;
}
