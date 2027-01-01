"""Make WAV files from scores: python3 -IB scripts/speech_source SCORE [SCORE ...] --out WAV-OR-FOLDER"""
import argparse
import hashlib
import sys
from pathlib import Path

if __package__:
    from . import score, voice
else:
    # Run as a folder: the package is the folder above this file, which the import path lacks.
    sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
    from speech_source import score, voice


def main(argv):
    """Render every score named on the command line."""
    parser = argparse.ArgumentParser(prog="speech_source", description=__doc__)
    parser.add_argument("scores", nargs="+", type=Path, metavar="SCORE")
    parser.add_argument("--out", required=True, type=Path, metavar="WAV-OR-FOLDER",
                        help="the WAV file to write, or a folder that takes one for each score")
    args = parser.parse_args(argv)
    if len(args.scores) > 1 and not args.out.is_dir():
        parser.error(f"{len(args.scores)} scores need a folder, and {args.out} is none")
    try:
        for path in args.scores:
            data = voice.wav_bytes(voice.render(score.read(path)))
            out = args.out / f"{path.stem}.wav" if args.out.is_dir() else args.out
            out.write_bytes(data)
            seconds = (len(data) - 44) / 2 / voice.RATE
            print(f"{out.name}: {seconds:.2f} s | sha256 {hashlib.sha256(data).hexdigest()}")
    except (OSError, score.ScoreError) as error:
        sys.exit(f"speech_source: {error}")


if __name__ == "__main__":
    main(sys.argv[1:])
