# Discovery worker · first rounds

[Listening ledger](../README.md) · [Worker and local queries](../../tools/discovery/README.md)

San Jose, December 13, 2026 UTC. Ferrite and the RSPdx on devel.
These results cover the startup checks and first scheduled round.
The overnight session was still running when this note was written.

## What the receiver measured

- 20:58:18 UTC · A 35-second 14.074 MHz FT8 check on loop B at 36 dB
  produced 15 messages across two completed slots.
- 20:59:12–21:00:31 · A separate six-band trial profiled four HF spans and
  two repeater subbands. It saved two six-second IQ follow-ups at 8 kS/s.
  The trial released the receiver. Its history is separate from the
  scheduled run.
- 21:05:42–21:07:30 · First scheduled round. The 20 m FT8 check produced
  11 events across two slots. The worker inspected eight HF peaks. Two
  keyed signals on 10 m produced fragments. One fresh narrow follow-up
  was retained locally. No keyboard message was verified.

| Span (MHz) | Antenna and gain | Sample length | Peak rows |
|---|---|---:|---:|
| 14.000–14.100 | B loop, 36 dB | 8 s | 67 |
| 7.000–7.100 | C longwire, 28 dB | 8 s | 7 |
| 3.500–3.600 | C longwire, 28 dB | 8 s | 3 |
| 28.000–28.110 | C longwire, 28 dB | 8 s | 80 |
| 146.600–146.995 | A discone, 35 dB | 4 s | 15 |
| 441.700–442.090 | A discone, 35 dB | 4 s | 200, at limit |

These are spectral peaks before grouping into frequency cells. The last
row reached the spectrum API cap. A single emitter can produce several
peaks. The first visit establishes a baseline and cannot establish novelty.
The two higher bands received power measurements only.

## Offline comparison

The same release build inspected nine-second file snapshots of
remodulated [reference recordings](../../scripts/prove-receivers.py)
with a 650 Hz expected width. This exercise used automatic preset
selection and the preset dial estimates instead of supplying the known
mode. Results varied with the portion of the recording captured.

| Input | Result |
|---|---|
| 45.45 baud RTTY | Correct polarity ranked first out of three trials and recovered the reference phrase |
| BPSK31 | Recovered the reference phrase |
| Contestia 8/500 | Correct decoder ranked above Olivia and recovered the phrase |
| Olivia 8/500 | Correct decoder tried, partial text only |
| DominoEX 16 | Correct polarity ranked first and recovered the phrase |
| THROB4 | Recovered the phrase after the earlier heuristic had suggested CW |
| MT63 1000L | Both interleavers tried, neither recovered the phrase in this window |

Longer synchronized captures are the next check for Olivia and MT63.
Text rankings are aids to review. Neither a plausible word count nor
a matching bandwidth establishes a protocol ID.
