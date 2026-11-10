// rtl_433 decodes folded into one row per device — the Sensors list
// (right pane). A device is model + id (+ channel when the model has
// one); the row keeps its latest reading, a message count and when it
// was last heard. Temperatures are normalised to °C.

export interface Sensor {
  /** model/id/channel — stable row id. */
  id: string;
  model: string;
  dev: string;
  channel: string;
  tempC: number | null;
  humidity: number | null;
  battery: string;
  msgs: number;
  lastMs: number;
}

interface Rec {
  at_ms: number;
  data: unknown;
}

const num = (v: unknown): number | null => (typeof v === 'number' && Number.isFinite(v) ? v : null);

export function foldSensors(records: ReadonlyArray<Rec>): Sensor[] {
  const by = new Map<string, Sensor>();
  for (const r of records) {
    if (typeof r.data !== 'object' || r.data === null) continue;
    const d = r.data as Record<string, unknown>;
    const model = typeof d.model === 'string' ? d.model : '';
    if (!model) continue;
    const dev = d.id === undefined ? '' : String(d.id);
    const channel = d.channel === undefined ? '' : String(d.channel);
    const id = `${model}/${dev}/${channel}`;
    const tC = num(d.temperature_C);
    const tF = num(d.temperature_F);
    const tempC = tC ?? (tF === null ? null : Math.round((((tF - 32) * 5) / 9) * 10) / 10);
    const prev = by.get(id);
    const row: Sensor = {
      id,
      model,
      dev,
      channel,
      tempC: tempC ?? prev?.tempC ?? null,
      humidity: num(d.humidity) ?? prev?.humidity ?? null,
      battery: d.battery_ok === undefined ? (prev?.battery ?? '') : d.battery_ok ? 'ok' : 'LOW',
      msgs: (prev?.msgs ?? 0) + 1,
      lastMs: Math.max(prev?.lastMs ?? 0, r.at_ms),
    };
    by.set(id, row);
  }
  return [...by.values()];
}
