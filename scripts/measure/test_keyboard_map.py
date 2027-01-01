"""Offline keyboard profile tests using a synthetic five-pass input."""
import json
import tempfile
import unittest
from pathlib import Path

from keyboard_map import build


class KeyboardTest(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        keys = [k for k in range(48, 97) if k != 60]
        for panel in range(1, 4):
            offset = -24 if panel == 3 else 0
            for cycle in range(5):
                notes = []
                for key in [60] + keys[cycle::5]:
                    cents = [3, 1, 5, 2, 4][cycle]
                    hz = 440 * 2 ** ((key + offset + cents / 100 - 69) / 12)
                    notes.append(dict(key=key, measured=dict(
                        verdict="wrong_note" if key == 48 else "ok", expected_midi=key + offset,
                        measured_hz=hz, attack_ms=500 + cycle, cents_off=cents, level_dbfs=-30)))
                path = self.root / f"pass{cycle+1}-{panel}.json"
                path.write_text(json.dumps(dict(panel=panel, started=cycle + 1,
                    input=dict(device="fake"), expect_offset_semitones=offset,
                    level_guard=dict(watching=True), notes=notes)))

    def profile(self):
        return build(self.root, "test", "2026-12-24")

    def test_missing_key_and_real_median_take(self):
        p = self.profile()["panels"][2]
        self.assertEqual(len(p["keys"]), 49)
        self.assertIsNone(p["keys"][0])
        self.assertEqual(p["keys"][12][0], 3)
        self.assertEqual(p["keys"][12][3], 500)
        self.assertAlmostEqual(p["keys"][12][1], 65.52, delta=0.02)

    def test_mismatched_retry_rejected(self):
        take = json.loads((self.root / "pass1-1.json").read_text())
        take["notes"] = take["notes"][1:2]
        take["notes"][0]["measured"]["verdict"] = "ok"
        path = self.root / "1-48-retry.json"
        path.write_text(json.dumps(take))
        self.assertIsNotNone(self.profile()["panels"][0]["keys"][0])
        take["panel"] = 3
        path.write_text(json.dumps(take))
        with self.assertRaises(ValueError):
            self.profile()

    def test_different_input_and_unordered_anchors_rejected(self):
        path = self.root / "pass2-3.json"
        take = json.loads(path.read_text())
        for change in (dict(started=1), dict(input=dict(device="other"))):
            path.write_text(json.dumps({**take, **change}))
            with self.assertRaises(ValueError):
                self.profile()


if __name__ == "__main__":
    unittest.main()
