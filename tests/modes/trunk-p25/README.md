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

## Audio quality — 2026-11-10 fix (was "unintelligible")

Test bed: a 20 s wideband capture of the live window (`capture iq
--wideband`, 1.5 GB, local only), one carrier cut out to 48 kHz, its
detector output fed to `dsd-fme -f2 -X BEE005E45E2 -Z` and scored by
dsd-fme's own counters (`AMBE … err = [c0] [c1]`, `R-S ERR`). The
control channel is scored by the native decoder's `tsbk_ok/bad`.

| | before | after |
|---|---|---|
| CC (774.20625) bad TSBKs | 37–39 % | **3 %** offline, **7 %** live |
| Phase II voice (770.55625, TG 4777), clean AMBE frames | 41 % | **83 %** |
| heavily-errored AMBE frames (c0 ≥ 2) | 138 | **38** |
| live `out`, ASR (sherpa, 90 s) | nothing | recognizable dispatch / transit speech |

Three causes, three fixes (`blocks/src/p25/trunk.rs`):

1. **Detector.** SVRCS Central is a *simulcast* cell (LSM / CQPSK); a
   plain FM discriminator integrates noise over the symbol and wraps on
   ±3π/4. Now every channel goes RRC (α 0.2) → phase change across one
   symbol (`Detector::Differential`, 4800 Bd CC / Phase 1, 6000 Bd
   Phase II). Same four levels as C4FM, so it suits non-simulcast too.
2. **Frequency error.** The RSPdx reads ≈ +0.72 ppm (+550–590 Hz here),
   a DC bias on the slicer. An AFC learns it off the always-on CC
   (`health.afc_hz` / `afc_ppm`) and every voice DDC is tuned with it
   from its first sample.
3. **Playout.** `out` used to sum every call and drop a call's queue at
   the CC's `end` — which runs ahead of dsd-fme, so call tails and
   anything buffered were lost, and Phase II's 80 ms bursts ran the
   real-time drain dry between them. Now: one talker at a time
   (scanner hold 1.5 s, same-TG reply first), a 300 ms jitter buffer,
   queues outlive the call by 1 s for the helper's late speech, and a
   call confirmed clear late plays from its first frame. The live
   stream's dropout rate now equals the per-call WAVs' (4.2 vs 4.1 /s).

Remaining: ~17 % of Phase II frames still errored — a coherent demod
with an equalizer (op25-style CQPSK) would be the next step.
