# Headwinds — friction driving Ferrite through MCP / the AI

Running log from the per-mode proofs. Each entry: what happened, why it
matters to an agent, status.

## Status after the 2026-11-10 clean-up pass

| Fixed | Open | Decision / environment |
|---|---|---|
| 1 2 3 4 6 7 8 9 11 12 13 14 15 16 17 19 21 22 23 25 26 27 30 · 5 (timeout, untested live) | 10 20 24 (diagnosed) 28 29 31 | 18 (station table — Mick) |

## 2026-11-09 — offline decode for every mode (setup session)

1. **Offline `decode` refused FT8 / WSPR / every fldigi mode** — about 25
   of 42 presets couldn't be proven from a capture. **Fixed:** slot
   decoders run on the recording's timeline (`SlotClock`, sidecar
   `start_unix_ms`); fldigi runs in a child `ferrited --offline-decode`.
   Verified offline: FT8 15 decodes, WSPR `K1JT FN20 20`, PSK31 / Olivia /
   RTTY pangrams.
2. **`decode` only read `/tmp/ferrite-captures` + `samples/`.** **Fixed:**
   `tests/modes/` (or `FERRITE_PROOFS_DIR`) is allowed.
3. **Captures didn't record when they started or on what front-end.**
   **Fixed:** every capture job stamps `start_unix_ms` + `capture_source`
   (driver, antenna, gain, settings) into its sidecar.
4. **No ferrite MCP server in a Claude Code session opened on the repo.**
   The agent fell back to `ferrite-ctl` (same ops). **Fixed:** repo
   `.mcp.json` registers `ferrite-ctl mcp`; takes effect next session.
5. **No radio.** RSPdx not on devel's USB; `bigear` doesn't resolve
   (DNS or ssh). **Resolved by Mick** (replugged at 23:12). Recovery
   then took several more steps:
   - `sdrplay_apiService` started at boot, before the replug; it didn't
     see the device until restarted (twice).
   - In this Incus container `lsusb` fails ("unable to initialize usb
     spec") and sysfs shows no product strings even for a healthy
     RSPdx — both look like the documented wedge but aren't.
     `reset-sdr.sh` can't write `authorized` here.
   - A ferrited that loaded the SDRplay API *before* the service
     restart hangs in `RadioHandle::open`: `device select` never
     returns (no server-side timeout) and the caps probe times out at
     10 s. Only a ferrited restart recovered it. **Fixed (2026-11-10):**
     `PATCH /api/source` gives up after 40 s with 503
     `RADIO_OPEN_TIMEOUT` naming the recovery (restart the service, then
     ferrited). The stuck driver call can't be cancelled. Not exercised
     live — needs a real wedge.
6. **After a daemon restart the source is `SineSource`, and `listen` says
   "dead band or wrong dial (input −137 dBFS)"** — not "no radio
   attached". An agent will go hunting for a band problem. **Fixed:**
   the verdict leads with `NO RADIO: the source is SineSource
   (synthetic) — nothing below is RF` for any non-hardware source.
7. **File replay sources aren't paced.** `ModulatedFileSource` ran ~10×
   real time: a 20 s `capture iq` held 213 s of signal. Breaks the
   duration contract, and live replay of slot modes. **Fixed:**
   `ModulatedFileSource` `realtime` param (wall-clock pacing, 50 ms
   burst); `replay` (MCP/CLI) and the UI sample picker set it. A 10 s
   capture of a replay now holds 10.0 s.
8. **fldigi `decode` returns one record per character, capped at 50** —
   the decoded text, which *is* the proof, is truncated. **Fixed:**
   `decodes.text.<kind>` (see #17).
9. **RTTY preset has `afc: true`, but headless AFC can't search**, so a
   signal 490 Hz off `rx_freq_hz` decodes as confident garbage with no
   hint in the verdict. **Fixed:** fldigi blocks report health (level,
   characters, `rx_freq_hz`, `afc`) and the verdict says "N characters —
   read the text: noise and off-tune signals decode as random letters
   too … must sit on the 1500 Hz tone (`listen --carrier`)".
10. **FT8 channel rate 11 976 Hz vs 12 000** on a 2.4 MS/s source
    (non-integer decimation) — the decoder warns "will produce garbage".
    On the RSPdx at 2.4 MS/s it's an exact ÷200 — no warning. Open only
    for non-multiple source rates.
11. **CLI and MCP names drift:** MCP `decodes` = CLI `decoder recent`,
    `load_preset` = `preset load`, `decode` takes the preset positionally.
    Costs a failed call each time. **Fixed:** CLI `decodes [--kind]`
    (= MCP `decodes`); `decode --preset` accepted alongside the
    positional.
12. **`listen` prints prose by default** although every verb's help says
    "Output is JSON either way" — needs `--json`. **Fixed** (help now
    says `listen` / `decode` print text unless `--json`).
13. **Stale help:** `capture iq --wideband` still says it "clobbers the
    live preset" (it's a live tee now). **Fixed.**
14. **Sidecar naming differs:** `samples/` uses `foo.wav.json`, captures
    use `foo.json`. **Fixed:** `decode` reads either.
15. **`cargo test -p ferrite-blocks --test ft8_e2e` runs 0 tests silently**
    (`#![cfg(feature = "ft8")]`). Worse: CI's release step ran
    `-p ferrite-blocks` with the crate's empty default features, so the
    ft8 / wspr / fldigi e2e suites compiled to zero tests there.
    **Fixed:** the release step passes the server's feature list.

## 2026-11-09 — wbfm / RDS

16. **RDS had no health**, so `listen` said "nothing decoded … this
    preset's decoder reports no health" while 6–11 groups/s were
    arriving: the PS/RT confirm-twice rule was holding back a scrolling
    PS. **Fixed:** RdsDemod health (groups, blocks, losses, clock ppm,
    PI, raw PS/RT) + verdict line "N groups (x/s, ideal 11.4), PI …, PS
    so far …".
17. **`decode` capped records at 50 total**, and RSSI emits 20/s, so a
    30 s replay showed 4 RDS records and hid the RadioText. **Fixed:**
    the cap is per kind; fldigi/cw character streams also come back
    joined as `decodes.text.<kind>`.
18. **Station table sends FM to B at gain 22, which overloads** (KEZR ~4
    dB over a −45 dBFS floor, no RDS); A at 40 is clean. The agent
    follows the table by default, so it gets the bad answer first.
    **Fixed 2026-11-11:** the FM/airband row is now antenna A, gain 40 —
    the in-app AI's San Jose tour got only fragments from KQED on B 22
    ("th come", "he went out"); A 40 gives whole sentences.
19. **Every rebuild = daemon restart = SineSource again**, so each
    iteration needs `device select` before live work (#6 again).
    **Fixed:** a hardware `device select` is saved to
    `<state-dir>/radio.json` and re-selected at boot (logged "radio
    restored from the last session"); `FERRITE_NO_RADIO_RESTORE=1` opts
    out.
20. **`spectrum` refuses spans > 400 kHz** — a 1 MHz look at FM needs
    three calls. Minor.

## 2026-11-10 — ft8 / packet

21. **No "what did live decode during this capture" view.** Proving
    replay = live means pulling `/api/state` and filtering each kind's
    records by `at_ms` over `[start_unix_ms, +duration]` by hand.
    **Fixed:** a live capture job carries `live_decodes` (`{count,
    by_kind, records}` over the window + 1 s), shaped like `decode`'s
    reply. Verified: rtl_433 15 s, live 5 = replay 5.
22. **Bursty modes need long captures.** APRS 60 s → nothing; 150 s → 3
    frames. The agent has no cheap way to know traffic density first —
    `listen` counts help. **Fixed:** `listen --capture <path> --until N
    --secs <ceiling>` records the channel for exactly the listen window
    and stops after N decodes — the reply's decodes *are* the capture's
    proof. Verified: APRS, stopped at 30 s on the 2nd frame; replay of
    the 30 s capture = the same 2 frames.

## 2026-11-10 — pager

23. **Proof artefacts can carry private traffic.** FLEX here is
    hospital/dispatch paging with patient details; `listen` / `decode`
    replies (and the IQ) contain it verbatim. The agent has to remember
    to redact before writing proof files. **Fixed:** `redact` on
    `listen` / `decode` (MCP + CLI `--redact`) replaces pager bodies with
    `<redacted N chars>`; capture jobs' `live_decodes` are always
    redacted. The daemon's own store (`.ferrite-state`) still keeps
    pages — it's the operator's receiver.
24. **Replay misses part of one FLEX frame** (1 of 7 pages) that live
    decoded — same at 1× and 4×. **Diagnosed, open:** replay is
    deterministic (4 identical runs). The pager's carrier sits ~900 Hz
    below the channel centre for the whole capture (not the RSPdx clock —
    NWR / APRS show different offsets), so this 4-level frame is
    marginal: `decode --freq 929.6143M` (+300 Hz) recovers all 18 = the
    live count. Live presumably tolerated it via FLEX state the cold
    replay lacks (its slicing envelope averages every sync since lock), but
    a replay-twice warm-up didn't reproduce live, so that's unproven. Real
    fix candidate: centre the FSK before the FLEX slicer (an AFC on the
    discriminator output, or retune by the measured carrier offset).

## 2026-11-10 — nwr

25. **Voice modes can't be replay-proven.** Offline `decode` builds the
    graph with `audio: false, transcribe: false`, so am / nbfm / nwr /
    usb / lsb (and wbfm audio) produce no records from a capture. Open —
    the biggest remaining `decode` gap. **Fixed:** `decode --transcribe`
    keeps the audio chain and injects the node-side sherpa tap. It also
    needed SherpaTranscribe to send 3 s of silence once its input starves
    for 1 s — the sidecar only finalises on trailing silence, and a
    file's audio just stops. Verified: nwr + wbam captures transcribe
    offline.
26. **`listen` reports only the preset's decode kinds** — with
    transcription on, the transcript (the actual proof for a voice
    channel) isn't in the reply; the agent must read `decodes
    kind=transcribe` separately. **Fixed:** with transcription engaged,
    `listen` counts and returns `transcribe` records.

## 2026-11-10 — dmr

27. **`dmr` verdict claims "1318 DMR syncs" on an idle channel** —
    `spectrum` shows noise only at 441.85, and `dsd-fme` on the same
    frequency reports "no digital sync". False syncs on noise make the
    verdict say "a control / data channel" when nothing is there.
    **Fixed:** the verdict needs a FEC-verified burst (LC or embedded
    LC); otherwise "no verified DMR — N raw sync matches but no burst
    passed FEC: noise or an idle channel".

## 2026-11-10 — navtex / wefax

28. **`decode` stops at 120 s of wall time** (`MAX_RUN`), so a 660 s
    NAVTEX slot at the default 4× only plays 480 s, with no warning beyond
    `secs` in the reply. Open: say "truncated: played X of Y s, raise
    `speed`" in the verdict, or scale the ceiling with the file length.
29. **Per-character decoders flood the store.** A 10-minute NAVTEX slot
    is ~1 000 one-character records; the live window kept 512 and the
    earlier message (CA16) was gone, so live looked worse than replay.
    Open (also in the October notes): line / message records for navtex
    (`ZCZC … NNNN` as one record), word mode for the rest.
30. **No in-app WEFAX decoder** — proof needed a capture + an out-of-tree
    Python prototype. **Fixed:** `WefaxDemod` + preset `wefax` + Images
    view + MCP `decoded_image`; it also joins a chart already in progress.
31. **`wbfm_stereo` doesn't report pilot lock**, so stereo can't be
    proven — only its RDS. Open: StereoDecoder health (pilot level,
    lock).

