# rspdx-re

The harness used to recover the RSPdx protocol (`docs/rspdx-protocol.md`).

* `probe.c` drives the official SDRplay API from a script (one setting per
  line), printing a `MARK <epoch>` before each step.
* `run.sh <session>` runs a script from `scripts/` under a usbmon capture.
* `decode.py` slices the capture by MARK and decodes every control transfer
  (MSi2500 regs, MSi001 SPI words, GPIO-expander writes); `state.py` folds it
  into the register state after each step.
* `isoc.py` / `match.py` / `xcorr.py` pull stream payloads out of the pcap and
  match them against the API's own sample dumps (format + scaling proof).
* `gen_tables.py` regenerates `drivers/rspdx/src/tables.rs` from the LNA
  sweeps (`s4_lna`, `s14_lna2`).

Sessions: s0 init, s1 front end, s2/s3/s5 frequency + band edges, s4/s14 LNA
ladders, s6 sample rates, s7 stream formats, s8 bw/IF/LO mode/decim/ppm/HDR,
s9/s10 up-converter calibration, s11 overload, s12/s13 HDR data, s15 bulk,
s16 synth LSB rounding.
