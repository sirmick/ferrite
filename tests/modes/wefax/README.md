# wefax — HF weather fax (NMC Point Reyes)

**Received 2026-11-10 03:01–03:15 UTC.** First decoded with the Python
prototype; since 05:20 UTC Ferrite has its own decoder (`WefaxDemod`,
preset `wefax`), which decodes this capture start tone → phasing →
1069 lines → stop tone, correctly phased (slant −12.5 ppm). The fixture
(`fixture.wav`, 640 s from the chart's start) is replayed in CI.

| | |
|---|---|
| Station | NMC Point Reyes, 4346 kHz assigned (F3C, 120 LPM, IOC 576); dial **4344.1 kHz USB** (assigned − 1.9 kHz) |
| Schedule | `https://tgftp.nws.noaa.gov/fax/hfreyes.txt` — 03:05 UTC "PRELIM SURFACE ANALYSIS (PART 1 NE PAC)" |
| Antenna | **C** (longwire), gain 50, AGC off; carrier +23 dB at 4346.40 kHz (2300 Hz white tone) before the chart |
| Capture | `capture.cf32` — 840 s channel tee, 8 kS/s cf32 (54 MB), from 03:01:23 |
| Decode | `iq_to_fax.py capture.cf32 chart-0305.png start_s=200` → `chart-0305.png` (1810 × 1280, line-to-line corr 0.43) |
| Content | isobars, H/L centres, fronts, coastlines, NOAA logo; title block (`title_block_read.png`): **"PACIFIC SURFACE ANALYSIS · ISSUED 03?13 UTC ?? NOV 2026 · VALID 00 UTC ?? NOV 2026 · SOURCES: OPC NHC WPC HFO"** — day digits too noisy to read |

## Steps

```
listen            4344.1k --preset usb --antenna "Antenna C" --gain 50 --secs 1
spectrum          4345.4k 4346.6k          # fax tone up? (+20 dB near 4346.4 between charts)
start_capture_iq  duration 840 out tests/modes/wefax/capture.cf32   # covers one ~13-min chart
python            tests/modes/wefax/iq_to_fax.py capture.cf32 chart.png start_s=<chart start − capture start>
```

`iq_to_fax.py` keeps the upper sideband of the IQ (+200…+3000 Hz), writes
a WAV and runs the 2026-10-17 prototype (`~/wefax-2026-10-17/wefax.py`:
1900 Hz quadrature discriminator, 1500 black / 2300 white, box-averaged
pixels). Capturing IQ instead of audio sidesteps the usb preset's NR,
which eats pure tones.

## Notes / to do

- (Prototype only, fixed by WefaxDemod's phasing lock.) **Phase alignment was off**: the prototype's left-edge pick lands
  mid-chart, so the image is wrapped sideways (the chart's true edge is
  the vertical white band ~2/3 across). The 2026-10-17 run used the
  phasing pulses; this capture started mid-gap so the start tone /
  phasing wasn't found (`start_tone_300` 0.03). Fix: find the phasing
  pulse train in the first ~30 s of each chart.
- The chart is sent rotated (title text runs vertically).
- In-app now: `listen --carrier 4346k --preset wefax`; charts land in
  `<captures>/images/wefax/`, show in the UI's Images view, and reach the
  agent via MCP `decoded_image`.
