"""Evaluate the isolated CENTER key 84 reference. Pass the 17 s capture WAV.
Requires the adjacent _sends.json and NumPy. No device, playback or file output.
The pitch range and amplitude threshold apply to these reference runs only.
"""
import json
from pathlib import Path
import sys
import numpy as np


def pitch_hz(samples, sr):
    """Hann-windowed harmonic peaks, divided back down to the fundamental."""
    n = 2 ** 20
    spectrum = np.abs(np.fft.rfft(np.hanning(len(samples)) * samples, n))
    pitches = []
    for harmonic in range(1, 9):
        lo, hi = [round(x * harmonic * n / sr) for x in (524, 527)]
        k = lo + np.argmax(spectrum[lo:hi])
        if k in (lo, hi - 1):
            raise ValueError("Harmonic outside this reference's search band")
        a, b, c = np.log(spectrum[k - 1:k + 2])
        pitches.append((k + .5 * (a - c) / (a - 2 * b + c)) * sr / n / harmonic)
    return float(np.median(pitches))


def measure(wav):
    log = json.loads(wav.with_name(wav.stem + "_sends.json").read_text())
    rows = log["messages"]
    if (log["messages_lost"]["entries"] or len(rows) != 2 or
            [r[4] for r in rows] != ["note_on", "note_off"] or
            [r[5][:5] for r in rows] != ["91 54", "81 54"] or
            any(r[7] != "accepted" for r in rows)):
        raise ValueError("Expected one accepted CENTER note pair and no controls")
    data = wav.read_bytes()
    sr = 192000
    if (data[60:64] != b"data" or data[44] != 3 or data[22] != 1
            or int.from_bytes(data[24:28], "little") != sr):
        raise ValueError("Expected a mono float 192 kHz workstation recording")
    samples = np.frombuffer(data, dtype="<f4", offset=68)
    on, off = [r[1] for r in rows]
    ends = (log.get("audio_rewind") or {}).get("estimated_end_ms")
    end = np.mean(ends) if ends else log["window"]["to_ms"]
    predicted = len(samples) / sr + (on - end) / 1000
    active = np.flatnonzero(abs(samples) > .01)
    hits = [r for r in np.split(active, np.flatnonzero(np.diff(active) > .1 * sr) + 1)
            if len(r) and r[0] > 0 and r[-1] < len(samples) - 1
            and abs(r[0] / sr - predicted) <= .35
            and abs((r[-1] - r[0]) / sr - (off - on) / 1000) < .35]
    if len(hits) != 1 or abs(off - on - 13720) > 100:
        raise ValueError("No single matching sustained reference")
    first = int(hits[0][0])
    pitches = np.array([pitch_hz(samples[first+i*sr:first+(i+1)*sr], sr) for i in range(1, 13)])
    median = float(np.median(pitches))
    cents = 1200 * np.log2(pitches / median)
    if not np.isfinite(cents).all():
        raise ValueError("Invalid estimate")
    return dict(file=wav.name, note_duration_error_ms=round(off-on-13720, 3),
                median_hz=median, span_cents=float(np.ptp(cents)),
                standard_deviation_cents=float(np.std(cents)),
                offset_cents=cents.round(5).tolist(),
                onset_s=first/sr, predicted_s=float(predicted),
                end_source="audio cursor estimate" if ends else "log end approximation")


if __name__ == "__main__":
    print(json.dumps(measure(Path(sys.argv[1])), indent=2))
