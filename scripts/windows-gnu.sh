#!/usr/bin/env bash
# Run from an MSYS2 UCRT64 shell. See docs/windows.md for prerequisites.
set -euo pipefail
cd "$(dirname "$0")/.."
[[ ${MSYSTEM:-} == UCRT64 ]] || { echo 'Use an MSYS2 UCRT64 shell.' >&2; exit 1; }
export PATH="$HOME/.cargo/bin:$PATH"
if [[ -n ${USERPROFILE:-} ]]; then
    export PATH="$(cygpath -u "$USERPROFILE")/.cargo/bin:$PATH"
fi
rustc -vV | grep -qx 'host: x86_64-pc-windows-gnu' || {
    echo 'Select the x86_64-pc-windows-gnu Rust toolchain.' >&2
    exit 1
}
: "${SOAPY_SDR_ROOT:?Set SOAPY_SDR_ROOT to the native SoapySDR installation prefix}"
sdk="$(cygpath -u "$SOAPY_SDR_ROOT")"
export SOAPY_SDR_ROOT="$(cygpath -m "$sdk")"
export PATH="$sdk/bin:$PATH"
export PKG_CONFIG_PATH="$SOAPY_SDR_ROOT/lib/pkgconfig"
export LIBCLANG_PATH="$(cygpath -m /ucrt64/bin)"
export CMAKE_GENERATOR=Ninja
pkg-config --atleast-version=0.8 SoapySDR
test -f "$sdk/lib/libSoapySDR.dll.a"
test -f blocks/native/whisper/vendor/whisper.cpp/include/whisper.h || {
    echo 'Missing whisper.cpp source. See docs/windows.md.' >&2
    exit 1
}
cargo build --locked --release
if [[ ${1:-} == --fixtures ]]; then
    if ! compgen -G "tests/modes/*/expect.json" >/dev/null; then
        echo "Missing tests/modes fixture manifests" >&2
        exit 1
    fi
    for manifest in tests/modes/*/expect.json; do
        wav="${manifest%/*}/fixture.wav"
        if [[ ! -f $wav ]] || (( $(wc -c < "$wav") < 1024 )); then
            echo "Missing or unexpanded Git LFS fixture: $wav" >&2
            exit 1
        fi
    done
    cargo test --locked --release -p ferrited --bin ferrited mode_proof_fixtures_replay -- --nocapture
fi
