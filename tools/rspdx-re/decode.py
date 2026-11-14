#!/usr/bin/env python3
"""Decode RSPdx control traffic from a usbmon pcap, sliced by probe MARK lines.

usage: decode.py capture.pcapng probe.log [--raw]
"""
import subprocess, sys, bisect

DEV = "3"

def msi001(w):
    r = w & 0xF
    if r == 0:
        return (f"T0 mode=0x{(w>>4)&0xff:02x} up={(w>>9)&1} amport={(w>>11)&1}"
                f" filt={(w>>12)&3} bw={(w>>14)&7} x17={(w>>17)&7} x20={(w>>20)&0xf}")
    if r == 1:
        return (f"T1 bbgr={(w>>4)&0x3f} mixgr={(w>>10)&3} mixb12={(w>>12)&1}"
                f" lnagr={(w>>13)&1} x14={(w>>14)&7} x17={(w>>17)&0x7f}")
    if r == 2:
        return f"T2 frac={(w>>4)&0xfff} n={(w>>16)&0xff}"
    if r == 5:
        return f"T5 thresh={(w>>4)&0x7fff} hi={(w>>19)&0x1f:05b}"
    return f"T{r:x} 0x{w:06x}"

def decode_ctrl(req, wv, wi, wl, rt, data):
    if req == 0x41:
        val = (wi << 16) | wv
        reg = val & 0xFF
        v = val >> 8
        if reg == 0x09:
            return f"SPI  {msi001(v)}   [0x{v:06x}]"
        return f"REG  r{reg:02x} = 0x{v:06x}"
    if req == 0x49:
        return f"GPIO a=0x{wi:02x} r{wv>>8:02x} = 0x{wv&0xff:02x} ({wv&0xff:08b})"
    names = {0x43: "START", 0x45: "STOP", 0x40: "RESET", 0x0b: "SET_IFACE", 0x06: "GET_DESC"}
    s = names.get(req, f"REQ 0x{req:02x}")
    return f"{s} rt=0x{rt:02x} v=0x{wv:04x} i=0x{wi:04x} l={wl} {data}"

def main():
    pcap, log = sys.argv[1], sys.argv[2]
    marks = []
    for line in open(log):
        t = line.split(None, 2)
        if len(t) >= 2 and t[0] in ("MARK", "EV", "UPD", "INIT", "UNINIT", "GAIN", "CB"):
            try:
                marks.append((float(t[1]), t[0] + " " + (t[2].strip() if len(t) > 2 else "")))
            except ValueError:
                pass
    marks.sort()
    out = subprocess.run(
        ["tshark", "-r", pcap, "-Y", f"usb.device_address=={DEV} && usb.transfer_type==2",
         "-T", "fields", "-E", "separator=|", "-e", "frame.time_epoch", "-e", "usb.urb_type",
         "-e", "usb.bmRequestType", "-e", "usb.setup.bRequest", "-e", "usb.setup.wValue",
         "-e", "usb.setup.wIndex", "-e", "usb.setup.wLength", "-e", "usb.data_fragment",
         "-e", "usb.control.Response"],
        capture_output=True, text=True).stdout
    events = []
    pending = None
    for line in out.splitlines():
        f = line.split("|")
        t, ut = float(f[0]), f[1].strip("'")
        if ut == "S":
            rt = int(f[2], 16) if f[2] else 0
            req = int(f[3]) if f[3] else -1
            wv = int(f[4], 16) if f[4].startswith("0x") else int(f[4] or 0)
            wi = int(f[5], 16) if f[5].startswith("0x") else int(f[5] or 0)
            wl = int(f[6] or 0)
            pending = (t, req, wv, wi, wl, rt, f[7])
            if not (rt & 0x80):
                events.append((t, decode_ctrl(req, wv, wi, wl, rt, f[7])))
                pending = None
        elif ut == "C" and pending:
            t0, req, wv, wi, wl, rt, _ = pending
            events.append((t0, decode_ctrl(req, wv, wi, wl, rt, "-> " + (f[8] or f[7]))))
            pending = None
    allev = [(t, 1, s) for t, s in events] + [(t, 0, s) for t, s in marks]
    allev.sort()
    for t, kind, s in allev:
        if kind == 0:
            print(f"\n== {t:.3f} {s}" if s.startswith("MARK") else f"   {t:.3f} {s}")
        else:
            print(f"     {s}")

main()
