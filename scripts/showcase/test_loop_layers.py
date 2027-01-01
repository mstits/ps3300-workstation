"""Offline tests for the loop clip. No synth and no workstation.

    python3 -I scripts/showcase/test_loop_layers.py
"""
import os
import sys
import unittest
import unittest.mock

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import loop_layers as r  # noqa: E402

LATE_S = 0.05                 # how late a press may be and still fall between the parts


def spans(part):
    """(first note-on, last note-off) of a part, in seconds from the clip's first call."""
    on = [r.START_S + (bar * r.BAR_MS + s * r.SIXTEENTH_MS) / 1000 for _, bar, s, _, _ in part]
    off = [a + long * r.SIXTEENTH_MS * r.SOUNDS_FOR / 1000 for a, (_, _, _, long, _) in zip(on, part)]
    return min(on), max(off)


class Layers(unittest.TestCase):
    def setUp(self):
        self.at = [t for t, _, _ in r.presses()]

    def test_the_loop_is_one_bar(self):
        self.assertAlmostEqual(self.at[1] - self.at[0], r.BAR_MS / 1000)

    def test_each_part_is_played_inside_its_own_layer(self):
        # Seen failing with CHORDS starting on sixteenth 0, before ADD LAYER.
        for part, begins, ends in ((r.BASS, 0, 1), (r.CHORDS, 2, 3), (r.RUN, 4, 5)):
            first, last = spans(part)
            self.assertLessEqual(self.at[begins] + (LATE_S if begins else 0), first)
            self.assertLessEqual(last, self.at[ends])

    def test_a_late_press_does_not_catch_the_next_part(self):
        for ends, part in ((1, r.CHORDS), (3, r.RUN), (5, r.TUNE)):
            self.assertGreater(spans(part)[0], self.at[ends] + LATE_S)

    def test_the_press_that_starts_a_layer_waits_for_the_one_that_ended_the_last(self):
        for ended, begins in ((1, 2), (3, 4)):
            self.assertAlmostEqual(self.at[begins] - self.at[ended], r.PRESS_APART_S)

    def test_the_loop_stops_as_the_last_chord_is_struck(self):
        t, action, _ = r.presses()[-1]
        self.assertEqual(action, "stop")
        self.assertAlmostEqual(t, r.START_S + 4 * r.BAR_MS / 1000, delta=0.03)


class Clip(unittest.TestCase):
    def test_it_begins_and_ends_with_no_loop(self):
        calls = r.clip().calls
        self.assertEqual((calls[0].tool, calls[0].args), ("looper", {"action": "clear"}))
        self.assertEqual((calls[-1].tool, calls[-1].args), ("looper", {"action": "clear"}))

    def test_the_first_press_goes_before_the_first_note(self):
        calls = r.clip().calls
        press = next(i for i, c in enumerate(calls) if c.args.get("action") == "press")
        music = next(i for i, c in enumerate(calls) if c.tool == "play_trajectory" and not r.cp.is_glide(c.tool, c.args))
        self.assertLess(press, music)

    def test_the_calls_are_in_time_order(self):
        at = [c.at for c in r.clip().calls]
        self.assertEqual(at, sorted(at))

    def test_a_knob_moves_in_every_second(self):
        for s in range(int(r.SONG_MS / 1000)):
            a, b = 1000 * s / r.BAR_MS, 1000 * (s + 1) / r.BAR_MS
            self.assertTrue(any(abs(r.at(line, a) - r.at(line, x)) > 0.03 for line in r.MOVES.values() for x in (b, (a + b) / 2)), f"second {s}")

    def test_a_panel_strikes_no_key_it_still_holds(self):
        held = set()
        for e in r.notes():
            keys = {(e["panel"], k) for k in e["notes"]}
            if e["action"] == "hold":
                self.assertFalse(held & keys)
                held |= keys
            else:
                held -= keys
        self.assertFalse(held)

    def test_it_always_records(self):
        # The layers are in the recording's loop.wav and nowhere else.
        for argv, named in (([], None), (["--name", "mine"], "mine")):
            with unittest.mock.patch.object(r.cp, "main") as main:
                r.main(argv)
            given = main.call_args.args[1]
            self.assertEqual(given[-2], "--name")
            self.assertTrue(given[-1] == named or (named is None and given[-1].startswith("loop_layers_")))


if __name__ == "__main__":
    unittest.main()
