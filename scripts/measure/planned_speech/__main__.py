"""Plan speech clips for the PS-3300: one clip as a phrase to play from the keys, or clips as one control file.

    python3 -B -m planned_speech CLIP.wav --out "NAME.phrase.json" --says "what it says"
    python3 -B -m planned_speech CLIP.wav [CLIP.wav ...] --out FILE.mid

Run it from scripts/measure. The first writes the phrase file alone. The app calls the phrase NAME
and shows what it says. The second writes FILE.mid and, next to it, FILE.json: when each clip starts
and the setup patch the file expects. Neither sends anything to the synth.

Python's isolated mode (-I) keeps the current folder off the import path, so -m cannot find the
package there. Under -I, run the folder itself: python3 -IB planned_speech CLIP.wav --out FILE.mid
"""
import argparse
import hashlib
import json
import sys
from pathlib import Path

import numpy as np
from scipy.io import wavfile

if __package__:
    from . import midi, phrase, plan
else:
    # Run as a folder: the package is the folder above this file, which the import path lacks.
    sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
    from planned_speech import midi, phrase, plan

SAMPLE_RATE = 48000


def read_clip(path):
    """The first channel of a 48 kHz WAV file as floats, full scale at 1.

    Signed integer samples are scaled by the range of the type scipy hands them over in. It hands
    24-bit samples over in 32 bits, moved up to fill them, so they scale as 32-bit ones do. Float
    samples are taken as they are. An 8-bit file is refused.
    """
    rate, samples = wavfile.read(path)
    if samples.dtype.kind == "i":
        samples = samples.astype(np.float64) / float(2 ** (8 * samples.dtype.itemsize - 1))
    elif samples.dtype.kind == "f":
        samples = samples.astype(np.float64)
    else:
        raise ValueError(f"{path} holds {samples.dtype} samples, and the planner reads 16-bit, 24-bit, 32-bit "
                         "and float files")
    if samples.ndim > 1:
        samples = samples[:, 0]
    if rate != SAMPLE_RATE:
        raise ValueError(f"{path} is at {rate} Hz, and the planner reads {SAMPLE_RATE} Hz only")
    return samples, rate


def not_a_phrase(out, clips, says):
    """Why these arguments make no phrase file, or None."""
    try:
        phrase.name_in(out)
    except ValueError as error:
        return str(error)
    if len(clips) > 1:
        return f"a phrase holds one clip, and {len(clips)} are named"
    if not says:
        return "a phrase needs --says, the words the app shows beside its name"
    return None


def write_phrase(out, planned, says, digest):
    """Write one planned clip as the phrase file `out`, and say what it holds. `digest` is the
    SHA-256 of the recording as it was read."""
    file = phrase.phrase(planned, says, f"scripts/measure/planned_speech, from a recording (sha256 {digest[:16]})")
    data = phrase.text(file).encode("utf-8")
    out.write_bytes(data)
    frames = file["frames"]
    print(f"{out.name}: {len(frames['class']) * plan.HOP_S:.2f} s, home key {file['key']}, "
          f"{len(file['noises'])} noises | sha256 {hashlib.sha256(data).hexdigest()}")
    held = sum(bend is not None and abs(bend) > phrase.TUNE_ST for bend in frames["left"]["bend"])
    if held:
        print(f"the pitch goes further from the key than the synth can bend in {held} frames, and stays at "
              f"{phrase.TUNE_ST} semitones there")
    print(f"in the app's phrases folder it goes by the name {phrase.name_in(out)}")


def main(argv):
    """Plan the clips named on the command line and write a phrase file, or the control file and its
    manifest."""
    parser = argparse.ArgumentParser(prog="planned_speech", description=__doc__.split("\n\n")[0])
    parser.add_argument("clips", nargs="+", metavar="CLIP.wav", help="48 kHz WAV files, played in this order")
    parser.add_argument("--out", required=True, metavar="FILE",
                        help=f"what to write: NAME{phrase.EXTENSION} from one clip, or a control file FILE.mid")
    parser.add_argument("--says", metavar="TEXT", help="what a phrase says, for the person choosing one")
    parser.add_argument("--describe", action="store_true", help="print what each stretch of each clip asks for")
    args = parser.parse_args(argv)
    # Planning takes minutes, so what can be refused is refused before it starts.
    out = Path(args.out)
    says = (args.says or "").strip()
    manifest_path = out.with_suffix(".json")
    is_phrase = out.name.endswith(phrase.EXTENSION)
    if is_phrase:
        why = not_a_phrase(out, args.clips, says)
        if why:
            parser.error(why)
    elif args.says is not None:
        parser.error(f"--says goes with a phrase, and --out names one as NAME{phrase.EXTENSION}")
    elif manifest_path == out:
        parser.error("--out names the control file, and the manifest takes its name with .json")
    if not out.parent.is_dir():
        parser.error(f"the folder {out.parent} does not exist")
    try:
        # Every clip is read before the first is planned, so one that cannot be read stops the
        # run at once and not minutes in.
        clips = []
        for clip in args.clips:
            samples, rate = read_clip(clip)
            seconds, most = len(samples) / rate, phrase.MAX_FRAMES * plan.HOP_S
            if is_phrase and seconds > most:
                raise ValueError(f"{clip} is {seconds:.2f} s long, and a phrase holds {most:.0f} s at most")
            clips.append((Path(clip).stem, samples, rate))
        # Taken now: by the time the planning ends, someone may have recorded over the file.
        recording = hashlib.sha256(Path(args.clips[0]).read_bytes()).hexdigest()
        plans = []
        for name, samples, rate in clips:
            planned = plan.plan_clip(samples, rate, name=name)
            plans.append(planned)
            print(f"{planned.name}: {planned.frames * plan.HOP_S:.2f} s, common gain {planned.gain_db:+.1f} dB, "
                  f"hiss rule: {int(planned.noise_alone.sum())} frames made noise alone, "
                  f"{int(planned.noise_over.sum())} given noise over the voice")
            if args.describe:
                for line in plan.describe(planned):
                    print("   ", line)
        if is_phrase:
            write_phrase(out, plans[0], says, recording)
            return
        data, manifest = plan.control_file(plans)
        out.write_bytes(data)
        manifest_path.write_text(json.dumps(manifest, indent=1))
    except (OSError, ValueError) as error:
        sys.exit(f"planned_speech: {error}")
    found = midi.scan(data)
    counts = manifest["counts"]
    digest = hashlib.sha256(data).hexdigest()
    controls = found["controls"]
    notes = found["notes"]
    print(f"{out.name}: {counts} | sha256 {digest}")
    print(f"controls written by channel: {controls} | notes by channel: {notes}")
    print(f"protected controls written: {len(found['protected'])} | "
          f"controls that trail a note of their panel: {counts['controls_just_after_their_note']}")
    print(f"setup patch and clip starts in {manifest_path.name}")


if __name__ == "__main__":
    main(sys.argv[1:])
