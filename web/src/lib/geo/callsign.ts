// Approximate location of a callsign from its prefix — for stations we
// only know *of* (a station we heard was working them; FT8 carries the
// sender's grid, never the partner's). Country-level, or call-district
// level for the US / Canada / Japan / Australia, so a map can show where
// the other end of a QSO roughly is. Never shown as if it were a fix.

import type { LatLon } from './maidenhead';

// US call districts (the digit), centre of each.
const US: Record<string, LatLon> = {
  '1': { lat: 42.8, lon: -71.8 }, // New England
  '2': { lat: 41.5, lon: -74.5 }, // NY / NJ
  '3': { lat: 40.3, lon: -77.5 }, // PA / MD / DE / DC
  '4': { lat: 33.5, lon: -84.0 }, // Southeast
  '5': { lat: 32.5, lon: -96.5 }, // TX / OK / LA / AR / MS / NM
  '6': { lat: 36.5, lon: -119.5 }, // California
  '7': { lat: 44.0, lon: -114.0 }, // Northwest / Mountain
  '8': { lat: 40.5, lon: -82.5 }, // MI / OH / WV
  '9': { lat: 41.5, lon: -88.5 }, // IL / IN / WI
  '0': { lat: 41.5, lon: -97.5 }, // Central plains
};
const CA: Record<string, LatLon> = {
  '1': { lat: 45.5, lon: -63.5 }, // Maritimes
  '2': { lat: 46.8, lon: -71.2 }, // Quebec
  '3': { lat: 44.5, lon: -79.5 }, // Ontario
  '4': { lat: 50.0, lon: -97.5 }, // Manitoba
  '5': { lat: 52.0, lon: -106.5 }, // Saskatchewan
  '6': { lat: 52.5, lon: -114.0 }, // Alberta
  '7': { lat: 50.5, lon: -122.5 }, // British Columbia
  '8': { lat: 64.0, lon: -120.0 }, // Territories
  '9': { lat: 46.0, lon: -66.0 }, // New Brunswick
  '0': { lat: 48.5, lon: -56.0 }, // Newfoundland
};
const JA: Record<string, LatLon> = {
  '1': { lat: 35.7, lon: 139.7 },
  '2': { lat: 35.2, lon: 137.0 },
  '3': { lat: 34.7, lon: 135.5 },
  '4': { lat: 34.4, lon: 132.5 },
  '5': { lat: 33.8, lon: 133.5 },
  '6': { lat: 33.0, lon: 130.8 },
  '7': { lat: 39.5, lon: 140.5 },
  '8': { lat: 43.1, lon: 141.4 },
  '9': { lat: 36.5, lon: 136.6 },
  '0': { lat: 37.5, lon: 138.5 },
};
const VK: Record<string, LatLon> = {
  '1': { lat: -35.3, lon: 149.1 },
  '2': { lat: -33.0, lon: 147.0 },
  '3': { lat: -37.5, lon: 144.5 },
  '4': { lat: -23.0, lon: 146.0 },
  '5': { lat: -32.0, lon: 136.0 },
  '6': { lat: -28.0, lon: 120.0 },
  '7': { lat: -42.0, lon: 146.5 },
  '8': { lat: -19.0, lon: 133.0 },
};

// Country prefixes → centre. Longest match wins.
const PREFIX: Array<[string, LatLon]> = [
  // North America — US territories before the generic US match.
  ['KH6', { lat: 20.8, lon: -156.3 }],
  ['KL7', { lat: 61.4, lon: -150.0 }],
  ['KP4', { lat: 18.2, lon: -66.5 }],
  ['KH2', { lat: 13.4, lon: 144.8 }],
  ['XE', { lat: 22.0, lon: -101.5 }],
  ['XF', { lat: 22.0, lon: -101.5 }],
  ['CO', { lat: 22.0, lon: -79.5 }],
  ['CM', { lat: 22.0, lon: -79.5 }],
  ['HI', { lat: 18.8, lon: -70.2 }],
  ['TI', { lat: 9.9, lon: -84.1 }],
  ['HP', { lat: 8.5, lon: -80.0 }],
  ['YN', { lat: 12.9, lon: -85.2 }],
  ['TG', { lat: 15.5, lon: -90.3 }],
  ['VP9', { lat: 32.3, lon: -64.8 }],
  // South America
  ['PY', { lat: -15.8, lon: -47.9 }],
  ['PU', { lat: -15.8, lon: -47.9 }],
  ['PP', { lat: -15.8, lon: -47.9 }],
  ['LU', { lat: -34.6, lon: -60.0 }],
  ['L2', { lat: -34.6, lon: -60.0 }],
  ['CE', { lat: -33.5, lon: -70.7 }],
  ['CA', { lat: -33.5, lon: -70.7 }],
  ['CX', { lat: -34.9, lon: -56.2 }],
  ['HK', { lat: 4.6, lon: -74.1 }],
  ['YV', { lat: 10.5, lon: -66.9 }],
  ['OA', { lat: -12.0, lon: -77.0 }],
  ['HC', { lat: -0.2, lon: -78.5 }],
  ['CP', { lat: -16.5, lon: -68.1 }],
  ['ZP', { lat: -25.3, lon: -57.6 }],
  // Europe
  ['G', { lat: 52.5, lon: -1.5 }],
  ['M', { lat: 52.5, lon: -1.5 }],
  ['2E', { lat: 52.5, lon: -1.5 }],
  ['GM', { lat: 56.5, lon: -4.0 }],
  ['MM', { lat: 56.5, lon: -4.0 }],
  ['GW', { lat: 52.3, lon: -3.7 }],
  ['GI', { lat: 54.6, lon: -6.7 }],
  ['EI', { lat: 53.3, lon: -8.0 }],
  ['F', { lat: 46.5, lon: 2.5 }],
  ['DL', { lat: 51.0, lon: 10.0 }],
  ['DJ', { lat: 51.0, lon: 10.0 }],
  ['DK', { lat: 51.0, lon: 10.0 }],
  ['DM', { lat: 51.0, lon: 10.0 }],
  ['DO', { lat: 51.0, lon: 10.0 }],
  ['DB', { lat: 51.0, lon: 10.0 }],
  ['DC', { lat: 51.0, lon: 10.0 }],
  ['DD', { lat: 51.0, lon: 10.0 }],
  ['DF', { lat: 51.0, lon: 10.0 }],
  ['DG', { lat: 51.0, lon: 10.0 }],
  ['DH', { lat: 51.0, lon: 10.0 }],
  ['I', { lat: 42.5, lon: 12.5 }],
  ['IZ', { lat: 42.5, lon: 12.5 }],
  ['EA', { lat: 40.4, lon: -3.7 }],
  ['EB', { lat: 40.4, lon: -3.7 }],
  ['EC', { lat: 40.4, lon: -3.7 }],
  ['EA8', { lat: 28.3, lon: -16.0 }],
  ['CT', { lat: 39.5, lon: -8.0 }],
  ['CU', { lat: 38.7, lon: -27.2 }],
  ['ON', { lat: 50.6, lon: 4.6 }],
  ['PA', { lat: 52.2, lon: 5.5 }],
  ['PD', { lat: 52.2, lon: 5.5 }],
  ['PE', { lat: 52.2, lon: 5.5 }],
  ['LX', { lat: 49.7, lon: 6.1 }],
  ['HB', { lat: 46.8, lon: 8.2 }],
  ['OE', { lat: 47.5, lon: 14.5 }],
  ['OZ', { lat: 56.0, lon: 10.0 }],
  ['SM', { lat: 59.3, lon: 16.0 }],
  ['SA', { lat: 59.3, lon: 16.0 }],
  ['LA', { lat: 60.5, lon: 9.0 }],
  ['LB', { lat: 60.5, lon: 9.0 }],
  ['OH', { lat: 61.5, lon: 25.0 }],
  ['ES', { lat: 58.6, lon: 25.0 }],
  ['YL', { lat: 56.9, lon: 24.6 }],
  ['LY', { lat: 55.2, lon: 23.9 }],
  ['SP', { lat: 52.0, lon: 19.5 }],
  ['SQ', { lat: 52.0, lon: 19.5 }],
  ['SO', { lat: 52.0, lon: 19.5 }],
  ['OK', { lat: 49.8, lon: 15.5 }],
  ['OL', { lat: 49.8, lon: 15.5 }],
  ['OM', { lat: 48.7, lon: 19.7 }],
  ['HA', { lat: 47.2, lon: 19.5 }],
  ['HG', { lat: 47.2, lon: 19.5 }],
  ['YO', { lat: 45.9, lon: 25.0 }],
  ['LZ', { lat: 42.7, lon: 25.5 }],
  ['SV', { lat: 39.0, lon: 22.0 }],
  ['9A', { lat: 45.1, lon: 15.2 }],
  ['S5', { lat: 46.1, lon: 14.8 }],
  ['YU', { lat: 44.0, lon: 20.9 }],
  ['E7', { lat: 44.0, lon: 17.8 }],
  ['Z3', { lat: 41.6, lon: 21.7 }],
  ['ER', { lat: 47.0, lon: 28.8 }],
  ['UR', { lat: 49.0, lon: 31.0 }],
  ['UT', { lat: 49.0, lon: 31.0 }],
  ['US', { lat: 49.0, lon: 31.0 }],
  ['EW', { lat: 53.7, lon: 27.9 }],
  ['UA', { lat: 55.8, lon: 37.6 }],
  ['RA', { lat: 55.8, lon: 37.6 }],
  ['R', { lat: 55.8, lon: 37.6 }],
  ['UA9', { lat: 56.0, lon: 70.0 }],
  ['RA9', { lat: 56.0, lon: 70.0 }],
  ['UA0', { lat: 55.0, lon: 110.0 }],
  ['RA0', { lat: 55.0, lon: 110.0 }],
  ['TA', { lat: 39.0, lon: 35.0 }],
  ['4X', { lat: 31.8, lon: 35.0 }],
  ['4Z', { lat: 31.8, lon: 35.0 }],
  // Africa
  ['ZS', { lat: -29.0, lon: 25.0 }],
  ['CN', { lat: 32.0, lon: -6.5 }],
  ['SU', { lat: 30.0, lon: 31.2 }],
  ['5Z', { lat: -1.3, lon: 36.8 }],
  ['EA9', { lat: 35.9, lon: -5.3 }],
  ['D4', { lat: 15.0, lon: -23.6 }],
  // Asia / Pacific
  ['BY', { lat: 35.0, lon: 105.0 }],
  ['BG', { lat: 35.0, lon: 105.0 }],
  ['BD', { lat: 35.0, lon: 105.0 }],
  ['BH', { lat: 35.0, lon: 105.0 }],
  ['BV', { lat: 23.7, lon: 121.0 }],
  ['HL', { lat: 36.5, lon: 127.8 }],
  ['DS', { lat: 36.5, lon: 127.8 }],
  ['VU', { lat: 21.0, lon: 78.0 }],
  ['HS', { lat: 13.8, lon: 100.5 }],
  ['9M2', { lat: 3.1, lon: 101.7 }],
  ['9V', { lat: 1.35, lon: 103.8 }],
  ['YB', { lat: -6.2, lon: 106.8 }],
  ['DU', { lat: 14.6, lon: 121.0 }],
  ['VR', { lat: 22.3, lon: 114.2 }],
  ['ZL', { lat: -41.0, lon: 174.0 }],
  ['FK', { lat: -21.5, lon: 165.5 }],
  ['KH0', { lat: 15.2, lon: 145.7 }],
];
const PREFIX_SORTED = [...PREFIX].sort((a, b) => b[0].length - a[0].length);

function isUs(call: string): boolean {
  return /^[KNW]/.test(call) || /^A[A-L]/.test(call);
}

/** Approximate location for `call` (portable suffixes and `/P` ignored),
 *  or null when the prefix isn't known. */
export function locateCall(raw: string): LatLon | null {
  // A portable prefix ("VE7/W6ABC") is the operating country; a suffix
  // ("/P", "/QRP", "/7") is not.
  const parts = raw.toUpperCase().replace(/[<>]/g, '').split('/');
  // Callsign-shaped only (prefix, district digit, 1–4 letter suffix) —
  // keeps RR73 / reports / grids out.
  const shape = /^[A-Z0-9]{1,3}\d[A-Z]{1,4}$/;
  const call = parts.find((p) => shape.test(p));
  if (!call) return null;
  const host =
    parts.length > 1 && parts[0] !== call && /^[A-Z0-9]{1,4}$/.test(parts[0]) ? parts[0] : null;
  const c = host ?? call;
  for (const [p, ll] of PREFIX_SORTED) {
    if (c.startsWith(p)) return ll;
  }
  const digit = c.match(/\d/)?.[0] ?? '';
  if (isUs(c)) return US[digit] ?? null;
  if (/^(VE|VA|VO|VY|CY|CF|CG|CJ|CK|XJ|XK|XL|XM|XN|XO)/.test(c)) return CA[digit] ?? CA['3'];
  if (/^(J[A-S]|7[J-N]|8[J-N])/.test(c)) return JA[digit] ?? JA['1'];
  if (/^(VK|AX)/.test(c)) return VK[digit] ?? VK['2'];
  return null;
}
