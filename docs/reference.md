# Ferrite reference

[Quick start](../README.md) · [Field notes](field-notes.md) · [Protocol](02-protocol.md)

## Features

- **AI control.** Connect your assistant directly through [MCP](02-protocol.md#client-setup)
  or use the [browser panel](../tools/ferrite-ai/README.md). Both paths let
  an operator tune, change antennas, measure signals and inspect decodes.
  Connected browser tabs share the panel conversation.
- **MCP server.** `ferrite-ctl mcp` exposes the receiver over stdio.
  Supported tools include `status`, `list_devices` /
  `list_presets`, `select_device` / `load_preset`, `tune` (dodge-aware),
  `start` / `stop`, `set_block_param`, `decodes` / `await_events`,
  `signals`, `spectrum` / `spectrogram` / `envelope`, `view_snapshot`
  / `view_state`, `transcribe`, `reload_drivers`, … See
  [docs/02-protocol.md](02-protocol.md) for the wire surface +
  client configuration examples.
- **One block crate, two compile targets.** Every DSP unit (channelizer,
  FM/AM/SSB demod, audio shaper, EAS/POCSAG/RDS/ADS-B/AIS/FT8/WSPR/fldigi
  decoders, …) is one Rust source file that builds native into `ferrited`
  *and* into the browser's WASM worker. No second implementation, no
  drift. fldigi is C++/STL with no clean wasm path, so it rides a
  link-vs-bridge design: the Rust wasm declares the modem ABI as
  imports, satisfied at runtime by a sibling Emscripten module.
- **Decode on the server *or* in the browser — flip it live.** Every
  decoder block is placement-`Either`; the demod-placement chip moves
  it node↔browser at runtime with no preset edit and no reload. A
  unified event transport means decoded text/spots reach the UI
  identically whichever side ran it — offload a CPU-heavy FT8/WSPR
  decode onto each listener's browser, or keep it on the box.
- **Mode-specific decoder panels.** "Advanced" swaps the wide
  FFT/waterfall column for a mode view: FT8/FT4/WSPR decode table +
  station map, ADS-B aircraft map, APRS station map + packet console,
  and a live fldigi text console (mode badge tracks RSID switches).
- **In-browser voice transcription.** Set the receiver's Audio control
  to *Transcribe* on any voice preset (WBFM / NBFM / AM / SSB) and the
  post-demod PCM feeds [sherpa-onnx](https://github.com/k2-fsa/sherpa-onnx)'s
  streaming Zipformer (EN-20M) compiled to WASM — fully local, no
  network, no API key, no cloud. With demod on the server, the same
  model runs in the `tools/sherpa-asr` sidecar instead. Ham
  post-processing keeps call signs honest; the transcript lands in the
  main pane (per-slot, with talker attribution, on DMR) and in the
  store the AI reads, so you can ask it about what just got said.
- **JSON-authored flowgraphs.** A mode is a flowgraph file in
  [`flowgraphs/`](../flowgraphs/) plus optional blocks — no UI work, no
  server recompile. Thirty-plus ship in the box.
- **World-class analog chain.** Envelope AM (offset-immune), limiter +
  discriminator FM, post-demod `AudioShaper` (DC block + brick-wall LPF:
  15 kHz WBFM mono / 3.4 kHz NBFM / 5 kHz AM), pilot-PLL stereo with
  blend, and a tunable 5-stage NR (deemph → blanker → notch → spectral
  MMSE-LSA → DFN3 neural), lean by default.
- **Band-plan-aware tuning, with a DC-dodge for zero-IF rigs.** The
  active demod + a US allocation overlay derive step/snap; ↑/↓ step,
  ←/→ pan, wheel zoom-at-cursor on the spectrum. Tuning gestures on
  any FFT/waterfall pane: single-click = fine-tune the VFO (channel
  shift only, source LO parked), double-click = re-acquire (full
  `/api/tune` — the server may move the source LO and applies the
  per-driver DC-spike dodge so HackRF-class zero-IF radios don't paint
  the carrier on top of the signal), drag = live fine-tune. The wide
  panes' axis is the source LO; the narrow panes follow the VFO. A
  cross-pane hover line previews where the next click would tune.
- **Auto-contrast waterfall.** P5/P98 of recent FFT rows tracked
  client-side and stretched to the palette; manual slider for
  pixel-peeping.
- **Live captures that don't disrupt the session.** Side-tee the FFT or
  demod audio mid-session, then analyse offline with
  [`tools/analysis/ferrite-analyze`](../tools/analysis/README.md) (spectrum,
  spectrogram, envelope, antenna compare, gain ladder, markdown report).
  Its numbers match the daemon's `spectrum` tool, which the in-app AI
  uses live.
- **Signal catalog + band ribbon.** Sigidwiki-derived metadata,
  searchable, one-click tune; US band-allocation ribbon under the
  spectrum.
- **Replay is a first-class source.** `--source-type FileIqSource
  --source-path foo.iq` is a drop-in for a dongle. Every E2E test runs
  this way; so can you.

## Screenshots

| | |
|---|---|
| Normal receive — busy HF, auto-contrast waterfall, band ribbon | The AI operator scanning AM/SW and reporting back inline |
| ![HF receive](images/screenshots/hf-busy-bands.png) | ![AI scan](images/screenshots/ai-amsw-scan.png) |
| Per-device source dialog (auto-generated from Soapy schema) | Digital mode — AI-driven POCSAG/FLEX pager decode |
| ![Source settings](images/screenshots/fm-settings.png) | ![Pager decode](images/screenshots/ai-pager-decode.png) |

## Device setup


**SDRplay** needs sdrplay.com's closed-source API daemon installed and
`systemctl enable --now sdrplay` before the plugin is picked up.
**RTL-SDR**: the package drops a udev rule + DVB-driver blacklist; if a
fresh dongle isn't seen, replug or `sudo modprobe -r dvb_usb_rtl28xxu`.
**In-process recovery**: if a driver wedges inside `ferrited` after it
started (external `SoapySDRUtil --find` works, ours hangs / misses a
device), the Source dialog's **Reload** button (or `POST
/api/devices/reload`) calls `SoapySDR_unloadModules` +
`SoapySDR_loadModules` and re-probes. Pipeline must be stopped first.
For SDRplay specifically the wedge is usually in the daemon, not the
in-process module — `sudo systemctl restart sdrplay` is the right
hammer there.

## Modes & test maturity

See the [live and replay coverage matrix](../analysis/modes.md) for field evidence. **Coverage** legend: **fixture** =
e2e replays a real/known IQ or audio capture and asserts decoded output;
**loopback** = synthetic modulate→demod→analyze e2e; **contract** =
compose/split/instantiate + chunk-invariance/glitch/rate-drift guards;
**browser** = the decoder is exercised through the wasm runtime in a
browser-path e2e (not just node-side).

| Mode | Preset(s) | Kind | Coverage |
|---|---|---|---|
| WBFM broadcast (+RDS) | `wbfm` | analog | fixture (`wbfm_e2e`, `rds_e2e`) + loopback + contract |
| WBFM stereo | `wbfm_stereo` | analog | loopback (`analog_audio_nr_e2e`) + contract |
| AM broadcast / SW / air | `wbam` | analog | fixture (`am_e2e`, real sigidwiki IQ) + loopback + contract |
| NBFM voice | `nbfm` | analog | loopback (`audio_modes_e2e`) + contract |
| SSB (USB / LSB) | `usb`, `lsb` | analog | loopback (`audio_modes_e2e`) |
| CW / Morse | `cw` (fldigi), `morse-e2e` (multimon canary) | digital | fixture (`morse_e2e`) |
| ADS-B / Mode S | `adsb` | digital | fixture (`adsb_e2e`, dump1090) |
| AIS | `ais` | digital | fixture (`ais_e2e`, rtl-ais) |
| AX.25 packet / APRS | `packet`, `packet-debug` | digital | fixture (`packet_e2e`) |
| POCSAG / FLEX paging | `pager` | digital | fixture (`pager_e2e`, multimon-ng) |
| FT8 / FT4 | `ft8-ft8`, `ft8-ft4` (variants) | digital | fixture (`ft8_e2e`, ft8_lib) + **browser** (`ft8BrowserE2E`) |
| WSPR | `wspr` | digital | fixture (`wspr_e2e`, wsprd → `K1JT FN20 20`) + **browser** (`wsprBrowserE2E`) |
| RTTY / PSK31 / CW / MT63 / Olivia / Contestia / DominoEX / Throb / NAVTEX | `rtty`, `psk31`, `mt63`, `throb`, `dominoex`, `contestia`, `olivia`, `navtex` | digital (fldigi) | fixture (`fldigi_modes_e2e`, real samples) + loopback (`fldigi_e2e`) + **browser** (`fldigiBrowserE2E`) |
| RSID auto-mode | `rsid` | digital (fldigi) | fixture (`fldigi_auto_e2e` — encoded identifier through USB, hot-swap and decode) |
| Combined HF digital | `digital-hf-20m` | digital | contract |
| NOAA WX + EAS/SAME | `nwr` | hazard | fixture (`eas_e2e`) |
| [DTMF](https://www.sigidwiki.com/wiki/Dual_Tone_Multi_Frequency_%28DTMF%29) | `dtmf` (FM), `dtmf-e2e` (synthetic AM) | tones | FM IQ through the shipped graph, four ordered digits and a single-tone negative control |
| Weather fax | `wefax` | image | [Off-air chart and replay](../tests/modes/wefax/README.md) |
| P25 trunking | `trunk-p25` | digital voice | [Live control channels](../analysis/2026-12-13-1851-san-jose/README.md) and [voice](../analysis/2026-12-13-1905-san-jose/README.md) |
| rtl_433 ISM | `rtl433-433` | digital | fixture (`rtl433_e2e`, real Acurite CU8) |
| DMR (metadata + voice) | `dmr` | digital voice | fixture (`dmr_e2e`, real 441.850 MHz capture, dsd-fme as oracle) |
| P25 / NXDN / D-STAR / YSF | `dsd-fme` | digital voice (helper) | unit (`dsd_helper` line parser); needs `dsd-fme` installed |
| Capture / record | `capture_fm`, `capture-aprs`, `capture-pager`, `fm-audio-record`, `am-audio-record` | utility | smoke (`record_smoke`) |

Cross-cutting audio correctness is gated by `chunk_invariance_e2e`
(no per-tick clicks), `glitch_e2e` (no discontinuities through the
demod→shaper→resamp chain), and `shipped_audio_presets` (every audio
preset composes/splits + is rate-drift-free). See
[docs/05-testing.md](05-testing.md).

## Vendored libraries

Heavy decoders are wrapped as native Rust crates (regression-tested, not
subprocesses) under [`blocks/native/`](../blocks/native/). The decoders build
native *and* to WASM from the same vendored sources (the two STT engines
are one-sided, see their rows); per-crate `VENDOR.md` / `README.md`
records the pinned commit + resync steps.

| Library | Upstream | License | What we modified |
|---|---|---|---|
| liquid-dsp | [jgaeddert/liquid-dsp](https://github.com/jgaeddert/liquid-dsp) | MIT | Vendored `include/` + `src/` minus `*.test.c`, `*.benchmark.c`, and all SIMD variants (portable C only). Our `build.rs` is the authoritative source list (replaces upstream CMake). |
| multimon-ng | [EliasOenal/multimon-ng](https://github.com/EliasOenal/multimon-ng) | GPL-2.0-or-later | Dropped `unixinput.c` (`main()`/stdio — replaced by `shim/multimon_shim.c`), `gen_*.c` modulators, SDL scope. Trimmed `test/demo/example/unsupported`. Library-ized for in-process decode. |
| dump1090 (antirez classic) | [antirez/dump1090](https://github.com/antirez/dump1090) | BSD-2-Clause | None trimmed; single-file `dump1090.c` + `anet.c` wrapped via a shim against the one global `Modes` struct (chose classic over FlightAware for a tractable wrap). |
| ft8_lib | [kgoba/ft8_lib](https://github.com/kgoba/ft8_lib) | MIT | Streaming-decoder subset only (`ft8/` coding + `common/monitor` + bundled `kiss_fft`); upstream CLI demo kept as reference, not compiled. |
| aisdecoder (rtl-ais) | [dgiardini/rtl-ais](https://github.com/dgiardini/rtl-ais) | GPL-2.0-or-later | Only the `aisdecoder/` subdir vendored; upstream's `rtl_ais.c` RF pipeline + TCP/UDP NMEA bridge dropped (Ferrite's own Channelizer/FmDemod/Resamp feed it). |
| rtl_433 | [merbanan/rtl_433](https://github.com/merbanan/rtl_433) | GPL-2.0-or-later | Dropped `rtl_433.c` (`main()`/CLI) and `sdr.c` (device I/O) for a `shim/` that wires the C decoder to the `Block` interface. Trimmed `tests/examples/docs/man/cmake/conf/debian/getopt`. |
| fldigi (modem cores) | [w1hkj/fldigi](https://github.com/w1hkj/fldigi) v4.2.11 | GPL-3.0-or-later | Curated RX-only modem cores (RTTY/PSK/CW/MT63/Olivia/Contestia/DominoEX/Throb/NAVTEX + RSID) behind a narrow C ABI. ~21 replacement `shim/` headers strip FLTK/UI/TX. **Native**: static C++ link. **wasm32**: link-vs-bridge — `build.rs` compiles nothing, the ABI is left as wasm imports satisfied by a sibling Emscripten module (`emscripten/build.sh`, emsdk). |
| wsprd | [Guenael/rtlsdr-wsprd](https://github.com/Guenael/rtlsdr-wsprd) | GPL-3.0 | WSJT-X WSPR decode core (K1JT/K9AN) only — one 120 s window in, spots out. FFTW shimmed to bundled `kiss_fft` so it cross-compiles to wasm32 with the rest. |
| mbelib | [lwvmobile/mbelib](https://github.com/lwvmobile/mbelib) (pin in `vendor/UPSTREAM`) | ISC | AMBE+2 / IMBE voice synthesis for `DmrDecode`. Unmodified sources plus a 3-call `shim/` (one decoder per voice stream). **Native**: static C link. **wasm32**: link-vs-bridge like fldigi — a ~54 KB sibling Emscripten module the browser fetches *lazily*, only when a flowgraph decodes voice browser-side. Behind the `vocoder` cargo feature. **Patent notice:** mbelib's README warns that compiled AMBE/IMBE decoders may be covered by patents; check your jurisdiction before distributing builds. Drop the `vocoder` feature (and `pnpm wasm:build:vocoder`) to ship without it — DMR metadata still decodes. |
| sherpa-onnx | [k2-fsa/sherpa-onnx](https://github.com/k2-fsa/sherpa-onnx) v1.13.2 | Apache-2.0 | Browser speech-to-text only: the streaming-ASR WASM target built with emsdk (`pnpm wasm:build:sherpa`, onnxruntime prebuilt), streaming Zipformer EN-20M baked into the `.data`; JS glue patched for ESM. Provisioned by `scripts/bootstrap.sh`, not committed. Node-side transcription runs the same model in the Python `tools/sherpa-asr` sidecar. |
| whisper.cpp | [ggml-org/whisper.cpp](https://github.com/ggml-org/whisper.cpp) v1.8.6 | MIT | Native only: the in-process engine for a `VoiceTranscribe` block placed node-side, behind a small `shim/` C ABI (`blocks/native/whisper`) — the auto-injected server-side tap uses the sherpa sidecar instead; the crate's pure-Rust transcription core (VAD, resample, ham cleanup) is shared by both sides. Provisioned by `scripts/bootstrap.sh`. |

Vendored data: the spectrum band-allocation overlay
(`web/src/lib/presets/bandplan-usa.json`) is Arrin Clark (KN1E)'s
[SDR-Band-Plans](https://github.com/Arrin-KN1E/SDR-Band-Plans), **CC0**,
imported verbatim (one-file copy; the alpha channel is stripped at load).
Natural Earth map polygons (public domain) back the station maps. fldigi
and FT8/FT4/WSPR all decode browser-side as well as on the server (see
[docs/01-architecture.md](01-architecture.md)).

## Hardware

Anything SoapySDR supports works in principle. Tested:

| Driver | Hardware | Notes |
|---|---|---|
| `rtlsdr` | RTL2832U dongles | Most common starter SDR |
| `sdrplay` | RSPduo, RSPdx | Closed-source API daemon required |
| `hackrf` | HackRF One | RX only (no TX) |
| `airspy` | Airspy R2, Airspy HF+ | |
| `bladerf` | BladeRF | |
| `plutosdr` | ADALM-PLUTO | |
| `uhd` | USRP | `libuhd-dev` + rebuilt Soapy plugins |
| `file` | IQ replay | Built-in `FileIqSource` — any captured `.iq` |

Per-device knobs (RTL-SDR bias-tee / offset-tune, SDRplay notches /
LNAstate / IFGR, RSPduo tuner select) surface in the source dialog
straight from each driver's Soapy `getSettingInfo` — new driver, zero
frontend work.

## Running the components

### Scripts (the normal path)

| Script | Does |
|---|---|
| `./build.sh` | Sources `soapysdr/env.sh`; `cargo build --release` (workspace) + `pnpm install --frozen-lockfile` + `pnpm --filter @ferrite/web build` (WASM + web bundle). Refuses if `ferrited` is running (`BUILD_FORCE=1` overrides). Outputs `target/release/ferrited`, `web/build/`, `web/src/lib/wasm/`. |
| `./run.sh` | Foreground dev stack (ports env-overridable): `ferrited` on `0.0.0.0:12001` (+ MQTT on 12002 TCP / 12003 WS), `ferrite-ai` on `:10002`, the `sherpa-asr` sidecar on `:10003` (if provisioned), vite on `0.0.0.0:12000` (HTTP; `FERRITE_HTTPS=1` for TLS). Sources `soapysdr/env.sh`; needs `./build.sh` first. Ctrl-C stops them all. |
| `./stop.sh [--no-sdr]` | Kills `ferrited` / `ferrite-ai` / vite by port and restarts the SDRplay API service (`--no-sdr` skips the SDR recycle). Run before `build.sh`/`run.sh` if a previous `ferrited` is holding the radio. |

### `ferrited` CLI args

`--bind <ADDR>` (default `0.0.0.0:8088`) · `--flowgraph <PATH>`
(required) · `--source <PATH>` (SourceConfig JSON) **or** inline
`--source-type` (default `SineSource`) `--source-args` `--antenna`
`--gain-db` `--agc` `--source-bandwidth-hz` `--source-path` `--loop` ·
`--start` (spawn pipeline immediately) · `--presets-dir <PATH>` ·
`--tick-period-us <N>` (default 400) · `--run-for-secs <SECS>`
(headless, implies `--start`). Diagnostics that exit without serving:
`--list-devices`, `--probe-device <ARGS>`, `--probe-all`, `--read-all`
(`--read-secs`, `--read-device`, `--read-rate-hz`).

### `ferrite-ctl` — drive a running `ferrited`

Global: `--connect <BASE>` (default `http://127.0.0.1:12001`) · `--json`
(machine output; the AI uses this) · `--timeout <S>` · `--note "<text>"`
(tags the request `X-Ferrite-Note`, shown in the UI activity log).

Subcommands: `device …` · `preset …` · `tune <freq> [--bw --rate
--gain]` (accepts `99.5M`/`915k`) · `param <block> key=value…` ·
`start` · `stop` · `status` · `capture {iq|audio|fft} …` ·
`tail [--category]` · `decoder {recent|tail}` · `view <pane>` (snapshot
a live spectrum/waterfall canvas to PNG).

```bash
cargo run -p ferrite-ctl -- --connect http://127.0.0.1:12001 status
cargo run -p ferrite-ctl -- --connect http://127.0.0.1:12001 --note "find FM" tune 99.5M --gain 30
```

### Packaging

`packaging/run_matrix.sh` builds the `.deb`/`.rpm` matrix via Docker
buildx (`Dockerfile.deb` / `Dockerfile.rpm`); the web bundle is built
once on the host and tarballed in. Cross-arch rows (arm64, riscv64) need
`qemu-user-static` + `binfmt_misc`:

```bash
sudo apt install qemu-user-static binfmt-support docker-buildx
docker run --privileged --rm tonistiigi/binfmt --install all
packaging/run_matrix.sh
```

The installed `/usr/bin/ferrited` is the `packaging/ferrited` wrapper —
it exports `LD_LIBRARY_PATH` / `SOAPY_SDR_PLUGIN_PATH` /
`FERRITE_STATIC_ROOT` for the bundled SoapySDR + web assets, then execs
`/usr/lib/ferrite/ferrited "$@"` (so all the CLI args above still apply
under systemd).

## Tests

```bash
cargo test --workspace            # server + runtime + blocks (real fixtures, no mocks)
pnpm --filter @ferrite/web test   # web unit tests
pnpm --filter @ferrite/web check  # type-check
cargo clippy --workspace -- -D warnings
pnpm -r lint
```

The integration suite boots a real `ferrited`, replays known IQ fixtures,
and asserts decoder output — same binary as production. Pre-commit
(lefthook, installed by `pnpm install`) runs fmt/lint/check on staged
files. Details in [docs/05-testing.md](05-testing.md).
