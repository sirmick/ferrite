# Windows x64 build notes

This is a developer build using Rust's Windows GNU target and the MSYS2 UCRT64 toolchain. Keep the checkout on a short local path such as `C:\src\ferrite`. Cargo, CMake and the nested C++ builds can produce long paths.

## Browser assets

On Linux, [build the web bundle](06-build.md) at the same revision. Transfer the contents of `web/build` to the corresponding directory on Windows. Transfer the Git LFS fixture recordings with their adjacent JSON files if the Windows checkout contains pointers. Linux and Windows use the same static browser files.

## Windows dependencies

Install Rust with the `x86_64-pc-windows-gnu` host and open an updated MSYS2 UCRT64 shell. Install the build tools.

```bash
pacman -S --needed git make mingw-w64-ucrt-x86_64-{gcc,clang,cmake,ninja,pkgconf,pcre2}
```

Run these commands from the checkout root. Use a fresh directory for the SDK. The SoapySDR revision below matches the one used in the Linux development environment. The native speech engine uses the same whisper.cpp pin as the Linux bootstrap.

```bash
git clone --branch v1.8.6 --depth 1 https://github.com/ggml-org/whisper.cpp blocks/native/whisper/vendor/whisper.cpp
git clone https://github.com/pothosware/SoapySDR ../SoapySDR
git -C ../SoapySDR checkout --detach b56bcd763ba753aa947a3e4dd52cbb46884d1e51
export SOAPY_SDR_ROOT="$(cygpath -am ../sdk)"
cmake -S ../SoapySDR -B ../soapy-build -G Ninja -DCMAKE_BUILD_TYPE=Release \
  -DCMAKE_INSTALL_PREFIX="$SOAPY_SDR_ROOT" -DENABLE_PYTHON=OFF -DENABLE_PYTHON3=OFF
cmake --build ../soapy-build
cmake --install ../soapy-build
bash scripts/windows-gnu.sh --fixtures
```

Set `FERRITE_TEST_SHERPA=1` and `FERRITE_SHERPA_ASR_URL` to the WebSocket URL of a running speech sidecar to include the three speech fixtures. Check the printed list of replayed modes. The fixture harness skips missing LFS files.

## Run from the checkout

```bash
export PATH="$(cygpath -u "$SOAPY_SDR_ROOT")/bin:$PATH"
export FERRITE_STATIC_ROOT=web/build
mkdir -p target/plugins
cp target/release/rspdxSupport.dll target/plugins/
export SOAPY_SDR_PLUGIN_PATH="$(cygpath -am target/plugins)"
SoapySDRUtil --info
target/release/ferrited.exe --bind 0.0.0.0:12001 --flowgraph flowgraphs/wbfm.json
```

Use a trusted development network. The daemon can control the connected radio. In another UCRT64 shell, use `target/release/ferrite-ctl.exe status` to check receiver state. Seeing the `rspdx` factory verifies module loading. USB access and live reception need a separate hardware check.

## Portability findings

| Component | Observed failure | Integration change |
|---|---|---|
| dump1090 | Missing pthread types | Include the MinGW header before the existing no-op macros. |
| FT8 | Missing POSIX `stpcpy` | Force-include a small compatibility function for the Windows build. |
| multimon-ng | The generated `demod_param` had no fields with libclang 23 | Use bindgen 0.72.1 across the native crates. |
| liquid-dsp | Unresolved matrix functions from filter objects | Include the three existing matrix translation units on MinGW. |
| fldigi | Missing desktop headers, timer declarations and math constants | Use the shim include directory, PCRE2 POSIX types and Windows multimedia timer library. |
| fldigi and rtl_433 | The COFF linker resolved references from unused desktop, device and network code | Guard those sections with `FERRITE_DECODER_ONLY`. No replacement radio or networking stubs are needed. |
| whisper.cpp | GGML archives omit the `lib` prefix on Windows | Discover their actual archive filenames and pass them verbatim to rustc. |
| RSPdx adapter | Build script searched for a Linux shared object | Recognize the MinGW import library and the shared SDK environment variable. |

Keep the decoder-only guards when updating upstream. In fldigi they surround the unused serial keyline opener, transmit thread startup and regex split helper. In rtl_433 they surround the device setters, CLI teardown and output setup. Run the fixture suite after each sync.

## Runtime smoke check

For a development folder outside MSYS2, put the two executables beside `libSoapySDR.dll`, `libstdc++-6.dll`, `libgcc_s_seh-1.dll` and `libwinpthread-1.dll`. Copy `flowgraphs`, put the contents of the Linux web build in `web-dist`, and put `rspdxSupport.dll` in `plugins`. From that directory use PowerShell.

```powershell
$env:SOAPY_SDR_PLUGIN_PATH = "$PWD\plugins"
.\ferrited.exe --bind 0.0.0.0:12001 --flowgraph flowgraphs/wbfm.json
```

This list covers the tested UCRT64 build. Recheck transitive imports with `objdump -p` after toolchain updates. The AI panel and server-side transcription require their respective sidecars. Browser transcription uses the WebAssembly bundle.
