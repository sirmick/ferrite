# rtl433-433 — ISM 433.92 MHz sensors (rtl_433)

**Proven live 2026-11-10 00:20 UTC; replay is an exact match.**

| | |
|---|---|
| Channel | 433.920 MHz OOK/FSK, 250 kS/s channel |
| Antenna | **A** (discone), dial 40 — "UHF" row. Input −47 dBFS (the AGC'd `auto_level` path copes — see 2026-10-13 notes) |
| Live (`listen.json`) | 90 s: **37 decodes from 88 pulse packages**, models Acurite-Tower, Ambientweather-F007TH, LaCrosse-TX141THBv2, Cotech-367959, Fineoffset-WHx080, Oria-WA150KM, Toyota TPMS |
| Capture | `capture.cf32` — 60 s, 250 kS/s cf32 (15.0 M samples, **120 MB**) |
| Replay (`decode.json`) | **25 decodes = the 25 live decoded in the same 60 s, same 10 sensors, same per-sensor counts** (incl. Oregon-THGR810, Nexus-TH, two Toyota TPMS IDs) |

## Steps

```
listen            433.92M --preset rtl433-433 --secs 90
start_capture_iq  433.92M duration 60 out tests/modes/rtl433-433/capture.cf32
decode            rtl433-433 --path tests/modes/rtl433-433/capture.cf32 --speed 4
```

Pass = replay `Counter((model, id))` equals live for the window.

## Notes

- Neighbours' weather stations and passing cars' tyre sensors — the IDs
  are device serials, not personal data, but TPMS IDs do track a car.
  Fine for the repo notes; think before publishing a capture.
- 120 MB per minute: if captures are ever committed, cut this to the
  ~20 s around a few bursts, or store cs16 (half).
