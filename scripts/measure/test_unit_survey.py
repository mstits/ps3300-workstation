"""Synthetic survey timing checks. No audio files or recording devices needed."""
import json
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import numpy as np

from unit_survey import envelope, measure, r2_intensity


class ResonatorLogTests(unittest.TestCase):
    @staticmethod
    def log():
        def event(kind, data):
            return [0, 0, 0, 0, kind, data, 3, 'accepted']
        prefix = [event('note_on', '91 30 2C'), event('note_off', '81 30 00')] * 53
        rows = prefix + [event('cc', 'B1 32 6C'), event('cc', 'B1 33 7F'),
                         event('cc', 'B1 35 7F')]
        for step in ('3A', '4C', '5E'):
            rows.extend([event('cc', 'B1 34 ' + step), *prefix[:2]])
        return rows

    def test_one_intensity_requires_all_three_steps_in_order(self):
        rows = self.log()
        # The mixer ramps on the global channel before the reference.
        rows.insert(0, [0, 0, 0, 0, 'cc', 'B0 17 3E', 3, 'accepted'])
        self.assertEqual(r2_intensity(rows, 1), 108)
        self.assertIsNone(r2_intensity(rows[:-1], 1))
        self.assertIsNone(r2_intensity(rows, 0))
        for index, data in [(-9, 'B1 34 4C'), (-10, 'B1 35 7E'), (-12, 'B1 32 FF'),
                            (-12, 'B0 32 59'), (-12, 'bad')]:
            rows = self.log()
            rows[index][-3] = data
            self.assertIsNone(r2_intensity(rows, 1))

    def test_gain_or_park_change_cannot_be_hidden_by_later_restore(self):
        for index, kind, data in [(-6, 'cc', 'B1 32 59'), (-4, 'cc', 'B1 33 01'),
                                  (-6, 'sysex', 'F0 42 F7'), (-1, 'cc', 'B1 34 7F')]:
            rows = self.log()
            rows.insert(index, [0, 0, 0, 0, kind, data, 3, 'accepted'])
            if index == -4:
                rows.insert(index, [0, 0, 0, 0, 'cc', 'B1 33 7F', 3, 'accepted'])
            self.assertIsNone(r2_intensity(rows, 1))


class SurveyTimingTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        # Each gate is a rectangle. At the reference pitch the RMS windows
        # span 8 ms and the first completely quiet centre is 4 ms past it.
        end = 63 * 700
        x = np.zeros(end * 48, dtype=np.float32)
        messages = []
        for n in range(63):
            key = 48 + n if n < 49 else 48
            on = 60 + 700 * n
            hold = {0: 405, 1: 435, 59: 405, 61: 422}.get(n, 420)
            gate = {0: 425, 1: 455, 2: 599, 3: 600, 60: 411, 61: 411}.get(n, hold)
            x[on*48:(on+gate)*48] = .25
            messages.extend([
                [0, on, 0, 0, 'note_on', f'90 {key:02X} 2C', 0, 'accepted'],
                [0, on+hold, 0, 0, 'note_off', f'80 {key:02X} 00', 0, 'accepted'],
            ])
        # A louder transient immediately before the last decay gate must
        # neither set the peak nor change the elapsed time from that peak.
        on = 60 + 700 * 61
        x[(on-12)*48:on*48] = .75
        log = dict(messages=messages, demo=False, messages_lost=dict(entries=0),
                   refused=False, audio_rewind=dict(estimated_end_ms=[end]))
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / 'survey.wav'
            path.touch()
            path.with_name('survey_sends.json').write_text(json.dumps(log))
            # Isolate timing from pitch estimation and resonator analysis.
            with patch('unit_survey.load', return_value=(x, 48000)), \
                 patch('unit_survey.pitch', return_value=(130.813, -10)), \
                 patch('unit_survey.spectrum', return_value=(np.arange(6000), np.ones(6000))):
                cls.result = measure(path)

    def test_release_uses_each_logged_note_off(self):
        self.assertIsNone(self.result['r2_intensity_cc'])
        self.assertEqual([k['release'] for k in self.result['keys'][:2]], [24., 24.])

    def test_last_complete_window_counts_but_partial_window_does_not(self):
        self.assertEqual([k['release'] for k in self.result['keys'][2:4]], [183., None])

    def test_note_off_cannot_be_mistaken_for_decay(self):
        self.assertIsNone(self.result['decay'][0])

    def test_all_four_quiet_windows_must_fit_before_note_off(self):
        # The fourth window ends at 422 ms, beyond the 420 ms hold.
        self.assertIsNone(self.result['decay'][1])

    def test_exact_end_counts_and_peak_excludes_pre_roll(self):
        self.assertEqual(self.result['decay'][2], 411.)

    def test_low_note_uses_full_cycle_and_excludes_post_gate_peak(self):
        # At 50 Hz the fourth quiet window spans 404 to 424 ms.
        x = np.zeros(670 * 48)
        x[60*48:(60+401)*48] = .25
        x[(60+424)*48:] = .75
        self.assertIsNone(envelope(x, 48000, 50, 423.5)[3])
        self.assertEqual(envelope(x, 48000, 50, 424)[3], 401.)


if __name__ == '__main__':
    unittest.main()
