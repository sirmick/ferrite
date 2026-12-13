#!/usr/bin/env python3
"""Match raw iso packets against API sample dumps to identify each format."""
import sys, numpy as np
import os; sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from isoc import iso_frames

def d_s16(c):   # 252 IQ, int16 LE
    return np.frombuffer(c[16:1024], "<i2").astype(np.int32)

def d_p12(c):   # 336 IQ, 12-bit packed, 2 values / 3 bytes
    b = np.frombuffer(c[16:1024], np.uint8).astype(np.int32).reshape(-1, 3)
    v0 = b[:, 0] | ((b[:, 1] & 0x0F) << 8)
    v1 = (b[:, 1] >> 4) | (b[:, 2] << 4)
    v = np.stack([v0, v1], 1).reshape(-1)
    return np.where(v >= 2048, v - 4096, v)

def d_p10(c):   # 384 IQ: 6 x (16 x 10-byte groups of 8 x 10-bit + 4-byte shift word)
    out = []
    src = 16
    for j in range(6):
        shift = int.from_bytes(c[src + 160: src + 164], "little")
        for k in range(16):
            g = c[src: src + 10]
            bits = int.from_bytes(g, "little")
            sh = (shift >> (2 * k)) & 3
            for m in range(8):
                v = (bits >> (10 * m)) & 0x3FF
                if v >= 512: v -= 1024
                out.append((v, sh))
            src += 10
        src += 4
    return out

def d_s8(c):
    return np.frombuffer(c[16:1024], np.int8).astype(np.int32)

def find(raw, api, scales):
    """raw: int array (interleaved IQ), api: int array. Return (offset, scale) if raw*scale matches."""
    for s in scales:
        r = np.round(raw[:64] * s).astype(np.int64)
        # candidate positions where first value matches
        cand = np.nonzero(api[:-64] == r[0])[0]
        for p in cand:
            if p % 2: continue
            if np.array_equal(api[p:p + 64], r):
                return p, s
    return None

def main(pcap, log, prefix):
    marks = [(float(l.split()[1]), int(l.split()[3])) for l in open(log)
             if l.startswith("MARK") and " fs " in l and "pre" not in l]
    def seg_of(ts):
        r = None
        for t, f in marks:
            if t <= ts: r = f
        return r
    frames = {}
    for ts, b in iso_frames(pcap):
        f = seg_of(ts)
        if f is None: continue
        for k in range(0, len(b), 1024):
            frames.setdefault(f, []).append(b[k:k + 1024])
    for f, lst in frames.items():
        api = np.fromfile(f"{prefix}_{f}.iq", "<i2").astype(np.int64)
        res = []
        for name, dec in [("s16", d_s16), ("p12", d_p12), ("s8", d_s8)]:
            hit = None
            for c in lst[len(lst)//3: len(lst)//3 + 300]:
                raw = dec(c)
                h = find(raw, api, [1, 2, 4, 8, 16, 32, 64, 128, 256, 0.5, 0.25])
                if h: hit = h; break
            res.append(f"{name}:{hit}")
        # 10-bit block float
        hit = None
        for c in lst[len(lst)//3: len(lst)//3 + 300]:
            vals = d_p10(c)
            for mode in ("libmiri", "exp"):
                if mode == "libmiri":
                    raw = np.array([(v << 6) >> (2 if s == 0 else 1 if s == 1 else 0) for v, s in vals])
                else:
                    raw = np.array([v << s for v, s in vals])
                h = find(raw, api, [1, 2, 4, 8, 16, 32, 64, 0.5, 0.25, 0.125, 0.0625])
                if h: hit = (mode,) + h; break
            if hit: break
        res.append(f"p10:{hit}")
        print(f"fs={f}: frames={len(lst)} hdr4={lst[0][4:8].hex()}  " + "  ".join(res))

if __name__ == "__main__": main(*sys.argv[1:4])

def d_p10_exp(c, base=0):
    """10-bit mantissas, 2-bit per-16-sample-group exponent; value = v << (shift_code + base)."""
    vals = d_p10(c)
    return np.array([v << s for v, s in vals], dtype=np.int64)

def d_p10_map(c, table):
    vals = d_p10(c)
    return np.array([v * table[s] for v, s in vals], dtype=np.int64)
