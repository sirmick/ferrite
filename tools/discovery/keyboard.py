"""Collect HF keyboard passbands on devel. Release hardware before replay."""
import argparse
from datetime import datetime
import fcntl
import json
import os
from pathlib import Path
import signal
import tempfile
import time
from zoneinfo import ZoneInfo

import numpy as np
from scipy import fft, signal as dsp
from scipy.io import wavfile

from survey import DEFAULT, receiver, log

# Each 8 kHz recording covers ±3.2 kHz of usable spectrum.
CHANNELS = {
    "40m": (7070000, [7071500, 7035500, 7085500, 7094000]),
    "80m": (3580000, [3581500, 3587500, 3595000]),
    "20m": (14080000, [14071500, 14083500, 14090000, 14096500]),
    "15m": (21080000, [21071500, 21083500, 21090000]),
}


def choose_band(now, index):
    hour = now.astimezone(ZoneInfo("America/Los_Angeles")).hour
    rotation = ("40m", "80m", "40m") if hour < 7 or hour >= 18 else ("20m", "40m", "20m", "15m")
    return rotation[index % len(rotation)]


def collect(api, tmp, band):
    center, _ = CHANNELS[band]
    # The wide FM graph has a 240 kHz pre-demodulator IQ tee. No FM output
    # is used. One recording contains all the keyboard channels for this band.
    path = tmp / "band.cf32"
    try:
        view = api("listen", "POST", preset="wbfm", freq_hz=center, secs=0,
                   station=False, antenna="Antenna C", gain_db=35, agc=False)
        if view["readback"]["antenna"] != "Antenna C":
            raise RuntimeError("wrong antenna")
        job = api("capture/iq", "POST", duration_s=90, out=str(path))
        log(band, "recording 90 seconds", center)
        time.sleep(89)
        for _ in range(20):
            time.sleep(0.5)
            job = api("state")["kinds"]["jobs"]["current"][job["job_id"]]["data"]
            if job["status"] != "running":
                break
    finally:
        api("pipeline/stop", "POST")
    if job["status"] != "done":
        raise RuntimeError("capture incomplete")
    meta = job["sidecar"]
    if (abs(meta["center_freq_hz"] - center) > 2 or meta["sample_rate_hz"] != 240000
            or meta["samples_written"] < 89*240000 or path.stat().st_size != 8*meta["samples_written"]):
        raise RuntimeError("unexpected center, rate or capture length")
    return path, meta["start_unix_ms"]


def downconvert(raw, offset):
    # Centers are integer Hz. Mix whole seconds, preserving phase on every
    # block boundary, then decimate the continuous stream with a polyphase FIR.
    fs = 240000
    seconds = len(raw)//fs
    oscillator = np.exp(-2j*np.pi*offset*np.arange(fs)/fs).astype("complex64")
    mixed = raw[:seconds*fs].reshape(-1, fs)*oscillator
    return dsp.resample_poly(mixed.ravel(), 1, 30, window=("kaiser", 8))


def psk_candidates(x):
    # Differential BPSK has a carrier after squaring and an envelope clock.
    # Require both features in the same four-second interval.
    found = {}
    centers = np.arange(-3150, 3151, 25)
    indices = (centers[:, None]*4 + np.arange(-160, 160)) % 32000
    for i in range(0, len(x)-31999, 16000):
        lanes = fft.ifft(fft.fft(x[i:i+32000])[indices], axis=1)
        env = abs(fft.fft(abs(lanes), axis=1))
        clock = env[:, 125] / np.maximum(1e-12, np.median(env[:, 80:150], axis=1))
        power = abs(fft.fft(lanes*lanes, axis=1))
        line = power.max(1) / np.maximum(1e-12, np.median(power, axis=1))
        for j in np.flatnonzero((clock > 4) & (line > 8)):
            delta = fft.fftfreq(320, 1/80)[power[j].argmax()]/2
            if abs(delta) > 14:
                continue
            freq = float(centers[j]+delta)
            score = float(20*np.log10(clock[j]*line[j]))
            key = round(freq/10)
            if key not in found or found[key][0] < score:
                found[key] = (score, freq, i//8000)
    return sorted(found.values(), reverse=True)


def tone_candidates(x):
    # Local power above the per-frame median. Find alternating 170 Hz pairs
    # and sustained occupied groups about 500 Hz wide.
    frames = x[:len(x)//160*160].reshape(-1, 160)
    power = abs(fft.fftshift(fft.fft(frames*np.hanning(160), n=800, axis=1), axes=1))**2
    # Keep spectral leakage from "digital silence" in clean reference IQ
    # from looking like a wall of signals; long gaps do not raise this floor.
    noise = np.maximum(np.median(power, axis=1), power.max(1)*1e-5)
    db = 10*np.log10((power+1e-16)/(noise[:,None]+1e-16))
    pairs, groups = [], []
    for i in range(0, len(db)-199, 100):
        z = np.clip(db[i:i+200], -6, 70)
        level = np.percentile(z, 80, axis=0)
        mean = np.mean(10**(z/10), axis=0)
        for j in dsp.find_peaks(level, distance=8, height=8)[0]:
            if j < 80 or j > 700:
                continue
            k = j+15+int(np.argmax(level[j+15:j+20]))
            if abs(k-j-17)>1 or level[k]<8 or abs(level[j]-level[k])>12:
                continue
            a, b = z[:, j], z[:, k]
            if min(a.std(), b.std()) < 1:
                continue
            corr = np.corrcoef(a, b)[0, 1]
            if corr < -0.25:
                weight = -corr*min(level[j],level[k])
                pairs.append((round(float(weight), 2), int((j+k-800)*5), i//50))
        # Look for a sustained bank of tones bounded by quieter bins.
        active = (level > 7) & (mean > mean.max()*0.01)
        occupied = np.convolve(active.astype(int), np.ones(50), mode="same")
        for j in dsp.find_peaks(occupied, height=25, distance=50)[0]:
            if 80 <= j <= 720 and max(occupied[j-50], occupied[j+50]) < 18:
                groups.append((int(occupied[j]), int((j-400)*10), i//50))
    return sorted(pairs, reverse=True), sorted(groups, reverse=True)


def wav(path, z, hz, stamp):
    scale = 25000 / max(1e-9, np.max(abs(z)))
    pcm = (z*scale).astype("complex64").view("float32").reshape(-1, 2)
    wavfile.write(path, 8000, pcm.astype("<i2"))
    path.with_suffix(".json").write_text(json.dumps(dict(
        center_freq_hz=hz, sample_rate_hz=8000, start_unix_ms=stamp)))


def trial(api, tmp, x, center, stamp, freq, second, preset):
    # Keep the actual signal on the 1500 Hz modem filter, even near a passband edge.
    begin = max(0, min(second-8, len(x)//8000-32))
    clip = x[begin*8000:(begin+32)*8000]
    z = clip*np.exp(2j*np.pi*(1500-freq)*np.arange(len(clip))/8000)
    path = tmp / "trial.wav"
    wav(path, z, center+freq-1500, stamp+1000*begin)
    result = api("decode", "POST", path=str(path), preset=preset, speed=30, redact=True)
    text = result["decodes"]["text"].get("fldigi", "")
    return dict(preset=preset, carrier_hz=center+freq, offset_s=begin, text=text[:800])


def analyze(api, root, tmp, path, band, stamp):
    center, channels = CHANNELS[band]
    raw = np.memmap(path, dtype="<c8", mode="r")
    scans = []
    for hz in channels:
        x = downconvert(raw, hz-center)
        # Save the triggering interval before trying decoders. Narrow amateur
        # IQ only. No callsign or message inferred merely from detected power.
        out = root / f"keys-{stamp}-{hz}.wav"
        wav(out, x, hz, stamp)
        psk = psk_candidates(x)[:2]
        pairs, groups = tone_candidates(x)
        plans = [(p, ["psk31-31"]) for p in psk]
        if pairs:
            plans.append((pairs[0], ["rtty-45-170", "rtty-45-170-rev"]))
        if groups:
            plans.append((groups[0], ["olivia-8-500", "contestia-8-500"]))
        entry = dict(file=out.name, center_hz=hz, psk=psk, fsk=pairs[:4],
                     multitone=groups[:4], attempts=[])
        for (_, freq, sec), presets in plans:
            for preset in presets:
                entry["attempts"].append(trial(api, tmp, x, hz, stamp, freq, sec, preset))
        log(hz, "Hz", len(entry["attempts"]), "trials")
        scans.append(entry)
    return scans


def once(root, band):
    tmp_root = Path("/tmp/ferrite-captures")
    tmp_root.mkdir(exist_ok=True)
    log("Starting", band)
    with receiver() as api, tempfile.TemporaryDirectory(dir=tmp_root) as temp:
        tmp = Path(temp)
        path, stamp = collect(api, tmp, band)
        log("Pipeline stopped, analyzing", stamp)
        scans = analyze(api, root, tmp, path, band, stamp)
        with (root/"windows.jsonl").open("a") as f:
            print(json.dumps(dict(band=band, start_ms=stamp, scans=scans)), file=f)
    log("Completed", band)


def main():
    os.umask(0o077)
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--until", required=True, type=datetime.fromisoformat)
    parser.add_argument("--root", type=Path, default=DEFAULT/"keyboard")
    args = parser.parse_args()
    if not args.until.tzinfo or not 0 < args.until.timestamp()-time.time() <= 86400:
        parser.error("provide an end time with timezone within the next 24 hours")
    root = args.root.resolve()
    root.mkdir(mode=0o700, parents=True, exist_ok=True)
    lock = (root/"keyboard.lock").open("a")
    fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
    signal.signal(signal.SIGTERM, signal.default_int_handler)
    index = 0
    due = time.monotonic()
    while time.time()+110 < args.until.timestamp() and not (root/"stop").exists():
        if time.monotonic() < due:
            time.sleep(max(0, min(5, due-time.monotonic())))
            continue
        band = choose_band(datetime.now().astimezone(), index)
        due += 600
        index += 1
        try:
            once(root, band)
        except (OSError, ValueError, RuntimeError, KeyError) as e:
            log("Skipped or failed", band, str(e)[:180])
        due = max(due, time.monotonic()+30)
    log("Keyboard survey finished")


if __name__ == "__main__":
    main()
