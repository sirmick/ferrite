# Trunk voice and sweep checks

[Listening ledger](../README.md) · [Earlier control-channel survey](../2026-12-13-1851-san-jose/README.md)

December 13, 2026 UTC, San Jose area. The RSPdx used discone A with
AGC off. The live voice check followed clear calls on two sites of the
same system. Encrypted traffic was skipped. Parakeet TDT ran locally on
devel. Whisper provided a second reading of the same audio.

## A short sample of local activity

| UTC request through stop | P25 control MHz | Listen | Valid blocks | Calls counted | Calls followed |
|---|---:|---:|---:|---:|---:|
| 19:06:23–19:07:57 | 774.20625 | 90 s | 2,965 | 25 | 16 |
| 19:07:57–19:09:11 | 772.30625 | 70 s | 2,185 | 35 | 21 |

The trunk-p25 preset used a 772 MHz center, 9.6 MS/s window, 44 dB gain
and up to five carriers. Counters were read at the last poll of each
window. Both sites stayed locked at every poll. The speech service
produced 23 distinct call records, 21 with nonempty text. Some were
single words or garbled fragments. Calls can overlap or refer to the
same event.

The most consistent themes were transport coordination and emergency
medical response. A possible traffic collision appeared in a single
uncorroborated passage. The sample cannot establish a citywide picture,
incident count or outcomes. No audio, transcripts or personal details
are included in this report.

## Receiver checks

Each temporary receiver session began with a six-second 88.5 MHz WBFM
check on A at 25 dB. The first returned one fresh RDS event. Spectrum
checks used antenna A at 35 dB with 1.2 MHz spans and 610 Hz reported
resolution. Measurements used only spectral power.

At 19:06:11 a ten-pass sweep centered on 360.125 MHz returned two of
eight clusters with truncation indicated. The first shifted-center
checks near 388 MHz lacked consecutive stable matches. The detector
requires two complete, untruncated sweeps with compatible settings.
See the [comparison rules](../../docs/02-protocol.md#sweep-results).

Further trials from 19:09:30 to 19:11:08 near 388 and 391 MHz produced
no live flag. At the lower 7 dB threshold several clusters covered nearly
the entire span despite zero reported duty. That needs investigation.
Replaying the earlier [z388 and g388 peak measurements](../2026-12-13-1851-san-jose/peaks.csv)
through the comparison code did flag a potential artifact. A 175,000 Hz
receiver shift moved the peak 175,028 Hz. This was a replay of measurements,
not a fresh detection. The final receiver readback was stopped on SineSource.
