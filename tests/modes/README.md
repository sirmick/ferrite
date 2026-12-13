# Per-mode live proofs

One folder per mode (`tests/modes/<preset-slug>/`): proof that the whole
system — antenna, radio, preset, decoder, MCP — decoded a real off-air
signal, with the IQ captured while it did, so the proof can be replayed.

The live decode is the proof. The capture is what makes it repeatable; a
mode that can't be captured (ADS-B at 1090 MHz is too wide to keep) still
gets a folder with a live-only proof.

## A mode folder

```
tests/modes/<slug>/
  README.md      what was heard, when, on what antenna; the exact MCP calls; caveats
  capture.cf32   the IQ recorded during the live decode (when possible)
  capture.json   its sidecar: rate, centre, start_unix_ms, capture_source (antenna, gain…)
  proof.json     what `listen` (live) and `decode` (replay) returned
```

## Fixtures — the proofs as regression tests

Each proven mode keeps a trimmed copy of its capture as a committed
fixture, replayed by `cargo test -p ferrited --bin ferrited
mode_proof_fixtures_replay` — part of the local gate,
`scripts/ci-local.sh` (GitHub Actions doesn't fetch LFS, so it skips
them):

```
tests/modes/<slug>/
  fixture.wav    16-bit stereo WAV IQ, trimmed, original level (Git LFS)
  fixture.json   its sidecar (rate, centre, start_unix_ms, trimmed_from)
  expect.json    preset + what the replay must decode
```

`expect.json` keys: `preset`, `speed` (default 50), `transcribe`,
`freq_hz`, `needs` (`["sherpa"]` → skipped unless `FERRITE_TEST_SHERPA=1`),
`min_by_kind`, `text_contains` (joined text per kind), `field_values`
(each value must appear in some record), `field_min`.

Make one: `python3 tests/modes/fixturize.py <slug>/capture.cf32
<slug>/fixture.wav [start_s] [dur_s]`, replay it with `decode`, write
`expect.json` from what live decoded. Keep the level (fixturize does) —
decoders and audio chains are level-sensitive. Never make a fixture of
private traffic (pager).

Without `git lfs pull` the fixtures are pointer files and the test skips
them.

## Procedure (all MCP; the CLI verb is the same op)

1. **Live + capture in one call:** `listen` with the preset, `secs` as the
   ceiling, `capture_out: tests/modes/<slug>/capture.cf32`, and for
   bursty channels `until: N` (stop after N decodes). The reply's decodes
   are exactly what the capture holds; its `capture.sidecar` has
   `start_unix_ms` and the front end. For slot modes start ~2 s before a
   boundary and run past the next one (FT8 ≥ 16 s, WSPR ≥ 125 s).
   (`start_capture_iq` still works mid-listen; its job carries the
   `live_decodes` of its window.)
2. **Replay:** `decode` with `path:` the capture and the same preset —
   `transcribe: true` for voice channels, `redact: true` for pagers. It
   must agree with step 1.
3. Write `README.md` + the JSON replies; add the mode's row below.
4. Log anything that fought you in [HEADWINDS.md](HEADWINDS.md).

## Status

| Mode (preset) | Live proof | IQ captured | Replay decodes | Date | Notes |
|---|---|---|---|---|---|
| [adsb](adsb/README.md) | ✅ 46 707 msgs, 62 aircraft / 40 s | ✅ 3 s only, 2 MS/s (48 MB) | ✅ 3 917 msgs, 69 aircraft | 2026-11-10 | Antenna A, AGC |
| [cw](cw/README.md) | ✅ 40 m QSO on 7.050010 | ✅ 60 s, 6 kS/s (2.9 MB) | ✅ text = live (bar 2 spaces) | 2026-11-10 | Antenna C; fldigi child decode |
| [dmr](dmr/) | ⏳ 441.85 idle (noise only) | — | — | 2026-11-10 | verdict now says "no verified DMR" on noise; retry when active |
| [ft8-ft8](ft8-ft8/README.md) | ✅ 20 m, 14 decodes / 4 slots | ✅ 33 s, 12 kS/s (3.2 MB) | ✅ 8 / 3 slots, ⊂ live | 2026-11-10 | Antenna C gain 50 |
| [navtex](navtex/README.md) | ✅ NMC 518 kHz, CA35 BNM list | ✅ 660 s (40 MB) | ✅ CA35 verbatim + CA16 | 2026-11-10 | Antenna B; decode at --speed 10 |
| [nbfm](nbfm/README.md) | ✅ 444.900 (A) + 147.180 (B) speech | ✅ 150 s via `listen --capture` | ✅ same repeater ID transcribed | 2026-11-10 | |
| [nwr](nwr/README.md) | ✅ voice: forecast transcript; EAS — (no alert) | ✅ 30 s, 25 kS/s (6 MB) | ✅ `decode --transcribe`: same forecast | 2026-11-10 | Antenna B; EAS on a Wednesday |
| [packet](packet/README.md) | ✅ APRS 144.39, 3 frames / 90 s | ✅ 150 s, 25 kS/s (30 MB) | ✅ 3 = 3 identical | 2026-11-10 | Antenna B; capture ≥ 150 s |
| [pager](pager/README.md) | ✅ FLEX 929.614, 82 pages / 60 s | ✅ 30 s, 25 kS/s (6 MB) — **private, never commit** | ⚠️ 12/18 in window, ⊂ live; 1 frame 1/7 | 2026-11-10 | Antenna A; POCSAG not seen yet |
| [rtl433-433](rtl433-433/README.md) | ✅ 37 decodes / 90 s, 7+ models | ✅ 60 s, 250 kS/s (120 MB) | ✅ 25 = 25, same 10 sensors | 2026-11-10 | Antenna A |
| [trunk-p25](trunk-p25/README.md) | ✅ SYSID 5E4, 14 clear calls / 90 s | — (9.6 MS/s window) | — | 2026-11-10 | Antenna A; live only |
| [wefax](wefax/README.md) | ✅ NMC 4346, Pacific surface analysis | ✅ 840 s, 8 kS/s (54 MB) | ✅ in-app WefaxDemod: 1069 lines, phased | 2026-11-10 | Antenna C |
| [wspr](wspr/README.md) | ✅ 20 m, `WW0WWV DN70` | ✅ 125 s, 12 kS/s (12 MB) | ✅ identical spot, same slot | 2026-11-10 | Antenna C |
| [wbam](wbam/README.md) | ✅ 810 KGO, fluent transcript | ✅ 30 s, 12 kS/s (2.9 MB) | ✅ `decode --transcribe`: speech (weak audio) | 2026-11-10 | Antenna B dial 40 |
| [wbfm](wbfm/README.md) | ✅ 94.5 RDS PI 0x292B + RT, 11.6 groups/s | ✅ 30 s, 240 kS/s (58 MB) | ✅ same PI / RT | 2026-11-09 | Antenna A gain 40; station table's B/22 overloads |
