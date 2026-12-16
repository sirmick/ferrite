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

## Follow-up at 21:37 UTC

Reviewing the six-second narrow IQ clips by envelope timing recovered
more than the initial automatic passes. The three clips below are 700 Hz
renders of received Morse on the 10 m longwire, 28 dB, AGC off.

- [28.034947 MHz, 21:26:31 UTC](w0yk.wav) · The clip starts partway
  through a call and ends with a complete `W0YK`. The suffix `0YK`
  repeats. Dots around 38 ms and dashes around 113 ms suggest 32 WPM.
  The complete call survived several slicing thresholds.
- [28.010969 MHz, 21:07:07 UTC](cq.wav) · `K9CT CQ TES` at a low
  threshold. The initial K fades, making the call tentative. The clip
  cuts off before a possible final T.

- [28.021045 MHz, 21:37:07 UTC](exchange.wav) · `…R6Q 5NN IN`. The call may be clipped. The report and state fit a contest exchange.

A separate 10 m inspection near 28.051902 MHz found 18 bursts, median
60 ms on and 40 ms off. Regular keying could explain this. No ID.

## Follow-up at 22:16 UTC

- [28.001522 MHz, 21:56:39 UTC](n4rv.wav) · `…IT N4RV N4RV`. The second call fades. Both copies agree at 10% and 15% envelope thresholds. The first stays legible up to 40%. About 32 WPM.
- [28.041470 MHz, 21:46:30 UTC](cq-test.wav) · `CQ TEST` before a fade. No reliable call sign.
- [14.060012 MHz, 21:55:58 UTC](slow.wav) · Much slower Morse, about 9 WPM. The fragment sounds like `G R Q` and is too short to interpret.

These are filtered 700 Hz renders of the six-second follow-ups. At 22:15:56 UTC two nearby inspections of one 20 m snapshot converged on 14.037891 MHz. Both measured about 240 Hz of occupied bandwidth and a median burst interval near 0.24 s. Count this as one unidentified observation.

## Follow-up at 22:41 UTC

Rounds 8–10 saved four more narrow follow-ups. These are six-second
700 Hz audio renders. The readings come from a separate envelope timing
pass on the saved IQ. Ellipses mark incomplete copy.

| Start UTC | Approximate RF MHz | Copy |
|---|---:|---|
| 22:16:30 | 28.040597 | [WA7SHW…](wa7.wav) · final dash reaches the clip boundary |
| 22:26:00 | 14.032013 | […R 5NN N…](report-20m.wav) · dots near 65 ms, dashes near 190 ms |
| 22:26:40 | 28.010129 | […AC CQ TES…](cq-10m.wav) · partial contest call |
| 22:37:08 | 28.015625 | […EST K6XX](k6xx-again.wav) · complete ID across seven thresholds |

The last call matches the earlier [Morse](../hf-hunt-2026-12-13/README.md)
and [USB](../2026-12-13-1954-mode-hunt/README.md) observations. Peaks near
14.0379 MHz recurred at lower levels in the next two visits. The earlier
burst timing was not independently confirmed. Ten rounds completed with
41 FT8 events in eight slots and no logged worker failures.

## First live PSK31

At 01:36:44 UTC on December 14 (17:36 Pacific, December 13), the 40 m
longwire C at 28 dB captured [a CQ near 7.071497 MHz](digital.wav).
The worker tagged it as keyed narrow. The envelope showed a 31.25 Hz
clock. Replaying the six-second recording with the psk31-31 preset at
three tuning offsets gave `W0IZ CQ` every time. A separate differential
phase demodulator using 256 samples per symbol and the Varicode table
agreed at seven of eight symbol phases. This is one transmission.
The surrounding characters were unreliable.

[Replay IQ](psk31-iq.wav) · [Sidecar](psk31-iq.json). This stereo IQ
copy is shifted by 800.75 Hz and level-normalized so the signal sits
at the decoder's 1500 Hz audio center. The original sample rate was
8 kS/s. The automated worker did not identify the mode unaided.

Other follow-ups on December 13 UTC, rendered at a 700 Hz tone:

- 23:07:07 · [28.032809 MHz](w0yk-test.wav) · `…TEST W0YK W0…`, matching the earlier W0YK call.
- 23:26:09 · [7.031006 MHz](rst.wav) · `…UR RST NW 5…`, the beginning of a signal report.
- 23:46:09 · [7.034005 MHz](call.wav) · `…CALL MY…`, incomplete.

## Late evening · December 14 UTC

Through 07:37 UTC (23:37 Pacific on December 13), 64 rounds completed
without a logged worker failure. The last 18 rounds added 21 FT8 messages
on 40 m, bringing the survey to 113 messages in 44 slots. No new IQ
follow-ups were retained in those rounds.

- At 146.655 MHz on discone A, 35 dB, a peak 47–48 dB above the floor
  appeared in five consecutive four-second visits starting at 05:07:05,
  05:16:28, 05:26:28, 05:37:06 and 05:46:27 UTC. The sampling gaps
  leave its duration unknown. No audio or identification was collected.
- On 20 m loop B at 36 dB, keyed tones near 14.099997 MHz appeared
  at 05:36:23 and 07:36:23 UTC. Both eight-second windows overlap
  W6WX's 14.100 MHz slot on the [International Beacon Project schedule](https://www.ncdxf.org/beacon/beaconschedule.html).
  Neither produced a decoded ID. The earlier Morse recording supports
  this tentative attribution.

## Final overnight results · December 14 UTC

The worker ended at 15:00 UTC (07:00 Pacific). All 108 rounds released
the receiver, with 648 successful band visits and zero logged errors.
Thirty 70 cm visits reached the 200-peak limit. There were 25 retained
IQ follow-ups. FT8 returned 240 messages in 72 slots across 36 listens
of 35 seconds each. The 40 m longwire recorded 167 in 52 slots and
the 20 m loop recorded 73 in 20 slots, at different times of day.

In the last 44 rounds, 40 m produced another 127 FT8 messages over 28
slots. The busiest listen began at 12:05:46 UTC with 17 messages. The
146.655 MHz peak did not return. A peak between 7.098839 and 7.098854 MHz
appeared in 34 of 44 longwire visits after zero in the first 64. Eight
seconds every ten minutes cannot distinguish continuous transmission from
intermittent activity. No matching IQ was retained for identification.

Two six-second 40 m follow-ups on C at 28 dB yielded partial Morse after
offline filtering and timing analysis. Both links are 700 Hz audio renders.

- 13:06:46 UTC · [7.037501 MHz](dawn-7037501.wav) · Possible `…CARL…`. The first letter varies with threshold.
- 13:16:10 UTC · [7.039007 MHz](dawn-7039007.wav) · `WB4HI…` near the end. Several thresholds agree, but the clip ends before the next character can be established.

## December 14 follow-up · 40 m spacing

Across the final 44 overnight visits on 40 m, all 34 appearances of
the 7.098848 MHz peak coincided with peaks near 7.068315 and 7.037782 MHz.
Median adjacent spacings were 30,532.5 and 30,533.2 Hz. The median
absolute difference between the two spacings within a visit was 2.8 Hz.
Three of those visits also had a fourth peak near 7.007250 MHz. This
suggests a common comb-like source. The observations cannot distinguish
external interference from a receiver artifact.

At 23:13:07 and 23:13:21 UTC I rechecked with longwire C at 28 dB,
AGC off, USB preset. Each nine-second spectrum covered 7.095–7.102 MHz
with 40 frames. Receiver centers were 7.073248 and 7.125248 MHz. Neither
window showed a clear peak at the target. Both companion frequencies
were outside these narrow checks. The receiver was released.
