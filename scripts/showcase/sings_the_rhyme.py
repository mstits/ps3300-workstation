"""The synth sings "Row, row, row your boat" once through, in ten seconds.

    python3 -I scripts/showcase/sings_the_rhyme.py --dry-run
    python3 -I scripts/showcase/sings_the_rhyme.py [--name SESSION]

It needs the app running with the synth connected in multi-channel mode, Call muted, and no Stage mode
on. Open the front panel or Voice Field in the window first. Calibrate the tuning before filming: a
phrase is put in tune only from a calibration.

The phrase is "Row your boat", which ships with the app. The tune is in the phrase, so the script only
starts it. It is sung a little faster than it is kept, to fit the ten seconds.

run_player.py has each way the clip can end.
"""
import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import run_player as rp  # noqa: E402

LENGTH_S = 10.0
PHRASE = "Row your boat"
SPEED = 1.08


def clip():
    calls = [rp.cp.Call(0.0, "run_policy", {"policy": {"name": PHRASE, "phrase": {
        "name": PHRASE, "set": {"say": True, "speed": SPEED}}}}, "the whole rhyme, once")]
    return rp.cp.Clip("sings_the_rhyme", "The synth sings a rhyme", "the front panel or Voice Field", calls, LENGTH_S)


if __name__ == "__main__":
    rp.main(clip())
