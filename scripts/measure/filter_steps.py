"""Offline only. Pass complete filter test captures with their send logs.

Each log must hold audio_rewind, messages and messages_lost.
"""
import hashlib
import json
from pathlib import Path
import sys

import numpy as np
from analyze import load


def measure(path):
    data = json.loads(path.with_name(path.stem + "_sends.json").read_text())
    end = data["audio_rewind"]["estimated_end_ms"][0]
    rows = data["messages"]
    notes = [r for r in rows if r[4] in ("note_on", "note_off")]
    if (len(notes) != 2 or notes[0][4] != "note_on" or data["demo"]
            or data["messages_lost"]["entries"] or any(r[7] != "accepted" for r in rows)):
        raise ValueError("Expected a complete single panel filter test")
    panel = int(notes[0][5][:2], 16) - 0x90
    if not 0 <= panel < 3 or notes[1][4] != "note_off" or notes[0][5][3:5] != notes[1][5][3:5]:
        raise ValueError("Expected one paired note")
    changes = [r for r in rows if notes[0][1] < r[1] < notes[1][1]
               and r[5].startswith(f"B{panel} 27 ")]
    steps = [r for r in changes if r[5][-2:] in ("24", "5F")]
    if len(steps) != 12 or [r[5][-2:] for r in steps] != ["5F", "24"] * 6:
        raise ValueError(f"Expected twelve alternating endpoints, got {len(steps)}")
    # A 1 ms ramp may land on an engine tick. Time from the FIRST CC,
    # not the endpoint one scheduler tick later.
    starts_ms = [next(r[1] for r in changes if 0 <= step[1]-r[1] < 25) for step in steps]
    x, sr = load(path)
    if not len(x) or not np.isfinite(x).all() or np.max(abs(x)) >= 1:
        raise ValueError("Invalid or clipped recording")
    # 16 ms centred spectra at 1 ms spacing. Measure upper harmonic energy
    # relative to each local plateau. This includes interface and clock delay.
    axis = np.arange(-100, 181)
    size = round(sr * .016)
    bins = np.fft.rfftfreq(size, 1/sr)
    high = (bins >= 3800) & (bins <= 6500)
    results = []
    for step, first in zip(steps, starts_ms):
        at = len(x) - round((end - first) * sr / 1000)
        starts = at + axis * (sr // 1000) - size // 2
        if starts[0] < 0 or starts[-1] + size > len(x):
            raise ValueError("Truncated capture")
        frames = np.lib.stride_tricks.sliding_window_view(x, size)[starts]
        power = abs(np.fft.rfft(frames * np.hanning(size))) ** 2
        db = 10*np.log10(power[:, high].sum(axis=1) + 1e-15)
        before = np.median(db[axis < -25])
        after = np.median(db[axis > 100])
        if (after-before) * (1 if step[5].endswith("5F") else -1) < 6:
            raise ValueError("Insufficient high-band contrast")
        # Linear amplitude avoids an earlier apparent opening due to the dB scale.
        y = (10**((db-before)/20)-1)/(10**((after-before)/20)-1)
        def crossing(fraction):
            hits = np.flatnonzero(np.convolve((y >= fraction).astype(int), np.ones(5), "valid") == 5)
            if not len(hits):
                raise ValueError("Unresolved transition")
            return int(axis[hits[0]])
        results.append([crossing(.5), crossing(.9), round(float(after-before), 1)])
    ramps = [round(s[1]-t, 1) for s, t in zip(steps, starts_ms)]
    report = dict(file=path.name, sha256=hashlib.sha256(path.read_bytes()).hexdigest(),
                  panel=["LEFT", "CENTER", "RIGHT"][panel], key=int(notes[0][5][3:5], 16),
                  cc=39, endpoints=[36, 95], band_hz=[3800, 6500], ramp_ms=ramps,
                  single_steps=len(changes) == 12, clock="host send to estimated audio time")
    # Always compare with the original musical grid, even when the outbound
    # MIDI events move. A late send is part of the error a player hears.
    offsets = np.asarray(starts_ms) - notes[0][1] - (350 + 300*np.arange(12))
    if np.any(np.abs(offsets) > 50):
        raise ValueError("Wrong probe cadence or unreliable send times")
    errors = offsets + np.asarray(results)[:, 0]
    report["halfway_error_ms"] = errors.round(2).tolist()
    report["median_abs_error_ms"] = round(float(np.median(np.abs(errors))), 2)
    for label, values in [("open", results[::2]), ("close", results[1::2])]:
        half, near, change = np.median(values, axis=0)
        report[label] = dict(median_t50_ms=half, median_t90_ms=near,
                             median_change_db=round(float(change), 2), trials=values)
    return report


if __name__ == "__main__":
    if len(sys.argv) < 2:
        raise SystemExit("Provide complete filter test WAVs and adjacent _sends.json logs")
    print(json.dumps([measure(Path(name)) for name in sys.argv[1:]], indent=2, allow_nan=False))
