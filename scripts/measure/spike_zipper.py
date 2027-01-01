"""spike_zipper.py: are 7-bit knob sweeps audible as steps?

Three slow sweeps on a held sawtooth (LEFT alone, key 69 at 8', 220 Hz), each 8.1 s after 0.9 s at
the start value, played and recorded through compare_gesture (the app's own recorder):

  reso         reso_1 0.2 to 0.9, reso_intensity 0.6, peak 0, reso_2 and reso_3 parked at 0.0
  cutoff       cutoff 0.15 to 0.6
  temperament  the A pot (key 69 is an A) -100 to +100 cents

Each take is tracked every 5 ms (centroid for reso and cutoff over 20 ms, pitch for the pot over
25 ms) and read two ways:

  jumps     every frame-to-frame change more than 5 robust noise widths off the typical change is
            a step (sees steps well over the frame noise, such as tens of cents of centroid);
  periodic  a staircase is a ramp plus a sawtooth at the CC step rate, so the step size is pi times
            the residual's amplitude at that rate, after a smooth fit is taken out, corrected for
            the reader's window. Noise is the same reading at rates nearby. This sees steps under
            the frame noise, such as the pot's 1.6 cents.

The result JSON holds, per sweep, both readings, the noise, and the step the 7-bit CC predicts,
ready for reference/measured-response.md.

Usage (the app running and connected, synth output on microAUDIO input 1):
  python3 scripts/measure/spike_zipper.py [--out DIR] [--only reso,cutoff,temperament] [--dry-run]
  python3 scripts/measure/spike_zipper.py --analyze reso=take.wav cutoff=take2.wav   (offline re-analysis)
About 35 s of playing.
"""
import argparse
import json
import math
import os
import sys

import numpy as np

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import spike_common as sc  # noqa: E402

KEY = 69
HOP_S = 0.005
PITCH_WIN_S = 0.025
CENTROID_WIN_S = 0.02
DURATION_MS = 9000
HOLD_FROM = 0.1
STEP_K = 5.0

# Measured -6 dB points on a 54 Hz note (reference/measured-response.md, Filter).
CUTOFF_TABLE = ([0.0, 0.1, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7], [54, 163, 488, 1083, 2058, 3737, 5578, 8612])
# Resonator law f = 10^(1.74 + 2.25 x): cents of band frequency per CC step.
RESO_CENTS_PER_CC = 2.25 * math.log2(10) * 1200 / 127
# TEMPERAMENT is +/-100 cents over 0-127.
TEMPERAMENT_CENTS_PER_CC = 200 / 127


def expected_cutoff_cents_per_cc(x0, x1):
    """Cents of cutoff frequency per CC step across the sweep, from the measured table."""
    xs, hz = CUTOFF_TABLE
    lo, hi = np.interp([x0, x1], xs, np.log2(hz))
    return (hi - lo) * 1200 / ((x1 - x0) * 127)


def temperament(cents):
    t = [0.0] * 12
    t[9] = cents
    return t


SWEEPS = {
    "reso": {
        "base": {"reso_intensity": 0.6, "peak": 0.0, "reso_1": 0.2, "reso_2": 0.0, "reso_3": 0.0},
        "start": {"reso_1": 0.2}, "end": {"reso_1": 0.9}, "x": (0.2, 0.9), "reader": "centroid",
        "expected_cents_per_cc": RESO_CENTS_PER_CC,
        "expected_note": "cents of the band's centre frequency (centroid moves less than the band)",
    },
    "cutoff": {
        "base": {"cutoff": 0.15}, "start": {"cutoff": 0.15}, "end": {"cutoff": 0.6}, "x": (0.15, 0.6), "reader": "centroid",
        "expected_cents_per_cc": expected_cutoff_cents_per_cc(0.15, 0.6),
        "expected_note": "cents of the -6 dB point, mean over the sweep (centroid moves less than the cutoff)",
    },
    "temperament": {
        "base": {"temperament_cents": temperament(-100.0)},
        "start": {"temperament_cents": temperament(-100.0)}, "end": {"temperament_cents": temperament(100.0)},
        "x": (-100.0 / 200 + 0.5, 100.0 / 200 + 0.5), "reader": "pitch",
        "expected_cents_per_cc": TEMPERAMENT_CENTS_PER_CC,
        "expected_note": "cents of pitch (measured: +50 gave +52, -100 gave -86, so the low end is short)",
    },
}


def plan(names, out_dir):
    calls = []
    for n in names:
        s = SWEEPS[n]
        calls.append(("apply_semantic_patch", sc.base_patch(**s["base"])))
        traj = sc.sweep(f"zipper {n}", DURATION_MS, KEY, {"panel_1": s["start"]}, {"panel_1": s["end"]}, HOLD_FROM)
        calls.append(("compare_gesture", {"trajectory": traj, "save_wav": f"spike_zipper_{n}.wav", "pitch_band_hz": band()}))
    return calls


def band():
    f = sc.key_hz(KEY, "ft8")
    return (f / 1.6, f * 1.6)


def detect_steps(track, hop_s, k=STEP_K, merge_s=0.025):
    """Steps in a track (cents): frame-to-frame changes more than k robust noise widths away from the
    median change. Changes closer than merge_s join into one step. Returns a dict."""
    v = np.asarray(track, float)
    d = np.diff(v)
    ok = np.isfinite(d)
    if ok.sum() < 10:
        return {"steps": 0, "noise_cents": None, "median_step_cents": None, "step_times_s": [], "step_sizes_cents": []}
    med = float(np.median(d[ok]))
    noise = float(np.median(np.abs(d[ok] - med)) * 1.4826) or 1e-9
    hit = ok & (np.abs(np.where(ok, d, med) - med) > k * noise)
    idx = np.where(hit)[0]
    groups = []
    for i in idx:
        if groups and (i - groups[-1][-1]) * hop_s <= merge_s:
            groups[-1].append(i)
        else:
            groups.append([i])
    sizes = [float(np.sum(d[g]) - med * len(g)) for g in groups]
    return {
        "steps": len(groups),
        "noise_cents": noise,
        "median_change_cents": med,
        "median_step_cents": float(np.median(np.abs(sizes))) if sizes else None,
        "step_times_s": [float((g[0] + 1) * hop_s) for g in groups],
        "step_sizes_cents": sizes,
    }


def window_gain(win_s, f_hz, n=2000):
    """How much a Hann-weighted average over win_s keeps of a sinusoid at f_hz."""
    t = np.linspace(0, win_s, n)
    w = np.hanning(n)
    return float(abs(np.sum(w * np.exp(-2j * np.pi * f_hz * t))) / w.sum())


def periodic_steps(track, hop_s, step_s, win_s, search=0.1, visible_ratio=4.0):
    """Step size of a staircase whose steps come every step_s: pi times the amplitude of the
    residual (after a degree-5 fit) at the step rate, searched within +/-search of it, divided by
    the reader window's gain there. Noise is the median of the same reading at six rates nearby."""
    v = np.asarray(track, float)
    t = np.arange(len(v)) * hop_s
    ok = np.isfinite(v)
    if ok.sum() < 50:
        return None
    t, v = t[ok], v[ok]
    tn = (t - t.mean()) / (t.std() or 1.0)
    r = v - np.polyval(np.polyfit(tn, v, 5), tn)

    def amp(f):
        a = np.stack([np.sin(2 * np.pi * f * t), np.cos(2 * np.pi * f * t), np.ones_like(t)], 1)
        c, *_ = np.linalg.lstsq(a, r, rcond=None)
        return math.hypot(c[0], c[1])

    f0 = 1.0 / step_s
    fs = np.linspace(f0 * (1 - search), f0 * (1 + search), 41)
    amps = [amp(f) for f in fs]
    i = int(np.argmax(amps))
    noise = float(np.median([amp(f0 * m) for m in (0.6, 0.7, 0.8, 1.3, 1.45, 1.6)]))
    g = max(window_gain(win_s, fs[i]), 1e-3)
    return {
        "cc_step_rate_hz": f0,
        "found_rate_hz": float(fs[i]),
        "step_cents": math.pi * amps[i] / g,
        "noise_cents": math.pi * noise / g,
        "window_gain": g,
        "visible": bool(amps[i] > visible_ratio * noise),
    }


def read_track(x, sr, reader, t0, t1):
    if reader == "pitch":
        f_exp = sc.key_hz(KEY, "ft8")
        _, hz = sc.track(x, sr, t0, t1, HOP_S, PITCH_WIN_S, lambda s: sc.harmonic_f0(s, sr, f_exp, search_semitones=2.5))
    else:
        _, hz = sc.track(x, sr, t0, t1, HOP_S, CENTROID_WIN_S, lambda s: sc.centroid(s, sr))
    ref = np.nanmedian(hz)
    return 1200 * np.log2(hz / ref)


def analyse(name, x, sr):
    s = SWEEPS[name]
    on, _ = sc.loud_span(x, sr, under_db=30)
    t0 = on + DURATION_MS / 1000 * HOLD_FROM + 0.1
    t1 = on + DURATION_MS / 1000 - 0.1
    cents = read_track(x, sr, s["reader"], t0, t1)
    cc_steps = abs(s["x"][1] - s["x"][0]) * 127
    step_s = DURATION_MS / 1000 * (1 - HOLD_FROM) / cc_steps
    win = PITCH_WIN_S if s["reader"] == "pitch" else CENTROID_WIN_S
    jumps = detect_steps(cents, HOP_S)
    return {
        "reader": s["reader"],
        "sweep_from_s": t0,
        "sweep_to_s": t1,
        "cc_steps_crossed": cc_steps,
        "expected_cents_per_cc": s["expected_cents_per_cc"],
        "expected_note": s["expected_note"],
        "track_span_cents": float(np.nanmax(cents) - np.nanmin(cents)),
        "track_cents_per_cc": float((np.nanmax(cents) - np.nanmin(cents)) / cc_steps),
        "jumps": {**jumps, "steps_per_cc_step": jumps["steps"] / cc_steps},
        "periodic": periodic_steps(cents, HOP_S, step_s, win),
        "reading": "periodic.visible with periodic.step_cents near track_cents_per_cc: the sweep is a staircase of CC "
                   "steps of that size. jumps.steps_per_cc_step near 1: each step also stands out on its own above the "
                   "frame noise. Neither: smooth to this reader.",
    }


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--out", default="spike-out")
    ap.add_argument("--only", default="reso,cutoff,temperament")
    ap.add_argument("--dry-run", action="store_true", help="print the plan; do not call the synth")
    ap.add_argument("--analyze", nargs="*", metavar="NAME=WAV", help="re-analyse saved takes offline")
    a = ap.parse_args()
    names = [n for n in a.only.split(",") if n]
    for n in names:
        if n not in SWEEPS:
            ap.error(f"unknown sweep {n}; choose from {', '.join(SWEEPS)}")
    if a.dry_run:
        print(json.dumps({"sweeps": names, "calls": plan(names, a.out)}, indent=1))
        return
    takes = {}
    if a.analyze:
        takes = dict(kv.split("=", 1) for kv in a.analyze)
    else:
        os.makedirs(a.out, exist_ok=True)
        synth = sc.Synth()
        try:
            for n in names:
                s = SWEEPS[n]
                synth.apply(sc.base_patch(**s["base"]))
                traj = sc.sweep(f"zipper {n}", DURATION_MS, KEY, {"panel_1": s["start"]}, {"panel_1": s["end"]}, HOLD_FROM)
                takes[n], _ = synth.record_trajectory(traj, f"spike_zipper_{n}", a.out, sc.key_hz(KEY, "ft8"), band())
        finally:
            synth.panic()
    result = {}
    for n, path in takes.items():
        x, sr = sc.read_wav(path)
        result[n] = {"wav": path, **analyse(n, x, sr)}
        r, p = result[n], result[n]["periodic"] or {}
        print(f"{n:12s} {r['cc_steps_crossed']:.0f} CC steps, track {r['track_cents_per_cc']:.2f} c/CC; periodic step "
              f"{p.get('step_cents', float('nan')):.2f} c (noise {p.get('noise_cents', float('nan')):.2f}, "
              f"{'visible' if p.get('visible') else 'not visible'}); jumps {r['jumps']['steps']}")
    print(sc.save_json(a.out, "spike_zipper", {"key": KEY, "hop_s": HOP_S, "step_k": STEP_K, "sweeps": result}))


if __name__ == "__main__":
    main()
