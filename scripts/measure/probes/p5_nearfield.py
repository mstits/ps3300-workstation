#!/usr/bin/env python3
"""Probe 5, close-up: take the speaker's own response out of the room readings.

Usage: p5_nearfield.py NEAR_NOISE NEAR_RUN -- NOISE_A RUN_A [RUN_A ...] -- NOISE_B RUN_B [RUN_B ...]

NEAR_RUN is the ladder with the mic a few centimetres from the woofer, where the direct sound is
far louder than any reflection, so its T (mic dB minus synth dB) is the speaker's response plus
the mic's. Each far spot's T minus the close-up T is the room's own contribution at that spot.

The test, fixed before the close-up run, for the peaks that held at both far spots: 6 dB or more
over the neighbours' mean in the close-up reading is the speaker's own; under 3 dB is the room;
between is unclear. Prominence is p5_positions.py's: T minus the mean of the two neighbours,
counted where the key and both neighbours clear the SNR floor.
"""
import os
import sys

import numpy as np

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import p5_positions as pp  # noqa: E402
import p5_room as p  # noqa: E402

HELD = (77, 84)   # the peaks that held at both far spots on 2026-12-13
CM_PER_MS = 34.3


def main():
    cuts = [i for i, a in enumerate(sys.argv) if a == "--"]
    near_noise, near_run = sys.argv[1], sys.argv[2]
    spots = (sys.argv[cuts[0] + 1:cuts[1]], sys.argv[cuts[1] + 1:])

    fn, Tn, okn = pp.spot(near_noise, [near_run])
    tn = Tn.mean(axis=0)
    dn, cn = pp.delay_ms(near_run)
    print(f"close-up: {okn.sum()} keys counted, delay {dn:.2f} ms (coherence {cn:.2f}), "
          f"key to key step median {np.median(abs(np.diff(tn[okn]))):.1f} dB")

    far = []
    for name, args in zip("AB", spots):
        f, T, ok = pp.spot(args[0], args[1:])
        t = T.mean(axis=0)
        d = np.mean([pp.delay_ms(x)[0] for x in args[1:]])
        both = ok & okn
        print(f"spot {name}: delay {d:.2f} ms, about {(d - dn) * CM_PER_MS:.0f} cm farther than the "
              f"close-up mic; level {np.median(t[both] - tn[both]):+.1f} dB re close-up; "
              f"key to key step median {np.median(abs(np.diff(t[ok]))):.1f} dB")
        far.append((name, t, ok))

    pn = pp.prominence(tn, okn)
    print("\nthe peaks that held at both far spots, close-up prominence and verdict")
    for key in HELD:
        j = p.KEYS.index(key)
        v = pn[j]
        verdict = ("not counted" if np.isnan(v) else "speaker" if v >= 6 else "room" if v < 3 else "unclear")
        print(f"  {key}  {fn[j]:6.1f} Hz  close-up {v:+5.1f} dB  T {tn[j]:6.1f}  {verdict}")

    print("\nclose-up peaks of 6 dB or more (the speaker's own):",
          [(p.KEYS[j], round(fn[j]), round(pn[j], 1)) for j in range(len(fn)) if pn[j] >= 6] or "none")

    print("\nroom only (far T minus close-up T): peaks of 6 dB or more at either spot")
    proms = [(name, pp.prominence(t - tn, ok & okn)) for name, t, ok in far]
    for j in range(len(fn)):
        vals = [pr[j] for _, pr in proms]
        if not any(v >= 6 for v in vals if not np.isnan(v)):
            continue
        cells = "  ".join(f"{name} {v:+5.1f}" for (name, _), v in zip(proms, vals))
        held = all(not np.isnan(v) and v >= 6 for v in vals)
        print(f"  {p.KEYS[j]:3d}  {fn[j]:6.1f} Hz  {cells}  {'both spots' if held else ''}")


if __name__ == "__main__":
    main()
