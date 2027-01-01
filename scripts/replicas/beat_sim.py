"""Take-to-take spread of the per-note harmonic medians when two panels are detuned and their
phase at note-on is random. Mirrors analysis.rs: 85 ms Hann frames, 10 ms hop, median over the
held frames of (h_k dB - h1 dB), harmonics read as the max of +/-3 padded bins."""
import sys
import numpy as np
from frame_sim import SR, FRAME, mag_of, peak, level_at, db

rng = np.random.default_rng(1)


def take(f0, cents, hold_s, phases):
    n = int(hold_s * SR)
    t = np.arange(n) / SR
    f1 = f0 * 2 ** (cents / 1200)
    x = np.zeros(n)
    for f, ph in ((f0, phases[0]), (f1, phases[1])):
        for h in range(1, 13):
            x += np.sin(2 * np.pi * f * h * t + ph * h) / h
    meds = []
    rows = []
    for s in range(0, n - FRAME, int(0.01 * SR)):
        mag = mag_of(x[s:s + FRAME])
        span = 2 ** (150 / 1200)
        p = peak(mag, f0 / span, f0 * span)
        h1 = db(level_at(mag, p))
        rows.append([db(level_at(mag, p * k)) - h1 for k in range(2, 9)])
    return np.median(np.array(rows), axis=0)


if __name__ == "__main__":
    f0, cents, hold = float(sys.argv[1]), float(sys.argv[2]), float(sys.argv[3])
    takes = [take(f0, cents, hold, rng.uniform(0, 2 * np.pi, 2)) for _ in range(12)]
    ref = takes[0]
    errs = [float(np.mean(np.abs(t - ref))) for t in takes[1:]]
    print(f"f0 {f0} Hz, detune {cents} cents, hold {hold} s: harmonic_err of 11 takes vs one take of the same patch")
    print("  mean %.2f dB, sd %.2f dB, min %.2f, max %.2f" % (np.mean(errs), np.std(errs, ddof=1), min(errs), max(errs)))
