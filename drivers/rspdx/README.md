# rspdx — open driver for the SDRplay RSPdx

A pure-Rust userspace driver (on [nusb](https://crates.io/crates/nusb)) for the
SDRplay RSPdx, written from a protocol recovered by observing the official API
over usbmon (`docs/rspdx-protocol.md`, harness in `tools/rspdx-re/`). No
`sdrplay_apiService`, no closed library at runtime.

* `drivers/rspdx` — the driver: tuning 1 kHz–2 GHz, 2–10.66 MS/s over bulk,
  LNA ladders, IF gain/bandwidth, antenna A/B/C, FM/DAB notches, bias-T, HDR,
  LO mode, ppm. `examples/rspdx_rx.rs` captures IQ and reports the true
  device-counter rate.
* `drivers/rspdx-soapy` — a SoapySDR module, `driver=rspdx`, with the same
  gains/antennas/settings as SoapySDRPlay3 (plus `lo_mode`), and the DSP the
  official library does in software (DC + IQ correction, AGC, HDR
  down-conversion). ferrite maps it onto its `sdrplay` policy.

## Setup

1. **Firmware.** A freshly powered RSPdx needs a 6 KB 8051 image loaded into
   its USB bridge (the official API does this on first use). It is SDRplay's,
   so it is not in this repo; cut it from your own SDRplay API install:

       tools/rspdx-fwcutter.sh        # -> ~/.local/share/rspdx/rspdx-fw.bin

   The driver loads it automatically when it finds an unloaded unit
   (bcdDevice 2.00, no serial).
2. **Free the device** from the official service, which otherwise claims it:

       sudo systemctl stop sdrplay    # `disable` to make it stick

3. **USB access** for your user (udev), e.g.
   `SUBSYSTEM=="usb", ATTR{idVendor}=="1df7", ATTR{idProduct}=="3030", MODE="0660", GROUP="plugdev"`.
4. **SoapySDR module:** `drivers/rspdx-soapy/install.sh` (uses ferrite's local
   `soapysdr/` prefix, or `SOAPYSDR_PREFIX`), then
   `SoapySDRUtil --find=driver=rspdx`.

## Robustness

* A reader that dies mid-stream leaves the bridge's bulk endpoint wedged; the
  driver detects it on the next start and USB-resets the unit.
* Never send vendor request `0x40` with value 0: it drops the bridge to its
  boot ROM (`1df7:2500`) until a power cycle. See the pitfalls section of
  `docs/rspdx-protocol.md`.
