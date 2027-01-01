"""Four bars that build a loop: a bass on LEFT, chords on CENTER, a run on RIGHT, each recorded as a
layer while it is played, then a tune over all three. An original vamp in D dorian, 96 beats a
minute, so a bar is 2.5 s.

    python3 -I scripts/showcase/loop_layers.py --dry-run
    python3 -I scripts/showcase/loop_layers.py [--name SESSION]

It needs the app running with the synth connected in multi-channel mode and its audio input open. It
clears the loop first: save one you want to keep before you run this. The synth plays each part once. The repeats come from this computer's output, not
from the synth: synth.wav holds what was played, loop.wav the layers, and both start together.

The looper's one button is pressed for each layer. A press that ends a layer takes effect when the
audio has come in, so the press that starts the next one waits PRESS_APART_S, and every part after
the first comes in after its downbeat.
"""
import os
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import clip_player as cp  # noqa: E402

BPM = 96
SIXTEENTH_MS = 60000.0 / BPM / 4
BAR_MS = 16 * SIXTEENTH_MS
END_CHORD_MS = 1500.0
SONG_MS = 4 * BAR_MS + END_CHORD_MS
START_S = 2.0
PRESS_APART_S = 0.15

LEFT, CENTER, RIGHT = 1, 2, 3
# (panel, bar, sixteenth, sixteenths long, keys). LEFT and CENTER are at 8', an octave under the key.
BASS = [(LEFT, 0, 0, 3, [50]), (LEFT, 0, 4, 2, [57]), (LEFT, 0, 6, 2, [60]),
        (LEFT, 0, 8, 3, [55]), (LEFT, 0, 12, 2, [59]), (LEFT, 0, 14, 2, [62])]
CHORDS = [(CENTER, 1, s, 1, keys) for s, keys in ((2, [65, 69, 72]), (6, [65, 69, 72]), (10, [65, 67, 71]), (14, [65, 67, 71]))]
RUN = [(RIGHT, 2, 2 + n, 1, [key]) for n, key in enumerate((74, 77, 81, 84, 81, 77, 74, 79, 83, 86, 83, 79, 77, 76))]
TUNE = [(RIGHT, 3, 2, 4, [81]), (RIGHT, 3, 6, 2, [84]), (RIGHT, 3, 8, 4, [83]), (RIGHT, 3, 12, 2, [79]), (RIGHT, 3, 14, 2, [76]),
        (CENTER, 3, 2, 4, [69]), (CENTER, 3, 6, 2, [72]), (CENTER, 3, 8, 4, [71]), (CENTER, 3, 12, 2, [67]), (CENTER, 3, 14, 2, [64])]
END = [(LEFT, 4, 0, None, [50, 57]), (CENTER, 4, 0, None, [65, 69, 72]), (RIGHT, 4, 0, None, [74])]
SCORE = BASS + CHORDS + RUN + TUNE + END
SOUNDS_FOR = 0.85             # of a note's written length

PATCH = cp.whole_sound([
    {"sg_waveform": "sawtooth", "scale": "ft8", "cutoff": 0.44, "peak": 0.40, "em_attack": 0.10, "em_decay": 0.78,
     "em_sustain": 0.70, "em_release": 0.30},
    {"sg_waveform": "rectangle_1", "scale": "ft8", "cutoff": 0.48, "peak": 0.20, "reso_intensity": 0.70,
     "reso_1": 0.40, "reso_2": 0.52, "reso_3": 0.66, "em_attack": 0.10, "em_decay": 0.62, "em_sustain": 0.50, "em_release": 0.40},
    {"sg_waveform": "pulse", "scale": "ft4", "cutoff": 0.42, "peak": 0.30, "em_attack": 0.10, "em_decay": 0.64,
     "em_sustain": 0.50, "em_release": 0.45}], (0.75, 0.40, 0.58), tuning=False)

# What the knobs do, by bar. A knob is still until its panel plays, so each layer keeps its own movement.
MOVES = {
    ("panel_1", "cutoff"): [(0, 0.44), (0.5, 0.68), (1, 0.50), (3, 0.50), (4, 0.66), (4.6, 0.30)],
    ("panel_2", "reso_1"): [(1, 0.40), (2, 0.60), (3, 0.60), (4, 0.42)],
    ("panel_2", "reso_2"): [(1, 0.52), (2, 0.72), (3, 0.72), (4, 0.54)],
    ("panel_2", "reso_3"): [(1, 0.66), (2, 0.86), (3, 0.86), (4, 0.68)],
    ("panel_2", "cutoff"): [(1, 0.48), (2, 0.62), (4, 0.62), (4.6, 0.36)],
    ("panel_3", "cutoff"): [(2, 0.42), (3, 0.78), (3.5, 0.55), (4, 0.80), (4.6, 0.40)],
    ("panel_3", "peak"): [(2, 0.30), (2.5, 0.55), (3, 0.30)],
    ("mixer", "ch1_volume"): [(4.2, 0.75), (4.6, 0.20)],
    ("mixer", "ch2_volume"): [(4.2, 0.40), (4.6, 0.20)],
    ("mixer", "ch3_volume"): [(4.2, 0.58), (4.6, 0.20)],
}


def at(line, bar):
    """The value of a line of (bar, value) at `bar`."""
    if bar <= line[0][0]:
        return line[0][1]
    for (b0, a), (b1, b) in zip(line, line[1:]):
        if bar <= b1:
            return a + (b - a) * (bar - b0) / (b1 - b0)
    return line[-1][1]


def keyframes():
    out = []
    for bar in sorted({b for line in MOVES.values() for b, _ in line} | {0}):
        target = {}
        for (part, field), line in MOVES.items():
            target.setdefault(part, {})[field] = round(at(line, bar), 4)
        out.append({"time_norm": round(bar * BAR_MS / SONG_MS, 6), "patch_target": target})
    return out


def notes():
    out = []
    for panel, bar, sixteenth, long, keys in SCORE:
        start = bar * BAR_MS + sixteenth * SIXTEENTH_MS
        end = SONG_MS - 50.0 if long is None else start + long * SIXTEENTH_MS * SOUNDS_FOR
        for t, action in ((start, "hold"), (end, "release")):
            out.append({"time_norm": round(t / SONG_MS, 6), "notes": keys, "action": action, "panel": panel})
    return sorted(out, key=lambda e: (e["time_norm"], e["action"] == "hold"))


def presses():
    """(at_s, action, what) of the looper: the bass closes the loop, two layers go on top, and it stops as
    the last chord is struck."""
    bar = BAR_MS / 1000
    out = [(START_S, "press", "LOOP"), (START_S + bar, "press", "CLOSE LOOP")]
    for n in (1, 2):
        out += [(START_S + n * bar + PRESS_APART_S, "press", "ADD LAYER"), (START_S + (n + 1) * bar, "press", "END LAYER")]
    return out + [(START_S + 4 * bar - 0.02, "stop", "STOP LOOP")]


def clip():
    trajectory = {"name": "Loop layers", "duration_ms": int(SONG_MS), "keyframes": keyframes(), "audition_notes": notes()}
    ends = START_S + SONG_MS / 1000 + 0.75
    calls = [cp.Call(0.0, "looper", {"action": "clear"}, "begin with no loop"),
             *cp.set_quietly(0.1, PATCH, "Bass, chords and run", "A part for each panel", "set the three sounds"),
             cp.Call(0.1 + cp.READY_S, "set_microtuning", {"mode": "equal", "use_calibration": True}, "tune the 36 keys by the last calibration")]
    first, *rest = [cp.Call(round(t, 3), "looper", {"action": a}, what) for t, a, what in presses()]
    # The first press goes before the first note, so the loop holds its attack.
    calls += [first, cp.Call(START_S, "play_trajectory",
                             {"trajectory": trajectory, "rationale": "Each bar is played once and the loop repeats it"}, "the three parts and the tune")]
    calls += rest + [cp.Call(ends, "looper", {"action": "clear"}, "let the loop go")]
    return cp.Clip("Build a loop", "one player becomes three", "Stage, on PATCH, with DISPLAY at LOOP and SET UP closed", calls, ends + 0.2)


def main(argv=None):
    argv = sys.argv[1:] if argv is None else list(argv)
    # The layers are heard only in the recording's loop.wav, and starting it readies the looper for the
    # first call, so this clip always records.
    if not any(a == "--name" or a.startswith("--name=") for a in argv):
        argv += ["--name", time.strftime("loop_layers_%Y%m%d_%H%M%S", time.gmtime())]
    cp.main(clip(), argv)


if __name__ == "__main__":
    main()
