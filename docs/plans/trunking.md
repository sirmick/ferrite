# Trunk following — plan

Agreed with Mick 2026-11-01. Branch `feat/trunking` (worktree `branches/trunking`).

## Goal

Follow a whole trunked system at once, trunk-recorder style, from one
full-bandwidth radio window (later: several radios). Every grant opens its
own channel inside the span; every call becomes a record — talkgroup,
radio ID, frequency, duration, encrypted or clear — and clear calls get
audio + a transcript lane. Encrypted calls are metadata only; nothing
attempts to break them.

Trunking is a **mode**, like the spectrum analyzer: it takes the radio
(full bandwidth, its own rate / centre), `tune` / `listen` answer 409
`RADIO_BUSY` unless `force`, and leaving it restores the receiver preset
that was running.

## Local systems (surveyed 2026-11-01, antenna A)

- **P25** WACN BEE00 / SYSID 5E4 / RFSS 1, NAC 5E2. CC site 2 774.20625
  (others: site 1 772.30625, site 5 773.45625, site 6 ~769.82). Voice is
  **Phase II TDMA** in iden 3 (base 762.00625 MHz, 12.5 kHz, 2 slots):
  `freq = base + spacing·(ch/2)`, `slot = ch % 2`. Mixed encryption: TG
  1551 / 1301 encrypted, TG 4776 / 2451 clear. 769–775 MHz fits one
  10 MS/s window.
- **DMR** Capacity Max Net 9 (CC 464.4503), Capacity Plus (rest 460.6385),
  Connect Plus (454.3443).

## Progress

- **Stage 1 DONE** (edff538): `blocks/src/p25/`, oracle e2e on the fixture.
- **Stage 2 DONE** (c61f662): `radio_mode` lease (analyzer + trunk share it;
  preset *and* source restored on leave), `/api/trunk`, `trunk-p25` at
  9.6 MS/s, CLI / MCP `trunk`. Live 2026-11-01: window 768.2–775.8 MHz,
  CC 774.20625 (antenna A, gain 40) → 88 % TSBK CRC, full channel plan,
  16 calls / 30 s with TG, source, Phase II slot, enc.
- **Stage 3–4 DONE** (e51755c): `P25Trunk` block — CC + channel bank
  (DDC + ±6.5 kHz channel filter per carrier) + dsd-fme pool (`-f2 -ma -X`,
  slots split), clear-only rule (positive clear evidence; encrypted TGs
  remembered), per-call WAVs in `<captures>/calls`. `-ma` vs default C4FM
  slicer: 33 vs 7 MAC PDUs on the same carrier, noise → speech.
- Next: stage 5 (calls pane in the UI, per-call transcription lane,
  talkgroup labels), CC CRC 80 % vs 88 % on the old Channelizer path
  (investigate), stage 6 (DMR Capacity Max).

## Stages

1. **P25 control channel, native** — `blocks/src/p25/`: pure Rust (WASM-able)
   C4FM frame sync → NID → TSDU → TSBK (deinterleave, ½-rate trellis
   Viterbi, CRC-16) → messages (IDEN_UP / IDEN_UP_TDMA, grants, grant
   updates, RFSS / NET / ADJ / SCCB status) → `TrunkTracker` (channel plan,
   sites, call start / end from grants + updates). Block `P25Control`
   emits `ui:trunk`. Oracle: dsd-fme over the same 60 s fixture
   (`tests/fixtures/p25cc_774206_disc48k.s8`).
2. **Trunk mode** — preset `trunk-p25` + lease generalised from the
   analyzer's (`stepped`) to any radio-owning mode; source pinned to a
   full-span rate and the system's centre; `trunk` store kind + call
   table; MCP / CLI `trunk` verb (`calls`, `system`).
3. **Channel bank** — one block holding N dynamic DDCs off the wide
   stream, opened / closed by the tracker's call events (no live graph
   topology edits). Per-call IQ → voice.
4. **Voice** — interim: a pool of dsd-fme helpers (`-f2 -X <wacn sysid
   nac>` from the CC; `-f1` for Phase I voice), one per active call; later
   native Phase II (H-DQPSK / H-CPM + MAC) with the vendored mbelib
   AMBE+2. Per-call WAV + sherpa transcript, speaker = radio ID.
5. **UI / MCP** — calls pane (TG, radio, duration, enc), playback,
   transcript lanes, editable talkgroup labels, `calls` long-poll.
6. **DMR trunking** on the same tracker (Capacity Max first).

## P25 Phase 1 conventions (verified on the fixture)

- Dibits: +3 → 01, +1 → 00, −1 → 10, −3 → 11; FS `0x5575F5FF77FF`.
- A status symbol at every frame symbol index `i % 36 == 35` (counting
  from the first FS symbol) — dropped before NID / TSBK.
- NID: 12-bit NAC + 4-bit DUID (TSDU = 0x7), BCH not decoded (the TSBK
  CRC is the check).
- TSBK block: 98 dibits; received dibit `i` → position `IL[i]`; trellis
  words `NEXT_WORDS[state][input]` (OP25's table), state = last input;
  48 dibits = 96 bits; CRC-CCITT (0x1021, init 0) over 80 bits, inverted.
  147 / 150 blocks pass on the fixture with this choice, 0 with any other.
