"""Offline tests for rate_ladder.py: the MIDI file is parsed back and checked against the plan.

    python3 -I scripts/measure/test_rate_ladder.py
"""
import contextlib
import io
import json
import os
import struct
import sys
import tempfile
import unittest

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import rate_ladder as rl  # noqa: E402


def parse(data):
    """(ticks a quarter, us a quarter, [(tick, message)]) of a file midi_file wrote."""
    assert data[:4] == b"MThd"
    size, fmt, tracks, division = struct.unpack(">IHHH", data[4:14])
    assert (size, fmt, tracks) == (6, 1, 2)
    pos, tempo, events = 14, None, []
    for _ in range(tracks):
        assert data[pos:pos + 4] == b"MTrk"
        end = pos + 8 + struct.unpack(">I", data[pos + 4:pos + 8])[0]
        pos, tick, closed = pos + 8, 0, False
        while pos < end:
            delta = 0
            while True:
                byte = data[pos]
                pos += 1
                delta = delta << 7 | byte & 0x7F
                if byte < 0x80:
                    break
            tick += delta
            if data[pos] == 0xFF:
                kind, n = data[pos + 1], data[pos + 2]
                if kind == 0x51:
                    tempo = int.from_bytes(data[pos + 3:pos + 3 + n], "big")
                closed = kind == 0x2F
                pos += 3 + n
            else:
                events.append((tick, data[pos:pos + 3]))
                pos += 3
        assert closed and pos == end
    assert pos == len(data)
    return division, tempo, events


class Ladder(unittest.TestCase):
    def test_the_file_holds_what_the_plan_says(self):
        plan, events = rl.ladder(["fine", "volume"], [10, 5, 4, 3, 2, 1])
        division, tempo, got = parse(rl.midi_file(events))
        self.assertEqual(tempo / division, 1000)  # us a tick
        self.assertEqual(got, events)
        for r in plan["rungs"]:
            end = r["start_ms"] + r["sent"] * r["gap_ms"]
            moves = [(t, m[2]) for t, m in got if m[:2] == bytes([0xB0, r["cc"]]) and r["start_ms"] <= t < end]
            self.assertEqual([t for t, _ in moves], list(range(r["start_ms"], end, r["gap_ms"])))
            self.assertEqual({v for _, v in moves[::2]}, {r["other"]})
            self.assertEqual({v for _, v in moves[1::2]}, {r["rest"]})
            self.assertEqual(moves[-1][1], r["rest"])
            self.assertFalse([t for t, m in got if m[0] == 0xB0 and end <= t < end + rl.REST_MS])
        self.assertEqual([m.hex() for _, m in got if m[0] != 0xB0], ["905464", "805400"])

    def test_the_default_ladder_is_the_one_in_the_blueprint(self):
        # docs/hyper-modulation.md, section 1.4: 2,382 control changes, 10.0 s, 10 in a 10 ms span.
        plan, events = rl.ladder(list(rl.LANES), rl.RUNGS)
        times = [t for t, m in events if m[0] == 0xB0]
        self.assertEqual((len(times), plan["end_ms"]), (2382, 9988))
        self.assertEqual(max(sum(a <= t < a + 10 for t in times if t) for a in range(1000, 10000)), 10)

    def test_lanes_and_rungs_are_chosen_and_play_slowest_first(self):
        plan, events = rl.ladder(["volume"], [1, 20, 3])
        self.assertEqual([(r["lane"], r["gap_ms"]) for r in plan["rungs"]], [("volume", 20), ("volume", 3), ("volume", 1)])
        self.assertEqual({m[1] for _, m in events if m[0] == 0xB0}, {22})

    def test_a_bad_choice_is_refused(self):
        for lanes, rungs in (([], [1]), (["fine"], []), (["cutoff"], [1]), (["fine"], [0]), (["fine"], [101]),
                             (["fine", "fine"], [1]), (["fine"], [2, 2])):
            with self.subTest(lanes=lanes, rungs=rungs), self.assertRaises(ValueError):
                rl.ladder(lanes, rungs)

    def test_the_command_writes_both_files(self):
        with tempfile.TemporaryDirectory() as d, contextlib.redirect_stdout(io.StringIO()) as out:
            mid = os.path.join(d, "a.mid")
            rl.main([mid, "--lanes", "fine", "--rungs", "2,5"])
            with open(os.path.join(d, "a.json")) as f:
                plan = json.load(f)
            with open(mid, "rb") as f:
                _, _, events = parse(f.read())
            self.assertEqual([r["gap_ms"] for r in plan["rungs"]], [5, 2])
            self.assertEqual(sum(m[0] == 0xB0 for _, m in events), 1 + sum(r["sent"] for r in plan["rungs"]))
            self.assertIn("351 control changes", out.getvalue())
            with contextlib.redirect_stderr(io.StringIO()), self.assertRaises(SystemExit):
                rl.main([mid, "--plan", mid])


if __name__ == "__main__":
    unittest.main()
