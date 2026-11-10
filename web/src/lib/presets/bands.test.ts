import { describe, expect, it } from 'vitest';
import { bands } from './bands';
import { presetDocBySlug } from './catalog';
import { presetOwnsTuning, presetSlugForMode } from './receivers';

describe('band plan', () => {
  it("every entry's mode has an installed receiver preset (+RX works)", () => {
    const missing: string[] = [];
    for (const g of bands) {
      for (const e of g.entries) {
        const slug = presetSlugForMode(e.mode);
        if (!slug || !presetDocBySlug.has(slug)) {
          missing.push(`${g.name} / ${e.label} (${e.mode ?? 'no mode'} → ${slug ?? 'none'})`);
        }
      }
    }
    expect(missing).toEqual([]);
  });

  it('carries weather fax, the San Jose trunk system and the decoder modes', () => {
    const all = bands.flatMap((g) => g.entries);
    const has = (mode: string) => all.some((e) => e.mode === mode);
    for (const m of ['WEFAX', 'TRUNK', 'PAGER', 'DMR', 'RTTY', 'PSK31', 'OLIVIA', 'RSID']) {
      expect(has(m), m).toBe(true);
    }
    const nmc = all.find((e) => e.label.startsWith('NMC Pt Reyes 4346'));
    expect(nmc?.hz).toBe(4_344_100); // dial = assigned − 1.9 kHz
    const svrcs = all.find((e) => e.mode === 'TRUNK');
    expect(svrcs?.hz).toBe(774_206_250);
    expect(presetOwnsTuning('TRUNK')).toBe(true);
    expect(presetOwnsTuning('WEFAX')).toBe(false);
  });
});
