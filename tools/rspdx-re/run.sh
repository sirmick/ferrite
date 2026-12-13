#!/usr/bin/env bash
# run.sh <session> [snaplen] — capture usbmon0 while `probe` (official SDRplay
# API) runs scripts/<session>.txt; writes <session>.{pcapng,log,dec} to $OUT.
# Needs: /dev/usbmon0 readable, sdrplay_apiService running, the API headers/lib.
set -u
here=$(cd "$(dirname "$0")" && pwd)
OUT=${RSPDX_RE_OUT:-$HOME/rsp-re/captures}
mkdir -p "$OUT"; cd "$OUT"
[ -x "$here/probe" ] || gcc -O2 -Wall -o "$here/probe" "$here/probe.c" -lsdrplay_api -lpthread
name=$1; snap=${2:-512}
dumpcap -q -i usbmon0 -s "$snap" -w "$name.pcapng" >/dev/null 2>"$name.dumpcap.err" &
dc=$!
sleep 1.5
mkdir -p captures
timeout 600 "$here/probe" < "$here/scripts/$name.txt" > "$name.log" 2>&1
echo "probe rc=$?"
sleep 0.5
kill $dc; wait $dc 2>/dev/null
python3 "$here/decode.py" "$name.pcapng" "$name.log" > "$name.dec"
