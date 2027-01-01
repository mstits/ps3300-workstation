"""Score aligned mono WAVs from the check_speech example. No devices or downloads.

Use numpy, scipy and pystoi. Optional --checkpoint takes the local checkpoint of
the speech recognizer this file imports for it. Compare against the recognizer's
own plain transcript.
"""
import argparse
import math
from pathlib import Path
import re
from unittest.mock import patch

import numpy as np
from scipy.io import wavfile
from scipy.signal import resample_poly


def read(path):
    rate, x = wavfile.read(path)
    if x.ndim != 1 or not len(x) or rate < 16000:
        raise ValueError(f"Expected nonempty mono audio at 16 kHz or above in {path}")
    if x.dtype.kind == "i":
        x = x.astype(float) / float(2 ** (x.dtype.itemsize * 8 - 1))
    if x.dtype.kind != "f" or not np.isfinite(x).all():
        raise ValueError(f"Unsupported or invalid WAV samples in {path}")
    return rate, x.astype(np.float64)


def edits(ref, hyp):
    prev = list(range(len(hyp) + 1))
    for i, word in enumerate(ref):
        row = [i + 1]
        for j, guess in enumerate(hyp):
            row.append(min(prev[j] + (word != guess), prev[j+1] + 1, row[j] + 1))
        prev = row
    return prev[-1]


def main():
    from pystoi import stoi

    parser = argparse.ArgumentParser(description=__doc__)
    for key in ("voice", "standard", "focus"):
        parser.add_argument(key, type=Path)
    parser.add_argument("--checkpoint", type=Path)
    args = parser.parse_args()
    sr, voice = read(args.voice)
    if args.checkpoint:
        import whisper
        model = whisper.load_model(str(args.checkpoint.resolve(strict=True)), device="cpu")

        def words(samples):
            clean = resample_poly(samples, 16000, sr).astype("f")
            result = model.transcribe(clean, language="en", fp16=False, temperature=0,
                                      condition_on_previous_text=False)
            return re.findall(r"[a-z']+", result["text"].lower())

        ref = words(voice)
        if not ref:
            raise ValueError("No reference words recognized")
    for label in ("standard", "focus"):
        rate, signal = read(getattr(args, label))
        if rate != sr or len(signal) != len(voice):
            raise ValueError("Input lengths and rates must agree")
        with np.errstate(divide="raise", over="raise", invalid="raise"):
            try:
                score = stoi(voice, signal, sr, extended=True)
            except FloatingPointError:
                # Some Accelerate builds flag small matrix products on finite
                # inputs. Retry the same matrix contractions without BLAS.
                def contract(a, b):
                    return np.einsum("...ij,...jk->...ik", a, b)

                with patch.object(np, "matmul", contract):
                    score = stoi(voice, signal, sr, extended=True)
        if not math.isfinite(score) or score == 1e-5:
            raise ValueError("Not enough active speech to score")
        print(label, "ESTOI", round(float(score), 4))
        if args.checkpoint:
            print(label, "word edits", edits(ref, words(signal)), "of", len(ref))


if __name__ == "__main__":
    main()
