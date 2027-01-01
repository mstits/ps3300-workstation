"""spike_fine_sweep.py: does a cutoff streamed at 10 bits move the sound in finer steps than CCs?

The same slow cutoff sweep on a resonant patch (LEFT alone, sawtooth, key 69 at 8', 220 Hz, PEAK
0.9, resonators off), played twice through play_trajectory:

  cc    resolution "cc": every cutoff change is a 7-bit CC (13 CC steps, one every 0.62 s)
  fine  resolution "fine": cutoff travels at 10 bits in edit-buffer dumps (41h), --rate per second

Each take holds the start value for 0.9 s, then sweeps CUTOFF from CC 38 to CC 51 (0.299 to 0.402)
over 8.1 s, and is saved from the audio hub's rewind buffer with capture_last. The spectral
centroid is tracked every 5 ms over 20 ms and read as spike_zipper.py reads it: a staircase is a
ramp plus a sawtooth at the step rate, so the step size is pi times the residual's amplitude at
that rate (`periodic`), and big single jumps are counted too (`jumps`). Both takes are read at the
CC step rate and at the dump rate.

  If the synth honours the 10 bits, the fine take has small steps at the dump rate and nothing
  like the cc take's step at the CC rate.
  If the synth rounds a dump to 7 bits, the fine take shows the cc take's staircase at the CC rate.

The verdict compares the two takes' steps at the CC rate: "finer" when the cc take's step is
visible and the fine take's is under half of it; "same" when the fine take's step is visible and
within 30% of the cc take's; otherwise "unclear". Nothing is judged by ear.

Usage (the app running and connected, which reads the synth's edit buffer at connect; synth output
on microAUDIO input 1, the app's audio hub on):
  python3 scripts/measure/spike_fine_sweep.py [--out DIR] [--rate 10] [--dry-run]
  python3 scripts/measure/spike_fine_sweep.py --analyze cc=take.wav fine=take2.wav [--rate 10]
About 25 s of playing.
"""
import argparse
import json
import os
import sys
import time

import numpy as np

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import spike_common as sc  # noqa: E402
import spike_zipper as zp  # noqa: E402

KEY = 69
DURATION_MS = 9000
HOLD_FROM = 0.1
CC_FROM, CC_TO = 38, 51
X0, X1 = CC_FROM / 127, CC_TO / 127
PEAK = 0.9
TAIL_S = 1.5
MODES = ("cc", "fine")
FINER = 0.5
SAME = 0.3


def sweep_s():
    return DURATION_MS / 1000 * (1 - HOLD_FROM)


def cc_step_s():
    return sweep_s() / (CC_TO - CC_FROM)


def base():
    return sc.base_patch(cutoff=X0, peak=PEAK, reso_intensity=0.0)


def trajectory(mode):
    return sc.sweep(f"fine sweep {mode}", DURATION_MS, KEY, {"panel_1": {"cutoff": X0}}, {"panel_1": {"cutoff": X1}}, HOLD_FROM)


def play_args(mode, rate):
    args = {"trajectory": trajectory(mode), "resolution": mode}
    if mode == "fine":
        args["fine_rate_hz"] = rate
    return args


def plan(rate):
    calls = []
    for mode in MODES:
        calls.append(("apply_semantic_patch", base()))
        calls.append(("play_trajectory", play_args(mode, rate)))
        calls.append(("capture_last", {"save_wav": f"spike_fine_sweep_{mode}.wav", "seconds": DURATION_MS / 1000 + TAIL_S}))
    return calls


def analyse(x, sr, rate):
    """One take: the centroid track read at the CC step rate and at the dump rate."""
    on, _ = sc.loud_span(x, sr, under_db=30)
    t0 = on + DURATION_MS / 1000 * HOLD_FROM + 0.1
    t1 = on + DURATION_MS / 1000 - 0.1
    cents = zp.read_track(x, sr, "centroid", t0, t1)
    span = float(np.nanmax(cents) - np.nanmin(cents))
    return {
        "sweep_from_s": t0,
        "sweep_to_s": t1,
        "track_span_cents": span,
        "track_cents_per_cc": span / (CC_TO - CC_FROM),
        "at_cc_rate": zp.periodic_steps(cents, zp.HOP_S, cc_step_s(), zp.CENTROID_WIN_S),
        "at_dump_rate": zp.periodic_steps(cents, zp.HOP_S, 1.0 / rate, zp.CENTROID_WIN_S),
        "jumps": zp.detect_steps(cents, zp.HOP_S),
    }


def verdict(cc, fine):
    """Compare the two takes' staircase at the CC step rate."""
    a, b = cc.get("at_cc_rate") or {}, fine.get("at_cc_rate") or {}
    if not a or not b:
        return {"verdict": "unclear", "why": "a take is too short to read"}
    ratio = b["step_cents"] / a["step_cents"] if a["step_cents"] > 0 else float("nan")
    if a["visible"] and ratio < FINER:
        v = "finer"
    elif b["visible"] and abs(ratio - 1) <= SAME:
        v = "same"
    else:
        v = "unclear"
    return {
        "verdict": v,
        "cc_step_cents": a["step_cents"],
        "fine_step_cents_at_cc_rate": b["step_cents"],
        "ratio": ratio,
        "rule": f"finer: cc step visible and fine under {FINER} of it; same: fine step visible and within "
                f"{SAME:.0%} of the cc step; else unclear",
    }


def record(synth, mode, rate, out_dir):
    synth.apply(base())
    time.sleep(0.5)
    r = synth.tool("play_trajectory", play_args(mode, rate))
    if r.get("resolution") != mode:
        raise RuntimeError(f"{mode} take played as {r.get('resolution')}: {r.get('fine_fallback')}")
    time.sleep(DURATION_MS / 1000 + 0.6)
    c = synth.tool("capture_last", {"save_wav": f"spike_fine_sweep_{mode}.wav", "seconds": DURATION_MS / 1000 + TAIL_S})
    return c["saved_wav"], r


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--out", default="spike-out")
    ap.add_argument("--rate", type=float, default=10.0, help="dumps per second for the fine take, 1 to 20")
    ap.add_argument("--dry-run", action="store_true", help="print the plan; do not call the synth")
    ap.add_argument("--analyze", nargs="*", metavar="MODE=WAV", help="re-analyse saved takes offline (cc=... fine=...)")
    a = ap.parse_args()
    if not 1.0 <= a.rate <= 20.0:
        ap.error("--rate must be 1 to 20, the dump rates measured click-free")
    if a.dry_run:
        print(json.dumps({"modes": list(MODES), "rate": a.rate, "cc_steps": CC_TO - CC_FROM,
                          "cc_step_s": cc_step_s(), "calls": plan(a.rate)}, indent=1))
        return
    takes, results = {}, {}
    if a.analyze:
        takes = dict(kv.split("=", 1) for kv in a.analyze)
        if set(takes) != set(MODES):
            ap.error("--analyze needs cc=WAV and fine=WAV")
    else:
        os.makedirs(a.out, exist_ok=True)
        synth = sc.Synth()
        try:
            for mode in MODES:
                takes[mode], results[mode] = record(synth, mode, a.rate, a.out)
        finally:
            synth.panic()
            synth.mcp.close(synth.sid)
    out = {}
    for mode, path in takes.items():
        x, sr = sc.read_wav(path)
        out[mode] = {"wav": path, "play": results.get(mode), **analyse(x, sr, a.rate)}
        p, q = out[mode]["at_cc_rate"] or {}, out[mode]["at_dump_rate"] or {}
        print(f"{mode:5s} at CC rate {p.get('step_cents', float('nan')):.2f} c ({'visible' if p.get('visible') else 'not visible'}), "
              f"at dump rate {q.get('step_cents', float('nan')):.2f} c ({'visible' if q.get('visible') else 'not visible'}); "
              f"span {out[mode]['track_span_cents']:.0f} c")
    v = verdict(out["cc"], out["fine"])
    print(f"verdict: {v['verdict']} (fine/cc step at the CC rate {v.get('ratio', float('nan')):.2f})")
    print(sc.save_json(a.out, "spike_fine_sweep", {
        "key": KEY, "rate": a.rate, "cc_from": CC_FROM, "cc_to": CC_TO, "peak": PEAK,
        "expected_cutoff_cents_per_cc": zp.expected_cutoff_cents_per_cc(X0, X1),
        "takes": out, **v,
    }))


if __name__ == "__main__":
    main()
