"""Offline preset proofs. Run beside ferrited on the same host, with numpy/scipy.

No radio changes. Reference audio is remodulated locally into temporary IQ.
"""
import argparse
import json
from pathlib import Path
import tempfile
from urllib.request import Request, urlopen

import numpy as np
from scipy import signal
from scipy.io import wavfile

ROOT = Path(__file__).resolve().parents[1]
AUDIO = ROOT / "samples/sigidwiki/8000_mono"
# Published symbol order from the vendored cRsId encoder, IDs 72 and 1.
IDS = {
    "Olivia_8-500": [0, 11, 12, 9, 4, 2, 3, 7, 14, 1, 15, 5, 6, 10, 8],
    "BPSK31": [0, 0, 8, 10, 9, 10, 1, 8, 2, 11, 9, 2, 3, 11, 1],
}
MODES = {
    "rtty-45-170": "RTTY_170Hz_45.45bd",
    "psk31-31": "BPSK31",
    "olivia-8-500": "Olivia_8-500",
    "contestia-8-500": "Contestia_8-500",
    "dominoex-16": "DominoEX_16Bd",
    "throb-4": "THROB4",
    "mt63-1000L": "MT63-1000L",
}


def reference(name, with_id=False):
    rate, data = wavfile.read(AUDIO / (name + ".wav"))
    if rate != 8000 or data.ndim != 1:
        raise ValueError(f"expected mono 8 kHz for {name}")
    x = data.astype(float) / np.abs(data.astype(float)).max()
    if with_id:
        n = round(1024 / 11025 * rate)
        tones = 1500 + (np.array(IDS[name]) - 7) * 11025 / 1024
        phase = np.cumsum(np.repeat(tones, n) * 2 * np.pi / rate)
        x = np.r_[np.zeros(5*n), 0.6*np.sin(phase), np.zeros(8*n), 0.8*x]
    return rate, x


def sideband(name, reverse, with_id):
    rate, x = reference(name, with_id)
    f, power = signal.welch(x, rate, nperseg=4096)
    band = (f > 200) & (f < 3500)
    center = np.average(f[band], weights=power[band])
    # Don't translate a standardized identifier. Otherwise center the
    # recorded energy at the modem's 1500 Hz audio tuning point.
    offset = 0 if with_id else 1500 - center
    phase = 2j * np.pi * np.arange(len(x)) / rate
    iq = signal.hilbert(x) * np.exp(phase * offset)
    if reverse:
        iq = iq.conj() * np.exp(phase * 3000)
    return rate*3, signal.resample_poly(iq, 3, 1)


def keypad():
    rate = 50000
    x = np.zeros(2 * rate)
    for i, (row, col) in enumerate([(697, 1209), (770, 1336), (852, 1477), (941, 1477)]):
        t = np.arange(12000) / rate
        start = 10000 + 20000*i
        pair = np.sin(2*np.pi*row*t) + np.sin(2*np.pi*col*t)
        x[start:start+len(t)] = 0.45*pair*signal.windows.tukey(len(t), 0.05)
    return rate, x


def cases():
    rate, x = keypad()
    yield "dtmf", "keypad", rate, np.exp(2j*np.pi*3000*np.cumsum(x)/rate)
    for slug, name in MODES.items():
        yield slug, name, *sideband(name, False, False)
        if slug in ("rtty-45-170", "dominoex-16"):
            yield slug+"-rev", name, *sideband(name, True, False)
    for name in IDS:
        yield "rsid", name, *sideband(name, False, True)


def check(url, directory):
    failures = []
    for slug, name, rate, iq in cases():
        path = directory / (slug+".wav")
        pcm = (iq * (3276 / np.max(np.abs(iq)))).astype("complex64")
        wavfile.write(path, rate, pcm.view("float32").reshape(-1, 2).astype("int16"))
        path.with_suffix(".json").write_text(json.dumps({
            "center_freq_hz": 14070000, "sample_rate_hz": rate,
        }))
        body = json.dumps({"path": str(path), "preset": slug, "speed": 20}).encode()
        req = Request(url.rstrip("/")+"/api/decode", body, {"Content-Type": "application/json"})
        with urlopen(req, timeout=60) as response:
            decodes = json.load(response)["decodes"]
        events = [r["data"] for r in decodes["records"]]
        if slug == "dtmf":
            text = "".join(e["digit"] for e in events if e.get("kind") == "dtmf")
            ok = text == "159#"
        else:
            text = decodes["text"].get("fldigi", "")
            ok = "QUICK BROWN FOX" in text.upper()
            if slug == "rsid":
                expected = "psk31" if name == "BPSK31" else "olivia-8-500"
                ok &= any(e.get("mode") == expected for e in events)
        print("PASS" if ok else "FAIL", slug, name, repr(text[:90]), flush=True)
        if not ok:
            failures.append((slug, name))
    if failures:
        raise SystemExit(f"Failed proofs: {failures}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--connect", default="http://127.0.0.1:12001")
    args = parser.parse_args()
    tmp = Path("/tmp/ferrite-captures")
    tmp.mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory(dir=tmp) as work:
        check(args.connect, Path(work))
