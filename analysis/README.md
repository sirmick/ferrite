# Listening ledger

[Sessions](#sessions) · [Ranked fixes](#ranked-fixes) · [Add a session](#add-a-session) · [Ferrite](../README.md)

## Sessions

Newest first by UTC start. All four reports below cover live reception in the San Jose area. The panel walkthrough also revisits earlier observations.

| Start (UTC) | Report | Highlights | Evidence |
|---|---|---|---|
| 2026-12-13 18:07 | [HF hunt](hf-hunt-2026-12-13/README.md) | K6XX and VA3AR on 10 m, W6WX beacon on 20 m, unidentified four-tone burst | [Morse clips](hf-hunt-2026-12-13/README.md#three-clips) · [IQ replay](hf-hunt-2026-12-13/README.md#replay-of-the-four-tone-burst) |
| 2026-12-13 01:35 | [Five listens in the AI panel](../docs/field-notes.md) | FM station IDs and a two-band FT8 comparison | [Prompts and results](../docs/field-notes.md#three-fm-stations) |
| 2026-12-13 00:40 | [South Bay survey](san-jose-signals-2026-12-13/README.md) | Aircraft, weather sensors, FT8 and weather fax | [FT messages](san-jose-signals-2026-12-13/weak-signals.csv) · [Grid distances](san-jose-signals-2026-12-13/grids.csv) |
| 2026-12-12 23:49 | [Voice and broadcast survey](san-jose-radio-2026-12-12.md) | AM traffic reports, FM and weather radio | [Measurements](san-jose-radio-2026-12-12.csv) |

## Ranked fixes

Rank reflects the risk of publishing incorrect observations, then the impact on repeatability and the strength of the evidence. Each ID links to the original observation. All five are open.

| Rank | ID | Impact | How to verify the fix |
|---|---|---|---|
| 1 | [RF-002](hf-hunt-2026-12-13/README.md#rf-002) | A running capture can still show the previous frequency. A logger could mislabel an entire recording. | Alternate two center frequencies. The job should distinguish pending tuning from confirmed capture and report the same center as the final sidecar. |
| 2 | [RF-001](hf-hunt-2026-12-13/README.md#rf-001) | A stopped receiver reports a no-op after saving a new source. Automation cannot tell whether the change took effect. | Switch sources while stopped, then repeat the identical request. Distinguish a saved change, a live change and a true no-op. |
| 3 | [RF-003](hf-hunt-2026-12-13/README.md#rf-003) | Event counts, character counts and a truncated text history can make noise look like successful RTTY copy. | Replay more than 20 events. Label each unit, flag truncation and show how to retrieve the complete window. |
| 4 | [RF-005](hf-hunt-2026-12-13/README.md#rf-005) | Missing replay metadata and a stub CLI waste time when reproducing a report. | Document a working stereo IQ example and report all missing prerequisites together for a mono WAV without metadata. |
| 5 | [RF-004](hf-hunt-2026-12-13/README.md#rf-004) | FT4 timing comments disagree with the implementation. The unidentified burst alone cannot establish a decoder failure. | Check slot boundaries against a known-good FT4 recording, test expected copy and align the comments with measured behavior. |

## Add a session

1. Create `analysis/YYYY-MM-DD-HHMM-topic/README.md` using the UTC start. Keep recordings, sidecars and measurements beside the report.
2. Record the region, receiver, antenna, gain, frequency, preset, duration and timestamps. Separate live reception from replay, literal copy from interpretation, and misses from untested modes. Omit serials, precise locations and private traffic.
3. Prepend one row to [Sessions](#sessions) and link the report back here. Include a direct link to the strongest evidence.
4. Reuse an existing finding ID for repeat observations. For a new finding, assign the next unused RF number and link its evidence. Change ranks independently of IDs. When fixed, move the row to a resolved section with the commit and verification result.
