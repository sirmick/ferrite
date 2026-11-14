#!/usr/bin/env python3
"""Extract RSPdx isochronous packets from a usbmon (DLT 220) pcapng.

yields (ts, bytes) per non-empty iso frame of completed IN URBs on dev 3 ep 0x81.
"""
import struct, sys

def blocks(path):
    with open(path, "rb") as f:
        data = f.read()
    off = 0
    le = "<"
    while off + 12 <= len(data):
        btype, blen = struct.unpack_from(le + "II", data, off)
        if btype == 0x0A0D0D0A:
            bom = struct.unpack_from("<I", data, off + 8)[0]
            le = "<" if bom == 0x1A2B3C4D else ">"
            blen = struct.unpack_from(le + "I", data, off + 4)[0]
        yield btype, data[off + 8: off + blen - 4], le
        off += blen

def iso_frames(path, dev=3):
    for btype, body, le in blocks(path):
        if btype != 6:
            continue
        _iface, th, tl, caplen, _olen = struct.unpack_from(le + "IIIII", body, 0)
        pkt = body[20:20 + caplen]
        if len(pkt) < 64:
            continue
        (urb_id, typ, xt, ep, devnum, bus, fs, fd, tsec, tusec, status, length, lcap,
         s0, s1, interval, start_frame, xflags, ndesc) = struct.unpack_from(
            "<QBBBBHBBqiiIIIIiiII", pkt, 0)
        if devnum != dev or xt != 0 or chr(typ) != "C" or ep != 0x81:
            continue
        descs = []
        p = 64
        for i in range(ndesc):
            st, o, ln, _ = struct.unpack_from("<iIII", pkt, p)
            descs.append((st, o, ln))
            p += 16
        payload = pkt[p:]
        ts = tsec + tusec * 1e-6
        for st, o, ln in descs:
            if ln and st == 0 and o + ln <= len(payload):
                yield ts, payload[o:o + ln]

if __name__ == "__main__":
    n = 0
    lens = {}
    for ts, b in iso_frames(sys.argv[1]):
        n += 1
        lens[len(b)] = lens.get(len(b), 0) + 1
    print(n, sorted(lens.items())[:10])

def bulk_chunks(path, dev=3):
    """yield (ts, bytes) for completed bulk IN URBs on dev/ep 0x81."""
    for btype, body, le in blocks(path):
        if btype != 6:
            continue
        _iface, th, tl, caplen, _olen = struct.unpack_from(le + "IIIII", body, 0)
        pkt = body[20:20 + caplen]
        if len(pkt) < 64:
            continue
        typ, xt, ep, devnum = pkt[8], pkt[9], pkt[10], pkt[11]
        if devnum != dev or xt != 3 or chr(typ) != "C" or ep != 0x81:
            continue
        tsec, tusec = struct.unpack_from("<qi", pkt, 16)
        yield tsec + tusec * 1e-6, pkt[64:]
