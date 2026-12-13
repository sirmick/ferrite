# cw — Morse (fldigi CW)

**Proven live 2026-11-10 00:38–00:41 UTC on a real QSO; replay matches
live character for character (bar two spaces).**

| | |
|---|---|
| Signal | CW QSO on **7.050010 MHz** (40 m), ~20 wpm, rag-chew |
| Antenna | **C** (longwire), gain 50 — "HF low" row |
| Found by | `spectrum 7.000M 7.060M --secs 10` → strongest keyed peak 7 050 010 Hz (+29.8 dB, duty 0.32) |
| Live (`listen.json`) | `listen --carrier 7.050010M --preset cw --secs 60`: `…I JUST TOOK A WALK S SO NICE OUT <BT> FER EXERCISL…` |
| Capture | `capture.cf32` — 60 s channel tee, 6 kS/s cf32 (360 302 samples, 2.9 MB); centre 7.049310 (dial = carrier − 700 Hz tone) |
| Live, capture window (`live-window.txt`) | `IMES PER WE EK I RY TO WALA EEK H IK ON O T HER AY S T MELL PNS ED` |
| Replay (`decode.json`, child process) | `I MES PER WE EK I RY TO WALA EEK H IK ON O T HER AY ST MELL PNS ED` |

## Steps

```
listen            7.030M --preset cw --secs 2            # park on 40 m, station row → C / 50
spectrum          7.000M 7.060M --secs 10 [--keyed]       # find a keyed peak, Hz-accurate
listen            --carrier <peak> --preset cw --secs 60  # dial derived so the tone lands on rx_freq
start_capture_iq  duration 60 out tests/modes/cw/capture.cf32   # no freq: don't retune mid-QSO
decode            cw --path tests/modes/cw/capture.cf32 --speed 4
```

Pass = replay text equals live text for the window, ignoring spaces.

## Notes

- First live proof of the fldigi child-process decode
  (`ferrited --offline-decode`): the live CW block kept running in the
  daemon while the replay ran beside it.
- `decode.text.fldigi` (new) is what makes this checkable — before, the
  reply was 50 one-character records.
- 7.0475 and 14.0475 MHz carry a weak keyed-looking line with no traffic
  — the station's local interference (cf. 14.048 MHz in the station
  notes); `--keyed` alone doesn't tell spurs from operators.
- Copy has fldigi's usual weak-signal errors (`WALA EEK` ≈ "WALK EVERY"?).
  Proof is live = replay, not perfect copy.
