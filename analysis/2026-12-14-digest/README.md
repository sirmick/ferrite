# San Jose listening report and amateur radio news

**December 13, 23:47 through December 14, 23:47 UTC, 2026** · 3:47 PM to 3:47 PM Pacific

[Listening ledger](../README.md) · [546 spectrum visits](visits.csv) · [30 FT8 windows](ft8.csv) · [Full overnight survey](../2026-12-13-2058-discovery/README.md)

The strongest identification was **W0IZ calling CQ on 40 m**. A second look at the Morse recordings also turned up a probable **AA2IL** in the slow-speed contest. Ferrite only received. We made zero two-way contacts and cannot establish a completed exchange between other stations from these fragments.

## What was audible

Times below are December 14 UTC. A call in a recording can be either the sender or a station being addressed. The four rows below cover all identifiable or partially identifiable calls for the window.

| UTC | MHz | Copy | Evidence |
|---|---:|---|---|
| 00:26:09 | 7.030614 | [SST AA2IL](sst.wav) | Probable. The two A characters, digit 2 and IL resolve at several low thresholds. The digit loses its leading dots at higher thresholds. The time, speed and band fit the [K1USN Slow Speed Test](https://www.k1usn.com/sst). |
| 01:36:44 | 7.071497 | [W0IZ CQ](../2026-12-13-2058-discovery/digital.wav) | Strong. Three BPSK31 replay offsets and a separate phase decoder agreed on the text in one six-second recording. [IQ](../2026-12-13-2058-discovery/psk31-iq.wav) and [metadata](../2026-12-13-2058-discovery/psk31-iq.json). |
| 05:36:23 and 07:36:23 | 14.100 | W6WX | Probable beacon. Both strong keyed signals fell in its [published slot](https://www.ncdxf.org/beacon/ibp.pdf#page=1). Neither yielded a decoded ID. |
| 13:16:10 | 7.039007 | [WB4HI…](../2026-12-13-2058-discovery/dawn-7039007.wav) | Partial. The recording ends during the call, so the suffix is uncertain. |

I reviewed all seven retained IQ follow-ups in the window. The other four yielded no identifiable station. One [fading Morse fragment](../2026-12-13-2058-discovery/dawn-7037501.wav) around 7.037501 MHz sounded like a name. The other three were near 7.037076, 3.574434 and 7.021996 MHz. The earlier 10 m contest recordings, including K6XX and W0YK, predate this cutoff.

## How the search worked

The receive-only worker on devel used an SDRplay RSPdx. Roughly every ten minutes it measured six spans, retained the strongest peak per frequency cell and compared those cells with earlier visits. On HF it favored new or rarely seen peaks and Morse-like keying. It inspected up to two candidates per band and tried matching decoders against the same snapshot. A new eligible signal could trigger a separate six-second recording. That gap matters when a short call ends before the second recording starts.

| MHz | Antenna and gain | Each visit | Coverage in window |
|---|---|---:|---:|
| 3.500–3.600, 7.000–7.100, 28.000–28.110 | C longwire, 28 dB | 8 s | 91 visits each |
| 14.000–14.100 | B loop, 36 dB | 8 s | 91 visits |
| 146.600–146.995, 441.700–442.090 | A discone, 35 dB | 4 s | 91 visits each, power only |

The worker ran 91 of its 108 rounds inside this window. That amounts to 12 minutes 8 seconds of spectral sampling per HF band. No worker failures were logged. The 70 cm scan hit its peak limit on 21 visits. Scheduled collection ended at 15:00 UTC, with two additional nine-second checks at 23:13 UTC. The station was not listening continuously.

| FT8 dial | 35-second listens | Slots drained | Message events |
|---|---:|---:|---:|
| 14.074 MHz | 4 | 8 | 16 |
| 7.074 MHz | 26 | 52 | 167 |
| Total | 30 | 60 | **183** |

The busiest window began at 12:05:46 UTC on 40 m and produced 17 events. Only aggregate counts were retained. Calls, grids and completed contacts cannot be reconstructed from them. The full overnight run's 240 events include 57 from before this window.

Two spectral observations merit a return visit. A 146.655 MHz peak appeared on five visits from 05:07 to 05:46 UTC. Its source remains unknown. On 40 m, the peak near 7.098848 MHz coincided with two other peaks roughly 30.533 kHz apart on all 34 appearances. That suggests interference. The afternoon checks with different receiver centers found no clear signal at the target, leaving the origin open.

## Amateur radio news and operating activity

Publication dates are the publishers' own. Listed operating times are schedules. The receiver did not independently monitor these events except for the possible SST transmission above.

- **December 14 update.** ARRL said FCC batch filings had resumed. It expected to clear the rest of a backlog involving over 1,000 applications that day and still reported intermittent CORES issues. [ARRL update](https://www.arrl.org/news/fcc-amateur-radio-license-processing-delays)
- **December 14 software news.** Antennaut 0.8 introduced Probe, which runs plausible decoders against a frequency range. Its author reports 297 decoders and cautions that much of the beta has only seen simulated inputs. The distinction between live and replay proofs is especially relevant to Ferrite. [Amateur Radio Daily](https://daily.hamweekly.com/2026/12/antennaut-radio-workspace-297-decoders/)
- **Contests.** The [ARRL 10-Meter Contest](https://contests.arrl.org/10m/) closed December 13 at 23:59 UTC. The [K1USN SST](https://www.k1usn.com/sst) followed at 00:00–01:00 UTC. The [RSGB FT4 contest](https://www.rsgbcc.org/cgi-bin/hfreadcal.pl) was scheduled for 20:00–22:00 UTC on December 14.
- **CW practice.** W1AW listed a 10–40 WPM qualifying run at 21:00 UTC on December 14. [ARRL schedule](https://www.arrl.org/qualifying-run-schedule)
- **DX watch.** ZD7LC was scheduled to begin operating from St Helena on December 14 through January 1 on CW and SSB. No local reception confirmed. [DX QSL announcement](https://dxqsl.com/dx-news/zd7lc-st-helena/)

## Recommended backlog

1. Keep a compact, opt-in amateur event log with UTC, mode, dial, call, grid, report and validation evidence. Distinguish a CQ, a station being addressed, a repeated message and an observed exchange. Validate by regenerating a daily report from a known log.
2. Score differential phase changes and symbol timing before assigning Morse. Require the W0IZ clip to reach PSK31 automatically and preserve the earlier CW positives.
3. Adapt Morse thresholds and speed to fading. Test the AA2IL digit and keep incomplete calls explicitly partial.
4. Revisit newly persistent signals while still present. Capture the triggering interval from a short buffer. Check related peak spacing and shift the receiver center before classifying interference.
5. Subdivide scans that reach 200 peaks and merge overlaps. Compare with an uncapped test spectrum.
6. Use longer windows for interleaved Olivia and MT63 traffic. Verify both the expected text and false positives at several capture lengths.
