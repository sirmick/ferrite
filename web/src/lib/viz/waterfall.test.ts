import { describe, expect, it } from 'vitest';

import { peakColumns, pixelToFreqLinear } from './waterfall';

describe('pixelToFreqLinear', () => {
  it('maps centre pixel to centre frequency', () => {
    expect(pixelToFreqLinear(500, 1000, 100_000_000, 2_000_000)).toBe(100_000_000);
  });

  it('maps left edge to centre - rate/2', () => {
    expect(pixelToFreqLinear(0, 1000, 100_000_000, 2_000_000)).toBe(99_000_000);
  });

  it('maps right edge to centre + rate/2', () => {
    expect(pixelToFreqLinear(1000, 1000, 100_000_000, 2_000_000)).toBe(101_000_000);
  });

  it('returns null for out-of-range pixels', () => {
    expect(pixelToFreqLinear(-1, 1000, 100_000_000, 2_000_000)).toBeNull();
    expect(pixelToFreqLinear(1001, 1000, 100_000_000, 2_000_000)).toBeNull();
  });

  it('returns null for non-positive width', () => {
    expect(pixelToFreqLinear(10, 0, 100_000_000, 2_000_000)).toBeNull();
    expect(pixelToFreqLinear(10, -5, 100_000_000, 2_000_000)).toBeNull();
  });
});

describe('peakColumns', () => {
  it('preserves edge carriers and overwrites the previous row', () => {
    const out = new Uint8Array(8192).fill(255);
    const row = new Uint8Array(16384);
    row[0] = 230;
    row[16383] = 212;
    peakColumns(row, out);
    expect(out[0]).toBe(230);
    expect(out[8191]).toBe(212);
    expect(out.slice(1, -1).some(Boolean)).toBe(false);
  });

  it('covers every bin when the widths do not divide evenly', () => {
    const out = new Uint8Array(3);
    peakColumns(Uint8Array.of(5, 1, 7, 6, 8, 2, 9), out);
    expect([...out]).toEqual([5, 7, 9]);
  });
});
