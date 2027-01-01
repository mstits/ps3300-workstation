"""The big swelling chord: three panels enter one after another, three chords rise a step at a time, and
the last one opens over three octaves. Ten seconds, one play_trajectory call.

    python3 -I scripts/showcase/swelling_chord.py --dry-run
    python3 -I scripts/showcase/swelling_chord.py [--name SESSION]

Open the front panel in the window first. Three bars of 4/4 at 72 BPM, 10 seconds, in C:

    bar 1  LEFT holds F and C; CENTER enters on beat 3 with A and C     F major
    bar 2  LEFT moves to G and D, CENTER to G, B and D                  G major
           RIGHT enters on beat 3 and climbs G B D G in eighths
    bar 3  C, G and C under E, G, C and D, and RIGHT climbs C E G C E   C major with an added 9th

The size comes from the harmony and from the filters opening. Each panel slides up a whole tone into
its first chord and its 12 tuning knobs come to rest by bar 3, from up to 60 cents off for notes that do
not sound and up to 9 cents off for those that do.
"""
import math
import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

import clip_player as cp  # noqa: E402
from panel_moves import between  # noqa: E402

BPM = 72.0
BEAT_S = 60.0 / BPM
BEATS = 12
LENGTH_S = BEATS * BEAT_S   # 10 s
FRAMES = 48                 # four a beat
STARTS_AT_S = 1.5
ENTERS = (0.0, 2.0, 6.0)    # the beat each panel enters on
HOME = 8.0                  # the beat every tuning knob is home by: bar 3
IDLE_CENTS, SOUNDING_CENTS = 60.0, 9.0


def music():
    """(panel, start_s, end_s, keys), from (start, length, keys) in beats."""
    left = [(0, 4, [53, 60]), (4, 4, [55, 62]), (8, 4, [48, 55, 60])]
    center = [(2, 2, [69, 72]), (4, 4, [67, 71, 74]), (8, 4, [64, 67, 72, 74])]
    right = [(6, 0.5, [67]), (6.5, 0.5, [71]), (7, 0.5, [74]), (7.5, 0.5, [79]),
             (8, 4, [72]), (8.5, 3.5, [76]), (9, 3, [79]), (9.5, 2.5, [84]), (10, 2, [88])]
    return [(panel, s * BEAT_S, (s + n) * BEAT_S, keys)
            for panel, part in ((1, left), (2, center), (3, right)) for s, n, keys in part]


# Each knob by beat, a row a panel. Straight lines between the points.
CURVES = {
    "cutoff": ({0: 0.16, 4: 0.30, 8: 0.50, 10: 0.66, 12: 0.52}, {0: 0.12, 2: 0.20, 6: 0.38, 8: 0.56, 10: 0.72, 12: 0.58},
               {0: 0.12, 6: 0.30, 8: 0.60, 10: 0.78, 12: 0.64}),
    "peak": ({0: 0.10, 6: 0.38, 10: 0.20, 12: 0.12}, {0: 0.10, 7: 0.42, 10: 0.22, 12: 0.12}, {0: 0.10, 8: 0.45, 11: 0.20, 12: 0.12}),
    "reso_intensity": ({0: 0.20, 8: 0.62, 12: 0.40}, {0: 0.20, 8: 0.66, 12: 0.42}, {0: 0.20, 9: 0.70, 12: 0.45}),
    "reso_1": ({0: 0.28, 8: 0.46, 12: 0.40}, {0: 0.30, 8: 0.50, 12: 0.44}, {0: 0.32, 9: 0.54, 12: 0.48}),
    "reso_2": ({0: 0.42, 8: 0.62, 12: 0.56}, {0: 0.44, 8: 0.66, 12: 0.60}, {0: 0.46, 9: 0.70, 12: 0.62}),
    "reso_3": ({0: 0.60, 8: 0.80, 12: 0.72}, {0: 0.62, 8: 0.82, 12: 0.74}, {0: 0.62, 9: 0.84, 12: 0.76}),
    "sg_pwm_intensity": ({0: 0.20, 8: 0.60, 12: 0.50}, {0: 0.20, 8: 0.75, 12: 0.60}, {0: 0.20, 8: 0.70, 12: 0.55}),
    "mg2_freq": ({0: 0.16, 10: 0.03}, {0: 0.20, 10: 0.04}, {0: 0.24, 10: 0.05}),
    "fine_cents": ({0: -14.0, 8: -4.0}, {0: 14.0, 8: 4.0}, {0: 9.0, 8: 0.0}),
    "em_attack": ({0: 0.62, 7.5: 0.56, 8: 0.45}, {0: 0.62, 7.5: 0.56, 8: 0.45}, {0: 0.45, 6: 0.36, 8: 0.32}),
    "kbd_filter_balance": ({0: 0.25, 9: -0.10}, {0: 0.25, 9: -0.15}, {0: 0.25, 9: -0.15}),
}
VOLUMES = ({0: 0.38, 4: 0.44, 9: 0.48, 12: 0.41}, {0: 0.20, 2: 0.34, 6: 0.42, 9: 0.46, 12: 0.40}, {0: 0.20, 6: 0.34, 10: 0.46, 12: 0.40})
SOUND = ({"sg_waveform": "sawtooth", "scale": "ft8"}, {"sg_waveform": "pwm", "scale": "ft4"}, {"sg_waveform": "sawtooth", "scale": "ft4"})
COMMON = {"em_decay": 0.8, "em_sustain": 0.9, "em_release": 0.62}


def scatter(panel, pitch_class):
    """Where a tuning knob starts, -1 to 1: neighbours on opposite sides, no two rows alike."""
    far = 0.55 + 0.45 * math.sin(2.1 * pitch_class + 1.7 * panel)
    return far if (pitch_class + panel) % 2 else -far


def tuning(panel, beat, played):
    left = max(0.0, 1.0 - max(0.0, beat - ENTERS[panel]) / (HOME - ENTERS[panel]))
    left = left * left * (3.0 - 2.0 * left)
    return [round(scatter(panel, pc) * left * (SOUNDING_CENTS if pc in played else IDLE_CENTS), 1) for pc in range(12)]


def slide(panel, beat):
    """COARSE: a whole tone under until the panel enters, then up to the note within a beat."""
    return round(-2.0 * min(1.0, max(0.0, 1.0 - (beat - ENTERS[panel]))), 3)


def keyframe(frame, played):
    beat = frame * BEATS / FRAMES
    patch = {"mixer": {f"ch{p + 1}_volume": round(between(VOLUMES[p], beat), 3) for p in range(3)}}
    for p, name in enumerate(cp.PANELS):
        cell = {knob: round(between(rows[p], beat), 3) for knob, rows in CURVES.items()}
        cell["coarse_semitones"] = slide(p, beat)
        cell["temperament_cents"] = tuning(p, beat, played[p])
        patch[name] = cell
    return {"time_norm": round(frame / FRAMES, 5), "easing": "linear", "patch_target": patch}


def trajectory():
    notes = music()
    played = [{k % 12 for p, _, _, keys in notes if p == panel for k in keys} for panel in (1, 2, 3)]
    return {"name": "Three Panel Swell", "duration_ms": int(round(LENGTH_S * 1000)),
            "keyframes": [keyframe(f, played) for f in range(FRAMES + 1)],
            "audition_notes": cp.note_events(notes, LENGTH_S)}


def clip():
    gesture = trajectory()
    first = gesture["keyframes"][0]["patch_target"]
    start = cp.whole_sound([dict(COMMON, **SOUND[p], **first[name]) for p, name in enumerate(cp.PANELS)],
                           [first["mixer"][f"ch{i}_volume"] for i in (1, 2, 3)])
    return cp.Clip(
        "The big swelling chord", "three panels swell into one wide chord, with the same moves every time",
        "the front panel, all of it in view",
        [*cp.set_quietly(0.0, start, "Three Panel Swell start", "Filters low, tuning scattered", "set the starting sound"),
         cp.Call(STARTS_AT_S, "play_trajectory",
                 {"trajectory": gesture, "rationale": "Three panels swell into one chord"}, "ten seconds, three chords")],
        STARTS_AT_S + LENGTH_S + 1.5)


if __name__ == "__main__":
    cp.main(clip())
