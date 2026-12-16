"""Render the intro narration: one WAV per scene (Kokoro TTS via
sherpa-onnx, the ASR sidecar's venv), their durations, a combined track
and a draft SRT. Picture timing reads `timing.json` from here.

    tools/sherpa-asr/venv/bin/python tools/screenshot/intro/narrate.py media/intro
"""
import json, sys, wave
from pathlib import Path

import numpy as np
import sherpa_onnx

HERE = Path(__file__).parent
OUT = Path(sys.argv[1] if len(sys.argv) > 1 else "media/intro")
MODEL = HERE.parents[2] / "tools/sherpa-asr/models/kokoro-multi-lang-v1_0"
GAP_S = 0.6  # silence after each line before the next scene's

script = json.loads((HERE / "script.json").read_text())
v = script["voice"]
tts = sherpa_onnx.OfflineTts(sherpa_onnx.OfflineTtsConfig(model=sherpa_onnx.OfflineTtsModelConfig(
    kokoro=sherpa_onnx.OfflineTtsKokoroModelConfig(
        model=str(MODEL / "model.onnx"), voices=str(MODEL / "voices.bin"),
        tokens=str(MODEL / "tokens.txt"), data_dir=str(MODEL / "espeak-ng-data"),
        dict_dir=str(MODEL / "dict"), lexicon=f"{MODEL}/lexicon-us-en.txt"),
    num_threads=8)))
OUT.mkdir(parents=True, exist_ok=True)
(OUT / "narration").mkdir(exist_ok=True)

def srt_t(s):
    ms = int(round(s * 1000)); h, ms = divmod(ms, 3_600_000); m, ms = divmod(ms, 60_000); sec, ms = divmod(ms, 1000)
    return f"{h:02}:{m:02}:{sec:02},{ms:03}"

rate = None; track = []; t = 0.0; timing = []; srt = []
for i, sc in enumerate(script["scenes"]):
    if sc["text"]:
        audio = tts.generate(sc["text"], sid=v["sid"], speed=v["speed"])
        rate = audio.sample_rate
        x = np.asarray(audio.samples, dtype=np.float32)
        p = OUT / "narration" / f"{i:02}-{sc['id']}.wav"
        with wave.open(str(p), "wb") as w:
            w.setnchannels(1); w.setsampwidth(2); w.setframerate(rate)
            w.writeframes((np.clip(x, -1, 1) * 32767).astype(np.int16).tobytes())
        speech = len(x) / rate
    else:
        x = np.zeros(0, np.float32); speech = 0.0
    # Speech first, then the picture (and the radio audio) runs on to
    # the scene's `min_s`.
    dur = max(sc.get("hold_s") or speech + GAP_S, sc.get("min_s", 0)) + sc.get("tail_s", 0)
    timing.append({"id": sc["id"], "start_s": round(t, 2), "speech_s": round(speech, 2), "dur_s": round(dur, 2)})
    if sc["text"]:
        srt.append(f"{len(srt)+1}\n{srt_t(t)} --> {srt_t(t + speech)}\n{sc['text']}\n")
    track.append((t, x)); t += dur

rate = rate or 24000
full = np.zeros(int(t * rate) + 1, np.float32)
for start, x in track:
    i = int(start * rate); full[i:i + len(x)] += x
with wave.open(str(OUT / "narration.wav"), "wb") as w:
    w.setnchannels(1); w.setsampwidth(2); w.setframerate(rate)
    w.writeframes((np.clip(full, -1, 1) * 32767).astype(np.int16).tobytes())
(OUT / "timing.json").write_text(json.dumps({"total_s": round(t, 2), "scenes": timing}, indent=1))
(OUT / "narration.srt").write_text("\n".join(srt))
for s in timing: print(f"{s['start_s']:6.1f}  {s['id']:10} speech {s['speech_s']:5.1f}s  scene {s['dur_s']:5.1f}s")
print(f"total {t:.1f}s → {OUT}/narration.wav")
