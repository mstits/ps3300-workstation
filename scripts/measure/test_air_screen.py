"""Offline tests for the short attack comparison. No audio I/O."""
import unittest

import numpy as np


class AirScreenTest(unittest.TestCase):
    def test_bicoherence_normalizes_each_pair_before_averaging(self):
        import air_screen as air
        spectrum = np.ones((5, 121), dtype=complex)
        self.assertAlmostEqual(air.bicoherence(spectrum), 1.)
        rotations = np.exp(2j*np.pi*np.arange(5)[:, None]/5)
        self.assertAlmostEqual(air.bicoherence(spectrum * rotations), 0.)
        # One nonzero pair at 200 + 3000 Hz. Its sum-bin amplitude varies.
        spectrum[:] = 0
        spectrum[:, [1, 15]] = 1
        spectrum[:, 16] = np.arange(5)
        expected = 10 / np.sqrt(5 * 30) / 250
        self.assertAlmostEqual(air.bicoherence(spectrum), expected)
        self.assertAlmostEqual(air.bicoherence(.01 * spectrum), expected)

    def test_coupling_keeps_ordered_baseline_and_matches_local_controls(self):
        import air_screen as air
        rng = np.random.default_rng(4)
        # Shift an impulse between frames, compensating for Hann gain. A
        # repeated loop would survive even the 25 ms phase scramble.
        target = np.zeros((5, 240))
        positions = [72, 137, 104, 95, 153]
        target[np.arange(5), positions] = 1 / np.hanning(240)[positions]
        target = target.ravel()
        train = {"F01": rng.normal(size=air.WIDTH),
                 "M03": np.r_[np.zeros(8430 * 48), target]}
        held = {"F06": np.r_[target[::-1], rng.normal(size=air.WIDTH)]}
        windows = {"F01": [(0, 25)], "M03": [(8430, 8455)], "F06": [(0, 25), (25, 50)]}
        default = air.compare(train, held, windows)
        self.assertEqual(set(default), {"training_events", "held_out_events", "average", "ordered"})
        result = air.compare(train, held, windows, coupling=True)
        self.assertEqual(result["pairs"], 250)
        self.assertAlmostEqual(result["training_m03_8430_mean"], 1.)
        for key, value in default["ordered"].items():
            self.assertEqual(result["ordered"][key], value)
        for method in ("ordered", "coupling", "combined"):
            counts = result[method]
            self.assertEqual(counts["training_controls"], 0)
            self.assertEqual(counts["source"]["total"], 2)
            for kind in ("white", "phase", "white_1ms", "phase_5ms"):
                self.assertEqual(counts[kind]["total"], 16)
        self.assertTrue(result["coupling"]["training_m03_8430"])
        self.assertEqual(result["coupling"]["source"]["accepted"], 1)
        self.assertEqual(result["coupling"]["phase_5ms"]["accepted"], 2)
        self.assertEqual(result["coupling"]["sources_without_matching_phase_5ms_hit"], 0)

    def test_pulses_preserve_length_level_and_the_harder_case_preserves_spectrum(self):
        from air_screen import pulses, WIDTH
        clip = np.random.default_rng(1).normal(size=WIDTH) * np.linspace(0, 1, WIDTH)
        a = pulses(clip, np.random.default_rng(21))
        b = pulses(clip, np.random.default_rng(22))
        for x, y in zip(a, b, strict=True):
            self.assertEqual(x.shape, clip.shape)
            self.assertAlmostEqual(x @ x, clip @ clip, places=8)
            self.assertFalse(np.allclose(x, y))
        np.testing.assert_allclose(abs(np.fft.rfft(a[1])), abs(np.fft.rfft(clip)), atol=1e-9)
        with self.assertRaises(ValueError):
            pulses(np.zeros(WIDTH), np.random.default_rng(21))

    def test_validation_pulses_keep_local_energy_or_local_spectrum_and_repeat_by_seed(self):
        from air_screen import local_pulses, WIDTH
        clip = np.random.default_rng(3).normal(size=WIDTH) * np.linspace(0, 1, WIDTH)
        clip[:240] = 0
        white, phase = local_pulses(clip, np.random.default_rng(13))
        for x, y in zip((white, phase), local_pulses(clip, np.random.default_rng(13)), strict=True):
            self.assertEqual(x.shape, clip.shape)
            np.testing.assert_array_equal(x, y)
            self.assertFalse(np.allclose(x, clip))
        def levels(x):
            return np.linalg.norm(x.reshape(25, 48), axis=1)
        def spectra(x):
            return abs(np.fft.rfft(x.reshape(5, 240)))
        np.testing.assert_allclose(levels(white), levels(clip), atol=1e-9)
        np.testing.assert_allclose(spectra(phase), spectra(clip), atol=1e-9)

    def test_time_bands_distinguish_order_without_gain_or_the_following_vowel(self):
        from air_screen import features, WIDTH, RATE
        t = np.arange(WIDTH) / RATE
        x = np.sin(2*np.pi*np.where(t < .0125, 1800, 6000)*t)
        a = features(x)
        np.testing.assert_allclose(a, features(.1*x), atol=1e-8)
        np.testing.assert_allclose(a, features(x[::-1])[::-1], atol=1e-8)
        self.assertFalse(np.allclose(a, a[::-1]))
        for bad in [x[:-1], np.r_[x, 0], x * np.nan, x*0]:
            with self.assertRaises(ValueError):
                features(bad)

    def test_strict_training_threshold_does_not_move_on_holdout(self):
        from air_screen import decision
        train = np.array([[3., 1.], [4., 1.], [1., 1.], [2., 1.]])
        apply = decision(train, np.array([True, True, False, False]))
        np.testing.assert_array_equal(apply(train), [True, True, False, False])
        np.testing.assert_array_equal(apply(np.array([[2., 1.], [50., 1.]])), [False, True])
        np.testing.assert_array_equal(apply(train), [True, True, False, False])

    def test_speaker_and_clip_reuse_fails_before_scoring(self):
        from air_screen import check_split
        x = np.arange(100.)
        y = x[::-1].copy()
        check_split({"A": x}, {"B": y})
        for second in [{"A": y}, {"B": x.copy()}, {}]:
            with self.assertRaises(ValueError):
                check_split({"A": x}, second)
