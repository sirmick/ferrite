# San Jose listening log · 12 December 2026

Receiver clock in UTC, starting 23:49 (15:49 Pacific). SDRplay RSPdx via Ferrite's localhost REST API. A is the discone, B the loop, C the longwire. Frequencies are dial MHz. The receiver was in San Jose's listening area. A received signal alone does not establish the transmitter's location.

## What worked

| Goal | Most useful settings from this survey | Result |
|---|---|---|
| Regional news and traffic | B, 740 kHz AM, 30 dB | Two intelligible traffic bulletins, at 15:58 and 16:28 Pacific |
| Regional weather | A, 162.400 MHz NWR, 25 dB | Forecast, coastal buoy report and inland observations |
| Broadcast identification | A, stereo wide FM, 22–25 dB | Bay Country, Bolly 92.3 and Amor. MIX 1065 also decoded at 38 dB |
| Weak signals | B on 20 m and C on 40 m, 33 dB | 17 FT8 and 5 FT4 messages in timed windows |

[Download the observation table](san-jose-radio-2026-12-12.csv). It covers 49 successful API tune/listen requests, including repeats, on 28 distinct dial frequencies with 14 presets. Times mark API responses in UTC. A zero listen duration means tune-only, often followed by a separate voice sample. Speech durations are seconds in request order. A question mark means no language was returned. Record counts are events, which can include individual characters. Raw RDS fields can contain partial or scrolling text.

## Field notes

- 23:50 · A, 42 dB, NBFM. A 162.385–162.565 MHz spectrum request put prominent peaks at 162.524983 and 162.400005 MHz. Tested both with server-side voice transcription. Carrier peaks alone cannot identify the station.
- 23:51 · A, 42 dB. The 35 s NWR test at 162.525 produced no SAME header. The 30 s 162.400 NBFM test produced no reliable speech. A generic caption from the multilingual decoder is insufficient evidence to classify a transmission.
- 23:52 · A, 38 dB, WBFM 88.500. In 35 s RDS logged 343 groups (9.8/s), PI 3AAB, with “Newscast” and “NPR News” on the display. A 13 s local Whisper pass heard an English discussion of how easy-to-measure things attract resources. The live transcript produced only a word fragment. The display and the spoken topic can differ.
- 23:52:47–23:53:10 · A, 38 dB, stereo WBFM 94.500. PI 292B, display “Migdy G”, RadioText “Yo Te Alabo - Migdy G - RNV”. The API reported 606 groups in 22 s, exceeding its stated ideal 11.4/s. Treat that rate as unreliable after changing presets.
- 23:53 · WBAM 0.740, 30 dB. On both B and C the speech concerned dynamic movie-ticket pricing, including Avengers and Dune. The longwire's live and offline transcripts agreed on the comparison. Names and numbers were less reliable. These are descriptions of a broadcast, not confirmed film news.

### Medium-wave comparison

Two sequential API spectra, each 2 s from 530–920 kHz, requested resolution 100 Hz. The table gives peak average dB above each scan's own floor, rounded. Noise and propagation may have changed between samples.

| Carrier (kHz) | B loop | C longwire |
|---:|---:|---:|
| 610 | 36.9 | — |
| 680 | 45.3 | 33.7 |
| 740 | 47.8 | 38.9 |
| 810 | 56.4 | 42.2 |
| 860 | 47.2 | 27.1 |
| 910 | 33.4 | — |

A dash means the peak did not appear in the filtered list. The loop had the better carrier contrast on all four shared channels. For local AM speech, try the loop first.

### Weather and speech checks

- 23:54 · NWR on A, 25 dB. At 162.400 the offline transcript described sunny weather in the 50s and north winds at 5–10 mph, followed by a clear night. The streaming text independently caught the wind speed from the same audio. No zone name in this excerpt, so this is not a city forecast. At 162.525 another 16 s produced no usable text.
- For speech I enabled the server audio split and transcription through PATCH `/api/profile`, checked `/api/transcripts?kind=transcribe`, and requested second passes via POST `/api/transcribe/foreign`. The latter uses the installed local multilingual model even on English. No off-air claims were checked online.

### FM dial on the discone

- 23:54:46 · 106.9 MHz at 35 dB. Clear English insurance advertising by voice, no useful RDS. Absence of a name did not mean absence of a station.
- 23:55–23:56 · Nine seconds each at 38 dB. No solid RDS at 89.7, 91.5, 94.9, 97.3 or 99.7. At 102.1, PI 3D0E and a partial “102 JAMS” in the decoder. At 106.5, PI 1D2B with confirmed display “MIX 1065” and raw RadioText “Sabrina Carpenter - Espresso”. I used the confirmed display because the partial raw field still held mixed characters.

### Amateur digital reception

- 23:56:30–23:57:04 · Loop B, 33 dB, digital-hf-20m. The three simultaneous branches yielded 11 FT8 decodes over two slots at 14.074 and three FT4 decodes over four slots at 14.080. WSPR at 14.0956 had less than a complete two-minute slot. The API groups both FT modes under `ft8`. I checked their individual mode tags and decoder health counters. The common context reported the WSPR dial for all three branches, so I used the preset's individual dials.
- POST `/api/analysis/spot_map` with CM97 as a rough San Jose reference gave the following grid-center distances. Grid squares cover a large area. In particular CM87 is adjacent and the 176 km center distance does not establish how close the station actually was.

| Received grid | Approx. km from CM97 | Reported SNR (dB) |
|---|---:|---:|
| CM87 | 176 | −15 |
| DM79 | 1,408 | −16 |
| EM05 | 1,974 | −11 |
| EM42 | 2,776 | −13 |
| FM07 | 3,673 | −11 |

### Regional voice and traffic

- 23:57 · A, 25 dB, 162.550 NWR. Two offline speech samples and the live stream covered an observation roundup for California and western Nevada. Blue Canyon, Mammoth Lakes and Los Angeles were intelligible. Transcription mangled some other place names and decimal numbers. No San Jose observation confirmed in this segment.
- 23:57:50–23:59:30 · B, 30 dB, 740 kHz WBAM. A public-service spot for accessible housing was followed by the traffic bulletin near 15:58 Pacific. The announcer described congestion on eastbound I-80 before Gilman Street after lanes reopened, queues from the Bay Bridge and through the 580/80 exchange, then Dublin Boulevard, I-680 in Walnut Creek, the 242 split in Concord and I-880 in San Lorenzo. Both transcription paths agreed on the main roads. This was an East Bay report. It gives no basis to infer conditions on San Jose streets. These are historical broadcast notes only.

### Last observations before interruption

- 23:59:36 UTC · C, 33 dB, 14.0993 MHz CW. No characters in 12 s, too short to judge beacon coverage.
- 23:59:47 UTC · A, 25 dB, 98.5 MHz stereo WBFM. The live API returned PI 12BC and RadioText “Bay Country 98.5 / 92.1”. Only 98.5 was tuned. The second frequency came from the station display.
- 23:59:55 UTC · Ferrite logged a shutdown signal and saved its state. The 98.5 offline transcript and the remaining scan did not finish. The planned 40 m FT8 and subsequent mode checks remain unverified.

## Resumed survey · 13 December UTC, still 12 December Pacific

The previous interruption coincided with a Wash service restart. Ferrite returned with its saved event history. I reselected the RSPdx via the API and checked the antenna readback after tuning.

- 00:28 UTC (16:28 Pacific) · 740 kHz, loop B, 30 dB. A second traffic bulletin covered Highways 13 and 24 and repeated I-680 near Rudgear Road and Treat Boulevard in Walnut Creek, about half an hour after the previous report. The two speech engines agreed on the main roads. Place names in the raw transcripts were sometimes phonetic.
- 00:28:44–00:29:18 · 7.074 MHz FT8 on longwire C, 33 dB. Six decodes in 34 seconds. The four grid-bearing spots were CN94 (778 km), DN31 (817 km), DM43 (1,008 km) and DN39 (1,480 km) relative to CM97. The earlier loop sample used a different band and time, so these results cannot rank the antennas for FT8.
- 00:29 · Discone A. The 16 s AM check at 120.875 MHz, gain 30 dB, produced no intelligible ID. At 162.400 MHz, 25 dB, both transcription paths heard a Half Moon Bay buoy report. The offline model appeared to repeat the buoy name across two readings, so I am not assigning the numbers to a specific buoy. These marine observations do not describe the valley.
- 00:30 · Loop B, 30 dB. Ten seconds each at 14.070 MHz PSK31 and 14.085 MHz RTTY 45/170. The decoder posted 56 and 27 events respectively. Joining the characters yielded garbled text, so neither counts as intelligible reception. These were single-tone tests within wider activity areas.
- 00:30:39 · Longwire C, 32 dB. At 7.070 MHz the RSID detector stayed on its default RTTY45 mode. No confirmed mode ID or readable text in 10 s.
- 00:30:58 · Loop B, 33 dB. Two 14.080 MHz FT4 messages in 18 s. The summary used the block name ft8, but both records were tagged ft4.
- 00:31 · Longwire C, 30 dB. USB and LSB at 10.000 MHz each gave only a generic music caption in 9 seconds. No reliable voice ID. A sound classification alone cannot distinguish tones from music.

### Second FM pass · 00:31–00:32 UTC

Antenna A, stereo WBFM, 22 dB. Each 9 s measurement followed about 2 s settling. The raw fields are useful for song titles that were not yet confirmed by the display. Some raw fields still mixed characters during a scroll.

| MHz | PI | Evidence |
|---:|---|---|
| 100.3 | 1464 | “Amor” on the display. Raw text named Los Reyes Magos by Sonora Show. |
| 92.3 | A480 | RadioText identified Bolly 92.3 as the Bay Area's Bollywood station. |
| 106.5 | 1D2B | The same PI as the earlier MIX 1065 reception. The scrolling text and raw field indicated Olivia Dean, So Easy To Fall In Love. |
| 94.9 | — | No stable PI on either pass. |
| 98.5 | — | No new ID at this setting. Earlier reception at 25 dB yielded a clear Bay Country ID. |
| 90.5 | — | No RDS ID in the short measurement. |

### Local speech checks

- 00:32:37 · 126.950 MHz AM on the discone, 25 dB. Speech had the cadence of an automated aviation weather bulletin. The 18 s first pass mangled names and numbers. I excluded them from the findings.
- 00:33 · At 162.525 MHz the 15 dB, 20 s weather check returned no text. An additional 16 s at 90.5 MHz in mono FM at 25 dB returned neither speech nor RDS.
- 00:33:54 · 162.400 MHz, 25 dB. The broadcast mentioned clear conditions at Concord, Livermore and Monterey. The first observation was already in progress and could not be assigned to a city. No city-level San Jose weather reading established.
- 00:34:31 · Retried 126.950 MHz at 39 dB for 55 s. The offline result was “Inaudible” and streaming fragments were incoherent. No airport ID confirmed. Stopped the pipeline through the API at 00:35 UTC.

### Geographic limits

This survey establishes what was receivable at the listening site. The clearest named traffic and weather observations concerned the wider Bay Area. None of the sampled speech reliably identified a San Jose street incident or city weather observation. Station display text describes the broadcaster's programming or branding and does not determine the transmitter location.
