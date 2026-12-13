# nbfm — narrowband FM voice (amateur repeaters)

**Proven live 2026-11-10 ~03:22–03:28 UTC; replay transcribes the same
transmission.**

| | |
|---|---|
| Channels | 444.900 MHz (antenna **A**, "UHF" row) and 147.180 MHz (antenna **B**, "VHF-hi" row) |
| Live, 40 s each (transcribe on, node) | 444.900: "where we are now", "where on the leading edge and…"; 147.180: "fifty years ago of fifty years from now be brighten to look back at our time here…" |
| One-call proof (`listen.json`) | `listen 147.180M --preset nbfm --secs 150 --until 2 --capture …` → 1 transcript in 150 s: "s w l repeat her" (a repeater ID) |
| Capture | `capture.cf32` — 150.2 s, channel tee (same window as the live reply) |
| Replay (`decode.json`) | `decode nbfm --transcribe` → "w 6 l s re peter" — the same ID, slightly better copy |

## Steps

```
transcribe  on --placement node
listen      147.180M --preset nbfm --secs 150 --until 2 --capture tests/modes/nbfm/capture.cf32
decode      nbfm --path tests/modes/nbfm/capture.cf32 --transcribe --speed 2
```

Pass = replay transcript matches the live one for the window (same
utterance; ASR wording varies).

## Notes

- Repeater traffic is bursty; `--until` ended nothing early here (only one
  ID in 150 s), so the `secs` ceiling bounded it.
- 442.900 was quiet in its 40 s window.
