import { describe, expect, it } from 'vitest';
import { shortSystemName, trunkBandGroup, type Directory } from './trunk';

const site = (name: string, lat: number, lon: number, cc: number[]) => ({
  rfss: 1,
  site: 1,
  name,
  county: '',
  lat,
  lon,
  control_hz: cc,
});

const dir: Directory = {
  bound: null,
  systems: [
    {
      sid: '10819',
      name: 'California Radio Interoperable System (CRIS)',
      type: 'Project 25 Phase II',
      location: 'Various',
      p25: true,
      followable: true,
      bound: false,
      talkgroups: 237,
      talkgroups_enc: 48,
      sites: [
        site('Pine Hill', 38.72, -120.99, [769_406_250]),
        site('Loma Prieta', 37.11, -121.84, [769_406_250, 773_593_750]),
        site('Mt. Tamalpais', 37.92, -122.6, [769_206_250]),
        site('VHF only', 37.5, -122.5, []),
      ],
    },
    {
      sid: '11523',
      name: 'Apple',
      type: 'DMR Tier 3 Capacity Max',
      location: 'Cupertino',
      p25: false,
      followable: false,
      bound: false,
      talkgroups: 19,
      talkgroups_enc: 12,
      sites: [site('Apple Campus', 37.33, -122.03, [452_175_000])],
    },
  ],
};

describe('trunk directory → Bands', () => {
  it('shortens system names to their acronym', () => {
    expect(shortSystemName('Silicon Valley Regional Communications System (SVRCS)')).toBe('SVRCS');
    expect(shortSystemName('Bay Area Rapid Transit (BART) P25')).toBe('BART');
    expect(shortSystemName('Lockheed Martin')).toBe('Lockheed Martin');
  });

  it('lists followable sites near the station, nearest first, each following its site', () => {
    const g = trunkBandGroup(dir, 'CM87')!;
    expect(g.entries.map((e) => e.label)).toEqual(['CRIS · Mt. Tamalpais', 'CRIS · Loma Prieta']);
    expect(g.entries[1]).toMatchObject({
      hz: 769_406_250,
      mode: 'TRUNK',
      trunk: { system: '10819', site: 'Loma Prieta' },
    });
  });

  it('lists every site without a grid, and nothing when none is followable', () => {
    expect(trunkBandGroup(dir, null)!.entries).toHaveLength(3);
    expect(trunkBandGroup({ bound: null, systems: [dir.systems[1]] }, 'CM87')).toBeNull();
  });
});
