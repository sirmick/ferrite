#!/usr/bin/env bash
# Extract the RSPdx runtime firmware from your own SDRplay API install, for
# the open driver (drivers/rspdx) to load after a power-up. The image is
# SDRplay's; it is not redistributed here.
#
#   tools/rspdx-fwcutter.sh [/opt/sdrplay_api/sdrplay_apiService]
# Writes ~/.local/share/rspdx/rspdx-fw.bin (override with $RSPDX_FIRMWARE).
set -euo pipefail
src=${1:-/opt/sdrplay_api/sdrplay_apiService}
out=${RSPDX_FIRMWARE:-${XDG_DATA_HOME:-$HOME/.local/share}/rspdx/rspdx-fw.bin}
mkdir -p "$(dirname "$out")"
python3 - "$src" "$out" <<'PY'
import hashlib, sys
src, out = sys.argv[1], sys.argv[2]
# 8051 interrupt-vector prologue that starts the image, and the known digest
# (SDRplay API 3.15; verified against a usbmon capture of the API's download).
SIG = bytes.fromhex("020021020358cccccccccc020395cc")
LEN, SHA = 6083, "b8fc1ce88cdfe23d531a362d751a568838d76b9a73f41a069e2c5fda58c4aac0"
b = open(src, "rb").read()
i = b.find(SIG)
while i >= 0:
    img = b[i:i + LEN]
    if hashlib.sha256(img).hexdigest() == SHA:
        open(out, "wb").write(img)
        print(f"wrote {out} ({LEN} bytes from {src} @ {i:#x})")
        sys.exit(0)
    i = b.find(SIG, i + 1)
sys.exit(f"RSPdx firmware not found in {src} (different API version? capture it with tools/rspdx-re)")
PY
