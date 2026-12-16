# Two P25 systems and a moving comb near 360 MHz

[Listening ledger](../README.md) · [Sweep settings and UTC windows](sweeps.csv) · [All 568 reported peaks](peaks.csv)

San Jose area, December 13, 2026 UTC. Ferrite on devel, SDRplay RSPdx.
32 completed spectrum measurements, 335 passes including repeats.
The clearest oddity changed shape whenever I moved the receiver center.

## Three control channels

The first two sweeps covered 768–776 and 850–862 MHz on the discone.
The strongest peak in each range and another persistent peak near
772.307 MHz led to the following P25 results. All three used the
release build, the trunk-p25 preset, antenna A, 44 dB gain and a
9.6 MS/s window. Each row covers four polls spaced four seconds apart.
The times run from request to final poll and include setup.

| UTC | Control MHz | Center MHz | System / RFSS / site | Valid / bad control blocks | Calls counted |
|---|---:|---:|---|---:|---:|
| 18:54:47–18:55:05 | 774.20625 | 772 | 5E4 / 1 / 2 | 492 / 51 | 10 |
| 18:55:08–18:55:25 | 856.38750 | 858 | B93 / 1 / 1 | 589 / 38 | 0 |
| 18:56:45–18:57:02 | 772.30625 | 772 | 5E4 / 1 / 1 | 428 / 77 | 12 |

The two 5E4 sites fit Silicon Valley Regional Communications System
(SVRCS). Ferrite’s [local preset](../../flowgraphs/trunk-p25.json)
names that system and the [Sunnyvale frequency table](https://rfsignalman.com/fire-code-radio-coverage/wp-content/uploads/2017/11/Sunnyvale-ERRCS-Policy-Document.pdf#page=8)
lists the two frequencies under Central and West respectively. The radio
supplied the numeric IDs. The local system directory was empty. B93’s
operator remains unconfirmed.

B93 was quiet while control blocks kept arriving. At the last poll,
the most recent valid block was 33 ms old. All three checks reported
locked control, disabled workers, zero followed calls, zero voice samples
and zero recordings. No speech or private call details were collected.
An earlier debug run at 18:52:22–18:52:30 on 774.20625 MHz produced
only three valid blocks and 57 bad ones without a system ID. The build
and reception window both changed, so this does not isolate a cause.

## Which peaks followed the receiver?

![Three receiver centers and the resulting peak spacing](comb.png)

The 360 MHz peak stayed within one 610 Hz bin across three tunings.
The spacing between neighboring lines matched the distance from
360 MHz to the receiver center in each case. Some teeth were absent.
A 384.125 MHz center produced a similar 125 kHz grid around 384 MHz.
Clock leakage or mixing in the receive chain is my leading explanation.
The fixed lines themselves could come from nearby electronics.
An antenna substitution or terminated input would help distinguish them.

A second pattern appeared near 388 MHz. Moving the center from
388.375 to 391.375 MHz moved the strongest peak from 388.367612 to
391.367588 MHz. Both sat about 7.4 kHz below center. I would exclude
those peaks from an emitter count until independently confirmed.

The burst near 251 MHz remains open. The first sweep showed peaks near
250.950 and 251.050 MHz in one of five passes each. Three narrower
sweeps totaling 44 passes found no peaks above threshold. The broad
396.450 MHz candidate also failed to repeat at that frequency. These
measurements do not establish military origin or radar. All unidentified
signals were examined through power spectra alone.

## Measurement notes

- A is the discone and B is the loop. Sweeps used fixed gain, AGC off,
  a 9 dB threshold and at most 150 peaks per measurement. Sweep u1
  reached that limit. A peak can recur in several measurements.
- Match the two CSVs by id. The sweep log gives the measured range,
  actual resolution bandwidth, antenna, gain, pass count and floor.
  The peak log gives interpolated frequencies, cluster widths, levels
  relative to each step’s floor and the fraction of passes above threshold
  at the strongest bin. Interpolation does not imply Hz accuracy.
- Sweeps tr700 through z700 used the debug build. The rest used release.
  The first seven sweeps used 12 averages and all zooms used 16.
- The initial receiver checks at 18:51:25 and 18:54:38 used 88.5 MHz
  WBFM on A at 25 dB for 10 and 6 seconds. Each returned one RDS event.
- All completed sweeps restored a stopped receiver. At 18:56:05 I
  started WBFM and deliberately disconnected a separate sweep request
  after two seconds. The daemon logged cancellation at 18:56:10,
  returned to running WBFM and restored the original source configuration.
  At 18:57:24 I verified SineSource, WBFM and a stopped pipeline, then
  shut down the temporary daemon.
