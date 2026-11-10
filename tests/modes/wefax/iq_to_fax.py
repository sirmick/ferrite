#!/usr/bin/env python3
"""Channel IQ capture (.cf32 + sidecar, dial = assigned − 1.9 kHz) → USB
audio WAV → the WEFAX prototype (~/wefax-2026-10-17/wefax.py) → PNG.

There is no in-app WEFAX decoder yet; this is the off-line proof path.

    iq_to_fax.py capture.cf32 out.png [start_s=… dur_s=… slant_ppm=…]
"""
import json
import sys
import wave
from pathlib import Path

import numpy as np
from scipy.signal import butter, sosfiltfilt

sys.path.insert(0, str(Path.home() / "wefax-2026-10-17"))
import wefax  # noqa: E402


def usb_audio(cf32: Path):
    side = json.loads(cf32.with_suffix(".json").read_text())
    sr = int(round(side["sample_rate_hz"]))
    x = np.fromfile(cf32, dtype=np.complex64).astype(np.complex128)
    # Keep only the upper sideband (+200…+3000 Hz) before taking the real
    # part, so lower-sideband noise doesn't fold onto the fax tones.
    t = np.arange(len(x)) / sr
    mix = np.exp(-2j * np.pi * 1600 * t)  # centre the USB passband on 0 Hz
    sos = butter(8, 1400, "lowpass", fs=sr, output="sos")
    bb = x * mix
    bb = sosfiltfilt(sos, bb.real) + 1j * sosfiltfilt(sos, bb.imag)
    audio = np.real(bb * np.conj(mix))
    audio /= np.max(np.abs(audio)) + 1e-12
    return sr, (audio * 0.8 * 32767).astype(np.int16)


if __name__ == "__main__":
    cf32, png = Path(sys.argv[1]), sys.argv[2]
    kw = {k: float(v) for k, v in (a.split("=") for a in sys.argv[3:])}
    sr, pcm = usb_audio(cf32)
    wav = cf32.with_suffix(".usb.wav")
    with wave.open(str(wav), "wb") as w:
        w.setnchannels(1)
        w.setsampwidth(2)
        w.setframerate(sr)
        w.writeframes(pcm.tobytes())
    print(json.dumps({"wav": str(wav), **wefax.decode(str(wav), png, **kw)}))
