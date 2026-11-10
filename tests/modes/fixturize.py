#!/usr/bin/env python3
"""Turn a proof capture (`.cf32` + sidecar) into a committed fixture:
trim to the seconds that matter, keep the level, write 16-bit stereo WAV IQ
(what FileIqSource reads; ¼ of cf32 per second after trimming), and carry
the sidecar across with `start_unix_ms` moved to the new first sample.

    fixturize.py <capture.cf32> <out.wav> [start_s] [dur_s]

The fixture's sidecar is `<out>.json` (same stem), as `decode` expects.
"""
import json
import sys
import wave
from pathlib import Path

import numpy as np


def main() -> None:
    src = Path(sys.argv[1])
    out = Path(sys.argv[2])
    start_s = float(sys.argv[3]) if len(sys.argv) > 3 else 0.0
    dur_s = float(sys.argv[4]) if len(sys.argv) > 4 else None
    side = json.loads(src.with_suffix(".json").read_text())
    sr = float(side["sample_rate_hz"])
    x = np.fromfile(src, dtype=np.complex64)
    a = int(start_s * sr)
    b = len(x) if dur_s is None else min(len(x), a + int(dur_s * sr))
    x = x[a:b]
    # Keep the absolute level (1.0 → full scale): decoders and audio
    # chains are level-sensitive, so a normalised fixture clips where the
    # live run didn't. Scale down only if a peak would clip.
    peak = float(max(np.abs(x.real).max(), np.abs(x.imag).max(), 1e-12))
    scale = 32767 * min(1.0, 0.98 / peak)
    iq = np.empty(2 * len(x), dtype=np.int16)
    iq[0::2] = np.round(x.real * scale).astype(np.int16)
    iq[1::2] = np.round(x.imag * scale).astype(np.int16)
    with wave.open(str(out), "wb") as w:
        w.setnchannels(2)
        w.setsampwidth(2)
        w.setframerate(int(round(sr)))
        w.writeframes(iq.tobytes())
    meta = {k: v for k, v in side.items() if k not in ("bytes_written", "samples_written", "file")}
    meta.update(
        {
            "file": out.name,
            "format": "wav-pcm-s16-stereo-iq",
            "samples": len(x),
            "duration_s": round(len(x) / sr, 3),
            "trimmed_from": {"file": src.name, "start_s": start_s, "dur_s": round(len(x) / sr, 3)},
        }
    )
    if "start_unix_ms" in side:
        meta["start_unix_ms"] = side["start_unix_ms"] + round(start_s * 1000)
    out.with_suffix(".json").write_text(json.dumps(meta, indent=2) + "\n")
    print(json.dumps({"out": str(out), "seconds": meta["duration_s"], "mb": round(out.stat().st_size / 1e6, 1)}))


if __name__ == "__main__":
    main()
