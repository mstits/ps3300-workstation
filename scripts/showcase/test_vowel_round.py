"""Offline tests for the vowel round. No synth and no workstation.

    python3 -I scripts/showcase/test_vowel_round.py
"""
import os
import sys
import unittest

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import vowel_round as r  # noqa: E402

FIELDS = [(f"panel_{p}", f"reso_{b}") for p in (1, 2, 3) for b in (1, 2, 3)]


def as_the_app_plays_it(frames, part, field, ms):
    """The value of one control at `ms`: a keyframe that leaves it out holds the value before, and
    values are joined by straight lines (crates/ps3300-core/src/trajectory.rs, resolve_on and sample)."""
    held, points = None, []
    for f in frames:
        held = f["patch_target"].get(part, {}).get(field, held)
        points.append((f["time_norm"] * r.SONG_MS, held))
    return r.at(points, ms)


class Tune(unittest.TestCase):
    def test_each_line_is_two_bars_of_six_eighths(self):
        for line in r.LINES:
            self.assertEqual(sum(note[2] for note in line), 12)

    def test_the_others_sing_what_left_sang_a_line_later_and_an_octave_up(self):
        left = r.sung(0)
        for i in (1, 2):
            mine = r.sung(i)[:-1]
            for (start, end, key, vowel, _, _), theirs in zip(mine, left):
                self.assertAlmostEqual(start - i * r.LINE_MS, theirs[0])
                self.assertAlmostEqual(end - i * r.LINE_MS, theirs[1])
                self.assertEqual((key - 12 * i, vowel), (theirs[2], theirs[3]))

    def test_all_three_end_together_on_a_d_major_chord(self):
        last = [r.sung(i)[-1] for i in range(3)]
        self.assertEqual({round(n[0], 6) for n in last}, {4 * r.LINE_MS})
        self.assertEqual([n[2] % 12 for n in last], [2, 6, 9])

    def test_every_key_is_on_the_keyboard_and_let_go_before_it_is_struck_again(self):
        for i in range(3):
            notes = r.sung(i)
            for a, b in zip(notes, notes[1:]):
                self.assertLess(a[1], b[0])
            self.assertTrue(all(48 <= n[2] <= 96 for n in notes))


class Mouths(unittest.TestCase):
    def test_each_vowel_is_in_place_when_its_note_starts(self):
        frames = r.keyframes()
        for i, who in enumerate(r.SINGERS):
            for start, end, _, vowel, into, syllable in r.sung(i):
                for when, v in ((start, vowel), (end, into or vowel)):
                    for b in (1, 2, 3):
                        got = as_the_app_plays_it(frames, f"panel_{i + 1}", f"reso_{b}", when)
                        self.assertAlmostEqual(got, r.bands(v, who["throat"])[b - 1], delta=0.004, msg=f"singer {i} {syllable} at {when:.0f} ms")

    def test_a_long_vowel_turns_at_an_even_rate_whatever_the_others_do(self):
        # Seen failing with keyframes() writing a field only at its own corners: a knob on its way
        # somewhere then stood still at every other singer's keyframe.
        frames = r.keyframes()
        for i in range(3):
            for field, line in r.movement(i).items():
                for ms in range(0, int(r.SONG_MS), 25):
                    self.assertAlmostEqual(as_the_app_plays_it(frames, f"panel_{i + 1}", field, ms), r.at(line, ms), delta=0.004,
                                           msg=f"singer {i} {field} at {ms} ms")

    def test_a_resonator_moves_in_every_second(self):
        frames = r.keyframes()
        for s in range(int(r.SONG_MS / 1000)):
            moved = max(abs(as_the_app_plays_it(frames, *f, 1000 * s + a) - as_the_app_plays_it(frames, *f, 1000 * s + a + 250))
                        for f in FIELDS for a in (0, 250, 500, 750))
            self.assertGreater(moved, 0.05, f"second {s}")

    def test_the_speaker_saver_has_nothing_to_do(self):
        self.assertLess(r.VOICE["peak"], 0.75)
        self.assertTrue(all(who["volume"] <= 0.69 for who in r.SINGERS))


class Clip(unittest.TestCase):
    def test_a_panel_is_switched_on_just_before_its_first_note(self):
        for i in range(3):
            on = [f["time_norm"] * r.SONG_MS for f in r.keyframes() if f["patch_target"].get("mixer", {}).get(f"ch{i + 1}_on")]
            self.assertEqual(len(on), 1)
            self.assertLessEqual(on[0], r.sung(i)[0][0])
            self.assertGreater(on[0], r.sung(i)[0][0] - 50)

    def test_the_sound_is_at_most_twelve_seconds(self):
        self.assertLessEqual(r.SONG_MS, 12000)
        self.assertEqual([c.tool for c in r.clip().calls],
                         ["play_trajectory", "apply_semantic_patch", "play_trajectory", "set_microtuning", "play_trajectory"])


if __name__ == "__main__":
    unittest.main()
