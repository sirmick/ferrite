"""End-to-end reference signals for the keyboard survey's candidate detectors."""
from pathlib import Path
import runpy
import unittest

import numpy as np
from scipy import signal
from scipy.io import wavfile

import keyboard


ROOT = Path(__file__).resolve().parents[2]


class KeyboardTests(unittest.TestCase):
    def test_real_psk31_and_noise(self):
        path = ROOT / "analysis/2026-12-13-2058-discovery/psk31-iq.wav"
        if not path.is_file():
            self.skipTest("San Jose IQ recording unavailable")
        rate, iq = wavfile.read(path)
        self.assertEqual(rate, 8000)
        x = iq[:, 0].astype(float) + 1j*iq[:, 1]
        best = keyboard.psk_candidates(x)[0]
        self.assertAlmostEqual(best[1], 1500, delta=1)
        rng = np.random.default_rng(17)
        noise = rng.normal(size=48000)+1j*rng.normal(size=48000)
        self.assertFalse(keyboard.psk_candidates(noise))
        self.assertEqual(keyboard.tone_candidates(noise), ([], []))

    def test_keyboard_reference_centers(self):
        suite = runpy.run_path(str(ROOT / "scripts/prove-receivers.py"))
        for mode in ["psk31-31", "rtty-45-170", "contestia-8-500", "olivia-8-500"]:
            with self.subTest(mode=mode):
                name = suite["MODES"][mode]
                rate, iq = suite["sideband"](name, False, False)
                x = signal.resample_poly(iq, 8000, rate)
                if mode == "psk31-31":
                    candidates = keyboard.psk_candidates(x)
                else:
                    pairs, groups = keyboard.tone_candidates(x)
                    candidates = pairs if mode == "rtty-45-170" else groups
                self.assertAlmostEqual(candidates[0][1], 1500, delta=15)

    def test_subchannel_preserves_tuning(self):
        t = np.arange(480000)/240000
        x = np.exp(2j*np.pi*17125*t).astype("complex64")
        z = keyboard.downconvert(x, 17000)
        self.assertEqual(len(z), 16000)
        self.assertEqual(np.argmax(abs(np.fft.fft(z))), 250)
