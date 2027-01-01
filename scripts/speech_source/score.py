"""Reads a score: a text file with one sound on a line.

    says    row, row, row your boat     what it says, for the reader
    seed    1                           which noise the hisses are cut from
    pitch   notes                       "notes": each sound holds its note. "glide": the pitch
                                        moves in a line from the middle of one sound to the next
    beat    675                         ms a beat, for the "at" lines
    start   200                         ms from the start of the file to beat 0

    rest  *                             a sound, its length in ms, its pitch, then any marks
    r     80   A2
    at 0                                the next sound starts on beat 0
    ow    *    A2   strong
    r     80   A2
    at 1

A length of * takes what is left between two "at" lines, so a vowel can start on the beat with its
consonant before it. There is one * at most between two of them.

A pitch is a note (A2, C#3, Bb2), a note and cents (A2+30, A2-15) or Hz (118). A4 is 440 Hz. "110>95"
moves from one to the other inside the sound. Left out, the pitch goes on: at the last note, or on
its line to the next.

Marks: strong or weak, and a level such as +2dB. "at" takes beats as 3, 2/3 or 3+2/3. Anything
after a # that starts a word is a remark.
"""
import re
from dataclasses import dataclass
from fractions import Fraction
from pathlib import Path

from . import sounds

HEADERS = ("says", "seed", "pitch", "beat", "start")
STEPS = {"C": -9, "D": -7, "E": -5, "F": -4, "G": -2, "A": 0, "B": 2}
LOWEST_HZ, HIGHEST_HZ = 60.0, 500.0


class ScoreError(ValueError):
    """A line of a score that cannot be read, and why."""


@dataclass
class Sound:
    """One sound of a score, with its place in time worked out."""

    name: str
    start_ms: float
    ms: float
    pitch: tuple        # (Hz at its start, Hz at its end), or None where the score gives none
    stress: int         # 1 strong, 0 plain, -1 weak
    level_db: float

    @property
    def end_ms(self):
        return self.start_ms + self.ms


@dataclass
class Score:
    """A whole score. `sounds` run on from one another without a gap: a rest is a sound too."""

    says: str
    seed: int
    notes: bool         # True for "pitch notes", False for "pitch glide"
    sounds: list

    @property
    def ms(self):
        return self.sounds[-1].end_ms


def hertz(text):
    """The frequency a pitch names: "A2", "C#3", "A2-15" or "118"."""
    note = re.fullmatch(r"([A-G])([#b]?)(\d)([+-]\d+)?", text)
    if note:
        letter, sign, octave, cents = note.groups()
        semitones = STEPS[letter] + {"#": 1, "b": -1, "": 0}[sign] + 12 * (int(octave) - 4) + int(cents or 0) / 100.0
        hz = 440.0 * 2.0 ** (semitones / 12.0)
    elif re.fullmatch(r"\d+(\.\d+)?", text):
        hz = float(text)
    else:
        raise ScoreError(f"{text!r} is no pitch: write a note such as A2 or a frequency such as 118")
    if not LOWEST_HZ <= hz <= HIGHEST_HZ:
        raise ScoreError(f"{text} is {hz:.0f} Hz, and the voice goes from {LOWEST_HZ:.0f} to {HIGHEST_HZ:.0f}")
    return hz


def _beats(text):
    """"3", "2/3" or "3+2/3" as a number of beats."""
    try:
        return sum((Fraction(part) for part in text.split("+")), Fraction(0))
    except (ValueError, ZeroDivisionError):
        raise ScoreError(f"{text!r} is no beat: write 3, 2/3 or 3+2/3") from None


def _sound(words):
    """One sound line as [name, ms or None for *, pitch, stress, level]."""
    name, rest = words[0], words[1:]
    if name not in sounds.NAMES:
        raise ScoreError(f"there is no sound {name!r}. There are: {', '.join(sounds.NAMES)}")
    if not rest:
        raise ScoreError(f"{name} needs a length in ms, or *")
    if rest[0] == "*":
        ms = None
    elif re.fullmatch(r"\d+(\.\d+)?", rest[0]) and float(rest[0]) > 0:
        ms = float(rest[0])
    else:
        raise ScoreError(f"{rest[0]!r} is no length: write ms, or *")
    pitch, stress, level = None, 0, 0.0
    for word in rest[1:]:
        if word in ("strong", "weak"):
            stress = 1 if word == "strong" else -1
        elif re.fullmatch(r"[+-]\d+(\.\d+)?dB", word):
            level = float(word[:-2])
        elif pitch is None:
            ends = word.split(">")
            if len(ends) > 2:
                raise ScoreError(f"{word!r} has more than two pitches")
            pitch = (hertz(ends[0]), hertz(ends[-1]))
        else:
            raise ScoreError(f"{word!r} is one word too many")
    return [name, ms, pitch, stress, level]


def _settle(waiting, start_ms, end_ms):
    """Give the * among the `waiting` sounds what is left of start_ms to end_ms, or of nothing when
    end_ms is None, at the end of the score."""
    stars = [sound for sound in waiting if sound[1] is None]
    fixed = sum(sound[1] or 0.0 for sound in waiting)
    if end_ms is None:
        if stars:
            raise ScoreError(f"{stars[0][0]} * has no \"at\" line after it to end on")
        return
    left = end_ms - start_ms - fixed
    if len(stars) > 1:
        raise ScoreError(f"{len(stars)} sounds with * before one \"at\" line")
    if stars and left < 1.0:
        raise ScoreError(f"the sounds before this beat last {-left:.0f} ms too long to leave {stars[0][0]} * any time")
    if not stars and abs(left) > 0.5:
        off = "short of it" if left > 0 else "too long for it"
        raise ScoreError(f"the sounds before this beat are {abs(left):.0f} ms {off}, and none has the length *")
    if stars:
        stars[0][1] = left


def parse(text):
    """The Score of a score's text. A line that cannot be read raises ScoreError with its number."""
    head = {"says": "", "seed": "0", "pitch": "glide", "beat": None, "start": "0"}
    out = []
    waiting = []
    now = 0.0

    def close(end_ms):
        """Place the waiting sounds in time."""
        nonlocal now, waiting
        _settle(waiting, now, end_ms)
        for name, ms, pitch, stress, level in waiting:
            out.append(Sound(name, now, ms, pitch, stress, level))
            now += ms
        waiting = []

    number = 0
    try:
        for number, line in enumerate(text.splitlines(), 1):
            words = re.sub(r"(^|\s)#(\s.*)?$", "", line).split()
            if not words:
                continue
            if words[0] in HEADERS:
                if len(words) < 2:
                    raise ScoreError(f"{words[0]} needs a value")
                head[words[0]] = " ".join(words[1:])
            elif words[0] == "at":
                if len(words) != 2 or head["beat"] is None:
                    raise ScoreError("\"at\" takes one beat, and the score needs a \"beat\" line first")
                close(float(head["start"]) + float(_beats(words[1])) * float(head["beat"]))
            else:
                waiting.append(_sound(words))
        close(None)
        if not out:
            raise ScoreError("there is no sound in it")
        if head["pitch"] not in ("notes", "glide"):
            raise ScoreError(f"pitch is notes or glide, not {head['pitch']!r}")
        seed = int(head["seed"])
    except ValueError as error:
        raise ScoreError(f"line {number}: {error}") from None
    if not any(sound.pitch for sound in out):
        raise ScoreError("no sound has a pitch")
    return Score(says=head["says"], seed=seed, notes=head["pitch"] == "notes", sounds=out)


def read(path):
    """The Score in a file."""
    try:
        return parse(Path(path).read_text(encoding="utf-8"))
    except ScoreError as error:
        raise ScoreError(f"{path}: {error}") from None
