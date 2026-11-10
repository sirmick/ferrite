#!/usr/bin/env bash
# Local CI — the gate before every push (GitHub Actions runs a subset).
# Mirrors rust.yml + web.yml and adds what only this box can run: the
# per-mode off-air fixture replay (tests/modes, Git LFS) — with the voice
# fixtures when the sherpa sidecar is up (run.sh starts it on :10003).
#
#   scripts/ci-local.sh            # everything
#   scripts/ci-local.sh fmt clippy # just these steps
# Logs: .run/ci-<step>.log; summary on stdout.
set -uo pipefail
cd "$(dirname "$0")/.."
mkdir -p .run
source ~/.cargo/env 2>/dev/null || true
[ -f soapysdr/env.sh ] && source soapysdr/env.sh
[ -f ~/emsdk/emsdk_env.sh ] && source ~/emsdk/emsdk_env.sh >/dev/null 2>&1
if (exec 3<>/dev/tcp/127.0.0.1/10003) 2>/dev/null; then
  export FERRITE_TEST_SHERPA=1
fi
FEATURES=soapysdr,multimon,adsb,ais,ft8,wspr,rtl_433,fldigi,vocoder
rc_all=0
step() {
  local n=$1; shift
  echo "=== $n"
  "$@" > ".run/ci-$n.log" 2>&1
  local rc=$?
  echo "=== $n rc=$rc"
  [ $rc -eq 0 ] || rc_all=1
}
sel=("$@")
run() { local n=$1; shift; if [ ${#sel[@]} -eq 0 ] || [[ " ${sel[*]} " == *" $n "* ]]; then step "$n" "$@"; fi; }
run fmt       cargo fmt --all -- --check
run clippy    cargo clippy --workspace --all-targets -- -D warnings -A clippy::pedantic
run test      cargo test --workspace --all-targets
run release   cargo test --release -p ferrite-blocks --features "$FEATURES"
run fixtures  cargo test --release -p ferrited --bin ferrited mode_proof_fixtures_replay -- --nocapture
run wasmcheck cargo check -p ferrite-blocks --target wasm32-unknown-unknown --features wasm
run wasmbuild bash -c "cd web && pnpm wasm:build"
run web       bash -c "cd web && pnpm check && pnpm lint && pnpm test --run"
echo "=== $([ $rc_all -eq 0 ] && echo GREEN || echo RED)${FERRITE_TEST_SHERPA:+ (voice fixtures included)}"
exit $rc_all
