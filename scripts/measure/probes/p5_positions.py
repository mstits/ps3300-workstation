#!/usr/bin/env python3
"""Probe 5, second mic position: which ladder peaks belong to the room and which to the spot.

Usage: p5_positions.py NOISE_A RUN_A [RUN_A ...] -- NOISE_B RUN_B [RUN_B ...]

Each spot's reading per key is the mean over its runs of p5_room.py's T (mic dB minus synth dB).
A key's prominence is T minus the mean of its two neighbours, counted only where the key and both
neighbours clear the SNR floor at that spot. The test, fixed before the second spot was measured:

  room or speaker  prominence 6 dB or more at both spots
  spot             6 dB or more at one spot and under 3 dB at the other
  unclear          anything between

The speaker did not move, so a peak at both spots can still be the speaker's own response.
The curve's shape is also compared band by band: Pearson r between the two spots, each with its
band mean removed, beside the same r between two runs at spot A as the reference for "the same".
"""
import os
import sys

import numpy as np

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import p5_room as p  # noqa: E402

BANDS = ((0, 200), (200, 400), (400, 2000))


def spot(noise, prefixes):
    runs = [p.run(x)[0] for x in prefixes]
    freqs = runs[0][:, 1]
    nz = p.noise_levels(p.read_any(noise), freqs)
    ok = (np.min([r[:, 4] for r in runs], axis=0) - nz) >= p.SNR_MIN
    return freqs, np.array([r[:, 5] for r in runs]), ok


def prominence(T, ok):
    out = np.full(len(T), np.nan)
    for j in range(1, len(T) - 1):
        if ok[j - 1] and ok[j] and ok[j + 1]:
            out[j] = T[j] - (T[j - 1] + T[j + 1]) / 2
    return out


def delay_ms(prefix, max_hz=400):
    """Synth to mic delay from each key's fundamental: the delay that best lines up their phases."""
    s, m = p.read_any(prefix + "_synth.wav"), p.read_any(prefix + "_mic.wav")
    freqs, z = [], []
    for key, t_on in zip(p.KEYS, p.onsets(s)):
        a, b = int((t_on + p.WIN[0]) * p.SR), int((t_on + p.WIN[1]) * p.SR)
        f0 = p.refine_f0(s[a:b], 440 * 2 ** ((key + p.OFFSET - 69) / 12))
        if f0 >= max_hz:
            continue
        n = np.arange(b - a)
        w = np.hanning(b - a)
        k = np.exp(-2j * np.pi * f0 * n / p.SR) * w
        r = np.sum(m[a:b] * k) / np.sum(s[a:b] * k)
        freqs.append(f0)
        z.append(r / abs(r))
    freqs, z = np.array(freqs), np.array(z)
    taus = np.arange(-5, 40, 0.01) / 1000
    coh = np.abs((z[None, :] * np.exp(2j * np.pi * freqs[None, :] * taus[:, None])).mean(axis=1))
    return taus[np.argmax(coh)] * 1000, coh.max()


def shape_r(a, b, m):
    if m.sum() < 4:
        return float("nan")
    return float(np.corrcoef(a[m] - a[m].mean(), b[m] - b[m].mean())[0, 1])


def main():
    cut = sys.argv.index("--")
    fa, Ta, oka = spot(sys.argv[1], sys.argv[2:cut])
    fb, Tb, okb = spot(sys.argv[cut + 1], sys.argv[cut + 2:])
    cents = 1200 * np.log2(fb / fa)
    print(f"pitch, spot B against spot A: {cents.min():+.2f} to {cents.max():+.2f} cents")
    print(f"keys counted: spot A {oka.sum()}, spot B {okb.sum()}, both {(oka & okb).sum()}")
    ma, mb = Ta.mean(axis=0), Tb.mean(axis=0)
    both = oka & okb
    print(f"level, B minus A, median over keys counted at both: {np.median(mb[both] - ma[both]):+.1f} dB")
    for name, prefixes in (("A", sys.argv[2:cut]), ("B", sys.argv[cut + 2:])):
        for x in prefixes:
            d, c = delay_ms(x)
            print(f"delay synth to mic, spot {name}, {os.path.basename(x)}: {d:.2f} ms "
                  f"(phase coherence {c:.2f}, keys under 400 Hz); 1 ms is 34 cm of air")

    print("\nshape, Pearson r of T with each band's mean removed")
    for lo, hi in BANDS:
        m = both & (fa >= lo) & (fa < hi)
        ref = shape_r(Ta[0], Ta[1], m) if len(Ta) > 1 else float("nan")
        print(f"  {lo:4d} to {hi:4d} Hz, {m.sum():2d} keys: A against B r {shape_r(ma, mb, m):+.2f}; "
              f"run 1 against run 2 at A r {ref:+.2f}")

    pa, pb = prominence(ma, oka), prominence(mb, okb)
    print("\npeaks of 6 dB or more at either spot: key, f0, prominence A, prominence B, verdict")
    for j in range(len(fa)):
        if not (pa[j] >= 6 or pb[j] >= 6):
            continue
        if np.isnan(pa[j]) or np.isnan(pb[j]):
            verdict = "not counted at one spot"
        elif pa[j] >= 6 and pb[j] >= 6:
            verdict = "room or speaker"
        elif min(pa[j], pb[j]) < 3:
            verdict = "spot"
        else:
            verdict = "unclear"
        print(f"  {p.KEYS[j]:3d}  {fa[j]:6.1f} Hz  {pa[j]:+5.1f}  {pb[j]:+5.1f}  {verdict}")


if __name__ == "__main__":
    main()
