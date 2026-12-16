"""Build the offline listening bench without redistributing external recordings."""
import argparse
import base64
from io import BytesIO
import json
from pathlib import Path
import runpy

from matplotlib import colormaps
import numpy as np
from PIL import Image
from scipy import signal
from scipy.io import wavfile

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
WASM = ROOT / "web/src/lib/wasm/fldigi"


def encode(payload):
    return base64.b64encode(payload).decode("ascii")


def spectrum(iq):
    f, _, z = signal.stft(iq, 8000, nperseg=896, noverlap=816, nfft=2048,
                          return_onesided=False)
    level = 20*np.log10(abs(z[(f >= 750) & (f < 2250)]) + 1e-10)
    pixels = colormaps["magma"](np.clip((level-level.max()+52)/52, 0, 1), bytes=True)
    buf = BytesIO()
    Image.fromarray(pixels[::-1, :, :3]).resize((1000, 233)).save(buf, "PNG")
    return encode(buf.getvalue())


def clip(iq, tab, name, mode, label, note, origin, **extra):
    iq = iq / np.max(abs(iq)) * 0.54
    pcm = (iq.astype("complex64").view("float32") * 32767).astype("<i2")
    return dict(tab=tab, title=tab, name=name, mode=mode, label=label, note=note,
                origin=origin, spectrum=spectrum(iq), iq=encode(pcm.tobytes()), **extra)


def translate(path, offset, seconds):
    rate, x = wavfile.read(path, mmap=True)
    if rate != 8000 or x.ndim != 1:
        raise ValueError("Expected an 8 kHz mono PCM WAV")
    x = x[:seconds*rate].astype(float)
    return signal.hilbert(x-x.mean()) * np.exp(2j*np.pi*offset*np.arange(len(x))/rate)


def clips(args):
    if args.pileup:
        yield clip(translate(args.pileup, 650, 17), "RTTY · pileup", "RTTY",
                   "rtty45", "45.45 baud", "Select a pair and decode. Try another pair.",
                   "Signal Identification Wiki · overlapping RTTY", tuning=1884, rev=True, mix=True)
    _, x = wavfile.read(HERE.parent / "2026-12-13-2058-discovery/psk31-iq.wav")
    yield clip(x[:, 0]+1j*x[:, 1], "PSK31 · San Jose", "PSK31", "psk31", "7.071497 MHz",
               "Listen for a short CQ. The edges are noisy.", "Off air · December 14 UTC")
    if args.news:
        yield clip(translate(args.news, -710, 24), "News feed", "RTTY", "rtty45",
                   "45.45 baud", "Wait for the header, then try the other polarity.",
                   "W6IWI · internet AFSK", feed=True, rev=True)
    suite = runpy.run_path(str(ROOT / "scripts/prove-receivers.py"))
    for slug, name, modem, label, note in [
        ("rtty-45-170", "RTTY", "rtty45", "45.45 baud", "Tune between the lines."),
        ("psk31-31", "PSK31", "psk31", "31.25 baud", "Try moving a few Hz off center."),
        ("olivia-8-500", "Olivia", "olivia-8-500", "8/500", "Allow several seconds for interleaving."),
        ("contestia-8-500", "Contestia", "contestia-8-500", "8/500", "Compare the cadence with Olivia."),
    ]:
        _, iq = suite["sideband"](suite["MODES"][slug], False, False)
        yield clip(signal.resample_poly(iq, 1, 3), name, name, modem, label, note,
                   "Signal Identification Wiki · reference audio")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--pileup", type=Path)
    parser.add_argument("--news", type=Path)
    parser.add_argument("--output", type=Path, default=HERE / "bench.html")
    args = parser.parse_args()
    js = (WASM/"fldigi.mjs").read_text()
    js += "\n" + (ROOT/"blocks/native/fldigi/js/fldigi_bridge.js").read_text()
    html = (HERE/"template.html").read_text()
    html = html.replace("    []\n  </script>", json.dumps(list(clips(args)))+"\n  </script>", 1)
    html = html.replace("/* FERRITE_MODULE */", js)
    args.output.write_text(html.replace("FERRITE_BINARY", encode((WASM/"fldigi.wasm").read_bytes())))
