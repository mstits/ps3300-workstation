"""Make the phrases the app carries, each from its score: the recording first, then the plan.

    python3 -IB scripts/speech_source/phrases.py --check
    python3 -IB scripts/speech_source/phrases.py --out FOLDER "Black cat"
    python3 -IB scripts/speech_source/phrases.py --recordings recordings.json

The first makes every one of them again and compares it with the file in
crates/ps3300-core/src/phrases. The second writes NAME.phrase.json to a folder, for the names given or
for all of them. A plan takes up to a few minutes. The third plans nothing. It writes what the tests
keep of every recording in scripts/speech_source/recordings.json: its sha256, its length and how loud
each 50 ms of it is. After a change to a score or a sound, make both again. Needs numpy and scipy.

The planner's command refuses these names, because in a player's folder the app would pass such a
file over. This goes through the same code after that check.
"""
import argparse
import hashlib
import json
import sys
import tempfile
import textwrap
from pathlib import Path

import numpy as np

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent.parent
CARRIED = ROOT / "crates" / "ps3300-core" / "src" / "phrases"
sys.path.insert(0, str(HERE.parent))
sys.path.insert(0, str(HERE.parent / "measure"))
from planned_speech import phrase, plan  # noqa: E402
from planned_speech.__main__ import read_clip  # noqa: E402
from speech_source import score, voice  # noqa: E402

# The app's name for each, and its score.
SCORES = {
    "Black cat": "black-cat.score",
    "Fresh bread": "fresh-bread.score",
    "Row your boat": "row-sung.score",
    "Wash the cup": "wash-cup.score",
}
# Samples in a block of 50 ms. Of each block the sum of its samples is kept, all taken as positive. Another
# machine's arithmetic can differ in the last bit. That rounds a few samples the other way, by one step of
# 16 bits, and gives the WAV another sha256. A sum moves by as many steps, where it is a million or more in
# a vowel, so a sum that moved by more than SLACK means another sound.
BLOCK = 2400
SLACK = 50


def recording(name):
    """The score of one of SCORES, and the WAV file it gives."""
    written = score.read(HERE / "scores" / SCORES[name])
    return written, voice.wav_bytes(voice.render(written))


def kept(data):
    """What the tests keep of a WAV file: its sha256, its length in samples, and the sum of each BLOCK."""
    samples = np.abs(np.frombuffer(data[44:], "<i2").astype(np.int64))
    sums = np.add.reduceat(samples, np.arange(0, len(samples), BLOCK))
    return {"sha256": hashlib.sha256(data).hexdigest(), "length": len(samples), "sums": sums.tolist()}


def recordings_text():
    """recordings.json: what is kept of each of SCORES."""
    entries = []
    for name in SCORES:
        entry = kept(recording(name)[1])
        numbers = textwrap.fill(", ".join(map(str, entry["sums"])), 100, initial_indent="   ", subsequent_indent="   ")
        entries.append(f' {json.dumps(name)}: {{\n  "sha256": "{entry["sha256"]}",\n  "length": {entry["length"]},\n'
                       f'  "sums": [\n{numbers}\n  ]\n }}')
    return "{\n" + ",\n".join(entries) + "\n}\n"


def made_by(path, seed, digest):
    """What made a phrase, in the order it was made, down to the score someone wrote."""
    written = path.relative_to(ROOT).as_posix()
    return (f"scripts/speech_source, from {written} with seed {seed} (the WAV's sha256 {digest[:16]}), "
            "then scripts/measure/planned_speech")


def make(name):
    """The phrase file of one of SCORES, as its text, and the plan it was written from."""
    path = HERE / "scores" / SCORES[name]
    written, data = recording(name)
    with tempfile.TemporaryDirectory() as folder:
        # By way of a file, so that the planner reads what its command would read.
        clip = Path(folder) / f"{path.stem}.wav"
        clip.write_bytes(data)
        samples, rate = read_clip(clip)
    planned = plan.plan_clip(samples, rate, name=path.stem)
    source = made_by(path, written.seed, hashlib.sha256(data).hexdigest())
    return phrase.text(phrase.phrase(planned, written.says, source)), planned


def main(argv):
    """Make the phrases named on the command line, and write or compare them."""
    parser = argparse.ArgumentParser(prog="phrases.py", description=__doc__.split("\n\n")[0])
    parser.add_argument("names", nargs="*", metavar="NAME", help=f"{', '.join(SCORES)}. All of them if none is given")
    way = parser.add_mutually_exclusive_group(required=True)
    way.add_argument("--out", type=Path, metavar="FOLDER", help="write NAME.phrase.json there")
    way.add_argument("--check", action="store_true", help="compare with the files the app carries")
    way.add_argument("--recordings", type=Path, metavar="FILE", help="write what the tests keep of every recording there")
    parser.add_argument("--describe", action="store_true", help="print what each stretch asks for")
    args = parser.parse_args(argv)
    for name in args.names:
        if name not in SCORES:
            parser.error(f"there is no score for {name!r}. There are: {', '.join(SCORES)}")
    if args.out and not args.out.is_dir():
        parser.error(f"the folder {args.out} does not exist")
    if args.recordings:
        if args.names or args.describe:
            parser.error("--recordings takes every phrase, and plans none")
        args.recordings.write_text(recordings_text(), encoding="utf-8")
        return
    differ = []
    for name in args.names or SCORES:
        text, planned = make(name)
        data = text.encode("utf-8")
        print(f"{name}: sha256 {hashlib.sha256(data).hexdigest()}", flush=True)
        if args.describe:
            for line in plan.describe(planned):
                print("   ", line)
        file = f"{name}{phrase.EXTENSION}"
        if args.out:
            (args.out / file).write_bytes(data)
        elif not (CARRIED / file).is_file() or (CARRIED / file).read_bytes() != data:
            differ.append(name)
    if differ:
        sys.exit(f"not the file the app carries: {', '.join(differ)}. Another numpy or scipy, or another machine, can "
                 "be the reason, and so can a score, a sound or the planner that changed since")


if __name__ == "__main__":
    main(sys.argv[1:])
