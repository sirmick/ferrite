# wbfm — wideband FM broadcast + RDS

**Proven live 2026-11-09 ~23:58 UTC; replay agrees.**

| | |
|---|---|
| Station | 94.5 MHz, RDS PI `0x292B` (10539), PTY 7, PS scrolls `RNV / En / Espiritu / y En / Verdad / Abre el / Cielo` |
| Antenna | **A** (discone behind the FM bandstop), dial gain **40** → IFGR 46, RFGR 0 (LNA state 0), AGC off |
| Radio | RSPdx 224001D748 on devel USB, 2.4 MS/s, LO 106.332 → retuned per station |
| Live (`listen.json`) | 60 s: **697 RDS groups (11.6/s, ideal 11.4)**; RadioText `Abre el Cielo - En Espiritu y En Verdad - RNV`, PS `RNV` |
| Capture | `capture.cf32` — 30 s narrowband channel tee, 240 kS/s cf32 (7.2 M samples, 58 MB); sidecar `capture.json` |
| Replay (`decode.json`) | 339 groups (11.3/s), same PI / PTY / RadioText, full PS scroll cycle |

## Steps (MCP tool → same CLI verb)

```
device select  driver=sdrplay,serial=224001D748          # after every daemon restart
listen         94.5M --preset wbfm --antenna "Antenna A" --gain 40 --secs 60
start_capture_iq  94.5M duration 30 out tests/modes/wbfm/capture.cf32
decode         wbfm --path tests/modes/wbfm/capture.cf32 --speed 4
```

Pass = PI `0x292B` and the RadioText above, in both live and replay.

## Notes

- **Antenna choice beats the station table.** The profile's FM row sends
  88–150 MHz to **B at gain 22**; on B, 106.5 sat ~4 dB over a −45 dBFS
  floor (overload) and RDS never locked. A at gain 40 is clean (the
  bandstop takes the edge off the strong locals). Matches the 2026-10-14
  RDS notes ("antenna A … loop B is far worse"). Station row not changed —
  Mick to decide.
- **KEZR 106.5 (PI `0x1D2B`) was the first try** — live RDS ran but only
  3.0 groups/s, and its PS scrolls a slogan/song, so no name or RT was
  confirmed in 2 min (the decoder emits PS/RT only after a whole pass is
  seen twice — by design, so the readout never shows garble). Its 20 s
  capture decodes 6.7 groups/s offline. Kept out of the tree
  (`.run/proofs/kezr-*`).
- Audio itself (the FM demod) isn't separately proven here — RDS is a
  57 kHz subcarrier on the same demodulated MPX, so a clean RDS lock at
  ideal group rate implies a clean demod. An audio capture + transcript
  could be added (KEZR is English).
- Before this session RDS reported no health at all, so neither `listen`
  nor `decode` could tell "no RDS" from "groups arriving, names
  unconfirmed". Fixed: RdsDemod health + an `rds:` verdict line.
