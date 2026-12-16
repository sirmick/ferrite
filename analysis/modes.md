# Receive-mode coverage

[Listening ledger](README.md) · [Preset catalog](../docs/reference.md#modes--test-maturity) · [Latest proof run](2026-12-13-1954-mode-hunt/README.md)

Live means the San Jose receiver produced identifiable evidence. Replay
means a recording or generated input passed a check. A check of one
variant does not establish the whole family. A dash means the evidence
listed here does not establish that stage.

## Established on air

| Mode | Live evidence | Repeatable check |
|---|---|---|
| AM broadcast | [Speech](../tests/modes/wbam/README.md) | IQ replay |
| WBFM and RDS | [PI and text](../docs/field-notes.md) | [IQ replay](../tests/modes/wbfm/README.md) |
| Stereo WBFM | [RDS on stereo preset](san-jose-radio-2026-12-12.md) | Stereo separation tested separately by loopback |
| NBFM | [Amateur repeater speech](../tests/modes/nbfm/README.md) | IQ replay |
| Weather radio | [Forecast](../tests/modes/nwr/README.md) | IQ replay |
| USB and LSB | [10 m contest and 40 m net](2026-12-13-1954-mode-hunt/README.md#live-windows) | Audio loopbacks and logged spectra |
| PSK31 | [40 m CQ on December 14 UTC](2026-12-13-2058-discovery/README.md#first-live-psk31) | Off-air IQ replay and differential phase check |
| CW | [Contest exchanges and beacon](hf-hunt-2026-12-13/README.md) | [40 m replay](../tests/modes/cw/README.md) |
| FT8 / FT4 | [20 m messages](san-jose-signals-2026-12-13/README.md#across-the-equator-on-20-meters) | [FT8 IQ](../tests/modes/ft8-ft8/README.md) and generated FT4 |
| WSPR | [20 m spot](../tests/modes/wspr/README.md) | Same spot on replay |
| NAVTEX | [Point Reyes](../tests/modes/navtex/README.md) | Same message on replay |
| WEFAX | [Point Reyes chart](../tests/modes/wefax/README.md) | Phased image replay |
| DMR | [Embedded LC and independent helper](2026-12-13-1954-mode-hunt/README.md#live-windows) | [Archived discriminator capture](../blocks/tests/dmr_e2e.rs) |
| Trunked P25 | [Three control channels](2026-12-13-1851-san-jose/README.md) and [speech](2026-12-13-1905-san-jose/README.md) | Follower tests, no voice capture published |
| ADS-B / Mode S | [Aircraft](../tests/modes/adsb/README.md) | IQ replay |
| APRS / AX.25 1200 | [Frames](../tests/modes/packet/README.md) | IQ replay |
| FLEX | [Frame counts](../tests/modes/pager/README.md) | Public reference audio tests |
| rtl_433 | [Weather sensors](../tests/modes/rtl433-433/README.md) | IQ replay |

## Still looking for a live proof

| Mode | Evidence available | Next check |
|---|---|---|
| RTTY | 45.45 baud / 170 Hz normal and reversed [replay](2026-12-13-1954-mode-hunt/README.md#offline-evidence) | Repeated readable words from a measured pair |
| Olivia 8/500, Contestia 8/500 | Reference phrase in each | Find sustained amateur keyboard traffic |
| DominoEX 16, THROB4, MT63 1000L | Reference phrase, partial copy on MT63 | Verify tuning and tone order on air |
| RSID | Encoded Olivia and BPSK31 IDs followed by matching text | Capture an on-air ID and subsequent text |
| DTMF | Generated narrow FM, four ordered keys | Known authorized test sequence |
| AIS | [Single-channel IQ fixture](../blocks/tests/ais_e2e.rs), no local CRC success | Both legs from a better marine reception site |
| EAS/SAME | [Fixture](../blocks/tests/eas_e2e.rs) | Scheduled weather station test |
| POCSAG | [512 and 1200 fixtures](../blocks/tests/pager_e2e.rs) | Frame counts only |
| AX.25 2400 and 9600 | Parallel paths exist, current fixture is 1200 | Known frames at both additional speeds |
| D-STAR, YSF, NXDN, dPMR, conventional P25 | External helper available | Protocol-specific reference inputs and clear amateur or public test signals |
| Shortwave AM and aviation AM | Broadcast AM works, no clear shortwave ID here | Repeatable station or bulletin identification |

Keep this table at the mode-family level. Link each new result to a
dated session with its settings, actual output and limitations.
