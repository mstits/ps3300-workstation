"""Write Chirp's score, crates/ps3300-core/src/characters/chirp.json.

The character is made up here: every sound is drawn from the shapes below, and no recording was measured. Each shape is a
gesture of 10 ms frames: pitch in semitones from 1 kHz, level in dB, brightness in octaves above the pitch, and buzz from
0 to 1. The phrases say which shape follows which, and a seeded draw picks the pitches, sizes and lengths, so the same
script always writes the same score. The classes and the counts of what followed what are worked out the way the app
learns a character from recordings (`learned::learn`), so the performer reads this score like any other.

usage: python3 scripts/chirp_score.py            writes the file
       python3 scripts/chirp_score.py --check    fails if the file differs from what this would write
"""
import json
import math
import random
import sys
from pathlib import Path

from bramble_score import END, START, class_of

OUT = Path(__file__).resolve().parent.parent / "crates/ps3300-core/src/characters/chirp.json"

# The pitch every shape stays inside. The knobs reach 50 semitones, and this span sits where key 90 plays it whole.
LOW, HIGH = -21.0, 25.4
# Two shapes with no rest between them are heard as two only when the pitch jumps, semitones.
JUMP = 3.0


def ramp(a, b, n, bend=1.0):
    """n values from a to b; a bend over 1 starts slowly and one under 1 starts fast."""
    return [a + (b - a) * (i / (n - 1)) ** bend if n > 1 else a for i in range(n)]


def arch(low, high, n):
    """n values that rise from low to high in the middle and come back."""
    return [low + (high - low) * math.sin(math.pi * (i + 0.5) / n) for i in range(n)]


def beep(r):
    """One steady note, soft, as from a signal lamp."""
    n = r.randint(5, 10)
    tone = r.choice((0.1, 0.5, 0.9))
    return [0.0] * n, arch(-20, r.uniform(-14, -8), n), [tone] * n, [0.02] * n


def blip(r):
    """A soft tick of one to three frames."""
    n = r.randint(1, 3)
    return [0.0] * n, ramp(-10, -16, n), ramp(0.7, 0.3, n), [0.05] * n


def peep(r):
    """The highest note it has, for an alarm."""
    n = r.randint(3, 5)
    return [0.0] * n, arch(-10, -5, n), [0.1] * n, [0.0] * n


def chirp(r):
    """A quick way up. It starts slowly, so the ear hears the top."""
    n = r.randint(5, 9)
    return ramp(0, r.uniform(5, 12), n, 1.6), arch(-14, -2, n), ramp(0.15, 0.6, n), [0.04] * n


def drop(r):
    """A quick way down, fast first."""
    n = r.randint(5, 9)
    return ramp(0, -r.uniform(5, 12), n, 0.6), ramp(-2, -13, n), ramp(0.8, 0.2, n), [0.06] * n


def glide(r):
    """A long slide up, as in a question."""
    n = r.randint(14, 22)
    return ramp(0, r.uniform(9, 17), n, 1.3), arch(-15, -3, n), arch(0.1, 0.5, n), [0.03] * n


def fall(r):
    """A long slide down that fades and trembles."""
    n, size = r.randint(16, 28), r.uniform(12, 20)
    st = [p + 0.6 * math.sin(2 * math.pi * i / 7) for i, p in enumerate(ramp(0, -size, n, 1.2))]
    return st, ramp(-3, -18, n), ramp(0.6, 0.1, n), ramp(0.03, 0.12, n)


def warble(r):
    """Two notes back and forth, 30 ms each."""
    n, step = 6 * r.randint(2, 4) + 3, r.uniform(3, 6)
    tone = r.uniform(0.2, 0.7)
    return [step if i // 3 % 2 else 0.0 for i in range(n)], arch(-7, 0, n), [tone + 0.3 * (i // 3 % 2) for i in range(n)], [0.05] * n


def rasp(r):
    """A rough low grunt."""
    n = r.randint(6, 12)
    return arch(-1.5, 1.5, n), arch(-6, 0, n), arch(0.9, 1.5, n), arch(0.2, 0.5, n)


# Where each shape begins, semitones from 1 kHz, and the rest before it in tens of milliseconds. A rest of 0 comes up too.
SHAPES = {
    "b": (beep, (-4, 16), (2, 6)),
    "i": (blip, (0, 24), (1, 3)),
    "p": (peep, (24.9, 25.4), (1, 3)),
    "c": (chirp, (-6, 13), (1, 5)),
    "d": (drop, (2, 25), (1, 4)),
    "g": (glide, (-14, 6), (3, 8)),
    "f": (fall, (6, 24), (2, 7)),
    "w": (warble, (-6, 18), (2, 6)),
    "r": (rasp, (-19, -8), (2, 5)),
}

# What the character says: a call, a question, an answer, counting, a grumble, an alarm, a sigh and chatter.
PHRASES = [
    "bbciicg", "cwdbibib", "rrdrwdwdw", "bdficidicw", "bcbcgiiicdiib", "dbigdgc", "rbrdfcicicd", "wwbiibiibc",
    "gfcdcdwb", "bibiddrrc", "iwiwdbgf", "icdicdibwdf", "pipipdwpwpdr", "idicibcbcbdb", "ridiwddirb", "icbidbwgw",
]


def score():
    r = random.Random(90)
    phrases = []
    for phrase in PHRASES:
        row, end = [], None
        for letter in phrase:
            shape, (low, high), rests = SHAPES[letter]
            st, db, bright, buzz = shape(r)
            gap = 0 if end is None or r.random() < 0.6 else r.randint(*rests)
            room = [LOW - min(st), HIGH - max(st)]
            for _ in range(200):
                at = min(max(r.uniform(low, high), room[0]), room[1])
                if end is None or abs(at + st[0] - end) > JUMP:
                    break
            else:
                sys.exit(f"no place for {letter} in {phrase}")
            st = [round(at + p, 1) for p in st]
            end = st[-1]
            row.append((tuple(class_of(st)), gap, dict(
                st=st, db=[round(v) for v in db], bright=[round(v, 2) for v in bright], buzz=[round(v, 2) for v in buzz])))
        phrases.append(row)
    classes = sorted({c for row in phrases for c, _, _ in row})
    at = {c: i for i, c in enumerate(classes)}
    syllables, follows = [], {}
    for row in phrases:
        order = [START, START]
        for c, gap, tracks in row:
            order.append(at[c])
            syllables.append(dict(c=order[-1], gap=gap, **tracks))
        order.append(END)
        for i in range(2, len(order)):
            for ctx in (order[i - 2:i], order[i - 1:i], []):
                follows.setdefault((len(ctx), tuple(ctx)), []).append(order[i])
    return dict(
        name="chirp",
        description="An original small machine. It chirps, glides, warbles, beeps and grumbles in short phrases.",
        frame_ms=10,
        classes=[list(c) for c in classes],
        syllables=syllables,
        next=[dict(ctx=list(ctx), to=to) for (_, ctx), to in sorted(follows.items())],
    )


def text():
    s = score()
    line = lambda x: json.dumps(x, separators=(",", ":"))
    head = "".join(f"  {json.dumps(k)}: {line(s[k])},\n" for k in ("name", "description", "frame_ms", "classes"))
    rows = lambda v: "[\n" + ",\n".join(map(line, v)) + "\n  ]"
    return "{\n" + head + f'  "syllables": {rows(s["syllables"])},\n  "next": {rows(s["next"])}\n}}\n'


if __name__ == "__main__":
    if "--check" in sys.argv:
        sys.exit(0 if OUT.read_text() == text() else f"{OUT} differs from the score this script writes")
    OUT.write_text(text())
