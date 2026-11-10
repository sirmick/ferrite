// Loader + types for the static presets file. `bands.json` is imported at
// build time by Vite; no fetch at runtime. Swap to a fetch of a user-
// writable JSON once we have a server-side config store.

import raw from './bands.json';

export interface BandEntry {
  label: string;
  /** Desired listen frequency in Hz — what the user thinks of as the
   *  station's frequency. */
  hz: number;
  /** Optional offset to push the SDR centre off the signal of interest,
   *  used to dodge the SDR's DC spike on weak NBFM signals (APRS being
   *  the canonical case). When set, the panel patches
   *  center_freq_hz = hz + vfo_offset_hz and freq_shift_hz = -vfo_offset_hz,
   *  so the channelizer pulls the signal back to baseband. Default 0. */
  vfo_offset_hz?: number;
  /** Decorative chip text. Selecting a band does NOT swap the demod
   *  chain — pick that from the Signal Catalog. */
  mode?: string;
  /** A trunked-system directory site (`TRUNK` entries built at runtime
   *  from `/api/trunk/systems`): `+RX` follows it. */
  trunk?: { system: string; site: string };
}

export interface BandGroup {
  name: string;
  entries: BandEntry[];
}

interface BandsFile {
  groups: BandGroup[];
}

// Groups sorted by their minimum entry frequency (low → high) so the
// panel reads bottom-band-first regardless of the order the JSON
// declares them in. Entries within each group keep their authored
// order so curated labels like "(band low)" / "(band high)" stay in
// place. User edits to bands.json reapply on the next reload.
function minHz(group: BandGroup): number {
  let m = Number.POSITIVE_INFINITY;
  for (const e of group.entries) {
    if (e.hz < m) m = e.hz;
  }
  return m;
}

export const bands: BandGroup[] = (raw as BandsFile).groups
  .slice()
  .sort((a, b) => minHz(a) - minHz(b));
