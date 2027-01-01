"""Offline comparisons of CENTER level and waveform probes."""

import json
from pathlib import Path
import unittest


PROBES = Path(__file__).parent / "probes"


def fraction(value, endpoints):
    low, high = endpoints
    return min(1, max(0, (value - low) / (high - low)))


def targets(policy, bands, consonant):
    """Steady mapping targets in Hz, cents and volume CC, before send timing."""
    inputs = dict(voice_f1_hz=550, voice_upper_peak_hz=1500,
                  voice_hf_centroid_hz=4500, voice_pitch_off_cents=-17,
                  voice_consonant_own_db=consonant)
    levels = dict(zip([(100, 900), (900, 3000), (3000, 7900)], bands))
    result = {}
    for rule in policy["rules"]:
        field = rule["target"]["field"]
        mapping = rule["map"]
        value = (levels[tuple(rule["band_hz"])] if rule["input"] == "voice_band_own_db"
                 else inputs[rule["input"]])
        if mapping["kind"] == "follow":
            value *= mapping["scale"]
        else:
            low, high = mapping["to"]
            value = low + (high - low) * fraction(value, mapping["from"])
        if "duck" in rule:
            duck = rule["duck"]
            value *= 1 - fraction(inputs[duck["input"]], duck["from"])
        if field == "ch_volume":
            value = int(127 * value + 0.5)
        for panel in rule["target"]["panels"]:
            result[panel, field] = value
    return result


class SoftCenterTest(unittest.TestCase):
    def setUp(self):
        self.base = json.loads((PROBES / "shared-peak.json").read_text())
        self.soft = json.loads((PROBES / "soft-center.json").read_text())

    def test_only_center_ceiling_changes(self):
        self.assertEqual(self.soft["name"], "Shared peak - quieter CENTER")
        self.assertNotEqual(self.soft["description"], self.base["description"])
        self.base.update(name=self.soft["name"], description=self.soft["description"])
        center, = (r for r in self.base["rules"] if r["id"] == "p2_level")
        self.assertEqual(center["map"]["to"], [0, 0.19])
        center["map"]["to"][1] = 0.095
        self.assertEqual(self.soft, self.base)

    def test_channels_start_closed_and_each_has_its_own_level_rule(self):
        mixer = self.soft["setup"]["mixer"]
        self.assertEqual([mixer[f"ch{i}_volume"] for i in (1, 2, 3)], [0, 0, 0])
        levels = [(r["id"], r["target"]["panels"], r["map"]["to"][0])
                  for r in self.soft["rules"] if r["target"]["field"] == "ch_volume"]
        self.assertEqual(levels, [("p1_level", [1], 0), ("p2_level", [2], 0), ("air", [3], 0)])

    def test_only_center_volume_moves_across_bands_and_ducking(self):
        for bands, consonant, expected in [
            ((-60, -60, -60), -60, (0, 0)),
            ((-16, -29, -30), -50, (12, 6)),
            ((-60, -14, -60), -50, (24, 12)),
            ((-2, -4, -12), -50, (24, 12)),
            ((-2, -4, -12), -32, (12, 6)),
            ((-2, -4, -12), -25, (0, 0)),
        ]:
            with self.subTest(bands=bands, consonant=consonant):
                before, after = (targets(p, bands, consonant) for p in (self.base, self.soft))
                center = (2, "ch_volume")
                self.assertEqual((before.pop(center), after.pop(center)), expected)
                self.assertEqual(before, after)


class OddReedTest(unittest.TestCase):
    def setUp(self):
        self.reed = json.loads((PROBES / "odd-reed.json").read_text())

    def test_only_center_waveform_changes(self):
        expected = json.loads((PROBES / "quick-speech.json").read_text())
        center = expected["setup"]["panel_2"]
        self.assertEqual((center["sg_waveform"], center["scale"]), ("sawtooth", "ft8"))
        center["sg_waveform"] = "rectangle_1"
        self.assertNotEqual(self.reed["description"], expected["description"])
        expected.update(name="Odd reed", description=self.reed["description"])
        self.assertEqual(self.reed, expected)

    def test_channels_start_closed_and_keep_quick_speech_caps(self):
        mixer = self.reed["setup"]["mixer"]
        self.assertEqual([mixer[f"ch{i}_volume"] for i in (1, 2, 3)], [0, 0, 0])
        levels = [(r["target"]["panels"], r["map"]["to"])
                  for r in self.reed["rules"] if r["target"]["field"] == "ch_volume"]
        self.assertEqual(levels, [([1], [0, 0.26]), ([2], [0, 0.19]), ([3], [0, 0.113])])
