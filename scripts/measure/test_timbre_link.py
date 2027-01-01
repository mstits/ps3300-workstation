import unittest
from pathlib import Path
import tempfile
import numpy as np

from afterimage import PAIRS, TRAIN, TEST, decode, interference, memory, score_plan
from timbre_link import distinct, listen, packet, receive, symbols, unpack


class LinkTests(unittest.TestCase):
    def test_burst_and_leakage_use_absolute_power_and_fixed_source_masks(self):
        from speech_return import burst_levels, RATE, HOP, WINDOW
        t = np.arange(RATE * 2) / RATE
        n = 1 + (len(t) - WINDOW) // HOP
        bright = np.where(np.arange(n) < 100, 4000., np.nan)
        pitch = np.where(np.arange(n-8) > 150, 160., np.nan)
        tone = np.sin(2*np.pi*4000*t)
        x = tone * np.where(t < .6, .2, .005 + t*.002)
        y = np.roll(tone * np.where(t < .6, .1, .01), 8*HOP)
        counts, a = burst_levels(x, y, bright, pitch, 8)
        self.assertEqual(counts[0], 100)
        np.testing.assert_allclose(a, [-23.01, -43.01], atol=.02)
        _, b = burst_levels(x, np.where(t < .67, y*.1, y), bright, pitch, 8)
        np.testing.assert_allclose(np.subtract(a, b), [20., 0.], atol=.02)
        with self.assertRaises(ValueError):
            burst_levels(x, y, bright, pitch * np.nan, 8)

    def test_vowel_contrast_keeps_source_windows_and_counts_reversed_motion(self):
        from contextlib import redirect_stdout
        from io import StringIO
        from unittest.mock import patch
        from scipy.io.wavfile import write
        from speech_return import main
        t = np.arange(32000) / 16000
        low, high = (np.sin(2 * np.pi * f * t) for f in (1100, 2100))
        up = t % .5 < .25
        source = np.where(up, .1 * high + .01 * low, .1 * low + .01 * high)
        reply = .02 * np.where(up, low + .5 * high, high + .5 * low)
        # Loud energy outside the middle must not select more frames.
        source[:8000] = .3 * np.sin(2 * np.pi * 4000 * t[:8000])
        with tempfile.TemporaryDirectory() as tmp:
            a, b = [str(Path(tmp) / name) for name in ("source.wav", "reply.wav")]
            write(a, 16000, source)
            write(b, 16000, np.roll(reply, 640))
            out = StringIO()
            with patch("sys.argv", ["speech_return", "--vowel-contrast", "--delay-ms", "40", a, b]), redirect_stdout(out):
                main()
            pair, delay, active, src, ret, own, corr = out.getvalue().splitlines()[1].split()
            self.assertEqual((pair, delay), ("1", "40"))
            self.assertTrue(270 < int(active) < 290)
            self.assertAlmostEqual(float(src), 40, places=1)
            self.assertAlmostEqual(float(ret), -12.04, places=1)
            self.assertAlmostEqual(float(own), 12.04, places=1)
            self.assertLess(float(corr), -.95)

    def test_speech_contrast_uses_the_references_windows_even_when_reversed(self):
        from speech_return import contrast
        x = np.tile([[-10., -20., -25.], [-20., -15., -30.]], (70, 1))
        y = np.roll(np.tile([[-22., -18., -33.], [-20., -19., -24.]], (70, 1)), 1, axis=0)
        # Changing the overall level of either signal should cancel in each ratio.
        n, rows = contrast(x, y - 12, 1)
        self.assertEqual(n, 120)
        self.assertEqual(rows, [(15., -3., -1.), (10., -10., -1.)])
        self.assertEqual(contrast(x, y, 0)[1], [(15., 3., 1.), (10., 10., 1.)])
        self.assertEqual(contrast(x, y*0, 1)[1], [(15., 0., None), (10., 0., None)])

    def test_constant_source_contrast_and_invalid_measurements(self):
        from speech_return import contrast
        x = np.full((140, 3), -10.)
        self.assertEqual(contrast(x, x, 1), (120, [(None, None, None)] * 2))
        with self.assertRaises(ValueError):
            contrast(x, x, 21)
        with self.assertRaises(ValueError):
            contrast(x, x[:-1], 5)
        x[0, 0] = np.nan
        with self.assertRaises(ValueError):
            contrast(x, x, 5)

    def test_weak_returns_require_a_sustained_gap_at_every_delay(self):
        from speech_return import weak_returns
        # Either lower band can carry the voice. Bright energy alone cannot.
        ref = np.full((120, 3), -60.)
        ref[:10, 0:2] = -14.  # together above -12 dB
        ref[20:29, 1] = -5.
        ref[50:61, 0] = -5.
        ref[75:85, 2] = -5.
        ref[90:, 1] = -5.  # last 100 ms excluded
        reply = np.full_like(ref, -60.)
        reply[:, 2] = -4.
        self.assertEqual(weak_returns(ref, reply),
                         (40, 40, [(10, 60), (260, 315), (460, 510)]))
        # One prompt or late reply splits the first run below the minimum.
        # The combined power of the two lower bands rescues the middle run.
        for offset in range(5, 12):
            one = np.full_like(ref, -60.)
            one[5, 0] = -6.
            delayed = reply.copy()
            delayed[5 + offset, 0] = -6.
            self.assertEqual(weak_returns(one, delayed), (1, 0, []), offset)
            y = reply.copy()
            y[4 + offset, 1] = -24.
            y[55 + offset, :2] = -27.
            self.assertEqual(weak_returns(ref, y)[2], [(460, 510)])
        with self.assertRaisesRegex(ValueError, "aligned"):
            weak_returns(ref, reply[:-1])
        with self.assertRaisesRegex(ValueError, "finite"):
            reply[0, 1] = np.nan
            weak_returns(ref, reply)

    def test_high_band_follows_a_shift_and_counts_quiet_or_missing_returns(self):
        import speech_return as sr
        from scipy.io.wavfile import write
        t = np.arange(24000) / 24000
        def tone(hz):
            return .2 * np.sin(2 * np.pi * hz * t)
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "high.wav"
            def features(x):
                write(path, 24000, x)
                return sr.high_band(path)
            x = features(tone(8000))
            n, seen, matched, bias = sr.high_score(x, features(tone(6000)), 0)
            self.assertEqual((n, seen, matched), (177, 177, 0))
            self.assertAlmostEqual(bias, -2000, places=1)
            self.assertEqual(sr.high_score(x, features(tone(8200) * .02), 0)[:3], (n, n, n))
            for quiet in (tone(500), tone(500) + .2 * tone(8000), t * 0):
                self.assertEqual(sr.high_score(x, features(quiet), 0), (n, 0, 0, None))
            self.assertEqual(sr.high_score(features(tone(500)), x, 0), (0, 0, 0, None))
            steps = np.where(t < .5, tone(4000), tone(8000))
            shifted = features(np.roll(steps, 1200))
            self.assertLess(sr.high_score(features(steps), shifted, 0)[2], n)
            self.assertEqual(sr.high_score(features(steps), shifted, 10)[2], n)
            with self.assertRaisesRegex(ValueError, "delay"):
                sr.high_score(x, x, 21)
            write(path, 16000, tone(4000))
            with self.assertRaisesRegex(ValueError, "24 kHz"):
                sr.high_band(path)

    def test_high_band_probe_only_changes_right_resonator_maps(self):
        import json
        root = Path(__file__).resolve().parents[2]
        original = json.loads((root / "crates/ps3300-app/src/app/stage_switch/shared_voice.json").read_text())
        probe = json.loads((root / "scripts/measure/probes/bright-air.json").read_text())
        changed = []
        for rule in original["rules"]:
            if rule["input"] == "voice_hf_centroid_hz":
                self.assertEqual(rule["target"]["panels"], [3])
                changed.append(rule["target"]["field"])
                rule["map"] = {"kind": "follow", "scale": [1.075, 1.0, .925][len(changed) - 1]}
        self.assertEqual(changed, ["reso_1", "reso_2", "reso_3"])
        for key in ("name", "description"):
            self.assertNotEqual(probe.pop(key), original.pop(key))
        self.assertEqual(probe, original)

    def test_peak_matches_count_steady_vowels_and_penalize_a_missing_or_lingering_peak(self):
        import speech_return as sr
        t = np.arange(16000) / 16000
        def tone(hz):
            return .2 * np.sin(2 * np.pi * hz * t)
        fifth, fourth = tone(1700), tone(1360)
        self.assertEqual(sr.peak_match(fifth, fifth * .1, 0), [(88, 88, 88), (0, 0, 0)])
        self.assertEqual(sr.peak_match(fifth, fourth, 0)[0], (88, 88, 0))
        self.assertEqual(sr.peak_match(fifth, np.zeros_like(t), 0)[0], (88, 0, 0))
        voice = np.where(t < .45, fifth, fourth)
        delayed = np.roll(voice, 640)
        n, heard, same = sr.peak_match(voice, delayed, 40)[0]
        self.assertGreater(n, 80)
        self.assertEqual((heard, same), (n, n))
        self.assertLess(sr.peak_match(voice, delayed, 0)[0][2], n)
        self.assertLess(sr.peak_match(voice, fifth, 40)[0][2], n - 30)

    def test_shared_peak_probe_changes_only_left_third_resonator_after_raising_center(self):
        import json
        probes = Path(__file__).parent / "probes"
        expected = json.loads((probes / "quick-speech.json").read_text())
        trial = json.loads((probes / "shared-peak.json").read_text())
        expected["setup"]["panel_2"]["scale"] = "ft4"
        left, = (r for r in expected["rules"] if r["target"] == {"field": "reso_3", "panels": [1]})
        self.assertEqual(left["input"], "voice_f1_hz")
        left.update(id="left_upper_peak", input="voice_upper_peak_hz", map={"kind": "follow", "scale": 1})
        for field in ("name", "description"):
            self.assertNotEqual(trial.pop(field), expected.pop(field))
        self.assertEqual(trial, expected)

    def test_harmonic_matches_expose_a_missing_fifth_under_a_strong_sixth(self):
        from speech_return import harmonic_match
        t = np.arange(16000) / 16000
        fifth, sixth = (.2 * np.sin(2 * np.pi * hz * t) for hz in (1500, 1800))
        voice = np.where(t < .45, fifth, sixth)
        hz = np.full(189, 300.)
        mid, (odd, match_odd), (even, match_even) = harmonic_match(voice, sixth, hz, 0)
        self.assertGreater(odd, 35)
        self.assertGreater(even, 35)
        self.assertEqual((match_odd, match_even), (0, even))
        delayed = np.pad(voice, (640, 16000))
        self.assertEqual(harmonic_match(voice, delayed, hz, 40), (mid, (odd, odd), (even, even)))
        self.assertEqual(harmonic_match(voice, voice*0., hz, 0), (mid, (odd, 0), (even, 0)))
        self.assertLess(harmonic_match(voice, delayed, hz, 0)[2][1], even)

    def test_harmonic_matches_use_the_pitch_at_the_peak_center_and_reject_ambiguous_parity(self):
        from speech_return import harmonic_match
        t = np.arange(16000) / 16000
        voice = .2 * np.sin(2 * np.pi * 1500 * t)
        hz = np.full(189, np.nan)
        # First two peak windows precede the first pitch centre at 30 ms.
        # Only 35 ms qualifies. 40 ms falls halfway between peak windows.
        hz[1:3] = [300., 250.]
        self.assertEqual(harmonic_match(voice, voice, hz, 0), (5., (1, 1), (0, 0)))
        hz[:] = 125.
        self.assertEqual(harmonic_match(voice, voice, hz, 0), (12., (0, 0), (0, 0)))
        hz[:] = 1500 / 5.5
        self.assertEqual(harmonic_match(voice, voice, hz, 0)[1:], ((0, 0), (0, 0)))
        hz[:] = np.nan
        self.assertEqual(harmonic_match(voice, voice, hz, 0), (None, (0, 0), (0, 0)))
        with self.assertRaises(ValueError):
            harmonic_match(voice, voice, hz[:50], 0)
        with self.assertRaises(ValueError):
            harmonic_match(voice, voice[:12000], hz, 0)

    def test_partial_levels_find_an_unchanged_fifth_when_a_sixth_masks_dominance(self):
        import speech_return as sr
        t = np.arange(16000) / 16000
        first, fifth, sixth = (.2 * np.sin(2 * np.pi * hz * t) for hz in (300, 1500, 1800))
        source = first + .5 * fifth + .125 * sixth
        reply = first + .5 * fifth + .5 * sixth
        hz = np.full(189, 300.)
        self.assertEqual(sr.harmonic_match(source, source, hz, 40)[1], (86, 86))
        self.assertEqual(sr.harmonic_match(source, reply, hz, 40)[1], (86, 0))
        eligible, kept, a, b = sr.partial_levels(source, reply, hz, hz, 40)
        self.assertEqual((eligible, kept, a[2]), (86, 86, 86))
        np.testing.assert_allclose(a[:2], [-6.02, -18.06], atol=.01)
        np.testing.assert_allclose(b[:2], [-6.02, -6.02], atol=.01)

    def test_partial_levels_use_delayed_pitch_and_keep_missing_replies_visible(self):
        from speech_return import partial_levels
        t = np.arange(16000) / 16000
        def tone(hz):
            return .2 * np.sin(2 * np.pi * hz * t)
        source = tone(300) + .5 * tone(1500)
        reply = np.pad(tone(315) + .25 * tone(1575) + .5 * tone(1890), (640, 0))
        hz, ret = np.full(189, np.nan), np.full(197, np.nan)
        # 35, 45, 55 ms qualify. The last two replies are off pitch and missing.
        hz[1:6:2] = 300.
        hz[7:10:2] = [250., 280.]
        ret[9:12:2] = [315., 320.]
        eligible, kept, _, b = partial_levels(source, reply, hz, ret, 40)
        self.assertEqual((eligible, kept, b[2]), (3, 1, 0))
        np.testing.assert_allclose(b[:2], [-12.04, -6.02], atol=.1)
        empty = (None, None, 0)
        for audio, track in [(reply * 0, ret), (reply, ret * 0), (reply, np.full_like(ret, np.nan))]:
            self.assertEqual(partial_levels(source, audio, hz, track, 40), (3, 0, empty, empty))
        for audio, track, delay in [(reply, ret[:50], 40), (reply[:12000], ret, 40), (reply, ret, 23)]:
            with self.assertRaises(ValueError):
                partial_levels(source, audio, hz, track, delay)

    def test_paired_partials_keep_dropouts_in_denominator_and_pair_by_time(self):
        import speech_return as sr
        t = np.arange(16000) / 16000
        first, fifth, sixth = (.2 * np.sin(2 * np.pi * hz * t) for hz in (300, 1500, 1800))
        source = first + .5 * fifth + .125 * sixth
        # The candidate loses four weak fifths. The surviving fifth is unchanged.
        same = first + np.where(t < .3, .125, .5) * fifth
        base = np.pad(same + np.where(t < .5, .125, .5) * sixth, (640, 0))
        trial = np.pad(same + .125 * sixth, (640, 0))
        hz = np.full(189, np.nan)
        hz[[1, 9, 21, 35, 69, 109, 149]] = 300.
        a = np.roll(hz, 8)
        b = a.copy()
        a[149 + 8] = 300 * 2**(1/12)  # Exactly one semitone fails the strict mask.
        b[:100] = np.nan
        self.assertGreater(sr.partial_levels(source, trial, hz, b, 40)[3][0]
                           - sr.partial_levels(source, base, hz, a, 40)[3][0], 10)
        n, common, baseline, candidate, change, error_change = sr.paired_partials(
            source, base, trial, hz, a, b, 40)
        self.assertEqual((n, common, baseline[:2], candidate[:2]), (7, 1, (6, 1), (2, 2)))
        np.testing.assert_allclose(baseline[2:], [0, 12.04], atol=.01)
        np.testing.assert_allclose(candidate[2:], [0, 0], atol=.01)
        np.testing.assert_allclose(change, [0, -12.04], atol=.01)
        np.testing.assert_allclose(error_change, [0, -12.04], atol=.01)

    def test_paired_partials_measure_changes_before_taking_medians(self):
        from speech_return import paired_partials
        t = np.arange(16000) / 16000
        first, fifth, sixth = (.2 * np.sin(2 * np.pi * hz * t) for hz in (300, 1500, 1800))
        source = first + .5 * fifth + .125 * sixth
        hz = np.full(189, np.nan)
        hz[[1, 75, 149]] = 300.
        section = np.searchsorted([.3, .6], t)
        base = first + np.array([.5, .125, .25])[section] * fifth + np.array([.25, .0625, .125])[section] * sixth
        trial = first + np.array([.125, .25, .5])[section] * fifth + .125 * sixth
        # Same three fifth levels in a different order. Two rise by 6.02 dB.
        n, common, a, b, levels, errors = paired_partials(source, base, trial, hz, hz, hz, 0)
        self.assertEqual((n, common, a[:2], b[:2]), (3, 3, (3, 0), (3, 1)))
        np.testing.assert_allclose(a[2:], [6.02, 6.02], atol=.01)
        np.testing.assert_allclose(b[2:], [6.02, 0], atol=.01)
        np.testing.assert_allclose(levels, [6.02, 0], atol=.01)
        np.testing.assert_allclose(errors, [-6.02, -6.02], atol=.01)

    def test_partial_levels_cli_tracks_both_wavs_and_reports_silence(self):
        from contextlib import redirect_stdout
        from io import StringIO
        from unittest.mock import patch
        from scipy.io.wavfile import write
        from speech_return import main
        t = np.arange(16000) / 16000
        def vowel(hz):
            phase = 2 * np.pi * hz * t
            return .2 * np.sin(phase) + .1 * np.sin(5 * phase) + .05 * np.sin(6 * phase)
        with tempfile.TemporaryDirectory() as tmp:
            a, b, c = [str(Path(tmp) / name) for name in ("source.wav", "reply.wav", "silent.wav")]
            write(a, 16000, vowel(300))
            write(b, 16000, .25 * vowel(315))
            write(c, 16000, np.zeros_like(t))
            out = StringIO()
            args = ["speech_return", "--partial-levels", "--delay-ms", "40", a, b, a, c]
            with patch("sys.argv", args), redirect_stdout(out):
                main()
            rows = [line.split() for line in out.getvalue().splitlines()[1:]]
            self.assertEqual(rows[1], ["1", "40", "86", "86", "return", "-6.0", "-12.0", "86"])
            self.assertEqual(rows[3], ["2", "40", "86", "0", "return", "n/a", "n/a", "0"])
            out = StringIO()
            args = ["speech_return", "--paired-partials", "--delay-ms", "40", a, b, c]
            with patch("sys.argv", args), redirect_stdout(out):
                main()
            rows = [line.split() for line in out.getvalue().splitlines()]
            self.assertEqual(rows[1], ["baseline", "40", "86", "86", "0", "86", "n/a", "n/a"])
            self.assertEqual(rows[2], ["candidate", "40", "86", "0", "0", "0", "n/a", "n/a"])
            self.assertEqual(rows[-1][-4:], ["n/a"] * 4)

    def test_tonal_match_needs_the_same_time_direction_and_frequency(self):
        from speech_return import motion_match, tonal_motion
        t = np.arange(32000) / 16000
        slope = 6500 * np.clip(t - .4, 0, .12)

        def slide(hz, change):
            return .2 * np.sin(2 * np.pi * np.cumsum(hz + change) / 16000)

        voice = slide(1300, slope)
        delayed = np.roll(voice, 400) * .23
        fast = tonal_motion(voice)[0][2]
        self.assertGreater(fast, 0)
        self.assertEqual(motion_match(voice, delayed, 25), [(fast, fast, fast, fast), (0, 0, 0, 0)])
        later = slide(1300, 6500 * np.clip(t - .9, 0, .12))
        self.assertEqual(motion_match(voice, later, 0)[0], (fast, fast, 0, 0))
        for other in (slide(2080, -slope), slide(1600, slope)):
            source, returned, together, same = motion_match(voice, other, 0)[0]
            self.assertGreater(min(source, returned, together), 0)
            self.assertEqual(same, 0)
        self.assertEqual(motion_match(voice, np.zeros_like(t), 0)[0], (fast, 0, 0, 0))
        with self.assertRaisesRegex(ValueError, "aligned"):
            motion_match(voice, voice[:-900], 25)
        with self.assertRaisesRegex(ValueError, "delay"):
            motion_match(voice, voice, 23)

    def test_tonal_motion_separates_a_slide_from_a_steady_note_and_a_gap(self):
        from speech_return import tonal_motion
        t = np.arange(16000) / 16000
        note = .2 * np.sin(2 * np.pi * 1600 * t)
        steady, high = tonal_motion(note)
        self.assertEqual(steady, (98, 98, 0))
        self.assertEqual(high, (0, 0, 0))
        self.assertEqual(tonal_motion(np.zeros_like(t)), [(0, 0, 0)] * 2)
        split = np.where(t < .4, note, np.where(t > .6, .2 * np.sin(2 * np.pi * 2200 * t), 0.))
        self.assertEqual(tonal_motion(split)[0][2], 0)
        slide = .2 * np.sin(2 * np.pi * np.cumsum(1400 + 6500 * np.minimum(t, .12)) / 16000)
        self.assertGreater(tonal_motion(slide)[0][2], 0)
        self.assertEqual(tonal_motion(slide), tonal_motion(.2 * slide))

    def test_speech_plan_aligns_the_first_tick_and_rejects_an_unfinished_log(self):
        from scipy.io.wavfile import write
        from speech_return import plan_score
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "speech.wav"
            log = path.with_suffix(".tsv")
            write(path, 16000, .2 * np.sin(2 * np.pi * 110 * np.arange(16000) / 16000))
            rows = ["k\tlow1\tn1\tcoarse1\tfine1\tstarts\n"]
            for k in range(1, 101):
                key = 57 if 7 <= k <= 91 else 60 if 92 <= k <= 94 else -1
                rows.append(f"{k}\t{key}\t{int(key > 0)}\t64\t64\t{int(k in [7, 92])}\n")
            log.write_text("".join(rows))
            self.assertEqual(plan_score(path, log, 40), (85, 85, 2, 2, 1))
            self.assertEqual(plan_score(path, log, 30)[1], 84)
            log.write_text("".join(rows[:-1]))
            with self.assertRaisesRegex(ValueError, "complete"):
                plan_score(path, log, 40)

    def test_pitch_score_counts_silence_and_octaves_as_misses(self):
        from speech_return import pitch_delay, pitch_score, pitches
        from scipy.io.wavfile import write
        ref = np.repeat([105., 160., 120., 135.], 50)
        synth = np.roll(ref, 13)
        self.assertEqual(pitch_delay(ref, synth), 13)
        self.assertEqual(pitch_score(ref, synth, 13), (180, 180, 180))
        synth[13:33] = np.nan
        synth[33:73] *= 2
        self.assertEqual(pitch_score(ref, synth, 13), (180, 160, 120))
        with self.assertRaises(ValueError):
            pitch_delay(ref, np.full_like(ref, np.nan))
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "pitch.wav"
            write(path, 16000, .2 * np.sin(2 * np.pi * 110 * np.arange(16000) / 16000))
            np.testing.assert_allclose(pitches(path), 110., atol=1.)

    def test_speech_return_separates_envelope_and_band_balance(self):
        from speech_return import delay, score
        rng = np.random.default_rng(56)
        common = rng.uniform(-22, -8, (300, 1))
        detail = rng.uniform(-3, 3, (300, 3))
        ref = common + detail
        perfect = np.roll(ref, 6, axis=0)
        inverted = np.roll(common - detail, 6, axis=0)
        self.assertEqual(delay(ref, perfect), 6)
        _, volume, balance = score(ref, perfect, 6)
        np.testing.assert_allclose(volume + balance, 1)
        _, volume, balance = score(ref, inverted, 6)
        self.assertGreater(min(volume), .5)
        np.testing.assert_allclose(balance, -1)
        with self.assertRaises(ValueError):
            delay(ref, np.zeros_like(ref))
        with self.assertRaises(ValueError):
            score(ref - 60, perfect, 6)

    def test_speech_player_keeps_the_takes_local_and_rejects_bad_alignment(self):
        from scipy.io.wavfile import write
        from speech_player import page
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "local-take.wav"
            wav = np.full(96000, .05, dtype=np.float32)
            write(path, 48000, wav)
            rendered = page([path]*3, 1)
            self.assertNotIn(str(path), rendered)
            self.assertNotIn("autoplay", rendered)
            self.assertEqual(rendered.count('"pcm":'), 3)
            self.assertIn("C · PROCESSED", rendered)
            hardware = page([path]*3, 1, hardware=True)
            self.assertLess(hardware.index("Follow pitch"), hardware.index("Harmonics"))
            self.assertLess(hardware.index("Harmonics"), hardware.index("Independent vowel"))
            self.assertNotIn("PROCESSED", hardware)
            self.assertNotIn("@CHOICES@", hardware)
            for split in [0, 2, float("nan")]:
                with self.assertRaises(ValueError):
                    page([path]*3, split)
            other = Path(tmp) / "other.wav"
            for samples in (wav[1:], np.zeros_like(wav), np.full_like(wav, np.nan), wav*21):
                write(other, 48000, samples)
                with self.assertRaises(ValueError):
                    page([path, other, path], 1)

    def test_contour_skips_overlapping_and_inverted_levels(self):
        peaks = np.array([[9, 11], [12, 14], [10, 13], [2, 3]])
        self.assertEqual(distinct(np.eye(80)[peaks]), [3, 0, 1])
        with self.assertRaises(ValueError):
            distinct(np.eye(80)[np.full_like(peaks, 12)])

    def test_all_byte_values(self):
        for i in range(256):
            msg = bytes([i])*6
            self.assertEqual(unpack(symbols(msg)), msg)
        with self.assertRaises(ValueError):
            symbols(b"short")

    def test_each_note_is_released_and_conflicting_gates_refused(self):
        for plan in [memory("Tail"), memory("B"), interference("A"), packet("dial")["trajectory"]]:
            held = set()
            for event in plan["audition_notes"]:
                key = event["panel"], event["notes"][0]
                if event["action"] == "hold":
                    self.assertNotIn(key, held)
                    held.add(key)
                else:
                    held.remove(key)
            self.assertFalse(held)
        with self.assertRaises(ValueError):
            score_plan("collision", [(300, 500, 1, 60), (400, 500, 1, 60)], 2000)

    def test_only_one_dial_and_no_key_change(self):
        p = packet("dial", b"ANALOG")
        self.assertTrue(p["dry_run"] and p["level_guard"]["enabled"])
        t = p["trajectory"]
        self.assertTrue(all(n["panel"] == 1 and n["notes"] == [60] for n in t["audition_notes"]))
        ends = [t["keyframes"][i]["patch_target"] for i in (0, -1)]
        self.assertEqual(ends, [{"panel_1": {"reso_1": 540/1023}}]*2)
        self.assertEqual(len(t["audition_notes"]), 48)

    def test_decoder_uses_audio_features_and_no_message_hint(self):
        rng = np.random.default_rng(3300)
        bank = np.eye(4, 80)
        message = bytes([0, 77, 255, 13, 50, 211])
        observed = bank[symbols(message)] + .01*rng.standard_normal((24, 80))
        self.assertEqual(receive(bank, observed)["hex"], message.hex())
        for x in (np.zeros(48000), np.zeros(48000*24), np.ones(48000*24)):
            with self.assertRaises(ValueError):
                listen(x, 48000, "dial")

    def test_balanced_random_orders(self):
        for label in (TRAIN, TEST):
            self.assertEqual(label.count("1"), label.count("0"))
        for seq in PAIRS.values():
            self.assertEqual([seq.count(str(i)) for i in range(4)], [6]*4)
        train, test = [np.array(list(s), int) for s in [TRAIN, TEST]]
        self.assertEqual(decode(train[:, None], test[:, None], train, test), len(TEST))
        self.assertEqual(decode(train[:, None], np.zeros((len(TEST), 1)), train, test), 10)


if __name__ == "__main__":
    unittest.main()
