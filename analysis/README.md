# Listening ledger

[Sessions](#sessions) · [Receive-mode coverage](modes.md) · [Ranked fixes](#ranked-fixes) · [Add a session](#add-a-session) · [Ferrite](../README.md)

[December 14 daily report, station log and amateur radio news](2026-12-14-digest/README.md)

## Sessions

Newest first by UTC start. The reports below cover live reception in the San Jose area. The panel walkthrough also revisits earlier observations.

| Start (UTC) | Report | Highlights | Evidence |
|---|---|---|---|
| 2026-12-16 06:02 | [HF keyboard hunt](2026-12-16-keyboard/README.md) | Four bands and an interactive decoder demonstration | [Build the bench](2026-12-16-keyboard/README.md#build-the-bench) · [Preview](2026-12-16-keyboard/preview.png) |
| 2026-12-16 05:38 | [Shortwave time codes and digital modes](2026-12-16-odd-signals/README.md) | WWV markers, 160/80/40 m FT8 and ISM sensors | [Plot](2026-12-16-odd-signals/clock.png) · [Audio](2026-12-16-odd-signals/minute.wav) · [Messages](2026-12-16-odd-signals/ft8.csv) |
| 2026-12-13 20:58 | [Discovery worker](2026-12-13-2058-discovery/README.md) | Six-band occupancy and parallel decoder trials | [First round](2026-12-13-2058-discovery/README.md#what-the-receiver-measured) |
| 2026-12-13 19:54 | [Mode hunt](2026-12-13-1954-mode-hunt/README.md) | USB, LSB and DMR on air, plus 12 decoder checks | [Spectra](2026-12-13-1954-mode-hunt/signals.png) · [Replay](../scripts/prove-receivers.py) |
| 2026-12-13 19:05 | [Trunk voice and sweep checks](2026-12-13-1905-san-jose/README.md) | Local speech recognition on two sites and peak reporting | [Aggregate counts](2026-12-13-1905-san-jose/README.md#a-short-sample-of-local-activity) |
| 2026-12-13 18:51 | [P25 and spectrum survey](2026-12-13-1851-san-jose/README.md) | Two systems, three sites and a moving comb | [Zoom comparison](2026-12-13-1851-san-jose/comb.png) · [Peak log](2026-12-13-1851-san-jose/peaks.csv) |
| 2026-12-13 18:42 | [Receiver regression check](#receiver-regression-check) | 9 FT8 events and three wideband retunes | [Capture results](#receiver-regression-check) |
| 2026-12-13 18:07 | [HF hunt](hf-hunt-2026-12-13/README.md) | K6XX and VA3AR on 10 m, W6WX beacon on 20 m, unidentified four-tone burst | [Morse clips](hf-hunt-2026-12-13/README.md#three-clips) · [IQ replay](hf-hunt-2026-12-13/README.md#replay-of-the-four-tone-burst) |
| 2026-12-13 01:35 | [Five listens in the AI panel](../docs/field-notes.md) | FM station IDs and a two-band FT8 comparison | [Prompts and results](../docs/field-notes.md#three-fm-stations) |
| 2026-12-13 00:40 | [South Bay survey](san-jose-signals-2026-12-13/README.md) | Aircraft, weather sensors, FT8 and weather fax | [FT messages](san-jose-signals-2026-12-13/weak-signals.csv) · [Grid distances](san-jose-signals-2026-12-13/grids.csv) |
| 2026-12-12 23:49 | [Voice and broadcast survey](san-jose-radio-2026-12-12.md) | AM traffic reports, FM and weather radio | [Measurements](san-jose-radio-2026-12-12.csv) |

## Ranked fixes

| Rank | ID | Impact | How to verify |
|---|---|---|---|
| 1 | [RF-015](2026-12-13-2058-discovery/README.md#what-the-receiver-measured) | The narrow spectrum API returned the 200-peak limit on 70 cm. Missing cells can look quiet. | Subdivide a capped span and compare the merged cells with an uncapped reference. |
| 2 | [RF-016](2026-12-13-2058-discovery/README.md#offline-comparison) | Short snapshots can miss interleaved text, even when the correct decoder is tried. | Compare several capture lengths against the same Olivia and MT63 reference signals. |
| 3 | [RF-024](2026-12-16-odd-signals/README.md#receiver-notes) | A WSPR listen reports no decoder health even after a completed slot. | Return slot start, samples and spot count. Verify a quiet complete slot is distinguishable from no drain. |
| 4 | [RF-025](2026-12-16-odd-signals/README.md#receiver-notes) | The initial channel IQ sidecar showed the prior band's LO plus the new shift. | Retune from ISM to HF and compare metadata at start and completion with source readback. |

### Resolved

Ranks below reflect priority within each round of fixes.

| Rank | ID | Change | Verification |
|---|---|---|---|
| 1 | [RF-010](../server/src/sweep_api.rs) | Measure clustering, duty and relative peak strength against the same per-pass floor. | A 50 dB floor jump across 16 passes preserved the single narrow signal and created no extra peaks. |
| 2 | [RF-011](../docs/02-protocol.md#speech-review) | Label speech fragments, empty output and review cues independently of record availability. | Synthetic durations, repetition, noise markers and pre-limit counts. These tests do not measure recognition accuracy. |
| 1 | [RF-012](2026-12-13-1954-mode-hunt/README.md#acquisition-check) | Channelizer replay recordings now stop at the sample limit and file sources propagate RF center. | A ten-second snapshot at 8 kS/s held 80,000 samples and retained 14.070 MHz. |
| 2 | [RF-013](../blocks/tests/fldigi_modes_e2e.rs) | Fixed the cached DominoEX reverse flag. | Both orientations recover the phrase only with matching polarity. |
| 3 | [RF-014](2026-12-13-1954-mode-hunt/README.md#live-windows) | Report FEC-verified embedded DMR blocks even without a call header. | Regression uses the live counters from 441.850 MHz. |
| 1 | [RF-008](../docs/02-protocol.md#sweep-results) | Flag receiver-relative motion without hiding peaks. | A [recorded peak pair](2026-12-13-1905-san-jose/README.md#receiver-checks) matched within 28 Hz. Synthetic fixed peaks remained unflagged. The live retest was inconclusive. |
| 2 | [RF-009](../docs/02-protocol.md#sweep-results) | Count clusters before applying the display limit. | A live sweep showed two of eight and flagged truncation. Tests cover equal and higher limits. |
| 1 | [RF-006](../server/src/sweep_api.rs) | Validate first and restore receiver state on sweep failure or cancellation. | [Live disconnect](2026-12-13-1851-san-jose/README.md#measurement-notes), empty result regression, stopped and running checks. |
| 2 | [RF-007](../docs/02-protocol.md#radio-mode-diagnostics) | Trunk status includes control freshness, worker state and skipped calls. | [Quiet locked site](2026-12-13-1851-san-jose/README.md#three-control-channels), simulated lost control and missing worker tests. |
| 1 | [RF-002](hf-hunt-2026-12-13/README.md#rf-002) | [Capture phases](../docs/02-protocol.md#listening-windows-and-captures) separate setup from recording. Metadata uses the source at start. | Registry test follows preparing, recording and final LO. Both [software](../server/tests/capture_smoke.rs) and [hardware](#receiver-regression-check) checks passed. |
| 2 | [RF-001](hf-hunt-2026-12-13/README.md#rf-001) | Source PATCH distinguishes a stored change from a live apply and an unchanged request. | Repeated the same stopped edit over HTTP. Only the second reported a no-op. |
| 3 | [RF-003](hf-hunt-2026-12-13/README.md#rf-003) | Event counts, truncation and [bounded retrieval](../docs/02-protocol.md#listening-windows-and-captures) are explicit. | A 46-event test returned 20 records. The MCP filter excluded events outside the window. |
| 4 | [RF-005](hf-hunt-2026-12-13/README.md#rf-005) | [IQ preflight and mono audio CLI](../README.md#choosing-a-recording-format) share WAV parsing. | HTTP reported format and metadata errors together. The CLI decoded two generated slots in each mode. |
| 5 | [RF-004](hf-hunt-2026-12-13/README.md#rf-004) | [FT4 timing comments and test](../blocks/src/ft8.rs) now agree on 105 symbols × 48 ms. | The monitor copied `CQ K1ABC FN42` in 5,040 ms. The field burst remains unidentified. |

### Receiver regression check

San Jose area, December 13, 2026, 18:42:23–18:43:08 UTC. RSPdx, loop B,
36 dB, AGC off. A 35 s live `ft8-ft8` listen at 14.074 MHz returned nine
events in three slot drains including a partial first slot. All nine records
fit in the reply.

With that graph still running, three 1.5 s wideband captures at 2.4 MS/s
started at 18:43:01, :03 and :05 UTC. The requested centers were 14.230,
14.180 and 14.230 MHz. Each job began in `preparing` with a null center.
For all three, the recording center, final job center and sidecar agreed
with the request. Each file held 3,600,000 samples. The receiver was
stopped and temporary recordings discarded.

## Add a session

1. Create `analysis/YYYY-MM-DD-HHMM-topic/README.md` using the UTC start. Keep recordings, sidecars and measurements beside the report.
2. Record the region, receiver, antenna, gain, frequency, preset, duration and timestamps. Separate live reception from replay, literal copy from interpretation, and misses from untested modes. Omit serials, precise locations and private traffic.
3. Prepend one row to [Sessions](#sessions) and link the report back here. Include a direct link to the strongest evidence.
4. Reuse an existing finding ID for repeat observations. For a new finding, assign the next unused RF number and link its evidence. Change ranks independently of IDs. When fixed, move the row to a resolved section with the commit and verification result.
