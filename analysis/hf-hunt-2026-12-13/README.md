# Morse on a busy 10 m band

[Listening ledger](../README.md) · [Ranked fixes](../README.md#ranked-fixes) · [UTC log](#utc-log) · [Replay](#replay-of-the-four-tone-burst)

San Jose area · December 13, 2026 UTC · Ferrite on devel, SDRplay RSPdx, AGC off. Frequencies below are receiver readings. I did no absolute frequency calibration. The call signs are what the keying sounded like. I heard only one side of each exchange.

## Three clips

- [K6XX, 27 s](ten.wav) · 18:08:32.498 · 28.052529 MHz. After a clipped opening, **5NN CA / TU / TEST K6XX / WA3INC 5NN CA**. Dots near 40 ms and dashes near 120 ms give about 30 WPM. The spaces in the text are editorial. The slashes mark pauses. The station calls for contest contacts and gives a signal report and California. WA3INC is the call being answered.
- [W6WX, 10 s](twenty.wav) · 18:09:19.531 · 14.100 MHz. Listen for **W6WX** followed by four long tones that get progressively quieter. The first two last about 0.8 s each. This looks like a beacon power sequence. Received level alone cannot tell us transmitter power.
- [VA3AR, 25 s](va3ar.wav) · 18:13:44.468 · approximately 28.055734 MHz. **VA3AR TEST VA3AR TEST VA3AR TEST VA3AR**. The middle repetition fades. Raising the slicing threshold loses characters there first.

The WAVs are narrowband renders of live IQ. I mixed each carrier to baseband, integrated in 5 ms blocks, resampled to 8 kHz and shifted to a 700 Hz listening tone. Each clip has its own fixed gain. No Morse was synthesized. For copy I measured the envelope and varied the threshold to check weak letters.

![Received envelopes from two Morse clips and a digital burst](keying.png)

## Cross-checks and odd signals

At 18:09:42 I returned to 28.051829 MHz USB with Ferrite’s cw preset, placing K6XX on its 700 Hz filter. In 35 s fldigi returned `AF5ID 5NN CA TU K6XX *E3KTB 5NN CA TU K6XX`. The asterisk is verbatim. This is a separate exchange. K6XX was still there five minutes after the first recording, with the longwire and a different LO. The same final IQ window also gave tentative fragments **TU W9RE N6AA 5NN IN** near 28.018316 and **TU K3MM CQ TEST** near 28.013724 MHz. Several surrounding letters changed with threshold.

A 25 Hz bin search for pairs near 170 Hz apart turned up a convincing false lead on 15 m. One-second Hann FFTs showed lines at 21,095,579, 655, 674, 750, 807, 826, 845 and 864 Hz (last three digits after the first frequency). The apparent 171 Hz pair sits on a roughly 19 Hz grid. Several tones persisted simultaneously. Origin unknown. Neither live RTTY window yielded readable text.

The most conspicuous pulse pattern recurred at about 30 Hz across all four short longwire sweeps. I computed power in 1 kHz bins every millisecond, dropped the two strongest bins per 10 kHz group and checked the remaining power for periodicity. The loop also showed 30 Hz around 14 MHz and about 60 Hz around 28 MHz. A separate comb near 200 kHz spacing stayed roughly fixed in RF. Peaks around 14,399,393 and 14,399,438 Hz on B reappeared within a few Hz on C after moving the LO by 50 kHz. This weakens a simple fixed baseband artifact explanation. Interference is plausible. No distinctive radar sweep or military identification emerged. The samples cover short intervals with gaps.

## UTC log

B is the loop at 36 dB. C is the longwire at 28 dB. IQ rows give LO in MHz, 2.4 MS/s complex float, 1.536 MHz configured bandwidth. The pulse search used the central 1.36 MHz. Listen rows give dial frequency and approximate start. All were live.

| UTC | Ant | MHz | Mode | Seconds | Evidence |
|---|---|---:|---|---:|---|
| 18:07:46 | B | 14.074 | ft8-ft8 | 37 | 5 messages each for 18:07:45 and 18:08:00 slots |
| 18:08:32 | B | 28.250 | IQ | 27 | K6XX |
| 18:09:06 | B | 14.180 | IQ | 32 | W6WX |
| 18:09:42 | B | 28.051829 | cw | 35 | 10 fldigi events |
| 18:10:17 | B | 7.050 | IQ | 25 | Activity near 7.075275, no clear Morse |
| 18:10:45 | B | 21.200 | IQ | 14 | 19 Hz spacing |
| 18:11:01 | B | 18.000 | IQ | 14 | Clusters near 18.10188 and 18.10210, no ID |
| 18:11:18 | B | 10.200 | IQ | 14 | Carrier near 10.000010 with roughly ±600 Hz sidebands |
| 18:11:34 | B | 24.800 | IQ | 14 | Comb, no copy |
| 18:11:52 | B | 14.085 | rtty-45-170 | 19 | 46 events, incoherent |
| 18:12:12 | C | 14.230 | IQ | 16 | Four tones around 14.08156, roughly 21 Hz apart |
| 18:12:32 | C | 21.0942 | rtty-45-170 | 22 | 67 events, incoherent |
| 18:12:56 | C | 12.820 | IQ | 9 | 30 Hz periodicity |
| 18:13:08 | C | 15.800 | IQ | 9 | 30 Hz periodicity |
| 18:13:20 | C | 19.200 | IQ | 9 | 30 Hz periodicity |
| 18:13:32 | C | 22.800 | IQ | 9 | 30 Hz periodicity |
| 18:13:44 | C | 28.150 | IQ | 25 | VA3AR, K6XX, partial calls |

## Bugs and friction

### RF-001

**Stopped source PATCH reports a no-op.** Starting from SineSource, PATCH to SoapySource returned `applied:false, noop:true` and no changes. GET immediately showed the new configuration. The reverse change behaved the same. Clients need separate indicators for saved configuration and live DSP changes.
### RF-002

**Capture start races readback.** Immediately after a wideband capture job returned running, GET source repeatedly showed the preceding LO. Sidecars initially showed zero samples and bytes. Use the finalized sidecar for attribution. After a capture, the source still carried `record_max_seconds` with an empty path.
### RF-003

**Text counts are ambiguous.** The 20 m RTTY window reported 46 events, 42 decoder characters and only 20 recent records. The 15 m figures were 67, 65 and 20. The CW verdict reported 35 characters while the event text included additional spaces. Expose truncation and count units. Preserve the warning about nonsense text.
### RF-004

**FT4 timing documentation conflicts.** In [ft8.rs](../../blocks/src/ft8.rs), comments describe 153 symbols and about 7.34 s, another expects 158 blocks, and the code uses 5,040 ms. The observed drain was 106 of 156 blocks for an aligned replay. Longer windows alone did not recover text. No decoder defect established.
### RF-005

**Replay prerequisites are easy to miss.** The WAV reader needs stereo IQ, rate, center and UTC metadata for slotted modes. A mono WAV failed only after the missing metadata was supplied. The standalone decode-ft8-wav binary is a stub. The HTTP path worked.

### Replay of the four-tone burst

[ft.wav](ft.wav) and [ft.json](ft.json) contain 16 seconds of stereo IQ derived from the longwire capture by mixing to 14.080 MHz and averaging groups of 200 samples. That simple filter can alias adjacent signals. This is an exploratory sample. The burst begins about 2.6 seconds in. Ferrite returned zero messages over three slot drains including partial edges. Shifting alignment and testing longer windows directly with the native monitor also yielded no copy. The signal shape suggests FT4 but identification remains tentative.

With the daemon running from the repository root, replay the pair from its allowed capture directory.

```sh
mkdir -p /tmp/ferrite-captures/hf-hunt
cp analysis/hf-hunt-2026-12-13/ft.wav analysis/hf-hunt-2026-12-13/ft.json /tmp/ferrite-captures/hf-hunt/
curl -fsS http://127.0.0.1:12001/api/decode -H 'Content-Type: application/json' \
  -d '{"path":"/tmp/ferrite-captures/hf-hunt/ft.wav","preset":"ft8-ft4","speed":4}'
```

The receiver began and ended stopped on wbfm with SineSource. No existing daemon was running at the outset.
