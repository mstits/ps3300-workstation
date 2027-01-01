#!/usr/bin/env python3
"""Probe 5 ladder: keys 48 to 95, one per second, each held 0.9 s, as a format 0 MIDI file.

Usage: p5_ladder.py OUT.mid
"""
import struct
import sys

FIRST, LAST = 48, 95
TPQ = 480            # ticks per quarter
TEMPO_US = 500_000   # 120 BPM, so one second is 960 ticks
STEP, HOLD = 960, 864


def vlq(n):
    out = [n & 0x7F]
    n >>= 7
    while n:
        out.append(0x80 | (n & 0x7F))
        n >>= 7
    return bytes(reversed(out))


def build():
    events = [(0, b"\xff\x51\x03" + TEMPO_US.to_bytes(3, "big"))]
    for i, key in enumerate(range(FIRST, LAST + 1)):
        events.append((i * STEP, bytes([0x90, key, 100])))
        events.append((i * STEP + HOLD, bytes([0x80, key, 0])))
    events.sort(key=lambda e: e[0])
    body, now = b"", 0
    for t, data in events:
        body += vlq(t - now) + data
        now = t
    body += vlq(0) + b"\xff\x2f\x00"
    header = b"MThd" + struct.pack(">IHHH", 6, 0, 1, TPQ)
    return header + b"MTrk" + struct.pack(">I", len(body)) + body


if __name__ == "__main__":
    with open(sys.argv[1], "wb") as f:
        f.write(build())
