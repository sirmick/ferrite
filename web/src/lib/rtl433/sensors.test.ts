import { describe, expect, it } from 'vitest';
import { foldSensors } from './sensors';

const rec = (at_ms: number, data: Record<string, unknown>) => ({ at_ms, data });

describe('foldSensors', () => {
  it('keeps one row per model/id/channel with the latest reading and a count', () => {
    const rows = foldSensors([
      rec(1, { model: 'Acurite-Tower', id: 2946, channel: 'A', temperature_C: 22.1, humidity: 1 }),
      rec(2, { model: 'LaCrosse-TX141THBv2', id: 46, channel: 0, temperature_C: 21.4 }),
      rec(3, {
        model: 'Acurite-Tower',
        id: 2946,
        channel: 'A',
        temperature_C: 22.3,
        battery_ok: 1,
      }),
    ]);
    expect(rows).toHaveLength(2);
    const a = rows.find((r) => r.model === 'Acurite-Tower')!;
    expect(a).toMatchObject({ tempC: 22.3, humidity: 1, battery: 'ok', msgs: 2, lastMs: 3 });
  });

  it('converts °F and ignores records without a model', () => {
    const rows = foldSensors([
      rec(1, { model: 'Cotech-367959', id: 13, temperature_F: 64.4, battery_ok: 0 }),
      rec(2, { text: 'not a sensor' }),
    ]);
    expect(rows).toEqual([
      expect.objectContaining({ id: 'Cotech-367959/13/', tempC: 18, battery: 'LOW' }),
    ]);
  });
});
