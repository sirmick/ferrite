#!/usr/bin/env bash
# Stop ferrited + ferrite-ai sidecar + vite dev server, and recycle the
# SDRplay API service.
# Run this before ./build.sh or ./run.sh when a previous ferrited may
# still be holding the SDR — the most common reason SoapySDRUtil --find
# returns "No devices found".
#
# Usage: ./stop.sh [--no-sdr]
#   --no-sdr   don't restart sdrplay_apiService (skip if you're not on SDRplay)

# `-e` left off so a missing ferrited / ferrite-ai (or a sudo-needed
# sdrplay path) doesn't abort the rest of the cleanup.
set -uo pipefail
cd "$(dirname "$0")"

restart_sdr=1
for arg in "$@"; do
  case "$arg" in
    --no-sdr) restart_sdr=0 ;;
    -h|--help) sed -n '2,9p' "$0"; exit 0 ;;
    *) echo "unknown flag: $arg" >&2; exit 2 ;;
  esac
done

# Same defaults as run.sh. FERRITE_WEB_PORT is the old name for the UI port.
FERRITE_AI_PORT="${FERRITE_AI_PORT:-10002}"
FERRITE_UI_PORT="${FERRITE_UI_PORT:-${FERRITE_WEB_PORT:-12000}}"
FERRITE_SHERPA_PORT="${FERRITE_SHERPA_PORT:-10003}"

# PIDs listening on a TCP port. `ss` (iproute2) is always there; lsof often
# isn't — relying on it alone left vite / ferrite-ai orphaned on boxes
# without it, and the next run.sh died on EADDRINUSE.
port_pids() {
  if command -v ss >/dev/null 2>&1; then
    ss -Hltnp "sport = :$1" 2>/dev/null | grep -o 'pid=[0-9]*' | cut -d= -f2 | sort -u | tr '\n' ' '
  elif command -v lsof >/dev/null 2>&1; then
    lsof -t -i :"$1" 2>/dev/null | tr '\n' ' '
  fi
}

# Stop whatever owns `port` — by port rather than argv, so an editor or shell
# sitting in tools/ferrite-ai (or any other node process) never matches.
stop_port() {
  local name=$1 port=$2 pids still
  pids=$(port_pids "$port")
  if [ -z "${pids// /}" ]; then
    echo "[stop] no $name running"
    return
  fi
  echo "[stop] terminating $name (pids: $pids)"
  # shellcheck disable=SC2086
  kill $pids 2>/dev/null || true
  for _ in 1 2 3; do
    sleep 1
    still=$(port_pids "$port")
    [ -z "${still// /}" ] && return
  done
  echo "[stop] force-killing $name (pids: $still)"
  # shellcheck disable=SC2086
  kill -9 $still 2>/dev/null || true
}

pids=$(pgrep -x ferrited || true)
if [ -n "$pids" ]; then
  echo "[stop] terminating ferrited (pids: $pids)"
  # shellcheck disable=SC2086
  kill $pids 2>/dev/null || true
  for _ in 1 2 3; do
    sleep 1
    pgrep -x ferrited >/dev/null || break
  done
  remaining=$(pgrep -x ferrited || true)
  if [ -n "$remaining" ]; then
    echo "[stop] force-killing ferrited (pids: $remaining)"
    # shellcheck disable=SC2086
    kill -9 $remaining 2>/dev/null || true
  fi
else
  echo "[stop] no ferrited running"
fi

stop_port ferrite-ai "$FERRITE_AI_PORT"
stop_port "vite dev" "$FERRITE_UI_PORT"
stop_port sherpa-asr "$FERRITE_SHERPA_PORT"

if [ "$restart_sdr" = 1 ] && systemctl list-unit-files sdrplay.service >/dev/null 2>&1; then
  echo "[stop] restarting sdrplay_apiService"
  if sudo -n systemctl restart sdrplay 2>/dev/null; then
    :
  elif [ -t 0 ]; then
    sudo systemctl restart sdrplay
  else
    echo "[stop] sudo needs a password and stdin isn't a tty — run this yourself:" >&2
    echo "         sudo systemctl restart sdrplay" >&2
    exit 3
  fi
fi

echo "[stop] done"
