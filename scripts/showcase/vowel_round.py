"""Three panels sing a round: LEFT starts "Row, Row, Row Your Boat", CENTER comes in one line later
an octave up, RIGHT one line after that, an octave higher again. No words, only their vowels: each
syllable sets its panel's three resonators, and a long vowel turns into its second half while it
sounds. The tune was printed in 1881. 11.25 s, in D.

    python3 -I scripts/showcase/vowel_round.py --dry-run
    python3 -I scripts/showcase/vowel_round.py [--name SESSION]

It needs the app running with the synth connected in multi-channel mode, and a calibrate_tuning not
long before, since the three panels sing in octaves. Open Vowels first: using the window stops the round.

The vowels are preset 60's, measured on LEFT. CENTER and RIGHT use the same table, moved up a
little for a shorter throat; theirs are not measured.
"""
import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import clip_player as cp  # noqa: E402

LINE_MS = 2500.0              # a line is two bars of 6/8
EIGHTH_MS = LINE_MS / 12
END_CHORD_MS = 1250.0
SONG_MS = 4 * LINE_MS + END_CHORD_MS
START_S = 2.0                 # the patch is sent at 0

# Knobs of the three resonators for a vowel, as preset 60 lists them.
VOWELS = {
    "a": (0.504, 0.559, 0.724), "i": (0.307, 0.709, 0.764), "u": (0.331, 0.512, 0.701),
    "E": (0.441, 0.661, 0.724), "O": (0.457, 0.504, 0.717), "I": (0.386, 0.677, 0.732),
    "V": (0.480, 0.575, 0.717),
}

# (syllable, semitones over the tonic, eighths, the vowel, what a long vowel turns into)
LINES = [
    [("Row", 0, 3, "O", "u"), ("row", 0, 3, "O", "u"), ("row", 0, 2, "O", "u"), ("your", 2, 1, "O", None), ("boat", 4, 3, "O", "u")],
    [("Gent", 4, 2, "E", None), ("ly", 2, 1, "i", None), ("down", 4, 2, "a", "u"), ("the", 5, 1, "V", None), ("stream", 7, 6, "I", "i")],
    [(s, key, 1, v, None) for key in (12, 7, 4, 0) for s, v in (("Mer", "E"), ("ri", "I"), ("ly", "i"))],
    [("Life", 7, 2, "a", "i"), ("is", 5, 1, "I", None), ("but", 4, 2, "V", None), ("a", 2, 1, "V", None), ("dream", 0, 6, "I", "i")],
]

# One singer a panel: the tonic's key, how far the resonators move up, and the volume. At 8' a key
# sounds an octave below its name, so these sing from D2, D3 and D4.
SINGERS = [
    {"panel": 1, "tonic": 50, "throat": 0.0, "volume": 0.50, "ends_on": 0},
    {"panel": 2, "tonic": 62, "throat": 0.015, "volume": 0.44, "ends_on": 4},
    {"panel": 3, "tonic": 74, "throat": 0.03, "volume": 0.44, "ends_on": 7},
]

GAP_MS = 40.0                 # between two notes, as in preset 60
VOWEL_AHEAD_MS = 10.0         # the resonators are there before the note is
TURN_FROM, TURN_TO = 0.4, 0.9  # where in a note a long vowel turns
CUTOFF_REST, CUTOFF_FULL = 0.50, 0.62

VOICE = {"sg_waveform": "sawtooth", "scale": "ft8", "cutoff": CUTOFF_REST, "peak": 0.0, "em_attack": 0.197, "em_decay": 1.0,
         "em_sustain": 0.898, "em_release": 0.197, "reso_intensity": 0.898}


def sung(i):
    """The notes of singer `i` as (start_ms, end_ms, key, vowel, turns_into, syllable). It enters on
    line `i` of the round and ends on its own note of the last chord."""
    who, t, notes = SINGERS[i], i * LINE_MS, []
    for line in LINES[:len(LINES) - i]:
        for syllable, over, eighths, vowel, into in line:
            end = t + eighths * EIGHTH_MS
            notes.append((t, end - GAP_MS, who["tonic"] + over, vowel, into, syllable))
            t = end
    notes.append((t, SONG_MS - GAP_MS, who["tonic"] + who["ends_on"], "a", "u", "ah"))
    return notes


def bands(vowel, throat):
    return tuple(b + throat for b in VOWELS[vowel])


def movement(i):
    """What singer `i`'s knobs do: field -> [(ms, value)], straight lines between."""
    who, notes = SINGERS[i], sung(i)
    out = {f"reso_{b}": [] for b in (1, 2, 3)}
    for start, end, _, vowel, into, _ in notes:
        first, last = bands(vowel, who["throat"]), bands(into or vowel, who["throat"])
        there = max(0.0, start - VOWEL_AHEAD_MS)
        for b in (1, 2, 3):
            line = out[f"reso_{b}"]
            if line:
                line.append((there - 10.0, line[-1][1]))
            line.append((there, first[b - 1]))
            if into:
                line.append((start + TURN_FROM * (end - start), first[b - 1]))
                line.append((start + TURN_TO * (end - start), last[b - 1]))
    out["cutoff"] = [(0.0, CUTOFF_REST)]
    for n in range(i, 5):       # one breath a line, opening to its middle
        t, long = n * LINE_MS, LINE_MS if n < 4 else END_CHORD_MS
        out["cutoff"] += [(t, CUTOFF_REST), (t + long / 2, CUTOFF_FULL), (t + long, CUTOFF_REST)]
    return out


def level(i):
    """Singer `i`'s volume: up from half as it enters, down at the end."""
    v, t = SINGERS[i]["volume"], i * LINE_MS
    return [(t, v / 2), (t + 300.0, v), (SONG_MS - 600.0, v), (SONG_MS, v / 3)]


def at(line, ms):
    """The value of a line of (ms, value) at `ms`."""
    if ms <= line[0][0]:
        return line[0][1]
    for (t0, a), (t1, b) in zip(line, line[1:]):
        if ms <= t1:
            return b if t1 <= t0 else a + (b - a) * (ms - t0) / (t1 - t0)
    return line[-1][1]


def keyframes():
    """One list for the three singers. A field left out of a keyframe holds its last value there, so
    a knob on its way somewhere is written at every other singer's keyframe too."""
    lines = {(f"panel_{i + 1}", f): line for i in range(3) for f, line in movement(i).items()}
    lines.update({("mixer", f"ch{i + 1}_volume"): level(i) for i in range(3)})
    enters = {i: max(0.0, i * LINE_MS - 20.0) for i in range(3)}
    times = sorted({round(t, 3) for line in lines.values() for t, _ in line} | set(enters.values()) | {0.0, SONG_MS})
    out, last = [], {}
    for t in times:
        target = {}
        for (part, field), line in lines.items():
            v = round(at(line, t), 4)
            if last.get((part, field)) != v:
                target.setdefault(part, {})[field] = last[(part, field)] = v
        for i, enter in enters.items():
            on = t >= enter
            if last.get(i) != on:
                target.setdefault("mixer", {})[f"ch{i + 1}_on"] = last[i] = on
        out.append({"time_norm": round(t / SONG_MS, 6), "patch_target": target})
    return out


def notes():
    out = []
    for i, who in enumerate(SINGERS):
        for start, end, key, *_ in sung(i):
            for t, action in ((start, "hold"), (end, "release")):
                out.append({"time_norm": round(t / SONG_MS, 6), "notes": [key], "action": action, "panel": who["panel"]})
    return sorted(out, key=lambda e: (e["time_norm"], e["action"] == "hold"))


def clip():
    first = [{f"reso_{b + 1}": round(v, 4) for b, v in enumerate(bands(sung(i)[0][3], who["throat"]))} for i, who in enumerate(SINGERS)]
    patch = cp.whole_sound([dict(VOICE, **mouth) for mouth in first], [who["volume"] / 2 for who in SINGERS],
                           on=(True, False, False), tuning=False)
    gesture = {"name": "Vowel round", "duration_ms": int(SONG_MS), "keyframes": keyframes(), "audition_notes": notes()}
    return cp.Clip(
        "The round", "three panels sing a round, each with a mouth of its own", "the front panel with Vowels open beside it",
        [*cp.set_quietly(0.0, patch, "Three singers", "One voice a panel, for a round", "set the three voices"),
         cp.Call(cp.READY_S, "set_microtuning", {"mode": "equal", "use_calibration": True}, "tune the 36 keys by the last calibration"),
         cp.Call(START_S, "play_trajectory",
                 {"trajectory": gesture, "rationale": "LEFT begins, CENTER and RIGHT follow a line apart"}, "the round")],
        START_S + SONG_MS / 1000 + 0.75)


if __name__ == "__main__":
    cp.main(clip())
