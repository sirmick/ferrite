# SDRplay RSPdx USB protocol

Recovered 2026-11-14 by watching the official SDRplay API 3.15
(`sdrplay_apiService`) over usbmon while a scripted harness drove it one
setting at a time (`tools/rspdx-re/`). Interoperability work on our own
hardware: no part of the closed library was disassembled. Everything here is
implemented in `drivers/rspdx` and checked by its unit tests against captured
values.

Hardware: Mirics **MSi2500** (USB bridge + dual ADC), Mirics **MSi001** tuner
(programmed through the MSi2500's SPI register), and an RSPdx front end of
preselectors, attenuators and switches on an **MCP23017-style I2C GPIO
expander**. The base protocol is the one the Linux `msi2500`/`msi001` drivers
and libmirisdr use; what is RSPdx-specific is the front end, the band plan, the
gain ladders and the 250–420 MHz up-converter calibration.

## USB

| | |
|---|---|
| VID:PID | `1df7:3030` |
| Interface 0, alt 1 | iso IN `0x81`, 3 x 1024 B / microframe (used above 2.5 MS/s) |
| alt 2 | iso IN `0x81`, 1 x 1024 B / microframe (2.0–2.5 MS/s) |
| alt 3 | **bulk** IN `0x81`, 512 B max packet (the API's BULK mode; what we use) |

Vendor requests (bmRequestType `0x40` out / `0xc0` in):

| bRequest | use |
|---|---|
| `0x41` WREG | MSi2500 register write. 32-bit word: bits 7:0 = register, 31:8 = value. wValue = low 16, wIndex = high 16. Register `0x09` = SPI write of a 24-bit MSi001 word. |
| `0x42` RREG | read 4 bytes of register wIndex (`0x10` = tuner calibration readback) |
| `0x43` / `0x45` | start / stop streaming |
| `0x46` | EEPROM read, wValue = address (`0x40`, 16 bytes: an ID string) |
| `0x48` | 1-byte read, always `01` (the API reads it twice at init) |
| `0x49` | GPIO-expander write: wValue = reg << 8 \| value, wIndex = `0x40` |

## Stream format

Every 1024-byte packet (iso frame or 1/192 of a bulk URB):

| bytes | |
|---|---|
| 0–3 | sample counter (IQ pairs), LE |
| 4 | baseband gain reduction (dB) in effect for this packet: sample-accurate gain-change marker |
| 5 | flags (gain-change / LNA toggles) |
| 6–7 | 0 |
| 8–15 | cycles through four fixed 8-byte values |
| 16–1023 | samples |

MSi2500 reg 7 selects the packing; the API picks it so the stream fits the
endpoint. Scaling to int16 matches the API output **bit for bit** (verified by
cross-correlating raw captures with API dumps, residual 0):

| rate | reg 7 | packing | pairs/pkt | to int16 |
|---|---|---|---|---|
| 2.0 MS/s | `0x1407` | int16 LE (14 bits significant) | 252 | x4 |
| 2.048–2.5 | `0x0507` | 12-bit packed, 2 values / 3 bytes | 336 | x16 |
| 3–6 | `0x9407` | int16 | 252 | x4 |
| 6.048–8 | `0x8507` | 12-bit packed | 336 | x16 |
| 8.192–9 | `0xa507` | 6 x (16 groups x 10 bytes of 8 x 10-bit, then a 32-bit word of 2-bit left shifts per group) + 24 spare bytes | 384 | (v << shift) x16; shift 3 is real (libmirisdr treats it as 2) |
| 9.5–10.66 | `0x0c9407` | int8 | 504 | x256 |

The API's "overload" events are derived in software from sample levels, not
from a hardware flag.

## Sample-rate PLL (MSi2500)

fs = (N + K / 2^21) x 48 MHz / (div_out x 12)

* reg 3 = `0x01000303 | band << 20 | N << 16 | (div_out/2 - 1) << 10 | K[20] << 15`
* reg 4 = `0x04 | K[19:0] << 8`
* div_out by rate: < 2.5 MS/s 16, < 3 14, < 4 12, < 5 10, < 5.5 8, < 8 6, else 4
* band: < 6 MS/s 0, < 7 4, < 8.1 8, else c; bit 20 is set on the init write only
* rate change: STOP, reg 3 = `0x01130003`, SET_INTERFACE, reg 7, reg 4, reg 3, START, then the gain block again

## Tuner (MSi001)

24-bit words, register in bits 3:0.

* **reg 0**: band mode | IF mode << 12 (3 = zero IF, 0 = HDR path, 2/1 = 450 kHz / 1.62 MHz low IF) | bandwidth << 14 (0..7 = 200k, 300k, 600k, 1.536M, 5, 6, 7, 8 MHz) | up-converter harmonic << 17 (2 = 5 x 24 MHz, 1 = 6 x, 0 = 7 x)
* **reg 1**: `0xc001 | gr_db << 4 | mixer GR (bits 10–11) | LNA GR (bit 13)`, gr_db 20..59
* **reg 2 / reg 3**: N = floor(VCO / 96 MHz); X = ceil((VCO mod 96 MHz) x 3000 x 4096 / 96 MHz) - 1; reg 2 = `2 | (X >> 12) << 4 | N << 16`, reg 3 = `3 | (X & 0xfff) << 4`. (Exact for round frequencies; the API has an unexplained band-dependent bias of at most 1 AFC LSB, < 4 Hz, elsewhere.)
* **reg 5** = `0x28bb85` (thresh 3000), **reg 6** = `0x200016`, **reg D/E** = `0x00000d` / `0x00000e` normally.

Band plan (LO mode auto). VCO = (f + offset) x lo_div:

| RF | mode | lo_div | offset | port B band bits |
|---|---|---|---|---|
| 0–0.5 MHz | AM + up-converter | 16 | +120 MHz | `0x03` |
| 0.5–2 | " | 16 | +120 | `0x01` |
| 2–12 | " | 16 | +120 | `0x00` |
| 12–30 | " | 16 | +120 | `0x02` |
| 30–50 / 50–60 | " | 16 | +120 | `0x01` |
| 60–120 | VHF | 32 | 0 | `0x83` |
| 120–250 | Band III | 16 | 0 | `0x43` |
| 250–300 / 300–375 | AM mixer path | 16 | -120 | `0x03` / `0x00` |
| 375–380 / 380–395 | " (6 x 24) | 16 | -144 | `0x00` / `0x02` |
| 395–420 | " (7 x 24) | 16 | -168 | `0x02` |
| 420–1000 | Band IV/V | 4 | 0 | `0x83` |
| 1000–2000 | L | 2 | 0 | `0x43` |

At 6/7 x 24 MHz the API calibrates first: reg C = `0x00001c`, reg 0 = 0,
RREG `0x10` (4 bytes), reg 0, reg 3, reg 2, reg D = `0x0001fd`, then reg E is
a fixed bit shuffle of the readback (`protocol::cal_te_word`, fitted on ~100
pairs).

A segment change sends the full block: reg 0 (5 x 24 harmonic), port A,
port B, IODIR A = IODIR B = 0, MSi2500 reg 8, reg 3, reg 2, reg D/E (or the
calibration), reg 1, port B, port A. Within a segment only reg 3 + reg 2.

## Front end (GPIO expander at 0x40)

Port A (reg `0x12`), switches active-low:

| bit | |
|---|---|
| 3:2 | antenna: A = `10`, B = `01`, C = `00` |
| 6 | DAB notch |
| 4 | FM broadcast notch |
| 1 | bias-T |
| 7, 5, 0 | per band / LNA-state path bits (from the ladder tables) |

Port B (reg `0x13`): bits 7:6 + 1:0 preselector, bits 5:2 a stepped
attenuator code. The LNA state maps, per segment, to (reg 1 LNA/mixer bits,
port A path bits, attenuator code): `drivers/rspdx/src/tables.rs`, generated
from the captures. State counts match the API header (19–28 depending on band;
HDR 22).

MSi2500 reg 8 = `0x00ea8008`; HDR sets bit 10 (`0x00ee8008`).

## HDR mode (< 2 MHz)

Reg 8 bit 10 + tuner IF mode 0. The ADC then delivers **real-valued direct
samples of the antenna on I** (Q is leakage); at 6 MS/s it covers 0–3 MHz
with the broadcast stations at their true frequencies. The API's own HDR
output is its DSP (NCO + decimation) on top of that; the open driver hands the
raw real stream to the caller.

## Firmware (every power-up)

A freshly powered RSPdx enumerates as `1df7:3030` with **bcdDevice 2.00 and
no serial**: the bridge is running its loader, not the RSPdx firmware. The API
loads it on first use: `0x44` CMD_DOWNLOAD in 4 KiB chunks (wValue = byte
offset; 6083 bytes total), WREG `0x00008008`, then `0x40` with wValue = 1
(run). The bridge re-enumerates as bcdDevice 2.07 with its serial. The image is
SDRplay's and is not redistributed: `tools/rspdx-fwcutter.sh` cuts it out of
the user's own `sdrplay_apiService` (SHA-256-checked) into
`~/.local/share/rspdx/rspdx-fw.bin`, and the driver loads it when it finds a
bare unit.

## Pitfalls found the hard way

* MSi2500 reg 3 park / shutdown words are `0x01130003` / `0x09130003`
  (value fields `0x011300` / `0x091300`). Writing them byte-shifted
  (`0x00011303`) during live rate changes left the ADC clocking ~1.9x the
  programmed rate, for the official API too, until a power cycle. In iso mode
  the API then silently drops about half the packets.
* Request `0x40` with wValue = 0 drops the bridge into its boot ROM
  (`1df7:2500`, bcdDevice 2.00, no serial); only a power cycle restores the
  RSPdx (`3030`).
* A host that dies mid-stream (no STOP) wedges the bulk endpoint: control
  transfers still answer, bulk returns EPROTO/EOVERFLOW. A USB port reset
  clears it; the driver does this automatically on start.
* Stop order: STOP before cancelling queued bulk transfers.

## Shutdown

STOP, port A = `0xfb`, reg C = `0x1c`, reg 0 = 0, RREG `0x10`, reg D =
`0x0001ed`, reg E = cal(readback), reg 0 = `0x063000`, reg E = `0x00800e`,
MSi2500 reg 3 = `0x09130003`, reg 5 = `0x00000405`, SET_INTERFACE 0.

## Not covered / open

* ppm: implemented as reference scaling; not bit-matched to the API's values.
* Bias-T bit identified but not exercised on air (port B carries an unpowered loop).
* Low-IF modes (450 kHz / 1.62 / 2.048 MHz) and LO modes 120/144/168 forced:
  registers identified (reg 0 IF field, LO offset by the IF) but the driver
  only implements zero IF + auto LO.
* Other RSPs (1A/1B/2/duo/dx-R2) share the MSi2500/MSi001 core; their front
  ends will differ. `tools/rspdx-re` reruns the whole capture on any of them.
