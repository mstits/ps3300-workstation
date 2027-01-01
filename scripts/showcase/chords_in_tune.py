"""Every chord in tune: nine chords on eight roots in ten seconds, and before each one the 12 tuning
knobs of a panel that is silent turn to that chord's own pure intervals.

    python3 -I scripts/showcase/chords_in_tune.py --dry-run
    python3 -I scripts/showcase/chords_in_tune.py [--name SESSION]

Open the front panel in the window first, and Voice Field if there is room. Run calibrate_tuning first.
The score below is written to a MIDI file in the app's own exports folder by export_gesture, and
play_midi_file plays it with adaptive_ji: it picks the panel and works out the tuning, chord by chord.
One tuning of twelve notes cannot do this. A is 3/2 over D, 5/4 over F and the root of A7.
Under the last chord, which has no chord after it to tune for, the three filters close in small steps.
"""
import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

import clip_player as cp  # noqa: E402

CHORD_S = 1.0
LAST_S = 2.0
# name, keys from the bass up. The top notes make the tune: D C D E G D D C# D.
CHORDS = (
    ("D", [50, 57, 66, 69, 74]),
    ("F", [53, 60, 65, 69, 72]),
    ("Bb", [58, 62, 65, 70, 74]),
    ("C", [48, 55, 64, 67, 76]),
    ("Eb", [51, 58, 67, 70, 79]),
    ("Gm", [55, 62, 67, 70, 74]),
    ("E7", [52, 59, 64, 68, 74]),
    ("A7", [57, 64, 67, 69, 73]),
    ("D", [50, 57, 62, 66, 74]),
)
LENGTH_S = CHORD_S * (len(CHORDS) - 1) + LAST_S   # 10 s
FILE = "clip-chords-in-tune.mid"
STARTS_AT_S = 2.5
SOUND = {"sg_waveform": "sawtooth", "scale": "ft8", "cutoff": 0.44, "peak": 0.12, "em_attack": 0.22, "em_decay": 0.85,
         "em_sustain": 0.8, "em_release": 0.42}
# 63 of 127. At 91 the first take on the synth peaked at -3.6 dBFS, where the level guard stops a clip at -3.
# By the measured law of the knob (VOLUME_DB in curves.rs) this is 4.9 dB less.
VOLUME = 0.495
NOTES_TRACK = 5            # where export_gesture puts notes that name no panel; play_midi_file's dry run lists the tracks
# (ms into the last chord, CUT OFF)
CLOSING = tuple((200 * n, round(SOUND["cutoff"] - 0.02 * n, 2)) for n in range(1, 10))


def score():
    """The chords as a gesture that moves no knob, which is what export_gesture writes to a file."""
    notes = []
    for i, (_, keys) in enumerate(CHORDS):
        start = i * CHORD_S
        notes.append((None, start, LENGTH_S if i == len(CHORDS) - 1 else start + CHORD_S - 0.02, keys))
    return {"name": "Nine chords", "duration_ms": int(round(LENGTH_S * 1000)),
            "keyframes": [{"time_norm": 0.0, "patch_target": {}}], "audition_notes": cp.note_events(notes, LENGTH_S)}


def closing():
    """The filters' steps under the last chord. Only that one is held long enough for them."""
    return [{"track": NOTES_TRACK, "min_hold_ms": int(1000 * (CHORD_S + LAST_S) / 2), "after_ms": ms, "delayed": {"cutoff": cutoff}}
            for ms, cutoff in CLOSING]


def clip():
    return cp.Clip(
        "Every chord in tune", "each chord gets its own pure tuning, on a panel that is silent, before it sounds",
        "the front panel with the three TEMPERAMENT ADJUST rows in view, and Voice Field",
        [*cp.set_quietly(0.0, cp.whole_sound([SOUND] * 3, [VOLUME] * 3), "Nine chords",
                         "The same plain sawtooth on three panels, every tuning knob at zero", "set the starting sound"),
         cp.Call(cp.READY_S, "export_gesture", {"trajectory": score(), "tempo_bpm": 120, "save_mid": FILE},
                 f"write the score to exports/{FILE}"),
         cp.Call(STARTS_AT_S, "play_midi_file", {"path": "$export", "tuning": "adaptive_ji", "ji_limit": 7, "note_automation": closing()},
                 "nine chords, each on a panel tuned for it"),
         cp.tuning_to_zero(STARTS_AT_S + LENGTH_S + 1.5)],
        STARTS_AT_S + LENGTH_S + 2.2)


if __name__ == "__main__":
    cp.main(clip())
