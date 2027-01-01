"""Numeric model checks only. No MIDI, capture devices or app required."""
import json
import tempfile
import unittest
from pathlib import Path

from unit_model import history, thermal, model


class UnitModelTests(unittest.TestCase):
    def test_sensor_range_and_count(self):
        rows = [[t, 2*t-10, 3-t, 1.] for t in range(18, 24)]
        self.assertIsNone(thermal(rows[:4]))
        self.assertIsNone(thermal(rows[:2]*4))
        self.assertEqual(thermal(rows)['cents_per_c'], [2., -1., 0.])
        rows[2][1] += 20
        self.assertEqual(thermal(rows)['cents_per_c'][0], 2.)

    def test_missing_or_invalid_readings(self):
        self.assertIsNone(thermal([]))
        self.assertIsNone(thermal([[20, 0, 1, 2]]*5))
        self.assertIsNone(thermal([[i, 0, 1, float('nan')] for i in range(5)]))

    def test_old_tuning_log_is_partitioned(self):
        with tempfile.TemporaryDirectory() as d:
            path = Path(d)/'history'
            def record(epoch, mins):
                return dict(at_unix_s=epoch+60*mins, minutes_since_power_on=mins,
                            source='calibrate_tuning',panels=[dict(keys=12, bare_cents=0.)]*3)
            rows=[record(1000,1),record(1000,8),record(5000,0),record(5000,10)]
            rows[2]['panels'][0]=None
            path.write_text(''.join(json.dumps(row)+'\n' for row in rows))
            self.assertEqual(history(path), [[[1,0,0,0],[8,0,0,0]]])

    def test_independent_passes_required(self):
        rows=[dict(sha256=str(i)) for i in range(3)]
        with self.assertRaises(ValueError):
            model(rows,rows,{},None,[])

    def test_intensity_stays_with_panel_and_take_including_old_logs(self):
        rows = [dict(sha256=str(i), panel=name, reference=48, keys=[], decay=[], bands=[])
                for i, name in enumerate(['LEFT', 'CENTER', 'RIGHT']*2)]
        rows[0]['r2_intensity_cc'] = 89
        rows[3]['r2_intensity_cc'] = 108
        rows[4]['r2_intensity_cc'] = 89
        keyboard = dict(panels=[dict(offset=0, keys=[])]*3)
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder) / 'history'
            path.touch()
            report = model(rows[:3], rows[3:][::-1], keyboard, path, [])
        self.assertEqual([p['r2_intensity_cc'] for p in report['panels']],
                         [[89,108], [None,89], [None,None]])


if __name__=='__main__':
    unittest.main()
