# Watching the keyboard decoders work

[Build the offline listening bench](#build-the-bench) · [Screenshot](preview.png) · [Listening ledger](../README.md)

## Build the bench

From the repository root, after a web build, run the following with
NumPy, SciPy, Matplotlib and Pillow installed.

```sh
python3 analysis/2026-12-16-keyboard/build.py
```

Open the generated `bench.html` in a current desktop browser. The
default build includes the San Jose PSK31 recording and four project
references. To reproduce the two extra tabs in the screenshot, supply
your own local copies of the linked recordings as 8 kHz mono PCM WAVs
using `--pileup FILE` and `--news FILE`. The generated HTML stays local.
Use `--output PATH` to preserve an existing copy.

The file contains audio samples, a
spectrogram for each and Ferrite's compiled fldigi modem. It needs no
receiver, microphone, network connection or account. The text pane starts
empty. Decoding happens in the browser from the samples each time.

## Try it

1. With the optional pileup loaded, pick **RTTY · pileup**. Leave Reverse on. Click **Decode now** at
   1884 Hz. Look for the repeated call RV6ASU amid the errors.
2. Switch to 1382 Hz and click **Play & decode**. The same recording
   now gives LZ1JZ. Try 1264 Hz for R9TO and 871 Hz for YO3CBZ.
   At 1884 Hz, turn Reverse off, then decode again to hear the same
   tones and see how the text changes. Reset restores the setup.
3. Select **PSK31 · San Jose**. Look for W0IZ CQ. This recording came
   from the longwire at 7.071497 MHz on December 14 UTC. The [original
   analysis and replay IQ](../2026-12-13-2058-discovery/README.md#first-live-psk31)
   describe its independent phase check.
4. Try the optional internet news header and the four reference clips. Allow
   several seconds for Olivia and Contestia to accumulate symbols.
   Expect some stray characters, especially at the edges.

The [Signal Identification Wiki overlapping RTTY recording](https://www.sigidwiki.com/wiki/RTTY)
was translated up 650 Hz to fit the screen. The four displayed midpoints
correspond to about 221, 614, 732 and 1234 Hz in the original. Ferrite's
native rtty-45-170-rev preset recovered all four repeated calls after
isolating the pairs. The browser receives the whole overlapping mixture,
so it makes more errors. The [W6IWI newswire](https://w6iwi.org/rtty/audio/npr/)
is internet-generated AFSK. The original header gave 06:00:01Z. The four
single-mode references use the [project corpus](../../samples/sigidwiki/SOURCES.md).
The page embeds the fldigi WebAssembly build and bridge from Ferrite's
[vendored modem](../../blocks/native/fldigi/). These are demonstrations,
separate from the new live reception below.

## Why the dial can sound right but print garbage

In Ferrite's USB keyboard presets the modem listens at an audio center
of 1500 Hz by default. A PSK carrier at 7.071497 MHz needs a USB dial near
7.069997 MHz. For RTTY, use the midpoint of the two alternating tones.
A 170 Hz shift gives audio lines near 1415 and 1585 Hz. If the text is
garbled, try the reverse variant on exactly the same recording. For
Olivia and Contestia, match both the tone count and bandwidth.

Use the [inspect command](../../docs/02-protocol.md#trying-cw-and-rtty-on-a-snapshot)
on a known signal. In the browser, check the demodulator's RX frequency
and look at the fldigi Journal. A busy character counter alone says
little about reception.

## San Jose live work · December 16 UTC

RSPdx, fixed gain, AGC off. B is the loop and C the longwire. The
receiver began stopped with a synthetic source. **No readable new
RTTY, PSK31, Olivia or Contestia exchange in the manual passes.**

| Start | MHz | Antenna / dB | Duration | What happened |
|---|---:|---|---:|---|
| 06:02:25 | 7.070000 | C / 32 | 110 s | PSK31 preset, 436 events but no coherent message |
| 06:04:17 | 7.070000 | B / 40 | 100 s | RSID, no confirmed switch or readable text |
| 06:05:59 | 3.750000 | C / 32 | 95 s | Wide IQ, checked 80 m data region |
| 06:07:35 | 7.210000 | C / 38 | 130 s | Wide IQ, checked 40 m data region |
| 06:09:46 | 10.240000 | C / 38 | 55 s | Wide IQ, checked 30 m |
| 06:10:44 | 14.230000 | C / 42 | 45 s | Wide IQ, two apparent tone pairs gave no coherent text in either polarity |
| 06:11:31 | 7.071300 | C / 42 | 125 s | Olivia 8/500 centered at 7.072800, noise text only |
| 06:13:37 | 3.581000 | C / 38 | 75 s | Contestia 8/500 centered at 3.582500, noise text only |
| 06:15:08 | 7.070000 | C / 35 | 135 s | PSK31, no convincing phase or timing evidence |
| 06:17:24 | 7.074000 | C / 35 | 37 s | Positive FT8 control, four messages in three slot drains |

The wide captures used the USB graph's 2.4 MS/s raw source tee.
Replaying the FT8 channels from the four recordings gave 4, 11, 0
and 0 messages in 7, 9, 3 and 3 slot drains respectively, including
partial edges. This establishes a working receiver on the lower bands.
The 20 m tone pairs near 14.02983 and 14.09090 MHz showed little
anticorrelation. Their approximately 61 kHz separation recalls the
[earlier comb](../2026-12-13-2058-discovery/README.md#december-14-follow-up--40-m-spacing).
Their origin is unresolved.

At 06:18:19 the manual session restored WBFM and SineSource and stopped.
A separate [daylight hunt](../../tools/discovery/keyboard.py) began at
06:19:44. Its first 90-second sample returned no matching candidate.
Each ten-minute round saves three or four narrow slices of the same
interval. The worker releases the SDR before attempting text decoding.
