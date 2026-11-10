# trunk-p25 — P25 trunk following (SVRCS)

**Proven live 2026-11-10 00:39–00:41 UTC. Live only (no capture: the
mode owns a 9.6 MS/s window, ≈ 77 MB/s).**

| | |
|---|---|
| System | **P25 WACN BEE00, SYSID 5E4, NAC 5E2, RFSS 1 site 2** — SVRCS (radioreference sid 7804); CC 774.20625 MHz |
| Window | centre 772 MHz, 768.2–775.8 MHz at 9.6 MS/s |
| Antenna | **A** (discone), gain 40, AGC off |
| Live (`status.json`) | 90 s: **14 recorded clear calls**, 13 talkgroups (clear: 1572, 1801, 4773, 4774, 4796, 4798; encrypted: 1301, 155x, 1579, 1802), site map (secondary 1-2, adjacent 1-3, …) |
| Audio | clear calls → `samples/calls/<ms>-tg<N>.wav` (e.g. `1794271276026-tg4774.wav`) |

## Steps

```
trunk start  774.20625M --center 772M --antenna "Antenna A" --gain 40 --force
# wait 60–90 s
trunk status          # system, sites, talkgroups, recent_calls
trunk stop            # restores the receiver preset + source
```

Pass = `system.sysid == "5E4"`, ≥ 1 clear call with a recorded WAV,
encrypted calls carry no audio.

## Notes

- `trunk start` without `--force` is 409 `RADIO_BUSY` while a receiver
  runs — expected (mode owns the radio).
- The clear-only rule held: 6 encrypted calls in the recent list, none
  with a `path`.
- Replay proof route, if wanted: the stage-1 oracle e2e
  (`blocks/tests/p25_control_e2e.rs`) already covers the CC decoder on a
  40 s off-air fixture; a voice-channel capture would be a narrow
  (≈ 48 kHz) tee of one carrier, not the whole window.
- Call WAVs are real public-safety / transit audio — keep them out of
  git (samples/calls is gitignored).
