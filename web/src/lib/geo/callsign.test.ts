import { describe, expect, it } from 'vitest';
import { locateCall } from './callsign';

describe('locateCall', () => {
  it('places US calls by district and US territories by prefix', () => {
    expect(locateCall('W6GIG')?.lon).toBeCloseTo(-119.5);
    expect(locateCall('K2WG')?.lat).toBeCloseTo(41.5);
    expect(locateCall('AD9GE')?.lon).toBeCloseTo(-88.5);
    expect(locateCall('KH6ABC')?.lat).toBeCloseTo(20.8);
    expect(locateCall('KL7XYZ')?.lat).toBeCloseTo(61.4);
  });

  it('places Canada by province and DX by country', () => {
    expect(locateCall('VE5SKN')?.lon).toBeCloseTo(-106.5);
    expect(locateCall('G3YQA')?.lat).toBeCloseTo(52.5);
    expect(locateCall('GM4ABC')?.lat).toBeCloseTo(56.5); // longest match beats G
    expect(locateCall('BD8ENX')?.lon).toBeCloseTo(105);
    expect(locateCall('PY4PK')?.lat).toBeCloseTo(-15.8);
  });

  it('uses a portable host prefix, ignores suffixes and hashed-call brackets', () => {
    expect(locateCall('VE7/W6ABC')?.lon).toBeCloseTo(-122.5);
    expect(locateCall('W6ABC/P')?.lon).toBeCloseTo(-119.5);
    expect(locateCall('<K1ABC>')?.lat).toBeCloseTo(42.8);
  });

  it('returns null for non-calls and unknown prefixes', () => {
    expect(locateCall('CQ')).toBeNull();
    expect(locateCall('RR73')).toBeNull();
    expect(locateCall('<...>')).toBeNull();
    expect(locateCall('ZZ9ZZ')).toBeNull();
  });
});
