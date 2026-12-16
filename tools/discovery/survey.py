#!/usr/bin/env python3
"""Scheduled, receive-only amateur-band discovery on the devel station."""
import argparse
from contextlib import contextmanager
from datetime import datetime
import fcntl
import json
import os
from pathlib import Path
import select
import signal
import subprocess
import tempfile
import time
from typing import NamedTuple
from urllib.request import ProxyHandler, Request, build_opener
from zoneinfo import ZoneInfo

import history

REPO = Path(__file__).resolve().parents[2]
DEFAULT = Path(os.environ.get("XDG_STATE_HOME", Path.home()/".local/state"))/"ferrite/discovery"


class Band(NamedTuple):
    name: str
    lo: int
    hi: int
    antenna: str
    gain: int
    cell: int = 250


BANDS = (
    Band("20m", 14000000, 14100000, "B", 36),
    Band("40m", 7000000, 7100000, "C", 28),
    Band("80m", 3500000, 3600000, "C", 28),
    Band("10m", 28000000, 28110000, "C", 28),
    Band("2m", 146600000, 146995000, "A", 35, 12500),
    Band("70cm", 441700000, 442090000, "A", 35, 12500),
)


def log(*args):
    print(history.utc(time.time()), *args, flush=True)


def radio_busy():
    # This worker never attaches to another user's daemon.
    return subprocess.run(["pgrep", "-x", "ferrited"], stdout=subprocess.DEVNULL).returncode == 0


@contextmanager
def receiver():
    if radio_busy():
        raise RuntimeError("another ferrited is running")
    with tempfile.TemporaryDirectory(prefix="ferrite-round-") as temp:
        env = dict(os.environ, FERRITE_NO_RADIO_RESTORE="1", TMPDIR=temp,
                   FERRITE_CAPTURES_DIR=temp, RUST_LOG="warn")
        proc = subprocess.Popen(
            [REPO/"target/release/ferrited", "--bind", "127.0.0.1:0", "--no-mqtt",
             "--flowgraph", "flowgraphs/usb.json"], cwd=REPO, env=env,
            stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
        try:
            deadline = time.monotonic()+25
            while True:
                left = deadline-time.monotonic()
                if left <= 0 or not select.select([proc.stdout], [], [], left)[0]:
                    raise RuntimeError("daemon startup timeout")
                line = proc.stdout.readline()
                if not line:
                    raise RuntimeError("daemon exited during startup")
                if line.startswith(b"ferrited listening addr=127.0.0.1:"):
                    port = int(line.split(b":")[-1])
                    break

            client = build_opener(ProxyHandler({}))

            def api(route, method="GET", **body):
                if proc.poll() is not None:
                    raise RuntimeError("daemon exited")
                req = Request(f"http://127.0.0.1:{port}/api/{route}",
                              json.dumps(body).encode() if body else None,
                              {"Content-Type": "application/json"}, method=method)
                with client.open(req, timeout=80) as response:
                    return json.load(response)

            api("state")
            if api("source")["type"] != "SineSource" or api("pipeline")["status"] != "stopped":
                raise RuntimeError("unexpected initial radio state")
            if not {"usb", "ft8-ft8", "cw", "rtty-45-170", "psk31-31"} <= {p["name"] for p in api("presets")}:
                raise RuntimeError("missing receiver presets")
            api("source", "PATCH", type="SoapySource",
                params=dict(args="driver=sdrplay", antenna="Antenna B", gain_db=36,
                            sample_rate_hz=2400000, center_freq_hz=14074000, agc=False))
            try:
                yield api
            finally:
                if proc.poll() is None:
                    api("pipeline/stop", "POST")
                    api("source", "PATCH", type="SineSource", params={})
                    if api("pipeline")["status"] != "stopped" or api("source")["type"] != "SineSource":
                        raise RuntimeError("receiver did not reset")
        finally:
            if proc.poll() is None:
                proc.terminate()
                try:
                    proc.wait(timeout=10)
                except subprocess.TimeoutExpired:
                    proc.kill()
                    proc.wait()
            proc.stdout.close()


def tune(api, band, hz, preset="usb", secs=0):
    result = api("listen", "POST", preset=preset, freq_hz=hz, secs=secs,
                 antenna="Antenna "+band.antenna, gain_db=band.gain,
                 station=False, agc=False, redact=True)
    readback = result.get("readback") or {}
    if readback.get("antenna") != "Antenna "+band.antenna:
        raise RuntimeError("antenna readback mismatch")
    if readback.get("agc") or abs(readback.get("dial_db", band.gain)-band.gain) > 0.5:
        raise RuntimeError("gain readback mismatch")
    return result


def follow_up(api, root, band, dial):
    # Record a fresh narrow channel. Do not imply it is the inspected snapshot.
    if not band.lo <= dial < band.hi-4000:
        return None
    tune(api, band, dial)
    name = f"iq-{time.time_ns()}-{round(dial)}.cf32"
    path = root/name
    job = api("capture/iq", "POST", duration_s=6, out=str(path))
    for _ in range(24):
        time.sleep(0.5)
        entry = api("state")["kinds"]["jobs"]["current"][job["job_id"]]["data"]
        if entry["status"] == "failed":
            raise RuntimeError("IQ follow-up failed")
        if entry["status"] == "done":
            side = entry.get("sidecar") or {}
            if (0 < side.get("samples_written", 0) <= 48000
                    and abs(side["center_freq_hz"]-dial) < 10
                    and path.stat().st_size == 8*side["samples_written"]):
                # Replace the device configuration with portable replay metadata.
                metadata = {k: side[k] for k in ("sample_rate_hz", "center_freq_hz",
                            "start_unix_ms", "samples_written", "format")}
                path.with_suffix(".json").write_text(json.dumps(metadata))
                return name
            raise RuntimeError("IQ follow-up failed validation")
    raise RuntimeError("IQ recording timed out")


def inspect_peak(db, api, root, band, visit, snapshot, peak, allow_iq):
    data = api("inspect", "POST", snapshot=snapshot, freq_hz=peak["hz"],
               width_hz=max(320, min(peak["width"], 2000)), try_decode=True)
    f = data["features"]
    ranked = history.rank(data["attempts"])
    kind = history.classify(f)
    log(band.name, round(peak["hz"]), kind, [r["evidence"] for r in ranked])
    with db:
        db.execute("INSERT INTO findings VALUES(?,?,?,?,?,NULL)",
                   (visit, peak["cell"], kind, json.dumps(f), json.dumps(ranked)))
    if allow_iq and not peak["prior"] and ranked and kind != "weak" and ranked[0]["evidence"] != "error":
        saved = follow_up(api, root, band, ranked[0]["dial"])
        if saved:
            with db:
                db.execute("UPDATE findings SET iq=? WHERE visit=? AND cell=?",
                           (saved, visit, peak["cell"]))
            return True
    return False


def survey(db, root, bands, ft8, cap):
    with receiver() as api:
        if ft8:
            b = BANDS[0] if datetime.now(ZoneInfo("America/Los_Angeles")).hour in range(7, 18) else BANDS[1]
            dial = b.lo+74000
            at = int(time.time())
            result = tune(api, b, dial, "ft8-ft8", 35)
            slots = result["health"]["ft8"]["slots"]
            messages = result["decodes"]["count"]
            log(b.name, "FT8", slots, "slots", messages, "events")
            if slots:
                with db:
                    db.execute("INSERT INTO slots VALUES(?,?,?,?)", (at, dial, slots, messages))
            else:
                history.failure(db, b.name, "no FT8 slot drained")
        for b in bands:
            try:
                visit_band(db, api, root, b, cap)
            except (RuntimeError, OSError, KeyError, ValueError) as exc:
                log(b.name, "failed", str(exc)[:160])
                history.failure(db, b.name, f"{type(exc).__name__}: {exc}")
                if not jobs_idle(api):
                    raise


def jobs_idle(api):
    # A failed capture must not overlap the next tune.
    jobs = api("state")["kinds"].get("jobs", {}).get("current", {})
    return all(job["data"]["status"] != "running" for job in jobs.values())


def visit_band(db, api, root, b, cap):
    # Park outside the measured range to avoid masking its center.
    tune(api, b, b.lo-20000)
    time.sleep(0.8)
    at = int(time.time())
    hf = b.cell == 250
    result = api("spectrum", "POST", lo_hz=b.lo, hi_hz=b.hi, secs=8 if hf else 4,
                 res_hz=10 if hf else 250, max_peaks=200, profile_points=128)
    if not result["frames"] or result.get("floor_dbfs") is None:
        history.failure(db, b.name, "missing spectral frames")
        return
    visit = history.record(db, b, result, at)
    log(b.name, "peaks", len(result["peaks"]), "visit", visit)
    if not hf:
        return  # VHF/UHF are energy surveys only.
    saved = False
    for peak in history.candidates(db, visit)[:2]:
        saved |= inspect_peak(db, api, root, b, visit, result["snapshot"]["id"],
                              peak, cap > 0 and not saved)
    history.prune(db, root, int(time.time()), cap)


def save_report(db, root, start, status):
    result = history.report(db, start)
    result["status"] = status
    tmp = root/"latest.tmp"
    tmp.write_text(json.dumps(result, indent=2, allow_nan=False)+"\n")
    tmp.replace(root/"latest.json")


def run(db, args):
    root = args.root
    bands = [b for b in BANDS if not args.band or args.band == b.name]
    start = int(time.time())
    end = args.until
    cap = args.iq_mib*1024*1024
    if end is not None and not start < end <= start+86400:
        raise SystemExit("choose an end time in the next 24 hours")
    if args.interval < 120 or cap < 0:
        raise SystemExit("interval must be at least 120 seconds and IQ cap non-negative")
    lock = (root/"worker.lock").open("w")
    try:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
    except BlockingIOError:
        raise SystemExit("another survey owns this directory")
    history.prune(db, root, start, cap)
    index = 0
    status = "interrupted"
    try:
        while end is None or time.time() < end:
            if (root/"stop").exists():
                status = "stopped"
                return
            save_report(db, root, start, "sampling")
            before = time.monotonic()
            try:
                survey(db, root, bands, not args.no_ft8 and not args.band and index % 3 == 0, cap)
            except (RuntimeError, OSError, KeyError, ValueError) as exc:
                message = f"{type(exc).__name__}: {exc}"
                log("round failed", message)
                history.failure(db, "round", message)
                if end is None:
                    raise
            history.prune(db, root, int(time.time()), cap)
            index += 1
            save_report(db, root, start, "waiting")
            log("round", index, "finished, receiver released")
            if end is None:
                break
            due = max(before+args.interval, time.monotonic()+15)
            while time.monotonic() < due and time.time() < end and not (root/"stop").exists():
                time.sleep(min(5, max(0, due-time.monotonic())))
        status = "completed"
    finally:
        history.prune(db, root, int(time.time()), cap)
        save_report(db, root, start, status)
        lock.close()
        log(status)


def main():
    os.umask(0o077)
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=["run", "report", "ignore", "unignore"])
    parser.add_argument("--root", type=Path, default=DEFAULT)
    parser.add_argument("--band", choices=[b.name for b in BANDS])
    parser.add_argument("--hours", type=float, default=24)
    parser.add_argument("--interval", type=int, default=600, help="seconds between round starts")
    parser.add_argument("--until", help="ISO-8601 end time with offset, otherwise one round")
    parser.add_argument("--iq-mib", type=int, default=128)
    parser.add_argument("--no-ft8", action="store_true")
    parser.add_argument("--cell", type=int, help="frequency cell in Hz, adds an hourly UTC history to report")
    parser.add_argument("--note", default="operator marked interference")
    args = parser.parse_args()
    args.root = args.root.resolve()
    if args.action != "run" and not (args.root/"history.sqlite3").is_file():
        parser.error("no survey database under this root")
    db = history.open_history(args.root)
    if args.action == "report":
        since = int(time.time()-args.hours*3600)
        result = history.report(db, since, args.band)
        if args.cell:
            result["hourly"] = history.hourly(db, since, args.cell)
        print(json.dumps(result, indent=2))
    elif args.action == "run":
        if args.until:
            stop = datetime.fromisoformat(args.until)
            if stop.tzinfo is None:
                parser.error("--until needs a timezone")
            args.until = stop.timestamp()
        signal.signal(signal.SIGTERM, signal.default_int_handler)
        run(db, args)
    else:
        if not args.cell:
            parser.error("--cell is required")
        with db:
            if args.action == "ignore":
                db.execute("INSERT OR REPLACE INTO ignored VALUES(?,?)", (args.cell, args.note))
            else:
                db.execute("DELETE FROM ignored WHERE cell=?", (args.cell,))
    db.close()


if __name__ == "__main__":
    main()
