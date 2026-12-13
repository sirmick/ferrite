# Mode hunt · San Jose, December 13, 2026

[Listening ledger](../README.md) · [Coverage matrix](../modes.md) · [Reproduce the decoder checks](../../scripts/prove-receivers.py)

**USB, LSB and DMR all produced positive live evidence.** The strongest
cross-check came on 10 m. A contest operator gave what sounded like
K6XX, the call heard earlier in Morse. The recordings do not establish
whether the same person was operating.

![Live USB and LSB audio spectra above normal and inverted RTTY reference spectra](signals.png)

Top row shows the demodulated audio of two 18-second live recordings.
The bottom row shows the first 1.6 seconds of a reference signal before
and after reflecting its two tones about 1500 Hz. Each panel uses its own
46 dB color scale. Bright pixels indicate stronger spectral components.

## Live windows

All times UTC. One SDRplay RSPdx through Ferrite, fixed gain, AGC off.
A is the discone, B the loop and C the longwire. Times are request starts
unless specified. Speech is approximate local Parakeet recognition.
Only general amateur observations and counts are retained.

| UTC | MHz | Antenna / dB | Preset and duration | Evidence |
|---|---:|---|---|---|
| 19:54:41 | 88.5 | A / 25 | wbfm, 7 s | 74 RDS groups, PI 3AAB, NPR News |
| 19:54:50 and 19:56:58 | 441.850 | A / 42 then 35 | dmr, 60 s each | 1,964 and 2,013 raw sync matches, no FEC success |
| 19:55:51 | 162.000 center | A / 44 | ais, 65 s | No valid frame on either leg |
| 20:01:29 | 441.850 | A / 32 | dmr, 16 s | Four embedded link control blocks passed error correction, 84 voice frames, two events. No full call header. |
| 20:01:47 | 28.487 | C / 28 | usb, 18 s | Contest call, repeated X-ray X-ray and 73. Consistent with K6XX. |
| 20:02:09 | 7.204 | C / 28 | lsb, 18 s | Afternoon amateur net introduction |
| 20:02:32 | 7.285 | C / 28 | lsb, 18 s | No reliable text |
| 20:05:47 | 146.850 | A / 35 | dtmf, 16 s | Zero digit events. No known tones on air. |
| 20:06:06 | 441.850 | A / 36 | dsd-fme, 40 s | Independent DMR identification, color code 1, voice and call events |
| 20:06:49 and 20:07:16 | 15.000 and 10.000 | B / 36 | wbam, 22 s each | No reliable speech identification |

At 19:59:17–19:59:26, two 18-pass sweeps on A at 42 dB covered
440–450 and 144–148 MHz. Follow-ups with the native DMR preset at
32 dB lasted 16 seconds each. No validated DMR at 443.075, 443.325,
443.475, 442.900 or 146.850 MHz. The last check at 441.850 succeeded.
Activity and gain both changed. A quieter or busier window could account
for the difference.

At 19:58:02–19:59:01 six 8-second spectra on C at 28 dB sampled the
20, 15, 10, 17 and 40 m data regions through the USB preset. The
14.0994 MHz candidate produced a few stray characters in both polarities.
No confirmed live keyboard message. A second sweep of amateur voice
regions at 19:59:26–19:59:58 used 8-second snapshots. Filtering two
snapshots offline suggested the 10 and 40 m dials above. I then returned
to them with Ferrite's USB and LSB presets and transcribed the resulting
audio. The audio and IQ were temporary. The hardware session ended
at 20:08:03 with WBFM, SineSource and a stopped pipeline.

## Offline evidence

With a local daemon and NumPy and SciPy installed, run from the repo root.

```sh
python3 scripts/prove-receivers.py --connect http://127.0.0.1:12001
```

The script builds temporary IQ under the daemon's allowed capture root
from [existing reference clips](../../samples/sigidwiki/SOURCES.md) or
synthetic signals. It makes no receiver changes. All 12 checks passed
against the shipped graphs. Only the phrase shown below was required.
Some clips contained extra characters or ended before the last word.

| Inputs | Required result |
|---|---|
| [DTMF](../../samples/sigidwiki/images/ferrite-dtmf.png) on synthetic narrow FM | Exactly 159# in order |
| RTTY 45.45/170, normal and mirrored | QUICK BROWN FOX in both respective presets |
| BPSK31, Olivia 8/500, Contestia 8/500 | Same phrase in each |
| DominoEX 16, normal and mirrored | Same phrase in both respective presets |
| THROB4 and MT63 1000L | Same phrase in each |
| [RSID](../../samples/sigidwiki/images/ferrite-rsid.png) before Olivia and BPSK31 | Correct mode event and phrase, starting in RTTY |

The [DMR spectrum](../../samples/sigidwiki/images/ferrite-dmr.png) uses the
existing 48 kHz discriminator fixture with 5 kHz full-scale deviation.
It illustrates the preset and is separate from today's live evidence.

## Acquisition check

Two 10-second RTTY snapshots at 8 kS/s went through the actual
`inspect` API with `try_decode` enabled. The detector measured 172 Hz
separation, estimated 45.45 baud and tried three decoders per recording.
Both correct polarities recovered ten word groups including the reference
sentence. The opposite polarity yielded only one group. Neither result
was marked verified. The [API notes](../../docs/02-protocol.md#trying-cw-and-rtty-on-a-snapshot)
explain how to repeat the comparison.
