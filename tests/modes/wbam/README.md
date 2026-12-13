# wbam — AM broadcast

**Proven live 2026-11-10 00:24 UTC via node-side transcript; the capture
transcribes offline with `decode --transcribe`.**

| | |
|---|---|
| Station | 810 kHz (KGO, San Francisco) |
| Antenna | **B** (K-180WLA loop, unamplified), dial 40 — "LF/MW" row; LO 801.6 kHz (DC dodge) |
| Live (`listen.json`, `transcript.json`) | 60 s, `transcribe on --placement node`: coherent talk-radio speech — "…great care and great doctors…", "…how we can better support other people…", "…a better support system for other people going through it" |
| Capture | `capture.cf32` — 30 s, 12 kS/s cf32, re-recorded 2026-11-11 03:01 UTC (KGO news) |
| Replay | `decode wbam --transcribe`: fluent — "…president trump has defended hegseth's leadership… majority leader john thune said in a press conference". The fixture checks for "president" and "congress" |

The first capture (2026-11-10) was only ~4 dB over the noise and passed
the replay by luck: the ASR sidecar resampled each websocket frame on
its own, so timing changed what the recogniser heard. With that fixed
(chunking-independent, anti-aliased) the old clip transcribed nothing
every run — hence the re-recording.

## Steps

```
listen            810k --preset wbam --secs 3
transcribe        on --placement node
listen            810k --secs 60        # "listen-only" preset; read kind=transcribe
start_capture_iq  810k duration 30 out tests/modes/wbam/capture.cf32
transcribe        off
```

Pass = transcript is fluent English (whole clauses, not word salad).

## Notes

- `listen` says "this preset publishes no decodes (listen-only)" — for
  voice modes the transcript is the only machine-checkable proof, and it
  isn't in the reply (HEADWINDS #26).
- The transcript has no station ID in this window; a top-of-hour capture
  would let the pass check "KGO".
