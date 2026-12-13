# packet — APRS / AX.25 1200 bd on 144.39 MHz

**Proven live 2026-11-10 00:06–00:11 UTC; replay is an exact match.**

| | |
|---|---|
| Channel | 144.390 MHz NBFM, AFSK 1200 |
| Antenna | **B** (K-180WLA loop, unamplified) — station-table row "FM/airband" 88–150 MHz: dial 22 → IFGR 59, RFGR 5 (readback `gain_db` 12), AGC off |
| Live (`listen.json`) | 90 s: 3 frames — WA6ODP-3 via W6SRR-3, W6IA San Jose via WR6ABD/NCA1 |
| Capture | `capture.cf32` — 150 s, 25 kS/s cf32 (3.75 M samples, 30 MB) |
| Replay (`decode.json`) | **3 frames, identical to the 3 the live decoder logged in the same 150 s**: WB6JHI-1 (fill-in digi), NW6UP (weather), K6RPT (digi/igate) |

## Steps

```
listen            144.39M --preset packet --secs 90
start_capture_iq  144.39M duration 150 out tests/modes/packet/capture.cf32
decode            packet --path tests/modes/packet/capture.cf32 --speed 4
# compare with the store: kind=aprs records whose at_ms is in [start_unix_ms, +duration]
```

Pass = the replay's set of `(call, raw)` equals the live set for the
capture window (here 3 = 3).

## Notes

- A first 60 s capture caught nothing — live and replay both 0 — local
  beacons are minutes apart. Capture ≥ 150 s for APRS.
- Input −1.5…−2 dBFS: hot. Decodes fine; a lower gain would leave
  headroom for a strong local digi.
- Matching live vs replay needs the decoder-store records filtered by
  `at_ms` over the capture window — there's no tool for "what did live
  decode during capture job X" (HEADWINDS #21).
