# ft8-ft8 — FT8 on 20 m

**Proven live 2026-11-10 00:02–00:05 UTC (Mon afternoon PST); replay agrees.**

| | |
|---|---|
| Band | 20 m, dial 14.074 MHz USB |
| Antenna | **C** (longwire), gain 50, AGC off — station-table row "HF 20/17 m" |
| Radio | RSPdx on devel USB, 2.4 MS/s (preset's ÷200 → 12 kHz channel) |
| Live (`listen.json`) | 47 s: **14 decodes over 4 slots** — `CQ KR0P EN10`, `CQ N2BJ EN61`, `W0YPM K2WG FN32`, `WR3G KJ7WLL CN85`, … SNR −10…−19 dB |
| Capture | `capture.cf32` — 33 s from 2 s before a slot boundary, 12 kS/s cf32 (396 063 samples, 3.2 MB); sidecar `start_unix_ms` 1794269038038 (13.04 s into a slot) |
| Replay (`decode.json`) | **8 decodes over 3 slots**, all also in the live log for the same window; `utc` stamps land on the recording's slots (`AK6OZ W7DGM +14` @ 00:04:00) |

## Steps

```
listen            14.074M --preset ft8-ft8 --secs 47          # ≥ 16 s for one slot
# wait until ~2 s before a :00/:15/:30/:45 boundary
start_capture_iq  14.074M duration 33 out tests/modes/ft8-ft8/capture.cf32
decode            ft8-ft8 --path tests/modes/ft8-ft8/capture.cf32 --speed 4
```

Pass = replay decodes ≥ 1 message per complete slot and every replay
message also appears live in that window.

## Notes

- First real use of the offline slot clock: the capture's sidecar
  `start_unix_ms` (stamped by the capture job) is what lets a 4× replay
  cut slots at the right samples.
- Live decoded more in the same window: a −24 dB station and the slot
  that started as the capture ended. Expected.
- Input −4.7 dBFS at gain 50 on C — hot but not clipping; FT8's own
  dynamic range copes.
- Channel rate is nominally 12 kHz; the earlier SineSource run showed
  11 976 Hz and a "will produce garbage" warning. On the RSPdx at
  2.4 MS/s it's an exact ÷200 — no warning this time (HEADWINDS #10
  only bites at non-multiple source rates).
