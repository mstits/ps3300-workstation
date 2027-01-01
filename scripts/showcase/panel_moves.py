"""The whole panel moves: ten seconds of music in which the three panels take turns and then all
play, and every knob, selector and switch that shapes the sound moves in one play_trajectory call.

    python3 -I scripts/showcase/panel_moves.py --dry-run
    python3 -I scripts/showcase/panel_moves.py [--name SESSION]

Open the front panel in the window first, and run calibrate_tuning before: the 36 tuning knobs move around
the last calibration. Around zero the last chord stood 17 cents apart between two panels. Four bars of 4/4 at
96 BPM, 10 seconds, in D:

    bar 1  LEFT, a bass line            D minor
    bar 2  CENTER joins with chords     B flat major 7
    bar 3  RIGHT joins with sixteenths  G minor 7, then C 9
    bar 4  all three                    D major with an added 9th

A TEMPERAMENT ADJUST knob swings wide only while no key of its note sounds on its panel, and by at
most 4 cents while one does, so the 36 knobs can wave and the music stays in tune. Under the last chord
FINE and the tuning knobs of the notes that sound stand still, so the three panels hold one pitch: with the
4 cents left in, they were planned up to 5.6 apart. The other tuning knobs wave on. MG1 on pitch goes
up by one step only, since the next one already bends by a quarter tone on some panels. The jacks have
no cords here, so the knobs that only scale a jack, the sample and hold and the general envelope stay
still: they would move and change nothing you hear.
"""
import math
import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

import clip_player as cp  # noqa: E402

BPM = 96.0
BEAT_S = 60.0 / BPM
LENGTH_S = 16 * BEAT_S   # 10 s
EIGHTHS = 32
EIGHTH_S = BEAT_S / 2.0
LAST_CHORD = 24          # the eighth it starts at: no control bends a note that sounds from here on
STARTS_AT_S = 1.5        # after the call that sets the sound
RING_S = 0.35            # a key's release may ring this long, so its tuning knob waits for it
WIDE_CENTS, SOUNDING_CENTS = 38.0, 4.0


def music():
    """(panel, start_s, end_s, keys), written in eighths from the start: (start, length, keys)."""
    left = [(0, 1.8, [50]), (2, 0.8, [57]), (3, 1.8, [50]), (5, 1.8, [53]), (7, 0.9, [57]),
            (8, 1.8, [58]), (10, 0.8, [53]), (11, 1.8, [58]), (13, 1.8, [62]), (15, 0.9, [57]),
            (16, 1.8, [55]), (18, 0.8, [62]), (19, 0.9, [55]), (20, 1.8, [48]), (22, 0.8, [55]), (23, 0.9, [48]),
            (24, 8, [50, 57])]
    center = [(8, 2.8, [65, 69, 74]), (11, 1.8, [65, 69, 72]), (13, 2.8, [65, 70, 74]),
              (16, 3.8, [65, 70, 74]), (20, 3.8, [64, 70, 74]), (24, 8, [66, 69, 74, 76])]
    run = [62, 65, 67, 70, 74, 79, 74, 70, 67, 70, 64, 67, 72, 76, 72, 67, 64, 67, 66, 69, 74, 78, 81, 78, 74, 78]
    right = [(15 + i * 0.5, 0.45, [k]) for i, k in enumerate(run)] + [(28, 4, [81, 86])]
    out = []
    for panel, part in ((1, left), (2, center), (3, right)):
        out += [(panel, s * EIGHTH_S, min((s + n) * EIGHTH_S, LENGTH_S), keys) for s, n, keys in part]
    return out


# How much each panel's knobs move in bars 1 to 4: nothing before its turn, all of it in its turn.
TURN = ((1.0, 0.45, 0.3, 0.8), (0.0, 1.0, 0.45, 0.8), (0.0, 0.0, 1.0, 0.8))

# knob: (middle, swing, swings a bar, where in the swing it starts)
KNOBS = {
    "cutoff": (0.50, 0.17, 1.0, 0.75), "peak": (0.32, 0.22, 1.0, 0.0), "expand": (0.30, 0.20, 0.5, 0.25),
    "kbd_filter_balance": (0.0, 0.30, 0.5, 0.0), "kbd_volume_balance": (0.0, 0.20, 0.5, 0.5),
    "sg_pwm_intensity": (0.50, 0.30, 1.0, 0.25), "fine_cents": (0.0, 5.0, 1.0, 0.0),
    "em_attack": (0.14, 0.10, 0.5, 0.5), "em_decay": (0.65, 0.18, 0.5, 0.0), "em_sustain": (0.78, 0.14, 0.5, 0.25),
    "em_release": (0.32, 0.12, 0.5, 0.75), "reso_intensity": (0.52, 0.18, 0.5, 0.0),
    "reso_1": (0.42, 0.12, 1.0, 0.0), "reso_2": (0.57, 0.12, 1.0, 0.33), "reso_3": (0.74, 0.12, 1.0, 0.66),
    "cutoff_mod_mg1": (0.10, 0.10, 0.5, 0.75), "amp_mod": (0.12, 0.12, 0.5, 0.75),
    "mg1_freq": (0.34, 0.08, 0.5, 0.0), "mg2_freq": (0.14, 0.10, 0.5, 0.5),
}

# What flips, by the eighth it flips at. A flip stands until the next one of its row.
SELECTORS = (
    {"sg_waveform": {0: "sawtooth", 2: "rectangle_1", 5: "pwm", 8: "sawtooth", 13: "rectangle_2", 16: "pwm",
                     20: "rectangle_1", 24: "sawtooth"},
     "scale": {0: "ft8", 5: "ft4", 7: "ft8", 13: "ft4", 15: "ft8"},
     "mg1_waveform": {0: "triangle", 3: "saw_1", 7: "saw_2", 16: "rectangle", 24: "triangle"},
     "cutoff_mod_on": {0: False, 3: True, 8: False, 24: True, 28: False},
     "amp_mod_on": {0: False, 5: True, 8: False, 24: True, 28: False}, "reso_mg2_mod_on": {0: False, 2: True, 5: False, 24: True},
     "sg_mod_on": {0: False, 2: True, 7: False}, "sg_mod_reverse": {0: False, 3: True, 24: False}},
    {"sg_waveform": {0: "pwm", 11: "sawtooth", 13: "pwm", 16: "rectangle_2", 20: "sawtooth", 24: "pwm"},
     "scale": {0: "ft4", 11: "ft8", 13: "ft4"},
     "mg1_waveform": {0: "triangle", 11: "saw_1", 13: "rectangle", 24: "triangle"},
     "cutoff_mod_on": {0: False, 11: True, 13: False, 20: True, 26: False},
     "amp_mod_on": {0: False, 13: True, 16: False, 26: True, 29: False}, "reso_mg2_mod_on": {0: False, 8: True, 16: False, 25: True},
     "sg_mod_on": {0: False, 9: True, 15: False}, "sg_mod_reverse": {0: False, 11: True, 25: False}},
    {"sg_waveform": {0: "rectangle_1", 18: "sawtooth", 20: "pulse", 22: "rectangle_2", 24: "sawtooth", 28: "pwm"},
     "scale": {0: "ft4", 18: "ft2", 20: "ft4", 22: "ft2", 24: "ft4"},
     "mg1_waveform": {0: "triangle", 17: "saw_2", 21: "rectangle", 26: "triangle"},
     "cutoff_mod_on": {0: False, 17: True, 21: False, 27: True, 30: False},
     "amp_mod_on": {0: False, 19: True, 23: False, 27: True, 30: False}, "reso_mg2_mod_on": {0: False, 16: True, 22: False, 26: True},
     "sg_mod_on": {0: False, 17: True, 23: False}, "sg_mod_reverse": {0: False, 19: True, 26: False}},
)

# COARSE, semitones by eighth: each panel slides up into its first note. Zero everywhere else.
SLIDES = ({0: -5.0}, {8: -2.0}, {15: -2.0})
VOLUMES = ({0: 0.50, 4: 0.64, 16: 0.52, 24: 0.56, 32: 0.48}, {0: 0.24, 8: 0.42, 12: 0.54, 20: 0.42, 26: 0.50, 32: 0.42},
           {0: 0.24, 15: 0.38, 20: 0.48, 28: 0.50, 32: 0.42})
# MG1 on pitch while its switch is on: one step of the knob. On LEFT that swung the bass by 11 to 12 cents
# either way in the first take on the synth, so the switch stays off in bar 4, where the last chord is held.
VIBRATO = 0.008
SWITCHED_ON = (0, 7, 14)   # the eighth at which each panel's mixer switch goes on


def between(points, x):
    """The straight line through `points`, {x: y}, at `x`."""
    xs = sorted(points)
    if x <= xs[0]:
        return points[xs[0]]
    for a, b in zip(xs, xs[1:]):
        if x <= b:
            return points[a] + (points[b] - points[a]) * (x - a) / (b - a)
    return points[xs[-1]]


def standing(flips, x):
    return flips[max(k for k in flips if k <= x)]


def activity(panel, eighth):
    """How far panel (0 to 2) swings its knobs at an eighth. The last two eighths come to rest."""
    if eighth >= EIGHTHS:
        return 0.0
    return TURN[panel][eighth // 8] * min(1.0, (EIGHTHS - eighth) / 3.0)


def sounds(notes, panel, pitch_class, start_s, end_s):
    return any(p == panel + 1 and s < end_s and e + RING_S > start_s and any(k % 12 == pitch_class for k in keys)
               for p, s, e, keys in notes)


def tuning(notes, panel, eighth):
    """The 12 TEMPERAMENT ADJUST knobs: a wave along the row, small where a note sounds from the
    eighth before to the eighth after, and none there from the last chord on."""
    sounding = SOUNDING_CENTS if eighth < LAST_CHORD else 0.0
    out = []
    for pc in range(12):
        near = sounds(notes, panel, pc, (eighth - 1) * EIGHTH_S, (eighth + 1) * EIGHTH_S)
        swing = sounding if near else WIDE_CENTS
        wave = math.sin(2.0 * math.pi * (eighth / 8.0 - pc / 12.0 - panel / 3.0))
        out.append(round(swing * activity(panel, eighth) * wave, 1))
    return out


def keyframe(notes, eighth):
    patch = {"mixer": {}}
    for p, name in enumerate(cp.PANELS):
        cell = {}
        for knob, (middle, swing, per_bar, start) in KNOBS.items():
            if knob == "fine_cents" and eighth >= LAST_CHORD:
                swing = 0.0
            x = middle + swing * activity(p, eighth) * math.sin(2.0 * math.pi * (eighth / 8.0 * per_bar + start))
            cell[knob] = round(x, 3)
        for field, flips in SELECTORS[p].items():
            cell[field] = standing(flips, eighth)
        cell["sg_mod_mg1"] = VIBRATO if cell["sg_mod_on"] else 0.0
        cell["coarse_semitones"] = SLIDES[p].get(eighth, 0.0)
        cell["temperament_cents"] = tuning(notes, p, eighth)
        patch[name] = cell
        patch["mixer"][f"ch{p + 1}_volume"] = round(between(VOLUMES[p], eighth), 3)
        patch["mixer"][f"ch{p + 1}_on"] = eighth >= SWITCHED_ON[p]
    return {"time_norm": round(eighth / EIGHTHS, 5), "easing": "linear", "patch_target": patch}


def trajectory():
    notes = music()
    return {"name": "Whole Panel", "duration_ms": int(LENGTH_S * 1000),
            "keyframes": [keyframe(notes, k) for k in range(EIGHTHS + 1)],
            "audition_notes": cp.note_events(notes, LENGTH_S)}


def clip():
    gesture = trajectory()
    first = gesture["keyframes"][0]["patch_target"]
    volumes = [first["mixer"][f"ch{i}_volume"] for i in (1, 2, 3)]
    start = cp.whole_sound([first[p] for p in cp.PANELS], volumes, [first["mixer"][f"ch{i}_on"] for i in (1, 2, 3)], tuning=False)
    return cp.Clip(
        "The whole panel moves", "one call moves the knobs, selectors and switches of all three panels in time with the music",
        "the front panel, all of it in view",
        [*cp.set_quietly(0.0, start, "Whole Panel start", "The sound the gesture starts from", "set the starting sound"),
         cp.Call(cp.READY_S, "set_microtuning", {"mode": "equal", "use_calibration": True}, "tune the 36 keys by the last calibration"),
         cp.Call(STARTS_AT_S, "play_trajectory",
                 {"trajectory": gesture, "rationale": "One gesture, three panels, every knob in time", "$tuned": True},
                 "ten seconds, four bars, three panels")],
        STARTS_AT_S + LENGTH_S + 1.0)


if __name__ == "__main__":
    cp.main(clip())
