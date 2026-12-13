# wspr — WSPR on 20 m

**Proven live 2026-11-10 00:27–00:34 UTC; replay is an exact match.**

| | |
|---|---|
| Band | 20 m, dial 14.0956 MHz USB (1500 Hz audio centre) |
| Antenna | **C** (longwire), gain 50 — "HF 20/17 m" row |
| Live (`listen.json`) | 250 s: `WW0WWV DN70 30` @ 00:28, −22 dB — the WWV / NIST WSPR beacon, Fort Collins CO |
| Capture | `capture.cf32` — 125 s from 2 s before the 00:32 slot, 12 kS/s cf32 (1.49 M samples, 12 MB) |
| Replay (`decode.json`, 10×) | **`WW0WWV DN70 30` @ 00:32:00, −25 dB — identical to the live spot for that slot** |

## Steps

```
listen            14.0956M --preset wspr --secs 250       # ≥ 2 slots
# wait until ~2 s before an even UTC minute
start_capture_iq  14.0956M duration 125 out tests/modes/wspr/capture.cf32
decode            wspr --path tests/modes/wspr/capture.cf32 --speed 10
```

Pass = replay spots for the slot equal live spots for the slot
(`utc`, `msg`, `snr` ±1).

## Notes

- WSPR decodes when its slot *rolls over*, so the capture has to run
  past the next even minute — 125 s from 2 s before a slot.
- 20 m around 16:30 PST had little WSPR activity (one spot per slot).
  Evening 40 m (7.0386) should be busier.
