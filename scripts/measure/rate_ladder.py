"""rate_ladder.py: write a MIDI file that steps one control back and forth, faster rung by rung.

Each lane is one control on LEFT (MIDI channel 1), toggled between a rest value and another value.
Each rung sends about 0.5 s of toggles at one spacing, an even number, so it ends on the rest value,
and then holds still for 250 ms: a control that is not at rest there lost its last move. One key is
held throughout. rate_read.py plays the file through the app and counts the moves in the take.

Beside the .mid it writes the plan rate_read.py reads: the key, and per rung the control, the
spacing, the start and the number of moves sent. Both files are needed. Nothing is played here.

Usage:
  python3 -I scripts/measure/rate_ladder.py ladder.mid [--plan PLAN.json] [--lanes fine,volume]
                                                       [--rungs 10,5,4,3,2,1]
The plan defaults to ladder.json beside ladder.mid.
"""
import argparse
import json
import os
import struct
import sys

# CC numbers from crates/ps3300-core/src/cc.rs. FINE 64 is its centre. The values are the ones the
# notebook toggled FINE between ("A control change every millisecond", reference/measured-response.md).
LANES = {
    "fine": {"cc": 34, "rest": 64, "other": 102, "reader": "pitch"},
    "volume": {"cc": 22, "rest": 64, "other": 32, "reader": "level"},
}
RUNGS = (10, 5, 4, 3, 2, 1)  # ms between messages
KEY, FOOTAGE = 84, "ft2"     # about 2093 Hz, so a cycle, the reader's grain, is 0.48 ms
NOTE_ON_MS = 500
FIRST_RUNG_MS = 1000
RUNG_MS = 500
REST_MS = 250
MAX_GAP_MS = 100             # leaves 4 moves in a rung


def ladder(lanes, rungs):
    """The plan and the events, as (ms, message bytes) in time order."""
    if not lanes or not rungs:
        raise ValueError("a ladder needs at least one lane and one rung")
    for name in lanes:
        if name not in LANES:
            raise ValueError(f"no lane {name!r}: choose from {', '.join(LANES)}")
    for gap in rungs:
        if not 1 <= gap <= MAX_GAP_MS:
            raise ValueError(f"a rung of {gap} ms is outside 1 to {MAX_GAP_MS}")
    if len(set(lanes)) != len(lanes) or len(set(rungs)) != len(rungs):
        raise ValueError("a lane or a rung is named twice")
    events = [(0, bytes([0xB0, LANES[n]["cc"], LANES[n]["rest"]])) for n in lanes]
    plan, t = [], FIRST_RUNG_MS
    for name in lanes:
        lane = LANES[name]
        for gap in sorted(rungs, reverse=True):  # slowest first: a control heard there answers at all
            sent = RUNG_MS // gap // 2 * 2
            for k in range(sent):
                value = lane["rest"] if k % 2 else lane["other"]
                events.append((t + k * gap, bytes([0xB0, lane["cc"], value])))
            plan.append({"lane": name, **lane, "gap_ms": gap, "start_ms": t, "sent": sent})
            t += sent * gap + REST_MS
    events += [(NOTE_ON_MS, bytes([0x90, KEY, 100])), (t, bytes([0x80, KEY, 0]))]
    events.sort(key=lambda e: e[0])
    return {"key": KEY, "footage": FOOTAGE, "note_on_ms": NOTE_ON_MS, "end_ms": t, "rungs": plan}, events


def vlq(n):
    """A MIDI variable-length number: 7 bits a byte, the top bit set on all but the last."""
    out = [n & 0x7F]
    while n := n >> 7:
        out.append(n & 0x7F | 0x80)
    return bytes(reversed(out))


def midi_file(events):
    """A format 1 file, a tempo track and one track of events, in which one tick is 1 ms."""
    def chunk(tag, body):
        return tag + struct.pack(">I", len(body)) + body

    track, at = b"", 0
    for when, message in events:
        track += vlq(when - at) + message
        at = when
    end = b"\x00\xff\x2f\x00"
    tempo = b"\x00\xff\x51\x03" + (500_000).to_bytes(3, "big")  # 0.5 s a quarter, 500 ticks a quarter
    return chunk(b"MThd", struct.pack(">HHH", 1, 2, 500)) + chunk(b"MTrk", tempo + end) + chunk(b"MTrk", track + end)


def main(argv=None):
    ap = argparse.ArgumentParser(description="Write a rate ladder as a MIDI file and its plan. Plays nothing.")
    ap.add_argument("mid", help="the MIDI file to write")
    ap.add_argument("--plan", help="the plan to write (default: the MIDI file's name with .json)")
    ap.add_argument("--lanes", default=",".join(LANES), help=f"from {','.join(LANES)}, in playing order")
    ap.add_argument("--rungs", default=",".join(map(str, RUNGS)), help="whole ms between messages; played slowest first")
    a = ap.parse_args(argv)
    try:
        plan, events = ladder(a.lanes.split(","), [int(r) for r in a.rungs.split(",")])
    except ValueError as e:
        ap.error(str(e))
    plan_path = a.plan or os.path.splitext(a.mid)[0] + ".json"
    if os.path.abspath(plan_path) == os.path.abspath(a.mid):
        ap.error("the plan and the MIDI file need different names")
    with open(a.mid, "wb") as f:
        f.write(midi_file(events))
    with open(plan_path, "w") as f:
        json.dump(plan, f, indent=1)
    ccs = sum(1 for _, m in events if m[0] == 0xB0)
    print(f"{a.mid}: {ccs} control changes over {plan['end_ms'] / 1000:.1f} s; plan in {plan_path}")


if __name__ == "__main__":
    sys.exit(main())
