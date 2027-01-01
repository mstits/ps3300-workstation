"""spike_mg1_rate.py: MG1 rate from 0.6 to 1.0, read two ways.

MG1 (triangle) bends the pitch of a high triangle (LEFT alone, key 96 at 2', 4186 Hz) at a fixed
small depth (sg_mod_mg1 default 2/127, about +/-28 cents on LEFT). mg1_freq steps from 0.6 to 1.0
by 0.05; each step is one measure take that saves its WAV. Two readers:

  pitch track  the carrier's instantaneous frequency (band-passed +/-150 Hz, analytic signal);
               the rate is the strongest line in its spectrum. Trusted below 30 Hz when the track
               moves over 3 cents and its line stands 15 dB over the rest.
  sidebands    FM puts lines at carrier +/- n x rate; the rate is the smallest spacing whose
               lines on both sides stand within 12 dB of the strongest pair and of which every
               such line above it is a multiple. Trusted from 3 Hz up to half the carrier when
               the pair is over -50 dB re carrier and no strong line under it is left unexplained
               (a noisy carrier at a very small depth fails this; the default depth passes).

Where both are trusted they are reported side by side. measure's own vibrato reading is kept
too. Measured so far (reference/measured-response.md): 0.6 = 11.4 Hz.

Usage (the app running and connected, synth output on microAUDIO input 1):
  python3 scripts/measure/spike_mg1_rate.py [--out DIR] [--depth 0.016] [--dry-run]
  python3 scripts/measure/spike_mg1_rate.py --analyze 0.6=a.wav 0.65=b.wav ...   (offline)
Nine takes of 3 s plus overhead: about 45 s.
"""
import argparse
import json
import os
import sys

import numpy as np

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import spike_common as sc  # noqa: E402

KEY = 96
FOOTAGE = "ft2"
HOLD_MS = 3000
VALUES = [round(0.6 + 0.05 * i, 2) for i in range(9)]
IF_BAND_HZ = 150.0
IF_TRUST_HZ = 30.0
# The pitch track is trusted only when it moves (a carrier with its sidebands outside the band reads flat).
IF_MIN_DEPTH_CENTS = 3.0
IF_MIN_PROMINENCE_DB = 15.0
SIDEBAND_MIN_HZ = 3.0
SIDEBAND_WITHIN_DB = 12.0
# A pair weaker than this re the carrier is not trusted (the depth used puts real ones far above it).
SIDEBAND_MIN_LEVEL_DB = -50.0


def setting(mg1_freq, depth):
    return sc.base_patch(sg_waveform="triangle", scale=FOOTAGE, cutoff=1.0, sg_mod_on=True, sg_mod_mg1=depth,
                         mg1_waveform="triangle", mg1_freq=mg1_freq)


def carrier_hz(x, sr, expected, semitones=2.0):
    """Power-weighted mean frequency within `semitones` of expected, over lines no more than 40 dB
    under the strongest. Under sinusoidal FM the power is symmetric about the carrier, so this finds
    it even when the carrier line itself is weaker than a sideband."""
    f, s = sc.spectrum(x, sr, pad=2)
    w = 2.0 ** (semitones / 12.0)
    m = (f >= expected / w) & (f <= expected * w)
    p = s[m] ** 2
    if not p.size or p.max() <= 0:
        return None
    keep = p >= p.max() * 1e-4
    return float((f[m][keep] * p[keep]).sum() / p[keep].sum())


def if_rate(x, sr, fc, band=IF_BAND_HZ, decim_hz=1000):
    """Rate (Hz), peak-to-peak depth (cents, 2nd to 98th percentile) and how far the rate's line
    stands over the median of the rate spectrum (dB), from the instantaneous frequency of the band
    fc +/- band. Returns (rate, depth, prominence) with None where it cannot be read."""
    n = len(x)
    X = np.fft.fft(x)
    f = np.fft.fftfreq(n, 1.0 / sr)
    X[(f < fc - band) | (f > fc + band)] = 0.0  # also drops negative frequencies: analytic signal
    z = np.fft.ifft(X)
    ph = np.unwrap(np.angle(z))
    inst = np.diff(ph) * sr / (2 * np.pi)
    step = max(int(sr / decim_hz), 1)
    m = len(inst) // step
    if m < 64:
        return None, None, None
    tr = inst[: m * step].reshape(m, step).mean(axis=1)
    edge = int(0.05 * m)  # the band-pass rings at the ends
    tr = tr[edge:m - edge]
    cents = 1200 * np.log2(np.clip(tr, 1.0, None) / np.median(tr))
    depth = float(np.percentile(cents, 98) - np.percentile(cents, 2))
    sig = cents - cents.mean()
    nfft = 1 << int(np.ceil(np.log2(len(sig) * 8)))
    S = np.abs(np.fft.rfft(sig * np.hanning(len(sig)), nfft))
    fr = np.fft.rfftfreq(nfft, 1.0 / (sr / step))
    # Search everything the band can carry, so a fast rate is found (and left untrusted) rather
    # than a slow artifact being picked in its place.
    ok = (fr >= 0.3) & (fr <= band)
    if not ok.any():
        return None, depth, None
    k = int(np.argmax(S[ok]))
    prominence = float(20 * np.log10(S[ok][k] / (np.median(S[ok]) + 1e-20)))
    return float(fr[ok][k]), depth, prominence


def sideband_rate(x, sr, fc, fmin=SIDEBAND_MIN_HZ, fmax=None, within_db=SIDEBAND_WITHIN_DB, tol=0.03):
    """Sideband spacing of FM on a carrier at fc.

    A pair is the weaker of fc - f and fc + f; it counts when it is a line (6 dB over the pair level
    6 bins either side) within within_db of the strongest pair. The rate is the smallest such f of
    which every stronger-or-equal-spacing line is an integer multiple (within tol), so a lump of the
    carrier's noise skirt under the true spacing is passed over. Returns (rate, level of that pair
    in dB re carrier, margin in dB over the search region's median, lines under the rate that it
    does not explain) or four Nones."""
    fmax = fmax or fc / 2
    f, s = sc.spectrum(x, sr, pad=4)
    df = f[1] - f[0]
    kc = int(round(fc / df))
    carrier = s[max(kc - 3, 0):kc + 4].max()
    ks = np.arange(int(np.ceil(fmin / df)), int(fmax / df))
    ks = ks[(kc - ks > 0) & (kc + ks < len(s))]
    none = (None, None, None, None)
    if len(ks) < 3:
        return none
    pair = np.minimum(s[kc + ks], s[kc - ks])
    db = 20 * np.log10(pair + 1e-20)
    floor = float(np.median(db))
    side = 6
    peaks = [i for i in range(side, len(db) - side)
             if db[i] >= db[i - 1] and db[i] >= db[i + 1] and db[i] - max(db[i - side], db[i + side]) > 6.0]
    if not peaks:
        return none
    top = max(db[i] for i in peaks)
    strong = sorted(i for i in peaks if db[i] >= top - within_db)

    # FM at the depths used here has no sideband past order 10, so a candidate must explain each
    # stronger line within that order. Without the cap a 6 Hz line "explained" a 425 Hz one
    # (ratio 70.3, inside a tolerance that grows with the ratio) on the 2026-12-09 take.
    def explains(i):
        return all(round(ks[j] / ks[i]) <= 10 and abs(ks[j] / ks[i] - round(ks[j] / ks[i])) <= tol * ks[j] / ks[i]
                   for j in strong if j >= i)

    i = next((i for i in strong if explains(i)), max(strong, key=lambda j: db[j]))
    rate = float(ks[i] * df)
    under = sum(1 for j in strong if j < i)
    return rate, float(db[i] - 20 * np.log10(carrier + 1e-20)), float(db[i] - floor), under


def analyse_take(x, sr):
    a, b = sc.loud_span(x, sr)
    held = x[int((a + 0.3) * sr):int((b - 0.1) * sr)]
    fc = carrier_hz(held, sr, sc.key_hz(KEY, FOOTAGE))
    if fc is None:
        return {"error": "no carrier near the expected pitch"}
    r_if, depth, prominence = if_rate(held, sr, fc)
    r_sb, level, margin, unexplained = sideband_rate(held, sr, fc)
    trusted_if = (r_if is not None and r_if < IF_TRUST_HZ and depth is not None and depth > IF_MIN_DEPTH_CENTS
                  and prominence is not None and prominence > IF_MIN_PROMINENCE_DB)
    trusted_sb = (r_sb is not None and margin > 10.0 and level > SIDEBAND_MIN_LEVEL_DB and unexplained == 0)
    both = trusted_if and trusted_sb
    return {
        "carrier_hz": fc,
        "pitch_track_rate_hz": r_if,
        "pitch_track_trusted": trusted_if,
        "pitch_depth_cents_pp": depth,
        "pitch_track_prominence_db": prominence,
        "sideband_rate_hz": r_sb,
        "sideband_level_db": level,
        "sideband_margin_db": margin,
        "sideband_lines_unexplained": unexplained,
        "sideband_trusted": trusted_sb,
        "both_trusted": both,
        "agreement_pct": 100 * (r_sb - r_if) / r_if if both else None,
        "rate_hz": r_if if trusted_if else (r_sb if trusted_sb else None),
    }


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--out", default="spike-out")
    ap.add_argument("--depth", type=float, default=2 / 127)
    ap.add_argument("--dry-run", action="store_true", help="print the plan; do not call the synth")
    ap.add_argument("--analyze", nargs="*", metavar="MG1=WAV", help="re-analyse saved takes offline")
    a = ap.parse_args()
    if not 0.0 < a.depth <= 0.05:
        ap.error("depth is above 0 and at most 0.05 (0.06 is already +/-300 cents)")
    if a.dry_run:
        print(json.dumps({"key": KEY, "footage": FOOTAGE, "hold_ms": HOLD_MS,
                          "takes": [{"mg1_freq": v, "patch": setting(v, a.depth)} for v in VALUES]}, indent=1))
        return
    takes, tool = {}, {}
    if a.analyze:
        takes = {float(k): v for k, v in (kv.split("=", 1) for kv in a.analyze)}
    else:
        os.makedirs(a.out, exist_ok=True)
        synth = sc.Synth()
        try:
            for v in VALUES:
                synth.apply(setting(v, a.depth))
                takes[v], r = synth.record_note(KEY, HOLD_MS, f"spike_mg1_{v:.2f}")
                notes = r.get("notes") or [{}]
                tool[v] = (notes[0].get("measured") or {}).get("vibrato")
        finally:
            synth.panic()
    rows = []
    for v, path in sorted(takes.items()):
        x, sr = sc.read_wav(path)
        row = {"mg1_freq": v, "wav": path, **analyse_take(x, sr), "measure_vibrato": tool.get(v)}
        rows.append(row)
        print(f"mg1_freq {v:.2f}: pitch track {row.get('pitch_track_rate_hz') or float('nan'):8.2f} Hz "
              f"{'(trusted)' if row.get('pitch_track_trusted') else '         '}  sidebands "
              f"{row.get('sideband_rate_hz') or float('nan'):8.2f} Hz {'(trusted)' if row.get('sideband_trusted') else ''}")
    print(sc.save_json(a.out, "spike_mg1_rate", {"key": KEY, "footage": FOOTAGE, "depth": a.depth, "rows": rows}))


if __name__ == "__main__":
    main()
