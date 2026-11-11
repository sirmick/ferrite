import { describe, expect, it } from 'vitest';
import { filterTexts, foldTrunk, mhz, prioChip, type Seen, type TrunkRecord } from './calls';

let seq = 0;
const rec = (at_ms: number, data: TrunkRecord): Seen => ({ seq: ++seq, at_ms, data });

describe('foldTrunk', () => {
  it('pairs calls with their ends and keeps the rest on air', () => {
    const p = foldTrunk([
      rec(1, { t: 'trunk', event: 'system', wacn: 'BEE00', sysid: '5E4', site: 2 }),
      rec(2, { t: 'trunk', event: 'call', tg: 2801, ch: '3584', freq_hz: 770_831_250, slot: 0 }),
      rec(3, { t: 'trunk', event: 'call', tg: 1551, ch: '3585', slot: 1, enc: true, src: 7 }),
      rec(9, {
        t: 'trunk',
        event: 'end',
        tg: 2801,
        ch: '3584',
        duration_s: 6.5,
        voice: 'clear',
        voiced_s: 4.2,
        path: '/x/calls/1793587397243-tg2801.wav',
      }),
    ]);
    expect(p.system?.wacn).toBe('BEE00');
    expect(p.onAir.map((c) => c.tg)).toEqual([1551]);
    expect(p.onAir[0].slot).toBe(2);
    expect(p.onAir[0].enc).toBe(true);
    expect(p.recent[0]).toMatchObject({
      tg: 2801,
      startedMs: 2,
      endedMs: 9,
      voice: 'clear',
      file: '1793587397243-tg2801.wav',
      slot: 1,
    });
  });

  it('ignores the voice helpers dsd records on the same kind', () => {
    const p = foldTrunk([rec(1, { t: 'dsd', event: 'call', tg: 99 })]);
    expect(p.onAir).toEqual([]);
  });

  it('marks a later call encrypted once its talkgroup was seen encrypted', () => {
    const p = foldTrunk([
      rec(1, { t: 'trunk', event: 'end', tg: 1801, ch: 'A', enc: true }),
      rec(2, { t: 'trunk', event: 'call', tg: 1801, ch: 'B' }),
    ]);
    expect(p.onAir[0].enc).toBe(true);
  });

  it('formats MHz', () => {
    expect(mhz(770_831_250)).toBe('770.83125');
    expect(mhz(undefined)).toBe('?');
  });

  it("falls back to dsd-fme's system report when the native one isn't in view", () => {
    const p = foldTrunk([
      rec(1, {
        t: 'dsd',
        event: 'system',
        system: { sysid: '5E4', rfss: 1, site_id: 2 },
        text: 'RFSS[001] SITE [002] SYSID [5E4]',
      }),
    ]);
    expect(p.system).toMatchObject({ sysid: '5E4', rfss: 1, site: 2 });
    const native = foldTrunk([
      rec(1, { t: 'dsd', event: 'system', system: { sysid: '5E4', rfss: 1, site_id: 2 } }),
      rec(2, {
        t: 'trunk',
        event: 'system',
        wacn: 'BEE00',
        sysid: '5E4',
        nac: '5E2',
        rfss: 1,
        site: 2,
      }),
    ]);
    expect(native.system?.wacn).toBe('BEE00');
  });

  it('carries directory names, and a listed-encrypted talkgroup reads ENC before its grant says', () => {
    const p = foldTrunk([
      rec(1000, {
        t: 'trunk',
        event: 'call',
        tg: 2451,
        ch: '1',
        tg_name: 'SJFD Dispatch',
        tg_group: 'San Jose Fire',
        tg_desc: 'Fire Dispatch',
      }),
      rec(1500, {
        t: 'trunk',
        event: 'call',
        tg: 1551,
        ch: '2',
        tg_name: '7 SJPD 1',
        tg_enc: true,
      }),
    ]);
    const [fire, pd] = p.onAir;
    expect(fire.name).toBe('SJFD Dispatch');
    expect(fire.about).toBe('San Jose Fire · Fire Dispatch');
    expect(fire.enc).toBeUndefined();
    expect(pd.enc).toBe(true);
  });

  it('carries the priority tier and lockout from the follower', () => {
    const p = foldTrunk([
      rec(1, { t: 'trunk', event: 'call', tg: 2451, ch: '1', tier: 1 }),
      rec(2, { t: 'trunk', event: 'call', tg: 1820, ch: '2', lockout: true }),
    ]);
    expect(p.onAir.map((c) => [c.tier, c.lockout])).toEqual([
      [1, false],
      [undefined, true],
    ]);
  });

  it('lists call transcripts newest first and filters them', () => {
    const recs = [
      rec(1, { t: 'trunk', event: 'end', tg: 1 }),
      rec(2, {
        t: 'trunk_text',
        tg: 2451,
        tg_name: 'SJFD Dispatch',
        text: 'Engine 8, county fire.',
      } as TrunkRecord),
      rec(3, {
        t: 'trunk_text',
        tg: 4778,
        tg_name: 'SCVTA LR 2',
        text: 'Online time 1917.',
      } as TrunkRecord),
    ];
    expect(filterTexts(recs, '').map((c) => c.tg)).toEqual([4778, 2451]);
    expect(filterTexts(recs, 'ENGINE').map((c) => c.tg)).toEqual([2451]);
    expect(filterTexts(recs, 'scvta').map((c) => c.tg)).toEqual([4778]);
    expect(filterTexts(recs, '2451').map((c) => c.tg)).toEqual([2451]);
  });

  it('chips P1 / P2 / LOCK, none for tier 3', () => {
    expect(prioChip(1, false)?.text).toBe('P1');
    expect(prioChip(2, false)?.text).toBe('P2');
    expect(prioChip(3, false)).toBeNull();
    expect(prioChip(1, true)?.text).toBe('LOCK');
  });
});
