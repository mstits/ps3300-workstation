"""Three requests while a short waltz plays: darker, a vowel, wider. Then three undos, one after the
other, and the sound it began with is back under the last chord. Every change shows on the front
panel as it is made. An original tune in C, 96 beats a minute.

    python3 -I scripts/showcase/ask_watch_undo.py --dry-run
    python3 -I scripts/showcase/ask_watch_undo.py [--name SESSION]

It needs the app running with the synth connected in multi-channel mode. The requests are ordinary
apply_semantic_patch calls, the ones an assistant makes. The waltz moves no knob, so what moves on
the panel is only what was asked for. Leave the window alone while it plays: a touch there takes control
back, which stops the tune.
"""
import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import clip_player as cp  # noqa: E402

BPM = 96
BEAT_MS = 60000.0 / BPM
BAR_MS = 3 * BEAT_MS
END_CHORD_MS = 2500.0
SONG_MS = 4 * BAR_MS + END_CHORD_MS
START_S = 2.0
UNDO_APART_S = 0.8            # the third falls in the clip's last second, so the panel does not stand still at the end

# (bass key, chord keys on beats 2 and 3, tune as (beat, beats, key)). Every key plays all three panels.
BARS = [
    (48, [64, 67], [(0, 1, 76), (1, 1, 79), (2, 1, 84)]),   # C
    (57, [64, 69], [(0, 2, 81), (2, 1, 76)]),               # A minor
    (50, [65, 69], [(0, 1, 77), (1, 1, 81), (2, 1, 86)]),   # D minor
    (55, [65, 71], [(0, 2, 83), (2, 1, 79)]),               # G seventh
]
LAST = [48, 64, 67, 84]                                     # C
SOUNDS_FOR = 0.9

VOICE = {"sg_waveform": "sawtooth", "cutoff": 0.62, "peak": 0.10, "em_attack": 0.15, "em_decay": 0.75, "em_sustain": 0.60,
         "em_release": 0.50, "reso_1": 0.30, "reso_2": 0.30, "reso_3": 0.30}
START = cp.whole_sound([dict(VOICE, scale=scale) for scale in ("ft8", "ft8", "ft4")], (0.42, 0.42, 0.38), tuning=False)

# (name, what was asked, the change). The vowel's three bands are the acoustic guide's "ah".
REQUESTS = [
    ("Darker", "Make it darker.", {"all_panels": {"cutoff": 0.32}}),
    ("Ah", "Now let it say ah.", {"all_panels": {"reso_intensity": 0.82, "reso_1": 0.50, "reso_2": 0.59, "reso_3": 0.74}}),
    ("Wider", "Make it wider.", {"panel_1": {"fine_cents": -9.0}, "panel_3": {"fine_cents": 9.0}}),
]


def notes():
    """The waltz as (start_ms, end_ms, keys)."""
    out = []
    for n, (bass, chord, tune) in enumerate(BARS):
        t = n * BAR_MS
        out.append((t, t + 3 * BEAT_MS * SOUNDS_FOR, [bass]))
        out += [(t + b * BEAT_MS, t + (b + 0.5) * BEAT_MS, chord) for b in (1, 2)]
        out += [(t + b * BEAT_MS, t + (b + long * SOUNDS_FOR) * BEAT_MS, [key]) for b, long, key in tune]
    return out + [(4 * BAR_MS, SONG_MS - 100.0, LAST)]


def trajectory():
    events = [{"time_norm": round(t / SONG_MS, 6), "notes": keys, "action": action}
              for start, end, keys in notes() for t, action in ((start, "hold"), (end, "release"))]
    # One keyframe that names no knob: the gesture plays notes and leaves every control to the requests.
    return {"name": "Short waltz", "duration_ms": int(SONG_MS), "keyframes": [{"time_norm": 0.0}],
            "audition_notes": sorted(events, key=lambda e: (e["time_norm"], e["action"] == "hold"))}


def clip():
    bar = BAR_MS / 1000
    calls = [*cp.set_quietly(0.0, START, "Plain", "A plain sound to begin with", "set the starting sound"),
             cp.Call(cp.READY_S, "set_microtuning", {"mode": "equal", "use_calibration": True}, "tune the 36 keys by the last calibration"),
             cp.Call(START_S, "play_trajectory",
                     {"trajectory": trajectory(), "rationale": "A waltz to change the sound under"}, "the waltz")]
    calls += [cp.Call(round(START_S + (n + 1) * bar, 3), "apply_semantic_patch",
                      {"patch_name": name, "rationale": asked, "patch": patch}, asked) for n, (name, asked, patch) in enumerate(REQUESTS)]
    calls += [cp.Call(round(START_S + 4 * bar + n * UNDO_APART_S, 3), "undo_or_redo", {"direction": "undo"}, f"undo {name}")
              for n, (name, _, _) in enumerate(reversed(REQUESTS))]
    return cp.Clip("Ask, watch, undo", "you see each change as it is made, and you can take it back", "the front panel, all of it in view",
                   calls, START_S + SONG_MS / 1000 + 0.75)


if __name__ == "__main__":
    cp.main(clip())
