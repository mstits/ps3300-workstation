"""The score of "Thirty-Six Strings": the form, the 7-limit table and the Standard MIDI File.

All material here is original. The file is built from the lists below with the standard library
only, so it needs no download and builds the same bytes every time:

    python3 -I scripts/showcase/thirty_six_strings_score.py [OUT.mid]

Default output: scripts/showcase/thirty_six_strings.mid beside this file. The runner
(thirty_six_strings.py) plays it in three windows; the form is in MOVEMENTS.

Tracks (index as play_midi_file counts them; 0 is the conductor with the tempo):
  1 glide        movement I: one chord held while the 36 pots glide from 12-TET to 7-limit JI
  2 progression  movement II: 60 chords for the rotating tuning buffer (tuning adaptive_ji)
  3 melody       movement III: a line for LEFT, in fixed 7-limit JI over the beat-locked pair
"""
import math
import os
import struct
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
SMF_NAME = "thirty_six_strings.mid"
DEFAULT_SMF = os.path.join(HERE, SMF_NAME)

PPQ = 480
BPM = 60
# At 60 BPM one beat is one second, so every time below is in seconds and in beats.
TICKS_PER_S = PPQ * BPM // 60

TRACK_GLIDE = 1
TRACK_PROGRESSION = 2
TRACK_MELODY = 3

# The form, seconds from the first recorded sample. Windows are [start, end) in file time.
MOVEMENTS = {
    "I": {"name": "Glide", "window": (0.0, 150.0)},
    "II": {"name": "Rotation", "window": (150.0, 570.0)},
    "III": {"name": "Pulse", "window": (570.0, 900.0)},
}
PIECE_S = 900.0

# 7-limit just intonation above C: 5-limit with 7/5 for the tritone and 7/4 for the minor seventh,
# the table `ps3300_core::adaptive::ratio(JiLimit::Seven, _)` uses.
RATIOS_7_LIMIT = [(1, 1), (16, 15), (9, 8), (6, 5), (5, 4), (4, 3), (7, 5), (3, 2), (8, 5), (5, 3), (7, 4), (15, 8)]


def ji7_cents():
    """Cents each pitch class C to B sits from 12-TET in 7-limit JI above C."""
    return [1200.0 * math.log2(n / d) - 100.0 * s for s, (n, d) in enumerate(RATIOS_7_LIMIT)]


# Movement I: C3 G3 C4 E4 G4 Bb4, the 4:5:6:7 chord on C with its octave and fifth doubled.
GLIDE_KEYS = [48, 55, 60, 64, 67, 70]
GLIDE_START_S = 0.0
GLIDE_END_S = 146.0

# Movement II: one cycle of twelve chords, each (bass key, intervals above the bass). The bass is
# each chord's root, so the rotating buffer tunes every chord as just ratios above its own root.
# Dominant sevenths take 7/4 at ji_limit 7.
CYCLE = [
    (48, [0, 7, 16, 19]),   # C      C3 G3 E4 G4
    (57, [0, 7, 12, 15]),   # Am     A3 E4 A4 C5
    (50, [0, 7, 12, 15]),   # Dm     D3 A3 D4 F4
    (55, [0, 7, 10, 16]),   # G7     G3 D4 F4 B4
    (48, [0, 7, 10, 16]),   # C7     C3 G3 Bb3 E4
    (53, [0, 7, 12, 16]),   # F      F3 C4 F4 A4
    (53, [0, 7, 12, 15]),   # Fm     F3 C4 F4 Ab4
    (48, [0, 4, 7, 12]),    # C      C3 E3 G3 C4
    (56, [0, 7, 12, 16]),   # Ab     Ab3 Eb4 Ab4 C5
    (58, [0, 7, 10, 16]),   # Bb7    Bb3 F4 Ab4 D5
    (55, [0, 7, 10, 16]),   # G7     G3 D4 F4 B4
    (48, [0, 7, 12, 16]),   # C      C3 G3 C4 E4
]
CYCLES = 5
CHORD_EVERY_S = 7.0
CHORD_HOLD_S = 6.5
PROGRESSION_START_S = 150.0


def progression_chords():
    """Every chord of movement II as (start_s, hold_s, keys). Even cycles add the top voice an
    octave up, so the voicing opens out and closes again."""
    out = []
    for c in range(CYCLES):
        for i, (bass, intervals) in enumerate(CYCLE):
            keys = [bass + x for x in intervals]
            if c % 2 == 1:
                keys.append(keys[-1] + 12)
            start = PROGRESSION_START_S + (c * len(CYCLE) + i) * CHORD_EVERY_S
            out.append((start, CHORD_HOLD_S, keys))
    return out


# Movement III: the beat-locked pair, RIGHT against CENTER an octave apart, and the melody on LEFT.
DRONE_AGAINST = {"panel": 3, "key": 48}   # RIGHT, C3
DRONE_TRIM = {"panel": 2, "key": 60}      # CENTER, C4
MELODY_PANEL = 1                          # LEFT
DRONE_START_S = 571.0
# The pair is heard locked and alone for at least DRONE_ALONE_MIN_S before the melody joins. On the
# second synth run (2026-12-10) hold_beating_drone settled 26.94 s after it started
# (`settled_after_s`, run.log), and the melody at 600 s left it 2 s alone. From 660 s a settle of
# that length leaves 62 s; the piece still ends at 15:00 and the melody has 232 s, not 292.
DRONE_SETTLE_S_MEASURED = 26.94
DRONE_ALONE_MIN_S = 60.0
MELODY_START_S = 660.0
MELODY_END_S = 892.0

# Phrases as (key, beats); key None is a rest. Keys stay at 72 (C5) and above: an octave over the
# pair's upper note, so with LEFT at CENTER's footage no melody partial reaches the band the beat
# estimator reads around the pair's coincident partial (`hold_beating_drone` plan, estimator).
PHRASES = {
    "a": [(79, 4), (76, 2), (77, 2), (79, 6), (None, 2)],
    "b": [(82, 4), (81, 2), (79, 2), (76, 6), (None, 2)],
    "c": [(84, 3), (82, 1), (79, 2), (81, 2), (82, 6), (None, 2)],
    "d": [(88, 4), (86, 2), (84, 2), (79, 4), (84, 6), (None, 4)],
    "e": [(91, 6), (88, 2), (86, 2), (82, 6), (None, 2)],
    "f": [(78, 4), (79, 4), (76, 2), (74, 2), (72, 8), (None, 4)],
}
# 222 beats from MELODY_START_S, ending on phrase f's C5. With the melody at 600 s the order ran
# 16 phrases, 288 beats; the second half now drops e, b, c and a to fit 232 s.
MELODY_ORDER = ["a", "b", "a", "c", "b", "d", "e", "c", "f", "d", "a", "f"]


def melody_notes():
    """Every melody note as (start_s, hold_s, key). A note sounds for its beats less a tenth of
    a second, so repeated keys restrike. Stops before MELODY_END_S."""
    out = []
    t = MELODY_START_S
    for name in MELODY_ORDER:
        for key, beats in PHRASES[name]:
            if t + beats > MELODY_END_S:
                return out
            if key is not None:
                out.append((t, beats - 0.1, key))
            t += beats
    return out


# SMF writing -----------------------------------------------------------------------------------

def _vlq(v):
    out = [v & 0x7F]
    v >>= 7
    while v:
        out.append((v & 0x7F) | 0x80)
        v >>= 7
    return bytes(reversed(out))


def _chunk(kind, body):
    return kind + struct.pack(">I", len(body)) + body


def _name_event(name):
    text = name.encode("ascii")
    return b"\x00\xff\x03" + _vlq(len(text)) + text


def _track(name, notes):
    """An MTrk of (start_s, hold_s, key) notes on channel 1, releases before strikes at one tick."""
    events = []
    for start, hold, key in notes:
        on = round(start * TICKS_PER_S)
        off = round((start + hold) * TICKS_PER_S)
        events.append((on, 1, bytes([0x90, key, 96])))
        events.append((off, 0, bytes([0x80, key, 0])))
    events.sort(key=lambda e: (e[0], e[1], e[2][1]))
    body = _name_event(name)
    last = 0
    for tick, _, msg in events:
        body += _vlq(tick - last) + msg
        last = tick
    body += b"\x00\xff\x2f\x00"
    return _chunk(b"MTrk", body)


def build_smf():
    """The whole file as bytes: format 1, a conductor track at 60 BPM in 4/4, then the three parts."""
    tempo = round(60_000_000 / BPM)
    conductor = _name_event("Thirty-Six Strings")
    conductor += b"\x00\xff\x51\x03" + tempo.to_bytes(3, "big")
    conductor += b"\x00\xff\x58\x04\x04\x02\x18\x08"
    conductor += b"\x00\xff\x2f\x00"
    glide = [(GLIDE_START_S, GLIDE_END_S - GLIDE_START_S, k) for k in GLIDE_KEYS]
    progression = [(s, h, k) for s, h, keys in progression_chords() for k in keys]
    tracks = [
        _chunk(b"MTrk", conductor),
        _track("glide", glide),
        _track("progression", progression),
        _track("melody", [(s, h, k) for s, h, k in melody_notes()]),
    ]
    header = _chunk(b"MThd", struct.pack(">HHH", 1, len(tracks), PPQ))
    return header + b"".join(tracks)


def main(argv):
    out = argv[1] if len(argv) > 1 else DEFAULT_SMF
    data = build_smf()
    with open(out, "wb") as f:
        f.write(data)
    sys.stderr.write(f"wrote {out}: {len(data)} bytes, {len(progression_chords())} chords, {len(melody_notes())} melody notes\n")


if __name__ == "__main__":
    main(sys.argv)
