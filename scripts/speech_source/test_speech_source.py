"""Offline tests for speech_source: the reader of scores, the bytes, and what the sound measures.

    python3 -IB scripts/speech_source/test_speech_source.py

The formants and the pitch are read by the planner's own analysis (scripts/measure/planned_speech),
which shares no code with the program that made the sound. No recording, no network, no synth.
"""
import hashlib
import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

import numpy as np

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
sys.path.insert(0, str(HERE.parent / "measure"))
from planned_speech import plan  # noqa: E402
from planned_speech.analysis import HOP_S, VOICED, formant_candidates, front_end, track_formants  # noqa: E402
from speech_source import phrases, score, sounds, voice  # noqa: E402

SCORES = sorted((HERE / "scores").glob("*.score"))
# The tune of row-sung.score, copied from the print it names and not from the score: (note, its first
# eighth, eighths), one for each syllable. The print is in D and this in A. A bar is six eighths.
TUNE = [("A2", 0, 3), ("A2", 3, 3), ("A2", 6, 2), ("B2", 8, 1), ("C#3", 9, 3),
        ("C#3", 12, 2), ("C#3", 14, 1), ("C#3", 15, 2), ("D3", 17, 1), ("E3", 18, 6),
        *[("A3", 24 + i, 1) for i in range(3)], *[("E3", 27 + i, 1) for i in range(3)],
        *[("C#3", 30 + i, 1) for i in range(3)], *[("A2", 33 + i, 1) for i in range(3)],
        ("E3", 36, 2), ("D3", 38, 1), ("C#3", 39, 2), ("B2", 41, 1), ("A2", 42, 6)]


def level_db(samples):
    """Mean-square level, dB, with digital silence at -200."""
    return 10.0 * np.log10(np.mean(samples ** 2) + 1e-20)


def part(samples, first_ms, last_ms):
    """The samples between two times."""
    return samples[int(first_ms * voice.PER_MS):int(last_ms * voice.PER_MS)]


def steady(name, hz=100):
    """One vowel held for 400 ms."""
    return voice.render(score.parse(f"rest 40\n{name} 400 {hz}\nrest 40"))


class Scores(unittest.TestCase):
    def test_a_star_takes_what_is_left_before_the_beat(self):
        read = score.parse("beat 500\nstart 200\nrest *\nr 80 A2\nat 0\now * A2\nr 90\nat 1+1/2\niy 100 118")
        self.assertEqual([(s.name, s.start_ms, s.ms) for s in read.sounds],
                         [("rest", 0, 120), ("r", 120, 80), ("ow", 200, 660), ("r", 860, 90), ("iy", 950, 100)])

    def test_a_pitch_is_a_note_with_cents_or_hz(self):
        self.assertAlmostEqual(score.hertz("A3"), 220.0)
        self.assertAlmostEqual(score.hertz("C#3"), 138.591, places=3)
        self.assertAlmostEqual(score.hertz("Bb2+100"), score.hertz("B2"))
        self.assertAlmostEqual(score.hertz("118.5"), 118.5)

    def test_a_line_that_cannot_be_read_is_named(self):
        for text, why in [("ax 50 118\nzz 40", "line 2: there is no sound 'zz'"),
                          ("ax fifty 118", "line 1: 'fifty' is no length"),
                          ("ax 50 H2", "line 1: 'H2' is no pitch"),
                          ("ax 50 20", "line 1: 20 is 20 Hz"),
                          ("ax 50", "no sound has a pitch"),
                          ("ax * 118", "ax \\* has no \"at\" line"),
                          ("beat 100\nax 50 118\nat 1", "line 3: the sounds before this beat are 50 ms short"),
                          ("beat 100\nax * 118\nb 120\nat 1", "last 20 ms too long"),
                          ("at 1", "needs a \"beat\" line")]:
            with self.subTest(text=text), self.assertRaisesRegex(score.ScoreError, why):
                score.parse(text)


class Files(unittest.TestCase):
    def test_the_same_score_gives_the_same_bytes_in_another_process(self):
        with tempfile.TemporaryDirectory() as folder:
            made = subprocess.run([sys.executable, "-IB", str(HERE), *map(str, SCORES), "--out", folder],
                                  capture_output=True, text=True, check=True)
            self.assertEqual(len(made.stdout.splitlines()), len(SCORES))
            for path in SCORES:
                again = voice.wav_bytes(voice.render(score.read(path)))
                there = (Path(folder) / f"{path.stem}.wav").read_bytes()
                self.assertEqual(hashlib.sha256(again).hexdigest(), hashlib.sha256(there).hexdigest(), path.stem)

    def test_another_seed_changes_the_noise_and_not_the_voice(self):
        text = "seed {}\nrest 20\ns 100 118\naa 200\nrest 20"
        one, two = (voice.render(score.parse(text.format(seed))) for seed in (1, 2))
        self.assertGreater(np.max(np.abs(part(one, 40, 100) - part(two, 40, 100))), 0.01)
        self.assertLess(np.max(np.abs(part(one, 150, 300) - part(two, 150, 300))), 1e-9)

    def test_every_score_peaks_at_3_db_under_full_scale_and_starts_and_ends_silent(self):
        for path in SCORES:
            samples = voice.render(score.read(path))
            with self.subTest(path.stem):
                self.assertAlmostEqual(20 * np.log10(np.max(np.abs(samples))), -3.0, places=6)
                self.assertTrue(not part(samples, 0, 40).any() and not samples[-480:].any())
                # A click would show as a step no harmonic could make.
                self.assertLess(np.max(np.abs(np.diff(samples))), 0.25)
                self.assertLess(abs(np.mean(samples)), 1e-3)


class Vowels(unittest.TestCase):
    def test_each_vowel_measures_within_8_percent_of_its_table(self):
        off = []
        for name, (table, _) in {**sounds.VOWELS, **sounds.SCHWA}.items():
            formants = track_formants(formant_candidates(steady(name), voice.RATE))[12:36]
            measured = np.nanmedian(formants, axis=0)
            for k in range(3):
                if not abs(measured[k] / table[k] - 1.0) <= 0.08:
                    off.append(f"{name} F{k + 1} reads {measured[k]:.0f} Hz, table {table[k]}")
        self.assertEqual(off, [])

    def test_a_gliding_vowel_starts_and_ends_where_the_table_says(self):
        off = []
        for name, (first, last, _) in sounds.GLIDES.items():
            formants = track_formants(formant_candidates(steady(name), voice.RATE))
            # The vowel sounds from 40 to 440 ms. It stays at its start until 180 ms.
            for end, table, frames in (("start", first, formants[7:15]), ("end", last, formants[41:44])):
                measured = np.nanmedian(frames, axis=0)
                for k in range(3):
                    if not abs(measured[k] / table[k] - 1.0) <= 0.08:
                        off.append(f"{name} {end} F{k + 1} reads {measured[k]:.0f} Hz, table {table[k]}")
        self.assertEqual(off, [])

    def test_no_harmonic_goes_over_the_top(self):
        # The mouth's resonances leave next to nothing up there. Here it lets every tone through
        # alike, so that the limit on the harmonics is what stops them. The pitch rises an octave, which
        # takes harmonics that start under the limit far over it: they must have faded out on the way.
        with mock.patch.object(voice, "mouth", lambda hz, *_: np.ones(hz.shape, complex)):
            samples = steady("iy", "110>220")
        spectrum = np.abs(np.fft.rfft(samples * np.blackman(len(samples))))
        hz = np.fft.rfftfreq(len(samples), 1.0 / voice.RATE)
        self.assertLess(20 * np.log10(spectrum[hz > 11000].max() / spectrum.max()), -120.0)

    def test_a_strong_vowel_is_brighter_than_a_weak_one(self):
        def slope(mark):
            """How far 2 to 4 kHz stands under 100 to 1000 Hz, dB."""
            samples = voice.render(score.parse(f"ah 400 110 {mark}"))
            power = np.abs(np.fft.rfft(samples)) ** 2
            hz = np.fft.rfftfreq(len(samples), 1.0 / voice.RATE)
            return 10 * np.log10(power[(hz > 2000) & (hz < 4000)].sum() / power[(hz > 100) & (hz < 1000)].sum())
        self.assertGreater(slope("strong") - slope("weak"), 4.0)


class Consonants(unittest.TestCase):
    def test_b_d_and_g_have_their_own_rows_of_the_table(self):
        # Table III: F1, F2, F3 and their bandwidths, copied from the paper and not from sounds.py.
        rows = {"b": ((200, 1100, 2150), (60, 110, 130)),
                "d": ((200, 1600, 2600), (60, 100, 170)),
                "g": ((200, 1990, 2850), (60, 150, 280))}
        for name, (formants, widths) in rows.items():
            for form in (name, name + "-", name + "_"):
                stop = sounds.STOPS[form]
                with self.subTest(form):
                    self.assertEqual((stop["locus"], stop["widths"]), (formants, widths))

    def test_a_stop_has_its_gap_and_then_its_burst(self):
        for name in ("p", "t", "k", "p-", "t-", "k-"):
            samples = voice.render(score.parse(f"rest 20\naa 200 118\n{name} 140\naa 200\nrest 20"))
            sound = score.Sound(name, 220.0, 140.0, None, 0, 0.0)
            opens = sound.end_ms - voice.release_ms(sound)
            vowel = level_db(part(samples, 80, 180))
            with self.subTest(name):
                gap = level_db(part(samples, 232, opens - 2))
                burst = level_db(part(samples, opens, opens + 10))
                self.assertLess(gap - vowel, -60.0, "the gap is not silent")
                self.assertGreater(burst - vowel, -30.0, "no burst")

    def test_a_voiced_stop_hums_low_through_its_gap(self):
        samples = voice.render(score.parse("aa 200 118\nb 80\naa 200"))
        hum = part(samples, 212, 252)
        self.assertTrue(-35.0 < level_db(hum) - level_db(part(samples, 80, 180)) < -12.0)
        power = np.abs(np.fft.rfft(hum * np.hanning(len(hum)), 9600)) ** 2
        self.assertGreater(power[:60].sum() / power.sum(), 0.99)      # under 300 Hz

    def test_a_voiced_stop_hums_up_to_its_burst(self):
        for name in ("b", "d", "g"):
            samples = voice.render(score.parse(f"aa 200 118\n{name} 90\naa 200"))
            opens = 290.0 - voice.release_ms(score.Sound(name, 200.0, 90.0, None, 0, 0.0))
            hum = level_db(part(samples, opens - 8, opens - 5)) - level_db(part(samples, 80, 180))
            with self.subTest(name):
                self.assertGreater(hum, -40.0, "the hum stops before the burst")

    def test_a_voiced_stop_hums_after_a_voiced_hiss_and_not_after_another(self):
        for name in ("b", "d", "g"):
            for hiss, hums in (("z", True), ("v", True), ("dh", True), ("s", False)):
                samples = voice.render(score.parse(f"aa 200 118\n{hiss} 100\n{name} 90\naa 200"))
                # The mouth is shut from 300 ms to the burst, 16 ms before 390 at the earliest.
                hum = level_db(part(samples, 315, 355)) - level_db(part(samples, 80, 180))
                with self.subTest(f"{name} after {hiss}"):
                    if hums:
                        self.assertTrue(-35.0 < hum < -12.0, f"the hum is at {hum:.1f} dB")
                    else:
                        self.assertLess(hum, -60.0, "a hum with no voice before it")

    def test_each_hiss_has_its_energy_in_its_own_band(self):
        def middle(name):
            """The frequency half of a hiss's power lies under, Hz."""
            samples = part(voice.render(score.parse(f"{name} 300 118\nrest 10")), 50, 250)
            power = np.cumsum(np.abs(np.fft.rfft(samples)) ** 2)
            return np.searchsorted(power, power[-1] / 2) * voice.RATE / len(samples)
        self.assertTrue(5000 < middle("s") < 8000, middle("s"))
        self.assertTrue(2800 < middle("sh") < 4500, middle("sh"))
        self.assertGreater(middle("s") - middle("sh"), 1500)


class Planned(unittest.TestCase):
    def test_the_planner_tracks_the_third_formant_the_score_asks_for(self):
        # The planner looks for a third formant up to 3800 Hz, and takes a fourth it finds there for it.
        written = score.read(HERE / "scores" / "wash-cup.score")
        planned = plan.plan_clip(voice.render(written), voice.RATE)
        asked, _ = voice.formant_tracks(written, np.arange(planned.frames) * 1000.0 * HOP_S)
        off = []
        for sound in written.sounds:
            if sound.name in voice.VOWELS or sound.name in ("w", "y", "r", "l"):
                # A frame reads 25 ms of sound, so the first and last of each belong to its neighbours too.
                for i in range(int(np.ceil(sound.start_ms / 10)) + 1, int(sound.end_ms / 10) - 1):
                    if planned.classes[i] == VOICED:
                        off.append(not abs(planned.tracks.formants[i, 2] / asked[i, 2] - 1.0) <= 0.15)
        self.assertGreater(len(off), 50)
        self.assertLess(np.mean(off), 0.25, "the share of frames whose third formant is over 15 percent off")


class Carried(unittest.TestCase):
    """phrases.py --check plans the phrases again, which takes minutes. These stop at the recording."""

    @classmethod
    def setUpClass(cls):
        cls.kept = json.loads((HERE / "recordings.json").read_text(encoding="utf-8"))

    def unlike(self, name, data):
        """How a WAV differs from the recording the phrase `name` was planned from, or nothing."""
        now, then = phrases.kept(data), self.kept[name]
        if now["length"] != then["length"]:
            return f"it is {now['length']} samples long and was {then['length']}"
        off = np.abs(np.subtract(now["sums"], then["sums"]))
        # Not its sha256: see BLOCK.
        moved = off > phrases.SLACK
        return f"{moved.sum()} of {len(off)} blocks moved, by up to {off.max()}" if moved.any() else None

    def test_each_phrase_of_the_app_names_the_score_and_the_recording_it_was_made_from(self):
        self.assertEqual(list(self.kept), list(phrases.SCORES))
        for name, file in phrases.SCORES.items():
            written, data = phrases.recording(name)
            carried = json.loads((phrases.CARRIED / f"{name}.phrase.json").read_text(encoding="utf-8"))
            with self.subTest(name):
                self.assertEqual(carried["says"], written.says)
                source = phrases.made_by(HERE / "scores" / file, written.seed, self.kept[name]["sha256"])
                self.assertEqual(carried["made_by"], source)
                self.assertIsNone(self.unlike(name, data))

    def test_a_recording_is_known_by_its_sound_and_not_by_its_last_bits(self):
        name = "Wash the cup"
        written, data = phrases.recording(name)
        # Another machine's arithmetic, much overdone: one sample in a hundred is a step of 16 bits off.
        dice = np.random.default_rng(1)
        count = len(data) // 2 - 22
        steps = dice.choice([-1, 1], count) * (dice.random(count) < 0.01)
        other = voice.wav_bytes(voice.render(written) + steps / 32767.0)
        self.assertNotEqual(hashlib.sha256(other).hexdigest(), hashlib.sha256(data).hexdigest())
        self.assertIsNone(self.unlike(name, other))
        # Any one sound a tenth of a dB louder is another recording, and so is another seed. The "p" of
        # "cup" never opens, so it is as silent as a rest.
        for i, sound in enumerate(written.sounds):
            if sound.name not in (sounds.REST, "p_"):
                sound.level_db += 0.1
                with self.subTest(f"sound {i}, {sound.name}"):
                    self.assertIsNotNone(self.unlike(name, voice.wav_bytes(voice.render(written))))
                sound.level_db -= 0.1
        written.seed += 1
        self.assertIsNotNone(self.unlike(name, voice.wav_bytes(voice.render(written))))


class Rhyme(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.score = score.read(HERE / "scores" / "row-sung.score")
        cls.samples = voice.render(cls.score)
        cls.pitch = front_end(cls.samples, voice.RATE).f0

    def test_every_note_measures_within_30_cents(self):
        eighth, start = 225.0, 200.0
        off = []
        for note, first, length in TUNE:
            a, b = start + first * eighth, start + (first + length) * eighth
            # The vowel starts on the beat. The next syllable's consonants take the end of the note,
            # and with them comes its pitch.
            frames = self.pitch[int((a + 30) / 10):int((b - 100) / 10)]
            hz = np.nanmedian(frames) if np.isfinite(frames).any() else np.nan
            cents = 1200 * np.log2(hz / score.hertz(note))
            if not abs(cents) <= 30.0:
                off.append(f"{note} at eighth {first} is {cents:+.0f} cents off")
        self.assertEqual(off, [])

    def test_the_verse_lasts_10_to_12_seconds_and_keeps_inside_the_tune_knobs(self):
        self.assertTrue(10.0 <= self.score.ms / 1000 <= 12.0, self.score.ms)
        heard = self.pitch[np.isfinite(self.pitch)]
        # A phrase bends 7.9 semitones either side of its key.
        self.assertLess(12 * np.log2(heard.max() / heard.min()), 2 * 7.9)


if __name__ == "__main__":
    unittest.main()
