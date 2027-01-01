"""Offline tests for the Phase 0 spike scripts, on synthetic audio. No synth, no network.

    python3 -I scripts/measure/test_spikes.py
"""
import contextlib
import io
import json
import math
import os
import sys
import tempfile
import unittest
from unittest import mock

import numpy as np

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import spike_common as sc  # noqa: E402
import spike_fine_sweep as fs  # noqa: E402
import spike_mg1_rate as mg  # noqa: E402
import spike_resonator as rs  # noqa: E402
import spike_zipper as zp  # noqa: E402

SR = 48000


def saw_from_freq(freq):
    """Sawtooth following a per-sample frequency array."""
    phase = np.cumsum(freq) / SR
    return 0.3 * (2.0 * (phase % 1.0) - 1.0)


def additive(f0, secs, gain=lambda f: 1.0, fmax=20000.0):
    """1/k harmonic series times gain(f), with 0.2 s of silence each side."""
    t = np.arange(int(secs * SR)) / SR
    x = np.zeros_like(t)
    k = 1
    while k * f0 < fmax:
        x += gain(k * f0) / k * np.sin(2 * np.pi * k * f0 * t)
        k += 1
    pad = np.zeros(int(0.2 * SR))
    return np.concatenate([pad, 0.1 * x, pad])


def fm(fc, fm_hz, dev_hz, secs):
    t = np.arange(int(secs * SR)) / SR
    x = 0.3 * np.sin(2 * np.pi * fc * t + (dev_hz / fm_hz) * np.sin(2 * np.pi * fm_hz * t))
    pad = np.zeros(int(0.2 * SR))
    return np.concatenate([pad, x, pad])


class Wav(unittest.TestCase):
    def test_float_and_pcm_round_trip(self):
        x = np.sin(np.arange(4800) * 0.05) * 0.5
        with tempfile.TemporaryDirectory() as d:
            p = os.path.join(d, "a.wav")
            sc.write_wav(p, x, SR)
            y, sr = sc.read_wav(p)
            self.assertEqual(sr, SR)
            np.testing.assert_allclose(y, x, atol=1e-6)
            # 16-bit stereo PCM, second channel.
            q = os.path.join(d, "b.wav")
            pcm = (np.stack([x, -x], axis=1) * 32767).astype("<i2")
            import struct
            fmt = struct.pack("<HHIIHH", 1, 2, SR, SR * 4, 4, 16)
            with open(q, "wb") as f:
                f.write(b"RIFF" + struct.pack("<I", 4 + 8 + 16 + 8 + pcm.nbytes) + b"WAVE")
                f.write(b"fmt " + struct.pack("<I", 16) + fmt + b"data" + struct.pack("<I", pcm.nbytes) + pcm.tobytes())
            y, _ = sc.read_wav(q, channel=1)
            np.testing.assert_allclose(y, -x, atol=1e-4)
            with self.assertRaises(ValueError):
                sc.read_wav(q, channel=2)

    def test_key_frequencies(self):
        self.assertAlmostEqual(sc.key_hz(69, "ft8"), 220.0)
        self.assertAlmostEqual(sc.key_hz(48, "ft16"), 32.703, places=3)
        self.assertAlmostEqual(sc.key_hz(96, "ft2"), 4186.0, places=0)


class Zipper(unittest.TestCase):
    def test_a_staircase_is_counted_and_a_ramp_is_not(self):
        rng = np.random.default_rng(1)
        stairs = np.repeat(np.arange(40) * 3.0, 6) + rng.normal(0, 0.2, 240)
        st = zp.detect_steps(stairs, 0.01)
        self.assertTrue(38 <= st["steps"] <= 40, st["steps"])
        self.assertAlmostEqual(st["median_step_cents"], 3.0, delta=0.4)
        ramp = np.arange(240) * 0.5 + rng.normal(0, 0.2, 240)
        self.assertLessEqual(zp.detect_steps(ramp, 0.01)["steps"], 2)

    def test_pitch_steps_of_a_temperament_pot_are_read_from_audio(self):
        # 60 steps of 1.575 cents (one 7-bit step of TEMPERAMENT) every 63 ms on 220 Hz, each landing
        # on the 10 ms tick of the trajectory worker, against the same glide without steps.
        n, step_s, secs = 60, 0.063, 60 * 0.063
        t = np.arange(int(secs * SR)) / SR
        ticks = np.round(np.arange(n) * step_s / 0.01) * 0.01
        stairs = (np.searchsorted(ticks, t, side="right") - 1) * zp.TEMPERAMENT_CENTS_PER_CC
        glide = t / step_s * zp.TEMPERAMENT_CENTS_PER_CC
        got = {}
        for name, cents in (("stairs", stairs), ("glide", glide)):
            x = saw_from_freq(220.0 * 2 ** (cents / 1200))
            track = zp.read_track(x, SR, "pitch", 0.05, secs - 0.05)
            got[name] = zp.periodic_steps(track, zp.HOP_S, step_s, zp.PITCH_WIN_S)
        self.assertTrue(got["stairs"]["visible"], got)
        self.assertAlmostEqual(got["stairs"]["step_cents"], zp.TEMPERAMENT_CENTS_PER_CC, delta=0.35)
        self.assertFalse(got["glide"]["visible"], got)
        self.assertLess(got["glide"]["step_cents"], 0.6)

    def test_expected_steps(self):
        self.assertAlmostEqual(zp.RESO_CENTS_PER_CC, 70.6, delta=0.1)
        c = zp.expected_cutoff_cents_per_cc(0.15, 0.6)
        # log2(5578 / 300) octaves over 57 CC steps, about 89 cents each.
        self.assertTrue(70 < c < 110, c)


class FineSweep(unittest.TestCase):
    """The fine sweep spike on synthetic takes: a sawtooth through a low-pass whose cutoff follows
    the knob through the measured cutoff table, stepped as each mode would step it."""

    @staticmethod
    def take(knob_of_t, f0=220.0):
        secs = fs.DURATION_MS / 1000
        t = np.arange(int(secs * SR)) / SR
        xs, hz = zp.CUTOFF_TABLE
        cutoff = 2 ** np.interp(knob_of_t(t), xs, np.log2(hz))
        x = np.zeros_like(t)
        k = 1
        while k * f0 < 12000:
            x += np.sin(2 * np.pi * k * f0 * t) / k / np.sqrt(1 + (k * f0 / cutoff) ** 4)
            k += 1
        pad = np.zeros(int(0.2 * SR))
        return np.concatenate([pad, 0.1 * x, pad])

    @staticmethod
    def knob(t):
        """The trajectory's knob: held for the first tenth, then a straight line, on the 10 ms tick."""
        t = np.floor(t / 0.01) * 0.01
        hold = fs.DURATION_MS / 1000 * fs.HOLD_FROM
        return fs.X0 + (fs.X1 - fs.X0) * np.clip((t - hold) / fs.sweep_s(), 0, 1)

    def modes(self, rate=10.0):
        cc = lambda t: np.round(self.knob(t) * 127) / 127
        dump_t = lambda t: np.floor(t * rate) / rate
        fine = lambda t: np.round(self.knob(dump_t(t)) * 1023) / 1023
        rounded = lambda t: np.round(self.knob(dump_t(t)) * 127) / 127
        return {name: fs.analyse(self.take(f), SR, rate) for name, f in (("cc", cc), ("fine", fine), ("rounded", rounded))}

    def test_ten_bit_dumps_read_as_finer_and_rounded_ones_as_the_same(self):
        got = self.modes()
        self.assertTrue(got["cc"]["at_cc_rate"]["visible"], got["cc"])
        self.assertEqual(fs.verdict(got["cc"], got["fine"])["verdict"], "finer", fs.verdict(got["cc"], got["fine"]))
        self.assertEqual(fs.verdict(got["cc"], got["rounded"])["verdict"], "same", fs.verdict(got["cc"], got["rounded"]))
        # Each take spans the same sweep: about 13 CC steps of cutoff, less in the centroid.
        for name in got:
            self.assertAlmostEqual(got[name]["track_span_cents"], got["cc"]["track_span_cents"], delta=0.15 * got["cc"]["track_span_cents"])

    def test_the_sweep_crosses_thirteen_cc_steps(self):
        self.assertEqual(fs.CC_TO - fs.CC_FROM, 13)
        self.assertAlmostEqual(fs.cc_step_s(), 8.1 / 13)
        c = zp.expected_cutoff_cents_per_cc(fs.X0, fs.X1)
        # log2(2058 / 1083) octaves over CC 38 to 51 of the table's 0.3 to 0.4, about 87 cents each.
        self.assertTrue(70 < c < 100, c)


class Resonator(unittest.TestCase):
    @staticmethod
    def bump(fc, q, k=3.0):
        return lambda f: 1.0 + k / math.sqrt(1 + q * q * (f / fc - fc / f) ** 2)

    def test_fit_finds_centre_and_q_of_a_known_resonance(self):
        f = np.geomspace(100, 12000, 4000)
        g = 20 * np.log10([self.bump(1000.0, 4.0)(v) for v in f])
        fit = rs.resonance_fit(f, g)
        self.assertAlmostEqual(fit["peak_hz"], 1000.0, delta=5)
        lo, hi = fit["minus_3db_hz"]
        # 3 dB under +12 dB: x - 1/x = +/-1.299/Q, so the band is 0.3248 x fc wide.
        self.assertAlmostEqual(hi - lo, 324.8, delta=3)
        self.assertAlmostEqual(fit["q_3db"], 1000 / 324.8, delta=0.05)

    def test_end_to_end_on_a_low_sawtooth(self):
        f0 = sc.key_hz(rs.KEY, rs.FOOTAGE)
        with tempfile.TemporaryDirectory() as d:
            base, take = os.path.join(d, "base.wav"), os.path.join(d, "take.wav")
            sc.write_wav(base, additive(f0, 1.6), SR)
            # The take drifted 5 cents (an analog oscillator between takes): at the 150th harmonic
            # that is 14 Hz, almost half the 33 Hz spacing, so each take needs its own f0.
            sc.write_wav(take, additive(f0 * 2 ** (5 / 1200), 1.6, self.bump(2000.0, 4.0)), SR)
            out = rs.analyse({"baseline": base, "reso_1=0.62": take})
        row = out["reso_1"]["rows"][0]
        # What the fit reads off the exact gain at the same harmonics; the audio path must agree.
        hz = f0 * np.arange(1, int(12000 / f0))
        exact = rs.resonance_fit(hz, 20 * np.log10([self.bump(2000.0, 4.0)(v) for v in hz]))
        self.assertAlmostEqual(row["peak_hz"], 2000.0, delta=20)
        self.assertAlmostEqual(row["peak_gain_db"], 12.0, delta=0.5)
        self.assertAlmostEqual(row["boost_db"], exact["boost_db"], delta=0.5)
        self.assertAlmostEqual(row["q_3db"], exact["q_3db"], delta=0.35)
        self.assertAlmostEqual(row["law_hz"], rs.law_hz(0.62))

    def test_law_fit(self):
        xs = [0.3, 0.5, 0.7, 0.9]
        fit = rs.fit_law(xs, [rs.law_hz(x) for x in xs])
        self.assertAlmostEqual(fit["a"], 1.74, places=4)
        self.assertAlmostEqual(fit["b"], 2.25, places=4)


class Mg1(unittest.TestCase):
    def test_slow_rate_from_the_pitch_track_and_the_sidebands(self):
        x = fm(4186.0, 8.0, 68.0, 2.6)
        r = mg.analyse_take(x, SR)
        self.assertAlmostEqual(r["carrier_hz"], 4186.0, delta=1.0)
        self.assertAlmostEqual(r["pitch_track_rate_hz"], 8.0, delta=0.2)
        self.assertTrue(r["pitch_track_trusted"])
        self.assertAlmostEqual(r["sideband_rate_hz"], 8.0, delta=0.3)
        self.assertTrue(r["both_trusted"])
        # +/-68 Hz at 4186 Hz is +/-28 cents: 56 peak to peak.
        self.assertAlmostEqual(r["pitch_depth_cents_pp"], 56.0, delta=4.0)

    def test_fast_rate_only_from_the_sidebands(self):
        r = mg.analyse_take(fm(4186.0, 300.0, 68.0, 2.6), SR)
        self.assertAlmostEqual(r["sideband_rate_hz"], 300.0, delta=0.5)
        self.assertTrue(r["sideband_trusted"])
        self.assertFalse(r["pitch_track_trusted"])
        self.assertAlmostEqual(r["rate_hz"], 300.0, delta=0.5)

    def test_a_slow_side_line_does_not_pass_for_the_rate(self):
        # The 2026-12-09 hardware case: MG1 at about 425 Hz on the carrier, plus a steady
        # +/-6 Hz line about 10 dB under it (MG2's 5.8 Hz). 425 / 6 is 70.8; a tolerance that grows
        # with the ratio let 6 Hz "explain" 425 Hz.
        # Sideband pairs: 425 Hz at about -20 dB, 6 Hz at about -30 dB, as measured.
        r = mg.analyse_take(self.carrier(lambda t: 2 * np.pi * 4186 * t + (85 / 425) * np.sin(2 * np.pi * 425 * t)
                                         + 0.063 * np.sin(2 * np.pi * 6 * t)), SR)
        self.assertAlmostEqual(r["sideband_rate_hz"], 425.0, delta=1.0, msg=r)

    def test_a_steady_carrier_has_no_trusted_sidebands(self):
        r = mg.analyse_take(fm(4186.0, 8.0, 0.0, 2.6) + np.random.default_rng(2).normal(0, 1e-5, int(3.0 * SR)), SR)
        self.assertFalse(r["sideband_trusted"], r)

    @staticmethod
    def carrier(phase_of_t, secs=2.6):
        t = np.arange(int(secs * SR)) / SR
        pad = np.zeros(int(0.2 * SR))
        return np.concatenate([pad, 0.3 * np.sin(phase_of_t(t)), pad])

    def test_mains_hum_sidebands_are_not_trusted(self):
        x = self.carrier(lambda t: 2 * np.pi * 4186 * t)
        t = np.arange(len(x)) / SR
        x = x * (1 + 2 * 10 ** (-70 / 20) * np.sin(2 * np.pi * 50 * t))
        r = mg.analyse_take(x, SR)
        self.assertAlmostEqual(r["sideband_rate_hz"], 50.0, delta=0.5)
        self.assertFalse(r["sideband_trusted"], r)

    def test_a_drifting_steady_carrier_has_no_trusted_pitch_rate(self):
        # 0.6 cents of glide over the take: the pitch track's strongest line is the drift, under 1 Hz.
        x = self.carrier(lambda t: 2 * np.pi * np.cumsum(4186 * 2 ** (0.6 * t / t[-1] / 1200)) / SR)
        r = mg.analyse_take(x, SR)
        self.assertLess(r["pitch_track_rate_hz"], 1.0)
        self.assertFalse(r["pitch_track_trusted"], r)
        self.assertIsNone(r["rate_hz"])

    def test_a_rate_over_30_hz_is_not_taken_from_the_pitch_track(self):
        r = mg.analyse_take(fm(4186.0, 60.0, 68.0, 2.6), SR)
        self.assertAlmostEqual(r["pitch_track_rate_hz"], 60.0, delta=0.3)
        self.assertFalse(r["pitch_track_trusted"])
        self.assertTrue(r["sideband_trusted"])

    def test_sidebands_are_read_through_carrier_phase_noise(self):
        rng = np.random.default_rng(3)
        n = int(2.6 * SR)
        walk = np.cumsum(rng.normal(0, 0.004, n))
        # +/-3 Hz of 8 Hz FM, about +/-1.2 cents: the noise skirt makes lines under 8 Hz.
        r = mg.analyse_take(self.carrier(lambda t: 2 * np.pi * 4186 * t + 3 / 8 * np.sin(2 * np.pi * 8 * t) + walk), SR)
        self.assertAlmostEqual(r["sideband_rate_hz"], 8.0, delta=0.3)
        self.assertTrue(r["sideband_trusted"], r)
        # At a third of that depth the skirt wins; whatever is read must not be trusted if wrong.
        weak = mg.analyse_take(self.carrier(lambda t: 2 * np.pi * 4186 * t + 1 / 8 * np.sin(2 * np.pi * 8 * t) + walk), SR)
        if weak["sideband_trusted"]:
            self.assertAlmostEqual(weak["sideband_rate_hz"], 8.0, delta=0.3)
        self.assertNotAlmostEqual(weak["sideband_rate_hz"], 8.0, delta=0.3)


class DryRun(unittest.TestCase):
    """--dry-run prints a plan and never opens an MCP session."""

    def run_main(self, module, args):
        out = io.StringIO()
        with mock.patch.object(sys, "argv", ["x", "--dry-run", *args]), \
                mock.patch.object(sc, "Synth", side_effect=AssertionError("the synth was called")), \
                contextlib.redirect_stdout(out):
            module.main()
        return json.loads(out.getvalue())

    def test_dry_runs(self):
        z = self.run_main(zp, ["--only", "reso,temperament"])
        self.assertEqual(z["sweeps"], ["reso", "temperament"])
        self.assertEqual([c[0] for c in z["calls"]], ["apply_semantic_patch", "compare_gesture"] * 2)
        r = self.run_main(rs, ["--bands", "2"])
        self.assertEqual(len(r["takes"]), 1 + len(rs.VALUES))
        self.assertEqual(r["takes"][1]["patch"]["panel_1"]["reso_intensity"], 0.9)
        f = self.run_main(fs, ["--rate", "20"])
        self.assertEqual([c[0] for c in f["calls"]], ["apply_semantic_patch", "play_trajectory", "capture_last"] * 2)
        plays = [c[1] for c in f["calls"] if c[0] == "play_trajectory"]
        self.assertEqual([p["resolution"] for p in plays], ["cc", "fine"])
        self.assertEqual(["fine_rate_hz" in p for p in plays], [False, True])
        self.assertEqual(plays[1]["fine_rate_hz"], 20.0)
        self.assertEqual(f["calls"][0][1]["panel_1"]["peak"], fs.PEAK)
        m = self.run_main(mg, [])
        self.assertEqual([t["mg1_freq"] for t in m["takes"]], [0.6, 0.65, 0.7, 0.75, 0.8, 0.85, 0.9, 0.95, 1.0])
        self.assertTrue(all(t["patch"]["panel_1"]["sg_mod_on"] for t in m["takes"]))


class HardwareScriptsStayShut(unittest.TestCase):
    """On 2026-12-10 a test run that picked files by the test_*.py pattern started
    test_presets.py, a hardware take that opened an MCP session on import, auditioned notes and
    recorded the audio input. It is preset_take.py now."""

    HERE = os.path.dirname(os.path.abspath(__file__))

    def test_importing_the_preset_take_opens_no_connection(self):
        """Seen failing on the old test_presets.py: its import reached urlopen."""
        import importlib.util
        import subprocess
        import urllib.request
        spec = importlib.util.spec_from_file_location("preset_take_import_check", os.path.join(self.HERE, "preset_take.py"))
        module = importlib.util.module_from_spec(spec)
        with mock.patch.object(urllib.request, "urlopen", side_effect=AssertionError("a connection was opened")), \
                mock.patch.object(subprocess, "Popen", side_effect=AssertionError("a process was started")), \
                mock.patch.object(sys, "argv", ["x", "-q"]):
            spec.loader.exec_module(module)
        self.assertIsNone(module.preset_name(["x", "-q"]), "a runner's flag is not a preset")
        self.assertIsNone(module.preset_name(["x"]))
        self.assertIsNone(module.preset_name(["x", "a", "b"]))
        self.assertEqual(module.preset_name(["x", "Mellow Swell Brass"]), "Mellow Swell Brass")
        presets = os.path.join(self.HERE, "..", "..", "presets")
        gestures = []
        for name in os.listdir(presets):
            if name.endswith("_Trajectory.json"):
                with open(os.path.join(presets, name), encoding="utf-8") as f:
                    gestures.append(json.load(f)["name"])
        self.assertIn(module.GESTURE, gestures, "the gesture the script plays is in the library")

    def test_only_the_offline_suites_match_the_test_pattern(self):
        """Every test_*.py under scripts/ is one of the offline suites docs/development.md names, so a runner
        given the pattern starts nothing that reaches the synth."""
        scripts = os.path.dirname(self.HERE)
        found = sorted(f"{d}/{f}" for d in os.listdir(scripts) if os.path.isdir(os.path.join(scripts, d))
                       for f in os.listdir(os.path.join(scripts, d)) if f.startswith("test_") and f.endswith(".py"))
        self.assertEqual(found, ["eval/test_sessions.py", "measure/test_air_screen.py",
                                 "measure/test_bundle_macos.py", "measure/test_installer_choices.py",
                                 "measure/test_keyboard_map.py", "measure/test_planned_speech.py",
                                 "measure/test_pot_law_table.py", "measure/test_rate_ladder.py",
                                 "measure/test_rate_read.py", "measure/test_right_balance_trial.py",
                                 "measure/test_right_events.py", "measure/test_send_log.py",
                                 "measure/test_soft_center.py", "measure/test_speech_trial.py",
                                 "measure/test_spikes.py",
                                 "measure/test_timbre_link.py", "measure/test_unit_model.py",
                                 "measure/test_unit_survey.py", "measure/test_word_check.py",
                                 "showcase/test_ask_watch_undo.py", "showcase/test_loop_layers.py",
                                 "showcase/test_panel_clips.py", "showcase/test_run_clips.py",
                                 "showcase/test_thirty_six_strings.py",
                                 "showcase/test_voice_chords.py", "showcase/test_vowel_round.py",
                                 "speech_source/test_speech_source.py"])


if __name__ == "__main__":
    unittest.main(verbosity=1)
