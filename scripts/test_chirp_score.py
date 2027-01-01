"""Chirp's table is written by its script, so a number changed by hand is found here."""

import subprocess
import sys
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().with_name("chirp_score.py")


class ChirpScore(unittest.TestCase):
    def test_the_table_is_the_one_the_script_writes(self):
        run = subprocess.run([sys.executable, "-B", str(SCRIPT), "--check"], capture_output=True, text=True, timeout=60)
        self.assertEqual(run.returncode, 0, run.stderr)


if __name__ == "__main__":
    unittest.main()
