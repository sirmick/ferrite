#!/usr/bin/env python3
"""Fold a .dec file into the device state after each MARK step.

usage: state.py file.dec [keys...]   (keys default: T0 T1 T2 T3 T5 r08 r12 r13 gain)
"""
import re, sys

dec = sys.argv[1]
keys = sys.argv[2:] or ["T0", "T1", "T2", "T3", "T5", "r08", "r12", "r13", "gain"]
st = {}
step = None
rows = []

def flush():
    if step is not None:
        rows.append((step, dict(st)))

for line in open(dec):
    s = line.strip()
    if s.startswith("== "):
        flush()
        step = s.split(" ", 3)[3] if len(s.split(" ", 3)) > 3 else s
        continue
    m = re.match(r"SPI\s+T([0-9a-f])\b.*\[0x([0-9a-f]+)\]", s)
    if m:
        st["T" + m.group(1)] = m.group(2); continue
    m = re.match(r"REG\s+r([0-9a-f]+) = 0x([0-9a-f]+)", s)
    if m:
        st["r" + m.group(1)] = m.group(2); continue
    m = re.match(r"GPIO a=0x40 r([0-9a-f]+) = 0x([0-9a-f]+)", s)
    if m:
        st["r" + m.group(1)] = m.group(2); continue
    m = re.match(r"[\d.]+ EV gain gRdB=(\d+) lnaGRdB=(\d+) curr=([\d.]+)", s)
    if m:
        st["gain"] = f"{m.group(2)}/{m.group(3)}"; continue
flush()

print("step".ljust(28) + " ".join(k.ljust(8) for k in keys))
for step, d in rows:
    print(step[:27].ljust(28) + " ".join(str(d.get(k, "-")).ljust(8) for k in keys))
