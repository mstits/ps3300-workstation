"""The synth says one sentence four times in ten seconds: as spoken, on one note, with a larger body,
and as spoken again.

    python3 -I scripts/showcase/says_a_sentence.py --dry-run
    python3 -I scripts/showcase/says_a_sentence.py [--name SESSION]

It needs the app running with the synth connected in multi-channel mode, Call muted, and no Stage mode
on. Open the front panel or Voice Field in the window first. Calibrate the tuning before filming: a
sentence is put in tune only from a calibration.

The sentence is "Black cat", which ships with the app. The instrument makes all of it: the app moves
the resonators, the filters and the tuning a hundred times a second, and plays no recording.

run_player.py has each way the clip can end.
"""
import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import run_player as rp  # noqa: E402

LENGTH_S = 10.0
PHRASE = "Black cat"
# When it is said, what moves for that saying, and what to call it.
SAYINGS = (
    (0.0, {}, "as it was spoken"),
    (2.5, {"pitch": 0.0}, "the same words on one note"),
    (5.0, {"pitch": 1.0, "tract": 0.87}, "the same words from a larger body"),
    (7.5, {"tract": 1.0}, "as it was spoken, again"),
)


def clip():
    calls = [rp.cp.Call(0.0, "run_policy", {"policy": {"name": PHRASE, "phrase": {"name": PHRASE, "set": {"say": True}}}},
                        SAYINGS[0][2])]
    calls += [rp.cp.Call(at, "update_policy", {"job_id": "$job", "phrase": dict(moves, say=True)}, what)
              for at, moves, what in SAYINGS[1:]]
    return rp.cp.Clip("says_a_sentence", "The synth says a sentence four ways", "the front panel or Voice Field", calls, LENGTH_S)


if __name__ == "__main__":
    rp.main(clip())
