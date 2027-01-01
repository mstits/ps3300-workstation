"""Write Bramble's score, crates/ps3300-core/src/characters/bramble.json.

Bramble is a small animal, made up here: no recording of any animal or character was used. Each sound below is a drawn
gesture of 10 ms frames: pitch in semitones from 1 kHz, level in dB, brightness in octaves above the pitch, and buzz from
0 to 1. The phrases say which sound may follow which. The classes and the counts of what followed what are worked out
the way the app learns a character from recordings (`learned::learn`), so the performer reads this score like any other.

usage: python3 scripts/bramble_score.py            writes the file
       python3 scripts/bramble_score.py --check    fails if the file differs from what this would write
"""
import json
import math
import random
import sys
from pathlib import Path

OUT = Path(__file__).resolve().parent.parent / "crates/ps3300-core/src/characters/bramble.json"
START, END = -1, -2


def path(points, n):
    """n values along points of (place 0 to 1, value), eased between two points."""
    out = []
    for i in range(n):
        x = i / (n - 1)
        for (x0, v0), (x1, v1) in zip(points, points[1:]):
            if x <= x1:
                t = (x - x0) / (x1 - x0)
                out.append(v0 + (v1 - v0) * t * t * (3 - 2 * t))
                break
    return out


def sound(n, st, db, bright, buzz):
    return dict(st=path(st, n), db=path(db, n), bright=path(bright, n), buzz=path(buzz, n))


def chirp(r):
    """Hello: a quick step up. It is whole within 0.1 s, so a tap hears all of it."""
    a, up = r.uniform(0, 4), r.uniform(4, 7)
    return sound(r.randint(9, 10), [(0, a), (0.55, a + up), (1, a + up - 1.5)], [(0, -15), (0.25, -8), (0.7, -9), (1, -22)],
                 [(0, 0.12), (0.5, 0.42), (1, 0.15)], [(0, 0.04), (1, 0.02)])


def coo(r):
    """A soft hello for a quiet moment: nearly one pitch."""
    a = r.uniform(1, 4)
    return sound(r.randint(9, 10), [(0, a), (0.5, a + 0.8), (1, a)], [(0, -20), (0.35, -12), (0.7, -13), (1, -25)],
                 [(0, 0.08), (0.5, 0.1), (1, 0.08)], [(0, 0.01), (1, 0.0)])


def eep(r):
    """Fright: up and over, loud and thin."""
    a, up = r.uniform(11, 13), r.uniform(8, 10)
    return sound(r.randint(8, 10), [(0, a), (0.4, a + up), (1, a + 2)], [(0, -7), (0.2, 0), (0.7, -1), (1, -14)],
                 [(0, 0.9), (0.4, 1.35), (1, 0.8)], [(0, 0.3), (0.5, 0.42), (1, 0.2)])


def ask(r):
    """A question: a dip, then a long way up."""
    a = r.uniform(2, 5)
    return sound(r.randint(17, 23), [(0, a), (0.3, a - 2), (0.85, a + 7), (1, a + 7.5)], [(0, -16), (0.3, -10), (0.8, -7), (1, -22)],
                 [(0, 0.12), (0.4, 0.2), (0.9, 0.6), (1, 0.3)], [(0, 0.02), (0.8, 0.07), (1, 0.02)])


def trill(r):
    """Busy: two notes back and forth, 20 ms each. It ends on the lower one."""
    a, n = r.uniform(5, 8), r.choice((13, 14, 17, 18))
    s = sound(n, [(0, a), (1, a + 1)], [(0, -12), (0.2, -5), (0.8, -6), (1, -18)], [(0, 0.3), (0.5, 0.45), (1, 0.25)], [(0, 0.1), (1, 0.08)])
    s["st"] = [p + (3.5 if i // 2 % 2 else 0) for i, p in enumerate(s["st"])]
    return s


def purr(r):
    """Content: a low steady note whose level beats 25 times a second."""
    a, n = r.uniform(-9, -7), r.randint(26, 34)
    s = sound(n, [(0, a), (0.5, a + 0.6), (1, a)], [(0, -17), (0.3, -11), (0.7, -11), (1, -20)], [(0, 0.35), (0.5, 0.55), (1, 0.35)], [(0, 0.02), (1, 0.01)])
    s["db"] = [v - (9 if i % 4 >= 2 else 0) for i, v in enumerate(s["db"])]
    return s


def sigh(r):
    """Settling down: a slow fall that fades."""
    a = r.uniform(0, 3)
    return sound(r.randint(26, 34), [(0, a), (1, a - 8)], [(0, -18), (0.2, -12), (0.6, -17), (1, -29)], [(0, 0.1), (1, 0.08)], [(0, 0.01), (1, 0.0)])


def growl(r):
    """Cross: low, rough and shoving upward."""
    a = r.uniform(-8, -5)
    return sound(r.randint(12, 17), [(0, a), (0.3, a - 1.5), (1, a + 3)], [(0, -10), (0.3, -4), (0.8, -3), (1, -16)],
                 [(0, 0.9), (0.5, 1.4), (1, 1.0)], [(0, 0.5), (0.5, 0.85), (1, 0.5)])


# The rest before each sound inside a phrase, frames.
GAPS = {chirp: (4, 7), coo: (9, 14), eep: (1, 3), ask: (4, 8), trill: (2, 5), purr: (8, 13), sigh: (10, 16), growl: (0, 2)}

# Every phrase opens with a short sound, since a tap hears no more than that.
PHRASES = [
    [chirp, ask],
    [chirp, trill, ask],
    [chirp, purr, purr, sigh],
    [chirp, chirp, ask, purr],
    [chirp, trill, chirp, ask],
    [chirp, ask, purr, purr, sigh],
    [chirp, trill, purr, purr],
    [chirp, ask, trill, chirp],
    [chirp, purr, ask, purr],
    [chirp, chirp, trill, growl],
    [chirp, eep, growl, eep],
    [coo, purr, purr, sigh],
    [coo, purr, purr, purr, sigh],
    [coo, sigh, purr, purr],
    [coo, ask, purr, sigh],
    [eep, eep, growl],
    [eep, trill, eep, eep],
    [eep, growl, growl, eep],
    [eep, eep, trill, growl],
]


def class_of(st):
    """(length, shape, register) as `learned::class_of` reads them."""
    n, d, span = len(st), st[-1] - st[0], max(st) - min(st)
    steps = [b > a for a, b in zip(st, st[1:]) if a != b]
    turns = sum(a != b for a, b in zip(steps, steps[1:]))
    if span < 1.0:
        shape = 0
    elif turns >= 3 and span < abs(d) * 3 + 2 and abs(d) < span * 0.5:
        shape = 3
    else:
        shape = 1 if d > 0 else 2
    s = sorted(st)
    median = s[n // 2] if n % 2 else (s[n // 2 - 1] + s[n // 2]) / 2
    return [sum(n >= e for e in (5, 11, 26)), shape, sum(median >= e for e in (0, 12))]


def score():
    r = random.Random(33)
    phrases, sounds = [], {}
    for phrase in PHRASES:
        row = []
        for i, make in enumerate(phrase):
            s = make(r)
            s = {k: [round(v, 2 if k in ("st", "db") else 3) for v in s[k]] for k in ("st", "db", "bright", "buzz")}
            c = tuple(class_of(s["st"]))
            if sounds.setdefault(c, make) is not make:
                sys.exit(f"{make.__name__} and {sounds[c].__name__} fall in one class {c}, so the energy could not tell them apart")
            row.append((c, 0 if i == 0 else r.randint(*GAPS[make]), s))
        phrases.append(row)
    classes = sorted(sounds)
    at = {c: i for i, c in enumerate(classes)}
    syllables, follows = [], {}
    for row in phrases:
        order = [START, START]
        for c, gap, s in row:
            order.append(at[c])
            syllables.append(dict(c=order[-1], gap=gap, **s))
        order.append(END)
        for i in range(2, len(order)):
            for ctx in (order[i - 2:i], order[i - 1:i], []):
                follows.setdefault((len(ctx), tuple(ctx)), []).append(order[i])
    pitches = [p for s in syllables for p in s["st"]]
    return dict(
        name="Bramble",
        description="An original small animal. A tap gets a chirp, a held key settles it into a purr, and quick playing frightens it.",
        frame_ms=10,
        classes=[list(c) for c in classes],
        range_st=[math.floor(min(pitches)) - 1, math.ceil(max(pitches)) + 1],
        syllables=syllables,
        next=[dict(ctx=list(ctx), to=to) for (_, ctx), to in sorted(follows.items())],
    )


def text():
    s = score()
    rows = lambda v: "[\n    " + ",\n    ".join(json.dumps(x, separators=(",", ":")) for x in v) + "\n  ]"
    head = "".join(f"  {json.dumps(k)}: {json.dumps(s[k])},\n" for k in ("name", "description", "frame_ms", "classes", "range_st"))
    return "{\n" + head + f'  "syllables": {rows(s["syllables"])},\n  "next": {rows(s["next"])}\n}}\n'


if __name__ == "__main__":
    if "--check" in sys.argv:
        sys.exit(0 if OUT.read_text() == text() else f"{OUT} differs from the score this script writes")
    OUT.write_text(text())
