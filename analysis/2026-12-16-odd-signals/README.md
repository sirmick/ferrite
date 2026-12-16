# A clock hiding under the noise

[Listening ledger](../README.md) · [Filtered audio](minute.wav) · [Narrow IQ](timing.wav) · [Metadata](timing.json) · [Decoder](clock.py) · [FT8 messages](ft8.csv)

San Jose area, December 16, 2026 UTC. The local evening was December 15.
Ferrite ran on devel with an SDRplay RSPdx, AGC off. The first check
was an amateur-band RSID listen. No earlier pipeline was running.

## WWV at 2.5 MHz

**Strong station identification, partial time-code recovery.** At
05:43:16.635 UTC the longwire recorded 122 seconds of IQ with the USB
preset, 30 dB, 8 kS/s. I recovered the 100 Hz subcarrier using a phase
estimate of the AM carrier. The decoder found the same ten-second marker
phase in each of two minutes and a minute boundary 43.43 s into the clip.
The phase search used the recording alone. Receiver buffering and tuning
latency make this unsuitable as a clock accuracy measurement.

For a separate check I measured 800 ms of audio at every second boundary
in the original 8 kS/s IQ. The strongest two 1 kHz pulses were at
43.43 and 103.43 seconds, 21 and 19 dB over the median. The 1.2 kHz
component did not show that pattern. [NIST's broadcast format](https://www.nist.gov/pml/time-and-frequency-division/time-distribution/radio-station-wwv/wwv-and-wwvh-digital-time-code)
assigns 1 kHz minute markers to WWV and 1.2 kHz to WWVH. The evidence
supports WWV. It cannot exclude a weaker overlapping station.

![Recovered timing markers on the 100 Hz subcarrier](clock.png)

The data pulses are much less reliable. Averaging the two copies of
the day field gave day **350**, consistent with December 16. Lowering
the threshold by 0.07 relative units changed it to 370. The year units
nibble read 14, impossible for decimal digits. No full timestamp passed.
See the [NIST time code description](https://www.nist.gov/calibrations/upload/sp250-67.pdf#page=56)
for the pulse lengths and bit assignments.

The 13-second [audio](minute.wav) begins 42 seconds into the original
capture. It isolates the 100, 1000 and 1200 Hz components. Listen for the
minute tone about 1.4 seconds in. Nothing was synthesized. The separately
saved stereo IQ is normalized and decimated to 800 samples per second to
retain the subcarrier. It excludes the 1 kHz tone. To reproduce the
subcarrier check and figure with NumPy, SciPy and Matplotlib, run

```sh
python3 analysis/2026-12-16-odd-signals/clock.py
```

## Other reception

Times are UTC. A is the discone, B the loop and C the longwire.
The first three amateur-band IQ captures used the USB graph's raw source
tap at 2.4 MS/s. The FT checks used narrow slices of these same samples.
Slot counts are decoder drains and include partial edges.

| Start | MHz | Antenna / dB | Window | Result |
|---|---:|---|---|---|
| 05:38:58 | 7.070 | C / 28 | RSID, 12 s | 38 text events. No readable message or confirmed ID. |
| 05:39:12 | 7.200 center | C / 28 | IQ, 32 s | FT8 at 7.074, four messages in three drains. FT4 at 7.0475, zero in five. |
| 05:39:45 | 3.660 center | C / 28 | IQ, 25 s | FT8 at 3.573, two messages in one drain. FT4 at 3.575, zero in three. |
| 05:40:11 | 10.210 center | C / 28 | IQ, 23 s | FT8 at 10.136, zero in two drains. FT4 at 10.140, zero in three. |
| 05:41:25 | 7.850 | C / 36 | USB IQ, 18 s | No reliable CHU burst. |
| 05:42:25 | 3.330 | B / 38 | USB IQ, 18 s | No reliable CHU burst. |
| 05:42:46 | 5, 10, 2.5 | B / 36 and C / 30 | USB IQ, 4 s per setting | Tested 5 and 10 on both antennas, 2.5 on C. The 2.5 MHz recording had the strongest 100 Hz sidebands. |
| 05:45:22 | 433.920 | A / 46 | rtl433-433, 16 s | Five decodes, eleven pulse packages, four sensor families. |
| 05:45:50 | 7.0386 | C / 42 | WSPR, 142 s | Zero spots. The daemon logged a complete 05:46 slot with 45,000 samples. |
| 05:48:16 | 0.060 | B / 40 and C / 32 | USB IQ at 0.059, 5 s each | Strongest line on C. |
| 05:48:30 | 0.060 | C / 32 | USB IQ at 0.059, 132 s | Stable line near 59,999 Hz without identifiable WWVB pulses. |
| 05:50:44 | 1.840 | C / 35 | FT8, 38 s | One message in two slots at −14 dB. |
| 05:51:50 | 3.5686 | C / 38 | WSPR, 140 s | Zero spots. The 05:52 slot drained 44,997 samples. |

## Receiver notes

The CHU checks covered seconds 31–39 on each frequency. I looked for
the 2025 and 2225 Hz tones at 300 baud using the [CHU format](https://www.wavecom.ch/content/ext/MonitoringSystemOnlineHelp/worddocuments/chu.htm).
Neither window showed a reliable pair. The near-60 kHz line showed
little amplitude change when folded over one second. It lacked the
[NIST WWVB power reductions](https://www.nist.gov/pml/time-and-frequency-division/time-distribution/radio-station-wwvb)
needed for a pulse-width decode.

The ISM sensor families were Cotech 367959, Ambientweather F007TH,
LaCrosse TX141Bv2 and Acurite Tower. The two CRC-checked Cotech
reports agreed at 42.9 °F and 96% RH. These are device readings with
unknown placement. No individual device IDs are included.

The 40 m WSPR listen reported no health. The daemon slot log supplied
the sample count. While that recording was active the sidecar read
433.7534 MHz, even though the source was at 7.0302 MHz with an 8.4 kHz
channel offset. Its finalized center was correct at 7.0386 MHz. The
field log uses completed metadata.

At 05:54:23 UTC the temporary daemon restored WBFM and SineSource, verified a stopped pipeline and exited.
