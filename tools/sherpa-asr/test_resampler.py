"""The sidecar's resampler gives the same output however the input is
chunked (run: tools/sherpa-asr/venv/bin/python tools/sherpa-asr/test_resampler.py)."""
import sys

import numpy as np

sys.path.insert(0, __file__.rsplit("/", 1)[0])
from server import SAMPLE_RATE, Resampler  # noqa: E402


def run(rate, x, chunks):
    r = Resampler(rate)
    out, i = [], 0
    for n in chunks:
        out.append(r(x[i:i + n]))
        i += n
    return np.concatenate(out)


rng = np.random.default_rng(1)
for rate in (48000, 8000, 22050, 16000):
    x = rng.standard_normal(rate * 3).astype(np.float32)
    whole = run(rate, x, [len(x)])
    sizes = rng.integers(1, 2000, 10000)
    sizes = sizes[np.cumsum(sizes) <= len(x)]
    sizes = list(sizes) + [len(x) - int(np.sum(sizes))]
    parts = run(rate, x, sizes)
    assert len(whole) == len(parts), (rate, len(whole), len(parts))
    assert np.allclose(whole, parts, atol=1e-5), (rate, np.abs(whole - parts).max())
    assert abs(len(whole) - len(x) * SAMPLE_RATE / rate) <= 1, (rate, len(whole))
# A 12 kHz tone at 48 kHz (above the 8 kHz Nyquist) is filtered, not aliased.
t = np.arange(48000) / 48000
alias = run(48000, np.sin(2 * np.pi * 12000 * t).astype(np.float32), [480] * 100)
assert np.sqrt(np.mean(alias[200:] ** 2)) < 0.05, np.sqrt(np.mean(alias[200:] ** 2))
print("resampler: chunking-independent, anti-aliased — ok")
