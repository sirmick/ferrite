# nwr — NOAA Weather Radio (voice + EAS/SAME)

**Voice proven live 2026-11-10 00:15 UTC via node-side transcript, and
from the capture with `decode --transcribe`. EAS not exercised (no alert
or test on air).**

| | |
|---|---|
| Channel | 162.550 MHz NBFM (Bay Area NWR) |
| Antenna | **B**, dial 35 — station-table row "VHF-hi"; input −10 dBFS |
| Live (`listen.json`, `transcript.json`) | 75 s with `transcribe on --placement node`: the forecast, recognisably — "…a slight chance of rain…", "…partly cloudy…", "…winds up to 5 miles per hour…", "…for Wednesday night…", "…Saturday and Saturday night…" |
| EAS | 0 SAME headers — correct: alerts / the weekly test (Wednesdays) only |
| Capture | `capture.cf32` — 30 s, 25 kS/s cf32 (6 MB) |
| Replay (`decode-transcribe.json`) | `decode nwr --transcribe`: "…monday november ninth at … francisco airport … partly sunny … relative humidity 73 per cent west wind at fourteen miles an hour…" — the same broadcast, offline |

## Steps

```
listen            162.55M --preset nwr --secs 3
transcribe        on --placement node
listen            162.55M --secs 75          # reports only `eas`; read kind=transcribe from `decodes`
start_capture_iq  162.55M duration 30 out tests/modes/nwr/capture.cf32
transcribe        off
```

Replay: `decode nwr --path tests/modes/nwr/capture.cf32 --transcribe --speed 2`.

Pass (voice) = transcript has forecast vocabulary ("chance of rain",
"partly cloudy", "miles per hour", a weekday). Pass (EAS) = a SAME
header during the Wednesday RWT — TODO.

## Notes

- Transcript quality is rough ("ghostly clear" for "mostly clear",
  "pies" for "highs") — the NWR synthetic voice through a 20M streaming
  model; good enough as proof of a working FM chain.
- The weekly test is the EAS proof window: Wednesdays ~11:00–12:00
  local on most Bay Area transmitters.
