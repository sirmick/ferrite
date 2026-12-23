# 06 — Build and dev setup

The canonical build/run instructions live in
[`README.md`](../README.md#build-and-run). This doc covers the parts that
don't fit there: the dual-compile mechanics, what each script does, and
the gotchas worth knowing before reaching for `git blame`.

## Prerequisites

Use Rust 1.89 or later with Cargo, Node.js 22 with Corepack, pnpm 10.33.0 and an active Emscripten SDK. Check that `emcc --version` succeeds in the build shell. On Ubuntu 24.04, install the native dependencies and tools for the README demo.

```bash
sudo apt install -y build-essential pkg-config curl git git-lfs jq cmake clang lld \
  wasi-libc librtlsdr-dev libhackrf-dev libairspy-dev libairspyhf-dev \
  libbladerf-dev libiio-dev libad9361-dev
git lfs install
rustup target add wasm32-unknown-unknown
cargo install wasm-pack
corepack enable
corepack prepare pnpm@10.33.0 --activate
```

Return to [Build and run](../README.md#build-and-run). The build script bootstraps the local SoapySDR prefix and builds the native workspace and browser bundle. Allow network access for the first build.

## Workspaces

| workspace | members                                              | manifest                                       |
|-----------|------------------------------------------------------|------------------------------------------------|
| Cargo     | See the root manifest for all members                | [`Cargo.toml`](../Cargo.toml)                  |
| pnpm      | `web/`, `tools/*`                                    | [`pnpm-workspace.yaml`](../pnpm-workspace.yaml)|

The AI sidecar lives in `tools/ferrite-ai/`. `target/` and `web/build/` are
gitignored.

## Dual-compile: `runtime/` and `blocks/`

Both crates declare `crate-type = ["rlib", "cdylib"]` so the same source
links into `ferrited` natively *and* compiles to a wasm-pack package the
browser loads.

### `blocks/` features

[`blocks/Cargo.toml`](../blocks/Cargo.toml):

| feature   | enables                                                                |
|-----------|------------------------------------------------------------------------|
| `wasm`    | `wasm-bindgen` + `serde-wasm-bindgen` + `serde_bytes` + `js-sys` glue. |
| `soapysdr`| Links `libSoapySDR`; registers the `SoapySource` block. Native only.   |

`ferrited` enables `soapysdr` in its dependency line. The browser build
enables `wasm`. They are mutually exclusive in practice — building
`SoapySource` for `wasm32` will fail at monomorphization (as designed).

### `runtime/` features

[`runtime/Cargo.toml`](../runtime/Cargo.toml):

| feature | enables                                              |
|---------|------------------------------------------------------|
| `wasm`  | `wasm-bindgen` + the `wasm.rs` `RuntimeHandle` facade |

Native build (used by `ferrited`) is the default; the WASM facade
(`runtime/src/wasm.rs`) is `#[cfg(feature = "wasm")]`.

## WASM build pipeline

On a fresh checkout, follow the [prerequisites](#prerequisites), then run
`pnpm install --frozen-lockfile` and `./build.sh` from the repository root.
The bootstrap step supplies the Sherpa source and model. Without either,
the standalone WASM build can skip Sherpa and still exit successfully.

After subsequent changes to shared Rust or native decoder code, run
`pnpm --filter @ferrite/web wasm:build` before web checks.
The [web scripts](../web/package.json) build the blocks and runtime with
wasm-pack, then fldigi, the vocoder and Sherpa with Emscripten.
`./run.sh` checks for the two Rust WASM files and `target/release/ferrited`
at startup but cannot detect stale output. Rebuild the release daemon
after native changes. If the whole development stack stops, check which
child exited first. The script uses `wait -n` and stops the remaining
children on exit.

For a daemon serving static files, run
`pnpm --filter @ferrite/web build` to regenerate the Vite bundle too.

If a decoder test skips unexpectedly, check the generated files under
`web/src/lib/wasm/` against the [web workflow](../.github/workflows/web.yml).
Some Emscripten steps can exit successfully with missing prerequisites.
Check `emcc --version` in the same shell as the build.

The runtime has `--out-name runtime` so the generated JS module is
`runtime.js` rather than `ferrite_runtime.js`; the runner imports it as
`import init, { RuntimeHandle } from '$lib/wasm/runtime/runtime.js'`.

Vite handles the rest via [`vite-plugin-wasm`](https://www.npmjs.com/package/vite-plugin-wasm)
+ [`vite-plugin-top-level-await`](https://www.npmjs.com/package/vite-plugin-top-level-await),
both wired in [`web/vite.config.ts`](../web/vite.config.ts) and re-applied
to the worker bundle (the runner Worker also needs WASM imports).

## SoapySDR via the local prefix

[`scripts/build-soapysdr.sh`](../scripts/build-soapysdr.sh) clones
SoapySDR + SoapySDRPlay3 + SoapyHackRF + SoapyRTLSDR into
`./soapysdr-src/` and installs them to `./soapysdr/` (no `sudo`, no
distro-package version skew). It writes `soapysdr/env.sh`:

```bash
export SOAPY_SDR_ROOT=/path/to/ferrite/soapysdr
export PATH=$SOAPY_SDR_ROOT/bin:$PATH
export LD_LIBRARY_PATH=$SOAPY_SDR_ROOT/lib:$LD_LIBRARY_PATH
export PKG_CONFIG_PATH=$SOAPY_SDR_ROOT/lib/pkgconfig:$PKG_CONFIG_PATH
export SOAPY_SDR_PLUGIN_PATH=$SOAPY_SDR_ROOT/lib/SoapySDR/modules0.8-3
```

`PKG_CONFIG_PATH` is what the `soapysdr` Rust crate's build script reads;
`SOAPY_SDR_PLUGIN_PATH` is what `libSoapySDR` reads at runtime to find
driver `.so` files. Source `soapysdr/env.sh` in any shell that runs
`cargo build -p ferrited`, `cargo test`, or `ferrited` itself.

The system distro packages (`libsoapysdr-dev`, `soapysdr-module-rtlsdr`)
also work, but the local prefix is the path the project actually develops
against and what gets driven by the daily test loop.

### Radio on another box (SoapyRemote)

The prefix also builds SoapyRemote's client module, so `ferrited` can open
a radio hosted elsewhere as `driver=remote,remote=<host>` — the USB and
the vendor driver stay next to the antenna, only IQ crosses the LAN
(~7 MB/s at 2 MS/s). Preferred over USB-over-IP (VirtualHere, usbip),
which would put the wedge-prone `sdrplay_apiService` behind a TCP hop.

On the radio host (Debian/Ubuntu, passwordless sudo):

```bash
scripts/sdrplay-api-install.sh SDRplay_RSP_API-Linux-3.15.2.run  # unattended vendor install
scripts/soapy-remote-host.sh                                     # source-build + systemd unit
```

The second script source-builds SoapySDR + SoapySDRPlay3 + SoapyRemote
into `/usr/local` (same upstreams as the local prefix, so both sides can
be patched in lockstep) and enables `soapy-remote.service`
(`SoapySDRServer --bind=0.0.0.0:55132`, ordered after `sdrplay.service`).
`--update` refetches upstream and rebuilds. The daemon stamps the probed
radio into the args (`remote:driver=sdrplay`) so per-driver policy — DC
blocker default, LO dodge, notch and bandwidth ladders — keys on the real
radio rather than the `remote` transport.

## Cross-origin isolation (COOP/COEP)

Required for `SharedArrayBuffer`, which is what carries audio between the
runner Worker and the AudioWorklet
([`web/src/lib/audio/ringBuffer.ts`](../web/src/lib/audio/ringBuffer.ts)).
Without it, the audio path silently goes mute.

Set in two places:

- **Dev:** [`web/src/lib/vite/coop-coep.ts`](../web/src/lib/vite/coop-coep.ts)
  via a Vite plugin that adds `Cross-Origin-Opener-Policy: same-origin` and
  `Cross-Origin-Embedder-Policy: require-corp` to every dev-server response.
  Also applied to `vite preview`.
- **Prod:** [`server/src/main.rs:313-314`](../server/src/main.rs) attaches
  the same headers to every response from `tower_http::ServeDir`.

Verify with `crossOriginIsolated === true` in the browser console (or
`curl -I http://localhost:5173/` and look for both headers).

## Toolchains

- **Rust** — current stable. `Cargo.toml`'s `rust-version = "1.89"` is the
  MSRV.
- **Node** — ≥ 20.10 (engines field in `package.json`); CI uses Node 22.
- **pnpm** — 10.33.0, pinned by `packageManager` in `package.json`. Older
  pnpm will refuse to install.

## Pre-commit hooks

[`lefthook.yml`](../lefthook.yml) installs hooks via `pnpm install`'s
`prepare` script. On commit:

| glob                                              | runs                  |
|---------------------------------------------------|-----------------------|
| `*.rs`                                            | `cargo fmt --all -- --check` |
| `*.{ts,tsx,js,mjs,cjs,json,md,svelte,yml,yaml,css}` | `pnpm -r lint`      |
| `*.{ts,tsx,svelte}`                               | `pnpm -r check`       |

`cargo clippy` and the workspace test run are deferred to CI — see
[05-testing.md](05-testing.md).

## Troubleshooting

**Undefined `wsp_*` symbols when linking native tests** — check for
`blocks/native/whisper/vendor/whisper.cpp/include/whisper.h`.
Without the header, the [build script](../blocks/native/whisper/build.rs)
builds a stub. Run [`./scripts/bootstrap.sh`](../scripts/bootstrap.sh)
from the root and retry. This is the dependency setup step in `./build.sh`.

**`Failed to open device: Resource busy`** — another process has the SDR.
Likely culprits: another `ferrited`, `rtl_test`, or the kernel
`dvb_usb_rtl28xxu` driver. `lsof /dev/bus/usb/...` and `lsmod | grep dvb`.

**No audio with `WireTypeMatch` on `__bridge_rx_<id>.out`** — the browser
graph failed to start. If a stale WASM registry lacks a newly added
source block, the graph splitter can select an `IqF32` bridge for a
port that expects `RealF32`. After block changes, before debugging
audio, run `pnpm --filter @ferrite/web wasm:build` for Vite or
`pnpm --filter @ferrite/web build` for static files, then reload the
page. If the error persists, compare the connected port types.

**`crossOriginIsolated === false` / no audio** — COOP/COEP missing on a
response. Check the browser network tab; both headers must be on the
HTML response and on every asset.

**`error: linking with `cc` failed: PKG_CONFIG_PATH …`** — building
`ferrited` without sourcing `soapysdr/env.sh`. Source it and rebuild.

**`SDRplay device not found`** — the SDRplay `sdrplay_apiService` daemon
isn't running. `systemctl status sdrplay`. The vendor `.run` installer
sets up the unit; it must be active before `SoapySDRUtil --find` shows
the device. Prefer `scripts/sdrplay-api-install.sh` over the vendor's
interactive `install_lib.sh` — its y/n loops spin forever on piped stdin
(never feed it `yes`; it will fill the disk with trace output).

**Remote radio missing** — on the radio host: `systemctl status sdrplay
soapy-remote`; recovery is `sudo systemctl restart sdrplay soapy-remote`
there. `SoapySDRServer` logs an avahi error at start when no
`avahi-daemon` runs — harmless, ferrite addresses it by host.

**`wasm-pack` errors about `rust-lld`** — install `lld`
(`sudo apt install lld`) or `rustup component add llvm-tools-preview`.

**Web build complains about missing `$lib/wasm/runtime/runtime.js`** — the
WASM packages haven't been built. Run
`pnpm --filter @ferrite/web wasm:build` (or just `pnpm --filter @ferrite/web
build`, which chains it).
