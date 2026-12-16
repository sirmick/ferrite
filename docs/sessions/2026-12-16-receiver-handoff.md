# Ferrite receiver milestone · December 16, 2026

The receiver and discovery work integrates with 0.11.0 at `95b9564`.
The [listening ledger](../../analysis/README.md) links the signal reports,
[coverage matrix](../../analysis/modes.md) and outstanding issues.

## Where to resume

The [keyboard watcher](../../tools/discovery/README.md#longer-hf-keyboard-windows)
was launched on devel for a finite run ending December 16 at 14:00 Pacific
(22:00 UTC). It samples one band for 90 seconds every ten minutes and
skips a round if another daemon is already running. It releases the
receiver before replay. No recurring job was installed.

First check the private `keyboard/run.log` and `keyboard/windows.jsonl`
under the discovery root. Count completed rounds, skips and modem trials
by band. Replay the best candidates at the reported offset, compare
polarities, and look for repeated calls or coherent text before adding a
live proof. An empty trial list means the detector found no candidate.
It does not rule out activity in the saved slice. The early 40 m rounds
were quiet. Keep raw survey data on the receiver host.

## Decisions and verification

- SQLite holds sampled occupancy and aggregate evidence locally.
  No network report endpoint was added. A separate local keyboard run
  preserves the original narrow IQ interval for slower decoders.
- The [listening bench](../../analysis/2026-12-16-keyboard/README.md)
  runs fldigi in the browser. Its generated HTML and optional external
  audio remain local. Chromium recovered the San Jose PSK31 CQ and the
  four reference texts from a fresh default build.
- The workspace and release DSP tests, replay fixtures, Rust formatting
  and Clippy, WASM check and build, web checks and production build
  passed locally. The Python analysis and discovery tests and 12 offline
  preset checks passed. Live reception is separate from fixture coverage.
- Keep RF-015 and RF-016 open. The narrow spectrum cap can hide peaks,
  and short windows can miss interleaved text. RF-024 and RF-025 track
  missing WSPR health and stale metadata during an active capture.

The previous local main including the separate RSP driver merge is
preserved at `local/main-rsp-driver-20261216` (`d336a1e`). Review it
separately. Existing untracked W1AW and full weather fax capture notes
were left untouched.
