#!/usr/bin/env python3
"""Ferrite sherpa-onnx ASR sidecar — server-side (heavy) transcription.

A purpose-built streaming WebSocket service so the node-side `SherpaTranscribe`
block stays a thin client. Deliberately *not* sherpa-onnx's own WS server: we
own a dead-simple protocol and emit the exact segment shape Ferrite's
`ui:transcribe` store expects, so no glue is needed on the Rust side.

Protocol (one WS connection per transcribing block):
  client -> server  : text  "{"sample_rate": <hz>}"  -> set the input rate
                              (sent once up front; the server resamples to
                              16 kHz, so the block forwards audio untouched)
                      binary frames = raw little-endian float32 PCM @ <hz>
                      text  "{"reset":true}"  -> drop the in-flight stream
  server -> client  : text lines, one JSON object each:
      {"text": "...", "final": false}              # rolling partial
      {"text": "...", "final": true,               # endpointed segment
       "t0": <sec>, "t1": <sec>}

Endpointing (silence-gated) segments the audio the way radio PTT bursts
already arrive, so each transmission becomes one `final` segment.

Env:
  SHERPA_ASR_MODEL_DIR   model dir (tokens.txt + encoder/decoder/joiner .onnx)
  SHERPA_ASR_PORT        listen port (default 10003)
  SHERPA_ASR_HOST        bind host  (default 127.0.0.1)
  SHERPA_ASR_THREADS     decode threads (default 2)
  SHERPA_ASR_INT8        "1" (default) → use *.int8.onnx, else fp32
"""

import asyncio
import json
import os
import glob

import numpy as np
import sherpa_onnx
import websockets


def _pick(model_dir: str, stem: str, int8: bool) -> str:
    """Find encoder/decoder/joiner, preferring int8 when asked."""
    pats = ([f"{stem}*.int8.onnx"] if int8 else []) + [f"{stem}*.onnx"]
    for p in pats:
        hits = sorted(g for g in glob.glob(os.path.join(model_dir, p)) if ".int8." in g or not int8)
        if hits:
            return hits[0]
    # Fallback: any matching onnx
    hits = sorted(glob.glob(os.path.join(model_dir, f"{stem}*.onnx")))
    if not hits:
        raise FileNotFoundError(f"no {stem}*.onnx in {model_dir}")
    return hits[0]


def build_recognizer() -> sherpa_onnx.OnlineRecognizer:
    model_dir = os.environ.get("SHERPA_ASR_MODEL_DIR")
    if not model_dir or not os.path.isdir(model_dir):
        raise SystemExit(f"SHERPA_ASR_MODEL_DIR not set or missing: {model_dir!r}")
    int8 = os.environ.get("SHERPA_ASR_INT8", "1") != "0"
    threads = int(os.environ.get("SHERPA_ASR_THREADS", "2"))
    return sherpa_onnx.OnlineRecognizer.from_transducer(
        tokens=os.path.join(model_dir, "tokens.txt"),
        encoder=_pick(model_dir, "encoder", int8),
        decoder=_pick(model_dir, "decoder", int8),
        joiner=_pick(model_dir, "joiner", int8),
        num_threads=threads,
        provider="cpu",
        # Silence-gated segmentation — one transmission ≈ one final segment.
        # rule3 caps an utterance at 20 s (same as the browser engine) so a
        # talker who never pauses long enough — NOAA Weather Radio's
        # synthesized voice — still lands finals instead of none for 5 min.
        enable_endpoint_detection=True,
        rule1_min_trailing_silence=2.4,
        rule2_min_trailing_silence=1.2,
        rule3_min_utterance_length=20,
    )


SAMPLE_RATE = 16000

# --- Offline (whole-clip) recognition ------------------------------------
#
# A second, optional model for finished clips — trunk calls: NVIDIA
# Parakeet TDT 0.6B v2 (int8) by default, loaded when
# SHERPA_ASR_OFFLINE_MODEL_DIR points at it. A connection whose hello is
# {"offline": true, "sample_rate": R} sends the clip as f32 frames, then
# {"end": true}, and gets one {"final": true, "offline": true, "text",
# "segments": [{t0, t1, text}]} back.
#
# Two things make it read radio (measured on 31 SVRCS calls, 2026-11-11):
# the clip is split at pauses and each utterance decoded on its own
# (Parakeet was trained on utterances; whole multi-transmission calls
# often came back blank), and a whisper of dither fills dsd-fme's exact
# digital-zero padding (log-mel of true silence upsets the model). 29 of
# 31 calls then gave text, at ~0.02× real time.
#
# {"offline": true, "model": "whisper", …} uses multilingual Whisper
# instead (SHERPA_ASR_WHISPER_MODEL_DIR): the reply adds `language`
# (most-heard ISO code) and per-segment `lang`, text in the native
# script — Chinese and Vietnamese AM stations in San Jose, for one. The
# caller translates (the AI does it well; Whisper's own translate task
# looped on this audio).

OFFLINE_CONCURRENCY = int(os.environ.get("SHERPA_ASR_OFFLINE_JOBS", "2"))
# Utterance splitting: 20 ms frames above this RMS are speech; a pause of
# GAP_S ends an utterance, kept with PAD_S either side.
SEG_RMS, SEG_GAP_S, SEG_PAD_S = 0.01, 0.35, 0.15
DITHER = 3e-4


def build_offline_recognizer():
    model_dir = os.environ.get("SHERPA_ASR_OFFLINE_MODEL_DIR")
    if not model_dir or not os.path.isdir(model_dir):
        return None
    threads = int(os.environ.get("SHERPA_ASR_OFFLINE_THREADS", "4"))
    return sherpa_onnx.OfflineRecognizer.from_transducer(
        encoder=_pick(model_dir, "encoder", True),
        decoder=_pick(model_dir, "decoder", True),
        joiner=_pick(model_dir, "joiner", True),
        tokens=os.path.join(model_dir, "tokens.txt"),
        model_type="nemo_transducer",
        num_threads=threads,
        provider="cpu",
    )


def build_whisper_recognizer():
    """Multilingual Whisper for foreign-language clips (language ID +
    native-script text), when SHERPA_ASR_WHISPER_MODEL_DIR points at a
    sherpa-onnx Whisper export (setup.sh SHERPA_ASR_WHISPER=1)."""
    d = os.environ.get("SHERPA_ASR_WHISPER_MODEL_DIR")
    if not d or not os.path.isdir(d):
        return None
    pick = lambda part: sorted(glob.glob(os.path.join(d, f"*-{part}.int8.onnx")) or glob.glob(os.path.join(d, f"*-{part}.onnx")))[0]
    tokens = sorted(glob.glob(os.path.join(d, "*-tokens.txt")))[0]
    return sherpa_onnx.OfflineRecognizer.from_whisper(
        encoder=pick("encoder"),
        decoder=pick("decoder"),
        tokens=tokens,
        language="",  # auto-detect
        task="transcribe",
        num_threads=int(os.environ.get("SHERPA_ASR_OFFLINE_THREADS", "4")),
    )


# Whisper decodes ≤30 s at a time: utterances are merged up to this.
WHISPER_CHUNK_S = 25.0


def whisper_clip(rec, x: np.ndarray, rate: int) -> dict:
    """Language-ID + native transcript, utterance groups of ≤25 s."""
    chunks, cur_t0, cur = [], None, []
    for t0, seg in utterances(x, rate):
        if cur and (sum(len(c) for c in cur) + len(seg)) / rate > WHISPER_CHUNK_S:
            chunks.append((cur_t0, np.concatenate(cur)))
            cur, cur_t0 = [], None
        if cur_t0 is None:
            cur_t0 = t0
        cur.append(seg[: int(WHISPER_CHUNK_S * rate)])
    if cur:
        chunks.append((cur_t0, np.concatenate(cur)))
    segments, langs = [], {}
    for t0, seg in chunks:
        st = rec.create_stream()
        st.accept_waveform(rate, seg)
        rec.decode_stream(st)
        text = st.result.text.strip()
        lang = getattr(st.result, "lang", "") or ""
        if text:
            segments.append({"t0": round(t0, 2), "t1": round(t0 + len(seg) / rate, 2), "lang": lang, "text": text})
            langs[lang] = langs.get(lang, 0) + len(seg)
    language = max(langs, key=langs.get) if langs else ""
    return {"language": language, "text": " ".join(s["text"] for s in segments), "segments": segments}


def utterances(x: np.ndarray, rate: int):
    """(start_s, samples) per utterance: speech runs split at pauses."""
    fr = max(1, int(rate * 0.02))
    k = len(x) // fr
    if k == 0:
        return []
    e = np.sqrt(np.mean(x[: k * fr].reshape(k, fr) ** 2, axis=1))
    act = e > SEG_RMS
    gap, pad = int(SEG_GAP_S / 0.02), int(SEG_PAD_S * rate)
    out, i = [], 0
    while i < k:
        if not act[i]:
            i += 1
            continue
        j, quiet = i, 0
        while j < k and quiet < gap:
            quiet = 0 if act[j] else quiet + 1
            j += 1
        a = max(0, i * fr - pad)
        b = min(len(x), (j - quiet) * fr + pad)
        out.append((a / rate, x[a:b]))
        i = j
    return out


def transcribe_clip(rec, x: np.ndarray, rate: int) -> dict:
    """Decode a whole clip, utterance by utterance (blocking)."""
    # Seeded from the clip, so the same audio always reads the same.
    rng = np.random.default_rng(len(x))
    parts = utterances(x, rate)
    streams = []
    for _, seg in parts:
        st = rec.create_stream()
        st.accept_waveform(rate, seg + rng.normal(0, DITHER, len(seg)).astype(np.float32))
        streams.append(st)
    if streams:
        rec.decode_streams(streams)
    segments = []
    for (t0, seg), st in zip(parts, streams):
        text = st.result.text.strip()
        if text:
            segments.append({"t0": round(t0, 2), "t1": round(t0 + len(seg) / rate, 2), "text": text})
    return {"text": " ".join(s["text"] for s in segments), "segments": segments}


async def handle_offline(ws, rec, gate: asyncio.Semaphore, rate: int, model: str = "parakeet", whisper=None):
    chunks = []
    async for msg in ws:
        if isinstance(msg, (bytes, bytearray)):
            chunks.append(np.frombuffer(msg, dtype=np.float32))
            continue
        try:
            obj = json.loads(msg)
        except Exception:
            continue
        if obj.get("end"):
            break
    x = np.concatenate(chunks) if chunks else np.zeros(0, dtype=np.float32)
    if model == "whisper":
        if whisper is None:
            await ws.send(json.dumps({"final": True, "offline": True, "error": "no multilingual model loaded (SHERPA_ASR_WHISPER_MODEL_DIR)"}))
            return
        async with gate:
            out = await asyncio.to_thread(whisper_clip, whisper, x, rate)
        await ws.send(json.dumps({"final": True, "offline": True, "model": "whisper", "seconds": round(len(x) / max(rate, 1), 2), **out}))
        return
    if rec is None:
        await ws.send(json.dumps({"final": True, "offline": True, "error": "no offline model loaded (SHERPA_ASR_OFFLINE_MODEL_DIR)"}))
        return
    async with gate:
        out = await asyncio.to_thread(transcribe_clip, rec, x, rate)
    await ws.send(json.dumps({"final": True, "offline": True, "seconds": round(len(x) / max(rate, 1), 2), **out}))


class Resampler:
    """Streaming resampler to SAMPLE_RATE whose output does not depend on
    how the input is chunked: a windowed-sinc low-pass (when
    downsampling) with its delay line carried across chunks, then linear
    interpolation at a continuous fractional position. Resampling each
    websocket frame on its own restarted the phase, dropped up to a
    couple of samples per frame and skipped the anti-alias filter — so
    the recogniser heard slightly different audio depending on timing."""

    def __init__(self, src_rate: int, taps: int = 63):
        self.src = int(src_rate)
        self.step = self.src / SAMPLE_RATE  # input samples per output sample
        if self.src > SAMPLE_RATE:
            cut = 0.45 * SAMPLE_RATE / self.src  # cycles/sample, < 8 kHz
            n = np.arange(taps) - (taps - 1) / 2
            h = 2 * cut * np.sinc(2 * cut * n) * np.hamming(taps)
            self.h = (h / h.sum()).astype(np.float32)
        else:
            self.h = np.ones(1, dtype=np.float32)
        self.tail = np.zeros(len(self.h) - 1, dtype=np.float32)
        self.pos = 0.0  # next output position, in filtered-input samples
        self.prev = None  # last filtered sample of the previous chunk

    def __call__(self, samples: np.ndarray) -> np.ndarray:
        if self.src == SAMPLE_RATE:
            return samples
        buf = np.concatenate([self.tail, samples.astype(np.float32)])
        y = np.convolve(buf, self.h, mode="valid") if len(self.h) > 1 else buf
        if len(self.h) > 1:
            self.tail = buf[-(len(self.h) - 1):]
        # Index 0 of `seq` is the previous chunk's last sample (position −1).
        seq = y if self.prev is None else np.concatenate([[self.prev], y])
        base = 0.0 if self.prev is None else -1.0
        if len(y) == 0:
            return np.empty(0, dtype=np.float32)
        last = len(y) - 1  # interpolation needs x ≤ last
        if self.pos > last:
            self.pos -= len(y)
            self.prev = y[-1]
            return np.empty(0, dtype=np.float32)
        k = int(np.floor((last - self.pos) / self.step)) + 1
        x = self.pos + self.step * np.arange(k)
        out = np.interp(x - base, np.arange(len(seq)), seq).astype(np.float32)
        self.pos = x[-1] + self.step - len(y)
        self.prev = y[-1]
        return out


async def handle(ws, recognizer: sherpa_onnx.OnlineRecognizer, offline=None, gate=None, whisper=None):
    # The hello decides the mode: {"offline": true, …} = one whole clip.
    first = await ws.recv()
    hello = {}
    if isinstance(first, str):
        try:
            hello = json.loads(first)
        except Exception:
            hello = {}
    if hello.get("offline"):
        await handle_offline(
            ws, offline, gate, max(1, int(hello.get("sample_rate", SAMPLE_RATE))),
            model=str(hello.get("model", "parakeet")), whisper=whisper,
        )
        return
    stream = recognizer.create_stream()
    seg_start = 0.0  # seconds of audio consumed at the current segment's start
    consumed = 0.0
    last_partial = ""
    src_rate = SAMPLE_RATE  # overridden by the {"sample_rate":…} handshake
    try:
        src_rate = max(1, int(hello.get("sample_rate", SAMPLE_RATE)))
    except (TypeError, ValueError):
        pass
    resample = Resampler(src_rate)
    async for msg in ws:
        if isinstance(msg, (bytes, bytearray)):
            samples = np.frombuffer(msg, dtype=np.float32)
            if samples.size == 0:
                continue
            samples = resample(samples)
            if samples.size == 0:
                continue
            consumed += samples.size / SAMPLE_RATE
            stream.accept_waveform(SAMPLE_RATE, samples)
            while recognizer.is_ready(stream):
                recognizer.decode_stream(stream)
            text = recognizer.get_result(stream).strip()
            if recognizer.is_endpoint(stream):
                if text:
                    await ws.send(json.dumps({"text": text, "final": True,
                                              "t0": round(seg_start, 2),
                                              "t1": round(consumed, 2)}))
                recognizer.reset(stream)
                seg_start = consumed
                last_partial = ""
            elif text and text != last_partial:
                last_partial = text
                await ws.send(json.dumps({"text": text, "final": False}))
        else:
            try:
                obj = json.loads(msg)
            except Exception:
                continue
            if "sample_rate" in obj:
                try:
                    src_rate = max(1, int(obj["sample_rate"]))
                    resample = Resampler(src_rate)
                except (TypeError, ValueError):
                    pass
            if obj.get("reset"):
                recognizer.reset(stream)
                seg_start = consumed
                last_partial = ""


async def main():
    recognizer = build_recognizer()
    offline = build_offline_recognizer()
    whisper = build_whisper_recognizer()
    gate = asyncio.Semaphore(OFFLINE_CONCURRENCY)
    host = os.environ.get("SHERPA_ASR_HOST", "127.0.0.1")
    port = int(os.environ.get("SHERPA_ASR_PORT", "10003"))

    async def _conn(ws):
        try:
            await handle(ws, recognizer, offline, gate, whisper)
        except websockets.ConnectionClosed:
            pass

    async with websockets.serve(_conn, host, port, max_size=None):
        print(f"sherpa-asr listening ws://{host}:{port}  model={os.environ.get('SHERPA_ASR_MODEL_DIR')}"
              f"  offline={os.environ.get('SHERPA_ASR_OFFLINE_MODEL_DIR') if offline else 'none'}"
              f"  whisper={os.environ.get('SHERPA_ASR_WHISPER_MODEL_DIR') if whisper else 'none'}",
              flush=True)
        await asyncio.Future()


if __name__ == "__main__":
    asyncio.run(main())
