# pager — POCSAG / FLEX

**FLEX proven live 2026-11-10 00:12 UTC; replay agrees except one frame
(open). POCSAG not yet seen live.**

| | |
|---|---|
| Channel | 929.614 MHz, FLEX 3200 bd (2- and 4-level) |
| Antenna | **A** (discone), dial 40 — station-table row "UHF" |
| Live (`listen.json`) | 60 s: **82 FLEX pages**, alpha, POCSAG 0. Input −1.5 dBFS |
| Capture | `capture.cf32` — 30 s, 25 kS/s cf32 (750 304 samples, 6 MB) |
| Replay (`decode.json`) | **12 pages, all 12 also decoded live**; same at speed 1 and 4 |

**Privacy:** these are real dispatch/hospital pages (patient details).
`listen.json` / `decode.json` have message bodies replaced by
`<redacted N chars>`; the capture itself contains them — never commit
or publish `capture.cf32`.

## Live vs replay, inside the 30 s window

| t (s) | live pages | replay |
|---|---|---|
| 2.74 | 5 | 5 |
| **10.17** | **7** | **1** — the six short (5–8 char) pages missed |
| 12.80 | 1 | 1 |
| 16.13 / 16.50 | 3 | 3 |
| 23.56 | 2 | 2 |
| (−1.1, 30.05, 31.7: outside the capture) | 9 | — |

Diagnosed (HEADWINDS #24): replay is deterministic, and the carrier sits
~900 Hz below centre all capture, so this 4-level frame is marginal.
`decode pager --path tests/modes/pager/capture.cf32 --freq 929.6143M`
(+300 Hz) decodes **18 pages = the live count**. Why live coped at the
nominal centre (FLEX's long-memory slicing envelope?) is unproven.

## Steps

```
listen            929.614M --preset pager --secs 60
start_capture_iq  929.614M duration 30 out tests/modes/pager/capture.cf32
decode            pager --path tests/modes/pager/capture.cf32 --speed 4
```

Pass (FLEX) = replay pages ⊂ live pages for the window, ≥ 1 page per
live frame. Currently fails one frame — see above.
