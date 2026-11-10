# Antenna critique — 2026-11-10

Station (Mick): **A** discone behind an FM broadcast bandstop · **B**
K-180WLA active loop, *run without its amplifier* · **C** longwire
(high-Z port). RSPdx on devel USB.

Data: `antenna-survey-2026-11-10.json` — one 4 s `spectrum` per antenna
per target, ~03:00 UTC; "peak" = strongest peak over the local floor.
Single looks, so ±2 dB is noise. Plus everything the mode proofs saw.

| Target | A floor / peak | B floor / peak | C floor / peak |
|---|---|---|---|
| MW 810 kHz (gain 40) | −64 / +35 | **−70 / +41** | −48 / +39 |
| WWV 10 MHz (50) | −68 / +23 | −89 / +24 | −66 / **+27** |
| 40 m FT8 (50) | −71 / +24 | −92 / +23 | −64 / **+25** |
| 20 m FT8 (50) | −66 / +21 | −91 / +24 | −66 / **+25** |
| NWR 162.55 (35) | **−43** / +22 | −61 / +24 | −56 / +24 |
| 144.39 (22) | −101 / +19 | −105 / +21 | −105 / — |
| pager 929.6 (40) | −55 / +42 | −66 / **+47** | −79 / +42 |

## What the numbers say

**B (loop, unamplified) is receiver-noise-limited on HF.** Its floor sits
20–25 dB below A and C on 10, 7 and 14 MHz, but its peak-over-floor is
the same as theirs. So the loop's signal *and* the band noise it picks up
are both ~20+ dB weaker, and what's left is the RSPdx's own noise. That's
fine for strong signals (it matched C on FT8 / WWV here), but any signal
within ~20 dB of the band noise is lost on B, not because of the band but
because nothing lifts it above the receiver. The K-180WLA is designed to
run with its amplifier — a small loop's raw output is tiny.

**→ Power the loop's amplifier.** Expected effect: B's HF floor rises to
the *external* noise (as A/C's already are), weak signals come up with
it, and B gains up to that ~20 dB on weak-signal HF (FT8 −20 dB stations,
WSPR, NAVTEX, weak CW). Its real advantage then shows: a small loop is
near-field/magnetic and directional, so it rejects local electric-field
noise (the 400 kV line, the 12 V inverter's 120 Hz pulse train seen on C
in October) and can be turned to null a noise source. Cautions: drop the
RSPdx gain on B by roughly the amp's gain (start ~30 on HF, ~25 on MW) —
MW broadcast is already +41 dB on B unamplified, and the RSPdx overloads
easily (we saw it at 88–150 MHz); re-run this survey and an FT8 A/B count
on 40/20 m after.

**C (longwire) is antenna-noise-limited and noisy.** Highest floor on
MW (−48, ~22 dB above B) — local noise pickup, consistent with the
power-line/inverter impulses found in October. It still wins HF SNR by
1–3 dB today because B is starved. Improvements, cheapest first: a
common-mode choke where the coax enters the shack and at the feed; a
9:1 unun with a real ground/counterpoise at the feed (a high-Z port with
no ground return makes the coax shield part of the antenna — it brings
the house noise in); route the wire away from / perpendicular to the
power line. Expect the amplified loop to beat it on 40/30/20 m in this
noise environment.

**A (discone + FM bandstop) underperforms for a discone.**
- On NWR (162.55) its floor is **−43 dBFS, 18 dB above B**, at the same
  gain — that's not antenna noise, it's overload/intermod (strong FM or
  paging energy getting through or around the bandstop, or the bandstop
  not stopping enough). The RDS work showed A *is* the clean port for FM
  broadcast at gain 40, so the bandstop is doing something; check what's
  hot near 150–170 MHz (`sweep 150M 175M`) and whether the floor drops
  with gain.
- On 929 MHz the **loop beat the discone by 5 dB**. A K-180WLA isn't
  meant to work at 929 MHz (its feedline is probably the antenna there),
  so A should win easily. Suspects: bandstop insertion loss at UHF (cheap
  FM traps can be lossy far above their notch), a long/lossy coax run,
  or a connector. Quick test: bypass the bandstop and compare 929 / 1090
  at a low gain.
- Deaf below 30 MHz as expected — it shouldn't be in any HF row.

## Suggested station-table changes

| Range | Now | Suggest | Evidence |
|---|---|---|---|
| FM broadcast 88–108 | B, gain 22 | **A, gain 40** | B overloads (KEZR 4 dB over −45 floor, no RDS); A 11.6 RDS groups/s |
| 144–150 (2 m, APRS) | B, 22 | keep B | APRS decodes fine on B |
| 150–174 (NWR/AIS) | B, 35 | keep B | A's floor is overload-high there |
| HF 1.8–30 | C / B split | keep until the loop amp is in, then re-survey | B is receiver-limited today |
| 174 MHz–1 GHz | A, 40 | keep A, but fix A's UHF loss | B beat A at 929 |

Not changed yet — Mick's call (HEADWINDS #18).

## Gain notes

- C on 40 m at night with gain 50: the FT4 chain saw −2.8 dBFS input —
  close to the top; 40–45 at night leaves headroom.
- B unamplified at gain 50 on HF is at the RSPdx noise floor; more gain
  won't help, an amplifier will.
