# navtex — NAVTEX (SITOR-B, 518 kHz)

**Proven live 2026-11-10 04:18–04:30 UTC (NMC Point Reyes, slot C);
replay decodes the same messages — and more.**

| | |
|---|---|
| Station | NMC Point Reyes, 518 kHz, slot C (00:20 / 04:20 / 08:20 … UTC) |
| Dial | 516.5 kHz (preset: 518 kHz pair → 1500 Hz audio, `afc:false`) |
| Antenna | **B** (K-180WLA loop, unamplified), input −45 dBFS |
| Live (`listen-1/2.json`, `live-text.txt`) | 2 × 300 s: `ZCZC CA35` — "THE FOLLOWING SOUTHWEST DISTRICT BNM ARE STILL IN EFFECT … C. SECTOR SAN FRANCISCO (SF) - 0094, 0110, 0111, 0112, 0118- 26 … 3. CANCEL AT TIME//121933Z NOV 26//" `NNNN` |
| Capture | `capture.cf32` — 660 s channel tee (40 MB); job `capture-job.json` carries `live_decodes` (512 fldigi records) |
| Replay (`decode.json`, `replay-text.txt`) | fldigi child-process decode: **`ZCZC CA16`** — "CAPTAIN OF THE PORT PUGET SOUND HAS CLOSED THE QUILLAYUTE RIVER BAR TO ALL VESSELS …" `NNNN`, then the same `CA35` text as live, character for character |

## Steps

```
listen            516.5k --preset navtex --antenna "Antenna B" --secs 1    # at slot − 90 s
start_capture_iq  duration 660 out tests/modes/navtex/capture.cf32        # whole 10-min slot
listen            516.5k --secs 300   (× 2)
decode            navtex --path tests/modes/navtex/capture.cf32 --speed 10
```

Pass = the replay contains each live `ZCZC … NNNN` message verbatim.

## Notes

- The replay ran at 4× and hit `decode`'s 120 s wall-clock ceiling:
  480 of 660 s played. Use `--speed 10` for a full slot (HEADWINDS #28).
- Live missed CA16, which the replay has. `live-text.txt` is what the
  store still held (512 records), and the per-character records may have
  hit the kind's history cap (HEADWINDS #29). The October notes already
  asked for line/message-mode NAVTEX records.
- Astoria NMW (slot W, 03:40) wasn't heard — 900 km, as in October.
