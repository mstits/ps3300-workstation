import sys; import os; sys.path.insert(0, os.path.dirname(os.path.abspath(__file__))); import rig, analyze, harm, numpy as np, json
OFF = "--offline" in sys.argv
if not OFF: rig.reset()
vals = [1.0, 0.9, 0.8, 0.7, 0.6, 0.5, 0.4, 0.3, 0.2, 0.1, 0.0]
steps = [({"panel_1": {"scale": "ft16", "cutoff": v}}, 57, 900) for v in vals]
steps += [({"panel_1": {"cutoff": v}}, 81, 900) for v in [1.0, 0.6, 0.3]]
steps += [({"panel_1": {"cutoff": 0.5, "kbd_filter_balance": b}}, n, 900) for b in [1.0, -1.0] for n in [57, 81]]
if not OFF: rig.run(steps, path="cal_filter.wav")
x, sr = analyze.load("cal_filter.wav"); st = harm.onsets(x, sr)
print(len(st), "notes")
ref = {}
res = []
labels = [("A3", v, 0) for v in vals] + [("A5", v, 0) for v in [1.0, 0.6, 0.3]] + [(n, 0.5, b) for b in [1.0, -1.0] for n in ["A3", "A5"]]
for (n, v, b), t in zip(labels, st):
    seg = x[int((t+0.3)*sr):int((t+0.3)*sr)+32768]
    f0 = analyze.f0(seg[:16384], sr, 25, 2500); h = harm.harmonics(seg, sr, f0)
    key = n
    if v == 1.0 and b == 0: ref[key] = h
    r = ref[key]; m = min(len(r), len(h)); att = 20*np.log10(h[:m,1]/r[:m,1])
    # smooth and find -6 dB crossing
    sm = np.convolve(att, np.ones(3)/3, mode="same")
    idx = next((i for i in range(m) if sm[i] < -6), None)
    fc = h[idx,0] if idx is not None else float("nan")
    rms = 20*np.log10(np.sqrt(np.mean(seg**2)))
    res.append((n, v, b, round(f0,1), (None if fc != fc else round(float(fc))), round(rms,1)))
    print(f"{n} cutoff {v:.1f} kbd {b:+.0f}: f0 {f0:6.1f}  -6dB at {fc:7.0f} Hz  rms {rms:6.1f}")
json.dump(res, open("cal_filter.json","w"))
