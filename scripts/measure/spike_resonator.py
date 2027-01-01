"""spike_resonator.py: centre frequency and Q of each resonator band, one band at a time.

A low sawtooth (LEFT alone, key 48 at 16', 32.7 Hz, a harmonic every 33 Hz up to 12 kHz) is held
with the filter open. A baseline take has reso_intensity 0. Then, per band (reso_1, reso_2,
reso_3), intensity is fixed (default 0.9) with the other two bands parked at 0.0 (about 55 Hz,
under the fit range) and the band knob is set to each of 8 values from 0.3 to 1.0. Each take is
one measure call that saves its WAV.

The band's gain at each harmonic is the take's harmonic level minus the baseline's, smoothed over
1/6 octave; the peak gives the centre frequency, the -3 dB points give Q. Each centre is compared
with the measured law f = 10^(1.74 + 2.25 x) (reference/measured-response.md), and a law is
fitted per band.

Usage (the app running and connected, synth output on microAUDIO input 1):
  python3 scripts/measure/spike_resonator.py [--out DIR] [--intensity 0.9] [--bands 1,2,3] [--dry-run]
About 25 takes of 2.4 s plus their overhead: roughly 2 minutes.
"""
import argparse
import json
import math
import os
import sys

import numpy as np

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import spike_common as sc  # noqa: E402

KEY = 48
FOOTAGE = "ft16"
HOLD_MS = 2000
VALUES = [0.3, 0.4, 0.5, 0.6, 0.7, 0.8, 0.9, 1.0]
FIT_RANGE_HZ = (150.0, 11000.0)
SMOOTH_OCT = 1 / 6
PARK = 0.0


def law_hz(x):
    return 10 ** (1.74 + 2.25 * x)


def setting(band, value, intensity):
    knobs = {"reso_1": PARK, "reso_2": PARK, "reso_3": PARK, "reso_intensity": intensity}
    if band:
        knobs[f"reso_{band}"] = value
    return sc.base_patch(sg_waveform="sawtooth", scale=FOOTAGE, cutoff=1.0, peak=0.0, expand=0.0, **knobs)


def plan(bands, intensity):
    steps = [("baseline", setting(None, None, 0.0))]
    steps += [(f"reso_{b}={v}", setting(b, v, intensity)) for b in bands for v in VALUES]
    return steps


def harmonic_levels(x, sr, f0, fmax=12000.0):
    """Level in dB of each harmonic k*f0 below fmax, read as the peak within +/-30% of f0. (freqs, dB)."""
    f, s = sc.spectrum(x, sr, pad=2)
    out_f, out_db = [], []
    k = 1
    while k * f0 < min(fmax, 0.45 * sr):
        p = sc.peak_between(f, s, k * f0 - 0.3 * f0, k * f0 + 0.3 * f0)
        if p:
            out_f.append(p[0])
            out_db.append(20 * math.log10(p[1] + 1e-20))
        k += 1
    return np.array(out_f), np.array(out_db)


def smooth_log(freqs, db, octaves=SMOOTH_OCT):
    """Mean of dB within +/- octaves/2 of each point, on a log-frequency axis."""
    lf = np.log2(freqs)
    return np.array([db[np.abs(lf - c) <= octaves / 2].mean() for c in lf])


def resonance_fit(freqs, gain_db, fit_range=FIT_RANGE_HZ):
    """Peak frequency, boost and Q of a gain curve sampled at `freqs`.

    The floor is the median gain over the fit range. The peak is refined by a parabola in log
    frequency. q_3db uses the points 3 dB under the peak; q_half_boost the points halfway (in dB)
    between floor and peak. A side that never falls that far gives None."""
    m = (freqs >= fit_range[0]) & (freqs <= fit_range[1])
    f, g = np.asarray(freqs)[m], np.asarray(gain_db)[m]
    if len(f) < 5:
        return None
    i = int(np.argmax(g))
    lf = np.log2(f)
    fp = f[i]
    if 0 < i < len(f) - 1:
        x0, x1, x2 = lf[i - 1:i + 2]
        y0, y1, y2 = g[i - 1:i + 2]
        den = (x0 - x1) * (x0 - x2) * (x1 - x2)
        if abs(den) > 1e-12:
            a = (x2 * (y1 - y0) + x1 * (y0 - y2) + x0 * (y2 - y1)) / den
            b = (x2 ** 2 * (y0 - y1) + x1 ** 2 * (y2 - y0) + x0 ** 2 * (y1 - y2)) / den
            if a < 0:
                fp = 2 ** float(np.clip(-b / (2 * a), lf[i - 1], lf[i + 1]))
    floor = float(np.median(g))
    peak = float(g[i])

    def crossing(level):
        lo = hi = None
        for j in range(i, 0, -1):
            if g[j - 1] < level:
                t = (level - g[j - 1]) / (g[j] - g[j - 1])
                lo = 2 ** (lf[j - 1] + t * (lf[j] - lf[j - 1]))
                break
        for j in range(i, len(g) - 1):
            if g[j + 1] < level:
                t = (g[j] - level) / (g[j] - g[j + 1])
                hi = 2 ** (lf[j] + t * (lf[j + 1] - lf[j]))
                break
        return lo, hi

    def q(level):
        lo, hi = crossing(level)
        return (float(fp / (hi - lo)), float(lo), float(hi)) if lo and hi and hi > lo else (None, lo, hi)

    q3, lo3, hi3 = q(peak - 3.0)
    qh, _, _ = q(floor + (peak - floor) / 2)
    return {"peak_hz": float(fp), "peak_gain_db": peak, "boost_db": peak - floor, "floor_db": floor, "q_3db": q3,
            "minus_3db_hz": [lo3, hi3], "q_half_boost": qh}


def band_gain(take, base, sr, f0_expected):
    """Smoothed gain curve of a take against the baseline, both held notes. (freqs, gain dB, f0)."""
    def held(x):
        a, b = sc.loud_span(x, sr)
        return x[int((a + 0.3) * sr):int((b - 0.1) * sr)]
    t, r = held(take), held(base)
    # Each take gets its own f0: a drift of one cent moves the 300th harmonic by 3 Hz.
    f0 = sc.harmonic_f0(r, sr, f0_expected, harmonics=20)
    f0t = sc.harmonic_f0(t, sr, f0_expected, harmonics=20)
    if f0 is None or f0t is None:
        raise ValueError("no fundamental near the expected pitch")
    _, dt = harmonic_levels(t, sr, f0t)
    fr, dr = harmonic_levels(r, sr, f0)
    n = min(len(dt), len(dr))
    gain = dt[:n] - dr[:n]
    return fr[:n], smooth_log(fr[:n], gain), f0


def fit_law(xs, hz):
    """log10(f) = a + b x by least squares."""
    b, a = np.polyfit(np.asarray(xs, float), np.log10(np.asarray(hz, float)), 1)
    return {"a": float(a), "b": float(b), "measured_law": f"f = 10^({a:.3f} + {b:.3f} x)", "reference_law": "f = 10^(1.74 + 2.25 x)"}


def analyse(takes):
    """takes: {"baseline": wav, "reso_1=0.3": wav, ...}. Returns the result dict."""
    base, sr = sc.read_wav(takes["baseline"])
    f_exp = sc.key_hz(KEY, FOOTAGE)
    bands = {}
    for name, path in takes.items():
        if name == "baseline":
            continue
        band, value = name.split("=")
        x, sr2 = sc.read_wav(path)
        if sr2 != sr:
            raise ValueError(f"{path}: {sr2} Hz against the baseline's {sr}")
        freqs, gain, f0 = band_gain(x, base, sr, f_exp)
        fit = resonance_fit(freqs, gain)
        v = float(value)
        row = {"value": v, "wav": path, "f0_hz": f0, "law_hz": law_hz(v), **(fit or {})}
        if fit:
            row["cents_from_law"] = 1200 * math.log2(fit["peak_hz"] / law_hz(v))
        bands.setdefault(band, []).append(row)
    for band, rows in bands.items():
        ok = [r for r in rows if r.get("peak_hz") and FIT_RANGE_HZ[0] * 1.2 < r["peak_hz"] < FIT_RANGE_HZ[1] / 1.2]
        bands[band] = {"rows": rows, "law_fit": fit_law([r["value"] for r in ok], [r["peak_hz"] for r in ok]) if len(ok) >= 3 else None}
    return bands


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--out", default="spike-out")
    ap.add_argument("--intensity", type=float, default=0.9)
    ap.add_argument("--bands", default="1,2,3")
    ap.add_argument("--dry-run", action="store_true", help="print the plan; do not call the synth")
    ap.add_argument("--analyze", nargs="*", metavar="NAME=WAV", help="offline: baseline=a.wav reso_1=0.3=b.wav ...")
    a = ap.parse_args()
    bands = [int(b) for b in a.bands.split(",") if b]
    if any(b not in (1, 2, 3) for b in bands) or not 0.0 <= a.intensity <= 1.0:
        ap.error("bands are 1, 2, 3 and intensity is 0 to 1")
    if a.intensity > 0.75:
        print("note: peak stays 0, so the speaker saver (peak and intensity both over 0.75) does not engage", file=sys.stderr)
    steps = plan(bands, a.intensity)
    if a.dry_run:
        print(json.dumps({"key": KEY, "footage": FOOTAGE, "hold_ms": HOLD_MS, "takes": [{"name": n, "patch": p} for n, p in steps]}, indent=1))
        return
    if a.analyze:
        takes = dict(kv.rsplit("=", 1) for kv in a.analyze)
    else:
        os.makedirs(a.out, exist_ok=True)
        synth = sc.Synth()
        takes = {}
        try:
            for name, patch in steps:
                synth.apply(patch)
                takes[name], _ = synth.record_note(KEY, HOLD_MS, "spike_reso_" + name.replace("=", "_"))
        finally:
            synth.panic()
    result = analyse(takes)
    for band, r in sorted(result.items()):
        for row in r["rows"]:
            print(f"{band} {row['value']:.2f}: peak {row.get('peak_hz', float('nan')):7.0f} Hz (law {row['law_hz']:7.0f}), "
                  f"boost {row.get('boost_db', float('nan')):5.1f} dB, Q3 {row.get('q_3db') or float('nan'):5.2f}")
        if r["law_fit"]:
            print(f"{band} law: {r['law_fit']['measured_law']}")
    print(sc.save_json(a.out, "spike_resonator", {"key": KEY, "footage": FOOTAGE, "intensity": a.intensity, "park": PARK, "bands": result}))


if __name__ == "__main__":
    main()
