"""Offline tests for the clip of three requests and three undos. No synth and no workstation.

    python3 -I scripts/showcase/test_ask_watch_undo.py
"""
import os
import sys
import unittest

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import ask_watch_undo as r  # noqa: E402


def fields(patch):
    """Every (panel, control) a patch names, with its value."""
    out = {}
    for part, controls in patch.items():
        for p in ("panel_1", "panel_2", "panel_3") if part == "all_panels" else (part,):
            out.update({(p, c): v for c, v in controls.items()})
    return out


class Requests(unittest.TestCase):
    def setUp(self):
        self.calls = r.clip().calls
        self.asked = [c for c in self.calls if c.tool == "apply_semantic_patch"][1:]
        self.undone = [c for c in self.calls if c.tool == "undo_or_redo"]

    def test_the_tune_moves_no_knob(self):
        # What moves on the panel is then only what was asked for.
        self.assertEqual(r.trajectory()["keyframes"], [{"time_norm": 0.0}])

    def test_there_is_an_undo_for_each_request_after_the_last_one(self):
        # Seen failing with one undo left out of clip().
        self.assertEqual(len(self.undone), len(self.asked))
        self.assertGreater(self.undone[0].at, self.asked[-1].at)
        self.assertTrue(all(c.args == {"direction": "undo"} for c in self.undone))

    def test_each_request_comes_on_a_bar_line(self):
        for n, c in enumerate(self.asked):
            self.assertAlmostEqual(c.at, r.START_S + (n + 1) * r.BAR_MS / 1000, places=3)

    def test_each_request_changes_what_no_other_does(self):
        seen = set()
        for _, _, patch in r.REQUESTS:
            named = set(fields(patch))
            self.assertFalse(seen & named)
            seen |= named

    def test_each_request_moves_a_control_away_from_the_start(self):
        start = fields(r.START)
        for name, _, patch in r.REQUESTS:
            for control, v in fields(patch).items():
                self.assertNotEqual(start[control], v, f"{name}: {control}")

    def test_the_undos_end_while_the_last_chord_sounds(self):
        self.assertLess(self.undone[-1].at + 0.8, r.START_S + r.SONG_MS / 1000)

    def test_the_last_undo_falls_in_the_last_second(self):
        # Seen failing with UNDO_APART_S at 0.6: the panel then stood still for the last 1.3 s.
        self.assertGreater(self.undone[-1].at, r.START_S + r.SONG_MS / 1000 - 1.0)

    def test_the_speaker_saver_has_nothing_to_do(self):
        sound = fields(r.START)
        for _, _, patch in r.REQUESTS:
            sound.update(fields(patch))
            for p in ("panel_1", "panel_2", "panel_3"):
                self.assertFalse(sound[p, "peak"] > 0.75 and sound[p, "reso_intensity"] > 0.75)


class Waltz(unittest.TestCase):
    def test_no_key_is_struck_while_it_is_held(self):
        held = set()
        for e in r.trajectory()["audition_notes"]:
            if e["action"] == "hold":
                self.assertFalse(held & set(e["notes"]), e)
                held |= set(e["notes"])
            else:
                held -= set(e["notes"])
        self.assertFalse(held)

    def test_ten_seconds_on_the_keyboard(self):
        self.assertAlmostEqual(r.SONG_MS, 10000)
        self.assertTrue(all(48 <= k <= 96 for _, _, keys in r.notes() for k in keys))


if __name__ == "__main__":
    unittest.main()
