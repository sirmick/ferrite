"""Analyze the bundled 122-second recording. No host clock or sidecar input."""
from pathlib import Path
import matplotlib.pyplot as plt
import numpy as np
from scipy.io import wavfile
from scipy.ndimage import gaussian_filter1d

root = Path(__file__).resolve().parent
rate, pcm = wavfile.read(root / "timing.wav")
x = pcm[:, 0].astype(float) + 1j * pcm[:, 1]
x /= np.median(abs(x))
t = np.arange(len(x)) / rate
hz = np.fft.fftfreq(len(x), 1 / rate)
offset = hz[np.argmax(abs(np.fft.fft(x)) * (abs(hz) < 15))]
x *= np.exp(-2j * np.pi * offset * t)
x *= np.minimum(1, 2 / np.maximum(abs(x), 1e-9))

# Recover AM against a slowly tracked carrier and isolate the 100 Hz code.
stride = rate // 100
carrier = gaussian_filter1d(x.reshape(-1, stride).mean(1), 12)
am = (x * np.repeat(np.exp(-1j * np.angle(carrier)), stride)).real
code = (am * np.exp(-2j * np.pi * 100 * t)).reshape(-1, stride).mean(1)
code = gaussian_filter1d(code, 2)
code *= np.minimum(1, 3 * np.median(abs(code)) / np.maximum(abs(code), 1e-9))

# Find the second boundary from the shared high and low intervals.
cycle = code.reshape(-1, 100).mean(0)
contrast = np.array([np.roll(cycle, -i)[3:20].mean() -
                     np.roll(cycle, -i)[82:99].mean() for i in range(100)])
start = np.argmax(abs(contrast))
level = (code * np.exp(-1j * np.angle(contrast[start]))).real
frames = level[start:start+12000].reshape(120, 100)
late = frames[:, 52:79].mean(1)
marker = np.argmax(late.reshape(-1, 10).mean(0))
early = frames[:, 4:19].mean(1)
holes = np.arange(marker+1, 60, 10) % 60
origin = holes[np.argmin([early[k::60].mean() for k in holes])]
print(f"Carrier offset {offset:+.2f} Hz. Minute boundary {origin+start/100:.2f} s.")
for block in np.split(late, 2):
    print("Marker phase in independent minute:", block.reshape(-1, 10).mean(0).argmax())

# Fold only stationary fields. The minute changes during the recording.
fold = np.roll(frames.reshape(2, 60, 100).mean(0), -origin, axis=0)
fold /= np.median(early)
mid = fold[:, 21:49].mean(1)
zeros = [1, 8, 14, 18, 24, 27, 28, 34, 42, 43, 44, 45, 46, 47, 48, 50]
markers = np.arange(9, 60, 10)
cut = (mid[zeros].mean() + mid[markers].mean()) / 2
for delta in [-0.07, 0, 0.07]:
    bits = mid > cut + delta
    def digit(i, count=4):
        return int(2**np.arange(count) @ bits[i:i+count])
    day = digit(30) + 10*digit(35) + 100*digit(40, 2)
    print(f"Threshold {cut+delta:.2f}, day {day}, year units {digit(4)}")
print("No complete timestamp asserted. Check BCD validity and threshold sensitivity.")

fig, (ax, bx) = plt.subplots(2, 1, figsize=(10, 5.8), layout="constrained")
for series, label, color in [(fold[markers], "Ten-second markers", "#0a7766"),
                             (np.delete(fold, markers, axis=0), "Other seconds", "#6456bc")]:
    ax.plot(np.arange(100)*10+5, series.mean(0), lw=2, label=label, color=color)
ax.set(title="2.500 MHz   /   Coherent 100 Hz subcarrier, folded over 120 seconds",
       ylabel="Relative amplitude", xlabel="Milliseconds into second", xlim=(0, 1000))
ax.legend()
bx.bar(np.arange(60), fold[:, 52:79].mean(1),
       color=["#0a7766" if i in markers else "#94a6c1" for i in range(60)])
bx.set(xlim=(-1, 60), xticks=[0, 9, 19, 29, 39, 49, 59],
       title="Mean amplitude in the 520–790 ms interval",
       xlabel="Second within the minute", ylabel="Relative amplitude")
for axis in (ax, bx):
    axis.grid(alpha=.2)
    axis.spines[["right", "top"]].set_visible(False)
fig.savefig(root / "clock.png", dpi=130)
