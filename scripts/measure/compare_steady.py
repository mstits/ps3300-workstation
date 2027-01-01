"""Compare isolated CENTER key 84 reference recordings in supplied order.

    python3 compare_steady.py first.wav second.wav [more.wav ...]

Use the same panel, patch and signal path for all takes. Each WAV needs its
_sends.json sidecar. Prints JSON to stdout. Invalid input fails the entire
comparison. This reads completed recordings only and requires NumPy.
"""
import argparse
import hashlib
import json
import math
from pathlib import Path
from statistics import median

import numpy as np

if __package__:
    from .read_steady import measure
else:
    from read_steady import measure


def cents(hz, reference):
    return 1200 * math.log2(hz / reference)


def compare(wavs):
    if len(wavs) < 2:
        raise ValueError("Supply at least two different reference WAVs")
    takes = []
    seen = set()
    timing = {}
    for wav in wavs:
        try:
            take = measure(wav)
            # read_steady checks this workstation's fixed float WAV header.
            samples = np.fromfile(wav, dtype="<f4", offset=68)
            peak = float(np.max(np.abs(samples)))
            if not math.isfinite(peak) or not 0 < peak < 1:
                raise ValueError("Non-finite, silent or full-scale samples")
            fingerprint = hashlib.sha256(samples).digest()
            if fingerprint in seen:
                raise ValueError("Duplicate recording, including copies or links")
            seen.add(fingerprint)
            log = json.loads(wav.with_name(wav.stem + "_sends.json").read_text())
            velocity = int(log["messages"][0][5].split()[2], 16)
            if not 1 <= velocity <= 127:
                raise ValueError("Invalid note-on velocity")
            if takes and velocity != takes[0]["velocity"]:
                raise ValueError("Note-on velocity differs from the first take")
            ends = (log.get("audio_rewind") or {}).get("estimated_end_ms")
            if ends is not None and (not isinstance(ends, list) or len(ends) != 2
                                     or not all(math.isfinite(t) for t in ends)):
                raise ValueError("Invalid audio cursor estimates")
            residual = 1000 * (take["onset_s"] - take["predicted_s"])
            if not math.isfinite(residual) or not math.isfinite(take["note_duration_error_ms"]):
                raise ValueError("Invalid log timing")
        except (OSError, ValueError, TypeError, KeyError, IndexError, AttributeError,
                ArithmeticError) as exc:
            raise ValueError(f"{wav.name}: {exc}") from exc
        hz = take["median_hz"]
        take.update(
            velocity=velocity,
            peak_dbfs=20 * math.log10(peak),
            onset_minus_prediction_ms=residual,
            change_from_first_cents=cents(hz, takes[0]["median_hz"]) if takes else 0.0,
            change_from_previous_cents=cents(hz, takes[-1]["median_hz"]) if takes else None,
        )
        timing.setdefault(take["end_source"], []).append(residual)
        takes.append(take)

    pitches = [t["median_hz"] for t in takes]
    return {
        "take_count": len(takes),
        "within_notes": {
            "one_second_windows_per_note": 12,
            "median_span_cents": median(t["span_cents"] for t in takes),
            "median_stddev_cents": median(t["standard_deviation_cents"] for t in takes),
        },
        "between_notes": {
            "median_pitch_hz": median(pitches),
            "span_of_medians_cents": cents(max(pitches), min(pitches)),
            "first_to_last_cents": takes[-1]["change_from_first_cents"],
        },
        "max_absolute_note_duration_error_ms": max(abs(t["note_duration_error_ms"]) for t in takes),
        "onset_minus_prediction_ms_by_end_source": {
            source: {"count": len(values), "median": median(values),
                     "min": min(values), "max": max(values)}
            for source, values in timing.items()
        },
        "limits": [
            "Changes follow argument order. Confirm matching patch, routing and gain separately.",
            "Pitch variation includes measurement noise. These runs cannot identify its cause.",
            "Onset includes attack, input delay and clock error. Log-end and cursor estimates differ.",
            "The send log measures port acceptance. Verify audio continuity in the app counters.",
        ],
        "takes": takes,
    }


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("wavs", nargs="+", type=Path)
    args = parser.parse_args()
    try:
        print(json.dumps(compare(args.wavs), indent=2, allow_nan=False))
    except ValueError as exc:
        parser.error(str(exc))
