"""The cloud lands: every key of the keyboard sounds with its tuning adrift, then a five note chord is
left and comes into tune. Ten seconds, one run_swarm call, and beside it the volumes and filters open a
step at a time.

    python3 -I scripts/showcase/cloud_lands.py --dry-run
    python3 -I scripts/showcase/cloud_lands.py [--name SESSION]

Open Stage in the window first, then SET UP, DISPLAY, RINGS, and close SET UP: the rings draw the 36
tone generators, and each bar leans by its cents from equal temperament.

    0.0 to 5.0 s   two legs with all 49 keys on all three panels, the bars leaning every way
    5.0 to 7.5 s   the third leg: C G E A D alone, still adrift, the bars closing in
    7.5 to 10 s    the fourth leg: the same chord in just intonation

The chord is C3 G3 E4 A4 D5, a C major sixth with an added ninth: 1/1, 3/2, 5/4, 5/3 and 9/8 over C. Run
calibrate_tuning first: the landing is as good as the last calibration.
"""
import math
import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

import clip_player as cp  # noqa: E402
from panel_moves import between  # noqa: E402

CHORD = [48, 55, 64, 69, 74]
RATIOS = {0: (1, 1), 2: (9, 8), 4: (5, 4), 7: (3, 2), 9: (5, 3)}
LEGS, LEG_S = 4, 2.5
SEED = 7
STARTS_AT_S = 1.5
CLOUD_VOLUME = 0.30     # 147 notes at once are loud
SOUND = {"sg_waveform": "sawtooth", "scale": "ft4", "cutoff": 0.24, "peak": 0.10, "em_attack": 0.45, "em_decay": 0.8,
         "em_sustain": 0.9, "em_release": 0.62}
# Seconds from the first note, the three volumes, the three filters, and straight lines between. It begins
# after the last loud leg has let go.
OPENING = ((5.3, 0.30, 0.24), (6.3, 0.42, 0.35), (7.0, 0.45, 0.40), (8.2, 0.48, 0.44))
TICK_S = 0.05           # between two calls: no line is steeper than a step of 127 in this time


def landing():
    """Cents from equal temperament for each pitch class, C to B; 0 for one the chord does not have."""
    out = [0.0] * 12
    for pc, (n, d) in RATIOS.items():
        out[pc] = round(1200.0 * math.log2(n / d) - 100.0 * pc, 2)
    return out


def swarm():
    # One cent of movement is left at the end, not the default three: enough to see, too little to hear as off.
    return {"chord": CHORD, "legs": LEGS, "leg_ms": int(LEG_S * 1000), "landing": landing(), "seed": SEED, "spread_end_cents": 1.0}


def steps():
    """(seconds from the first note, volume, filter) each time a knob gets to its next step, both in steps of
    127. Nothing goes up by more than one: four jumps of 4 to 8 steps left four low thumps in the first take
    on the synth."""
    out = [(OPENING[0][0], *(round(127 * v) for v in OPENING[0][1:]))]
    for tick in range(1, round((OPENING[-1][0] - OPENING[0][0]) / TICK_S) + 1):
        at = OPENING[0][0] + tick * TICK_S
        knobs = [round(127 * between({t: p[i] for t, *p in OPENING}, at)) for i in (0, 1)]
        if knobs != list(out[-1][1:]):
            out.append((round(at, 3), *knobs))
    return out[1:]


def opening():
    """The calls that open the volumes and the filters, each with the knobs that move and no other."""
    calls, last = [], [round(127 * v) for v in OPENING[0][1:]]
    for at, volume, cutoff in steps():
        patch = {}
        if cutoff != last[1]:
            patch["all_panels"] = {"cutoff": round(cutoff / 127, 4)}
        if volume != last[0]:
            patch["mixer"] = {f"ch{i}_volume": round(volume / 127, 4) for i in (1, 2, 3)}
        last = [volume, cutoff]
        calls.append(cp.Call(round(STARTS_AT_S + at, 3), "apply_semantic_patch",
                             {"patch": patch, "patch_name": "Cloud, opening", "rationale": "Fifteen notes are left of 147: open up"},
                             f"volumes {volume}, filters {cutoff} of 127"))
    return calls


def clip():
    calls = [*cp.set_quietly(0.0, cp.whole_sound([SOUND] * 3, [CLOUD_VOLUME] * 3), "Cloud start",
                             "A soft sawtooth, low enough for every key at once", "set the starting sound"),
             cp.Call(STARTS_AT_S, "run_swarm", swarm(), "every key, then the chord"), *opening()]
    end = STARTS_AT_S + LEGS * LEG_S
    calls.append(cp.tuning_to_zero(end + 1.8))
    return cp.Clip("The cloud lands", "36 drifting tone generators close in, and one chord lands in tune",
                   "Stage, with SET UP, DISPLAY at RINGS, and SET UP closed again", calls, end + 2.5)


if __name__ == "__main__":
    cp.main(clip())
