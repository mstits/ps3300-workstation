"""Offline tests for pot_law_table.py: synthetic staircases in, the table file out. No synth.

    python3 -I scripts/measure/test_pot_law_table.py
"""
import csv
import json
import math
import os
import re
import sys
import tempfile
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import pot_law_table as plt  # noqa: E402

ROOT = os.path.normpath(os.path.join(HERE, "..", ".."))
LEVEL = 0.9555
# Each pot its own run width and phase, as pot_law.rs's synthetic panel has them, and its offset.
WIDTH = [4.7 + 0.03 * k for k in range(12)]
PHASE = [0.37 * k for k in range(12)]
OFFSET = [-11.0, -14.0, -9.0, -12.0, -16.0, -10.0, -13.0, -8.0, -15.0, -12.0, -10.0, -14.0]


def step(k, x):
    return math.floor((x - PHASE[k]) / WIDTH[k])


def sounds(k, x):
    """Pot k at 10-bit value x, offset out: whole levels from the one holding 512, as
    `Levels::staircase` in crates/ps3300-core/src/pot_law.rs builds them."""
    return (step(k, x) - step(k, 512)) * LEVEL


def true_levels(k, lo, hi):
    out = []
    for x in range(lo, hi + 1):
        c = round(sounds(k, x), 3)
        if out and out[-1][2] == c:
            out[-1][1] = x
        else:
            out.append([x, x, c])
    return out


class PotLawTableTest(unittest.TestCase):
    def setUp(self):
        self.dir = tempfile.mkdtemp(prefix="pot_law_table_")

    def write(self, name, header, rows):
        path = os.path.join(self.dir, name)
        with open(path, "w", newline="") as f:
            w = csv.writer(f)
            w.writerow(header)
            w.writerows(rows)
        return path

    def readings(self, lo=394, hi=630, every=1, misread=None):
        """CSV rows of all 12 pots swept lo to hi, each value read twice 0.04 cents apart, plus
        the pot's offset; `misread` is (pot, value, cents added)."""
        rows = []
        for k in range(12):
            for x in range(lo, hi + 1, every):
                for d in (-0.02, 0.02):
                    y = OFFSET[k] + sounds(k, x) + d
                    if misread and misread[:2] == (k, x):
                        y += misread[2]
                    rows.append([plt.POT_NAMES[k], x, round(y, 4)])
        return self.write("sweep.csv", ["pot", "ten_bit", "cents"], rows)

    def test_each_pot_keeps_its_own_levels(self):
        """Twelve pots, each a staircase with its own run width, phase and offset, swept 394 to
        630: every pot's levels come back as they are, first and last values exact, cents within
        0.01, the level holding 512 at 0, and the panel's own levels are one measured pot's."""
        table, notes = plt.build(plt.read_csv([self.readings()]), "LEFT", "test")
        self.assertEqual(notes, [])
        left = table["panels"]["LEFT"]
        for k, name in enumerate(plt.POT_NAMES):
            got, want = left["pots"][name]["levels"], true_levels(k, 394, 630)
            self.assertEqual([lv[:2] for lv in got], [lv[:2] for lv in want], name)
            for g, w in zip(got, want):
                self.assertAlmostEqual(g[2], w[2], delta=0.01, msg=f"{name} {g}")
        shared = table["source"]["panels"]["LEFT"]["panel_levels_from"]
        self.assertEqual(left["levels"], left["pots"][shared]["levels"])
        self.assertAlmostEqual(table["source"]["panels"]["LEFT"]["mean_level_cents"], LEVEL, delta=0.002)
        plt.check(table)

    def test_a_take_read_per_key_gives_the_levels(self):
        """A take of 12 held keys (60 to 71 at 4', sines), all pots stepping together every 0.7 s
        from 10-bit 480 to 545 by a schedule: read per key as p7's seg.py reads a take, for the
        default read (0.51 s), each pot's level changes come back exact and its cents within 0.05.
        A read too short to part the keys is refused. Seen failing with 0.25 s reads: C's lowest
        level 0.405 cents off, its neighbours' peaks leaking into its own."""
        import numpy as np
        from spike_common import key_hz, write_wav
        sr, hold, lo, hi = 48000, 0.7, 480, 545
        values = list(range(lo, hi + 1))
        n = int(sr * hold)
        x = np.zeros(n * len(values))
        for k in range(12):
            key = 60 + k
            hz = np.concatenate([np.full(n, key_hz(key, "ft4") * 2 ** ((OFFSET[k] + sounds(k, v)) / 1200)) for v in values])
            x += 0.05 * np.sin(2 * np.pi * np.cumsum(hz) / sr)
        wav = os.path.join(self.dir, "take.wav")
        write_wav(wav, x, sr)
        sched = os.path.join(self.dir, "schedule.json")
        with open(sched, "w") as f:
            json.dump({"schedule": [[i * hold, v, 0.0] for i, v in enumerate(values)]}, f)
        with self.assertRaises(plt.TableError) as e:
            plt.read_take(wav, plt.read_schedule(sched), 60, "ft4", 0.15, 0.25)
        self.assertIn("at least 0.51 s", str(e.exception))
        with self.assertRaises(plt.TableError) as e:
            plt.read_take(wav, plt.read_schedule(sched), 60, "ft4", 0.3)
        self.assertIn("steps hold 0.700 s", str(e.exception))
        pots = plt.read_take(wav, plt.read_schedule(sched), 60, "ft4", 0.15)
        table, _ = plt.build(pots, "CENTER")
        for k, name in enumerate(plt.POT_NAMES):
            got, want = table["panels"]["CENTER"]["pots"][name]["levels"], true_levels(k, lo, hi)
            self.assertEqual([lv[:2] for lv in got], [lv[:2] for lv in want], name)
            for g, w in zip(got, want):
                self.assertAlmostEqual(g[2], w[2], delta=0.05, msg=f"{name} {g}")

    def test_a_level_that_does_not_rise_is_pooled_and_skipped_values_split(self):
        """D misread 1.2 cents low at 500, in a sweep of every other value: the misread's own
        level would fall, so it is pooled into the one below and counted, and the values skipped
        between levels are split so the levels follow on. Seen failing with the pooling off: the
        table broke its own rule, cents must rise."""
        table, notes = plt.build(plt.read_csv([self.readings(every=2, misread=(2, 500, -1.2))]), "RIGHT")
        self.assertTrue(any(n.startswith("D: 1 levels") for n in notes), notes)
        self.assertEqual(table["source"]["panels"]["RIGHT"]["pooled_not_rising"], 1)
        for name, pot in table["panels"]["RIGHT"]["pots"].items():
            lv = pot["levels"]
            self.assertTrue(all(b[0] == a[1] + 1 for a, b in zip(lv, lv[1:])), name)

    def test_cents_sent_read_on_the_synths_cc_map(self):
        """cents_of reads a 10-bit value as codec::ten_bit_to_bipolar does: CC 64's value, 516,
        is 0 cents, and CC 79's, 636, is CC 79's 23.810. Seen failing with the 512-centred scale,
        which read 516 as 0.78."""
        self.assertEqual(plt.cents_of(516), 0.0)
        self.assertAlmostEqual(plt.cents_of(plt.cc_to_ten_bit(79)), 15 / 63 * 100, places=9)
        self.assertAlmostEqual(plt.cents_of(plt.cc_to_ten_bit(40)), -24 / 64 * 100, places=9)
        self.assertEqual((plt.cents_of(0), plt.cents_of(1023)), (-100.0, 100.0))

    def test_the_cc_map_is_bit_replication(self):
        """cc_to_ten_bit is codec::cc_to_ten_bit, (v << 3) | (v >> 4): the night glides of
        2026-12-10 put FINE CC 12 at 96.25 and CC 114 at 919.71. Seen failing with rounding,
        v * 1023 / 127, which gives 97 and 918."""
        self.assertEqual((plt.cc_to_ten_bit(12), plt.cc_to_ten_bit(114)), (96, 919))
        self.assertTrue(all(plt.cc_to_ten_bit(v) == (v << 3) | (v >> 4) for v in range(128)))
        self.assertAlmostEqual(plt.cents_of(96), -52 / 64 * 100, places=9)
        self.assertAlmostEqual(plt.cents_of(919), 50 / 63 * 100, places=9)

    def test_a_sweep_without_the_centre_is_refused(self):
        with self.assertRaises(plt.TableError) as e:
            plt.build(plt.read_csv([self.readings(lo=520, hi=600)]), "LEFT")
        self.assertIn("does not hold 512", str(e.exception))

    def test_runs_fill_one_file_and_breaks_are_named(self):
        """Two panels built into one file by two runs; the file checks; each rule of
        `Levels::new` and of the file is refused with its name."""
        out = os.path.join(self.dir, "pot_law.json")
        path = self.readings()
        self.assertEqual(plt.main(["--panel", "LEFT", path, "--out", out, "--measured", "test"]), 0)
        self.assertEqual(plt.main(["--panel", "RIGHT", path, "--out", out]), 0)
        self.assertEqual(plt.main(["--check", out]), 0)
        with open(out) as f:
            table = json.load(f)
        self.assertEqual(sorted(table["panels"]), ["LEFT", "RIGHT"])
        self.assertEqual(sorted(table["source"]["panels"]), ["LEFT", "RIGHT"])
        good = [[500, 506, -0.9555], [507, 511, -0.5], [512, 516, 0.0]]

        def with_levels(levels):
            return {**table, "panels": {"LEFT": {"levels": levels}}}
        for broken, why in [
            ({**table, "format": "ps3300-pot-law/1"}, "format"),
            ({**table, "extra": 1}, "unknown fields"),
            ({**table, "panels": {}}, "no panels"),
            ({**table, "panels": {"MIDDLE": {"levels": good}}}, "not one of"),
            ({**table, "panels": {"LEFT": {"levels": good, "pots": {"H": {"levels": good}}}}}, "pot 'H'"),
            (with_levels(good[:1]), "at least 2"),
            (with_levels([[500, 506, -1.0], [507, 1024, 0.0]]), "past 1023"),
            (with_levels([[500, 506, -1.0], [508, 516, 0.0]]), "follow on"),
            (with_levels([[500, 506, 0.5], [507, 516, 0.0]]), "must rise"),
            (with_levels([[500, 511, -1.0], [512, 516, 0.2]]), "holds 512"),
            (with_levels([[500.0, 506, -1.0], [507, 516, 0.0]]), "whole 10-bit"),
        ]:
            with self.assertRaises(plt.TableError) as e:
                plt.check(broken)
            self.assertIn(why, str(e.exception))

    def test_the_format_is_the_one_the_workstation_reads(self):
        """The script and crates/ps3300-core/src/pot_law.rs name the same format, panels and pots,
        and the file the workstation embeds is where the script writes by default."""
        with open(os.path.join(ROOT, "crates", "ps3300-core", "src", "pot_law.rs")) as f:
            rust = f.read()
        self.assertEqual(re.search(r'pub const FORMAT: &str = "([^"]+)";', rust).group(1), plt.FORMAT)
        self.assertEqual(re.search(r'pub const TABLE_PATH: &str = "([^"]+)";', rust).group(1), "reference/calibration/pot_law.json")
        names = re.search(r"pub const PANEL_NAMES: \[&str; 3\] = \[([^\]]+)\];", rust).group(1)
        self.assertEqual(re.findall(r'"([^"]+)"', names), plt.PANEL_NAMES)
        pots = re.search(r"pub const POT_NAMES: \[&str; 12\] = \[([^\]]+)\];", rust).group(1)
        self.assertEqual(re.findall(r'"([^"]+)"', pots), plt.POT_NAMES)
        self.assertIn(f"pub const LEVEL_CENTS_MEASURED: f64 = {LEVEL};", rust)
        self.assertIn("deny_unknown_fields", rust)


if __name__ == "__main__":
    unittest.main()
