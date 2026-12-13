# South Bay radio survey · 13 December 2026 UTC

The second listening session started at 00:40 UTC on 13 December, 4:40 p.m. Pacific on 12 December. All readings came through Ferrite's local API with a single SDRplay RSPdx. Each row represents a separate time window unless a multi-decoder preset is specified. A is the discone, B the loop and C the longwire.

[Open the standalone interactive log](radio-log.html) · [Reception overview](reception.png) · [Grid distances](grids.csv) · [FT message log](weak-signals.csv) · [Aircraft counts](aircraft.csv)

## Aircraft on 1090 MHz

- 00:40:53–00:41:18 · A, 48 dB. Two aircraft at the end of the first window.
- 00:41:19–00:41:54 · A, 60 dB. The last snapshot after reception stopped held 40 Mode S addresses, including 36 seen more than once, 25 with coordinates and 21 with a flight field. Six of the positioned reports fell within 37.2–37.5° N, 122.1–121.7° W, a broad rectangle around San Jose. Five were inside a few seconds earlier. These are approximate reception counts, not airport arrivals or counts within city limits.

The second sample followed the first without a receiver reset. Time, retained tracks and traffic changed too. The 60 dB setting merits a repeat. The 512 recent updates were a bounded history of repeated messages, not individual aircraft.

## VHF packet and marine traffic

- 00:41:55–00:43:01 · A, 35 dB, 144.390 MHz. The AX.25 decoder produced six APRS frames from six distinct callsigns in 65 s. Three were Mic-E, one was a position frame, and two were classed as other. One decoded position was within the same South Bay rectangle. No personal coordinates, packet bodies or identifiers are included.
- 00:43:02–00:43:38 · A, 37 dB, AIS. The source readback and both channel offsets placed the decoders at 161.975 and 162.025 MHz. A two-second spectrum showed brief peaks near both centers. Both decoders got samples, but no frame passed CRC in 36 s. The peaks cannot establish the presence of a vessel. A repeat at 48 dB from 01:07:44 to 01:08:44 also yielded zero valid frames.

## Weather sensors on 433.920 MHz

00:43:39–00:43:53 · A, 46 dB. Ferrite's rtl_433 decoder counted 14 pulse packages and 10 decoded events in 13 s, including repeated transmissions. Three distinct station models sent plausible CRC-checked temperature and humidity pairs.

| Sensor family | °F | Relative humidity | Wind as sent |
|---|---:|---:|---|
| Fineoffset WHx080 | 53.8 | 38% | 0 km/h |
| Ambientweather F007TH | 55.8 | 41% | — |
| Cotech 367959 | 52.6 | 45% | 0 m/s |

The Fineoffset temperature was transmitted as 12.1°C. An Acurite Tower repeatedly sent 13.5°C with 1% humidity, an outlier excluded from the range. A valid checksum cannot tell us where a device is, whether it is indoors, or how well it is calibrated. These are nearby radio observations, not a city weather report. No device IDs are retained here.

At 01:06:42 I repeated the 433.920 MHz check with the same front end for 60 seconds. There were 26 decoded events from 59 pulse packages. Twelve CRC-checked reports contained both temperature and humidity. Their ranges were 51.4–56.2°F and 40–52% RH. Reports can repeat. I did not match devices between passes or infer a temperature trend.

## Across the equator on 20 meters

At 00:48:15 and 00:48:45 UTC, the loop picked up FT8 reports from grid FF81, centered near 38.5° S, 63° W in Argentina. Both reported −13 dB and the same 1.2 s timing offset. Ferrite's spot map placed the grid center **10,326 km** from the center of CM97 on a bearing of 138°. The sender supplied the grid. Distance is approximate and does not locate the individual transmitter.

The API preset opened three USB branches simultaneously at 14.074 MHz for FT8, 14.080 for FT4 and 14.0956 for WSPR. The shared FT event stream carries the mode tag for each message. I used those tags because the common tuning context can show the WSPR dial for all branches.

The first loop pass at 38 dB stopped on a shutdown signal at 00:45:57, before its first WSPR slot drained. Ferrite saved 15 FT8 and 3 FT4 messages. After restart I tested the longwire at 22 dB for 20 s, then returned to the loop at 36 dB before 00:48 for a continuous pass.

The uninterrupted 271 s pass yielded 49 FT8 decodes. Ferrite reported zero WSPR spots for each full slot starting 00:48 and 00:50. Across all three passes, the API retained **65 FT8 and 3 FT4 messages**. Fifteen distinct grid squares were mapped. The 00:47:15 FT8 slot was still under way when the antenna changed, so I have not credited that message to a particular antenna.

Two spots were nearly equidistant in opposite directions. At 00:44:15 the report from EL95, near southern Florida, was 3,986 km east-southeast. At 00:50:30 the report from BL02, near Hawaii, was 3,986 km west-southwest. The distances match to the nearest kilometer. At 00:51:30 the receiver also heard EK09, centered near Mexico City.

## Weather fax

I set Ferrite's WEFAX preset by assigned carrier. The API applied the 1,900 Hz USB offset, with black and white expected about 400 Hz either side of the assigned frequency. A short sweep on B and C covered these channels in MHz.

| Station in Ferrite's band plan or preset | Assigned channels tested |
|---|---|
| Point Reyes | 8.682, 12.786, 17.1512 |
| Honolulu | 9.9825, 11.090, 16.135 |
| Kodiak | 4.298, 8.459, 12.4125 |

At 00:52 the strongest short-window contrast around the two fax tones was on 4.298 MHz. The follow-up spectrogram did not show clear fax structure or a decoder lock. At 00:53:31 I left C on 8.682 MHz at 27 dB (8.6801 MHz USB dial). A three-second snapshot at 00:56:42, analyzed twice without retuning, produced no distinct spectral peak within ±2 kHz of either 8.459 or 8.682 MHz. Neither result rules out a transmission at a different time.

The live hold lasted 13 minutes 10 seconds, from 00:53:31 to 01:06:41. The API showed continuous sample processing but no start, phasing or image-line event. A transmission is not guaranteed within a chart-length window.

### Archive test, separate from live reception

I submitted the project's [archived 10 November recording](../../tests/modes/wefax/README.md) to POST `/api/decode` at 30× speed. The recording was made at 4.3441 MHz USB for the 4.346 MHz Point Reyes transmission. The decoder returned one start, one phasing event, 26 progress events and one end event, with 1,069 image lines, 120 lines per minute and −12.5 ppm slant. I retrieved the [original raster](point-reyes-replay.png) from `/api/images/wefax/`. The [interactive log](radio-log.html) rotates it for reading and can show the whole raster. This historical chart includes visible weather fronts, pressure contours and the west coast of North America.
