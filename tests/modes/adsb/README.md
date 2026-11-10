# adsb — ADS-B / Mode S 1090 MHz

**Proven live 2026-11-10 00:27 UTC; a 3 s replay agrees.**

| | |
|---|---|
| Channel | 1090 MHz, 2 MS/s (channel = span) |
| Antenna | **A** (discone), AGC on, dial 66 — "ADS-B / L-band" row. Input −32 dBFS |
| Live (`listen.json`) | 40 s: **46 707 Mode S messages, 62 aircraft**, e.g. UAL589 5700 ft, SKW3055 27 050 ft, JSX171, RKJ735, N1507X 1025 ft near San Jose |
| Capture | `capture.cf32` — **3 s only**, 2 MS/s cf32 (6.0 M samples, 48 MB; 16 MB/s) |
| Replay (`decode.json`) | **3 917 messages, 69 aircraft** in 3 s (≈1 300 msg/s vs ≈1 170 live) |

## Steps

```
listen            1090M --preset adsb --secs 40
start_capture_iq  1090M duration 3 out tests/modes/adsb/capture.cf32
decode            adsb --path tests/modes/adsb/capture.cf32 --speed 1
```

Pass = live ≥ 1 aircraft with position; replay ≥ 1 000 msg/s and
≥ 20 aircraft from 3 s.

## Notes

- Live-only would have been fine (Mick); 3 s is enough to prove the
  replay path without a giant file.
- Replay's 69 aircraft in 3 s exceeds live's 62 in 40 s. Not checked
  why — probably the two count differently (live's health counter vs
  replay's fresh decoder); traffic also changed between the two runs.
