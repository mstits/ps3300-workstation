import sys; import os; sys.path.insert(0, os.path.dirname(os.path.abspath(__file__))); import rig, analyze, numpy as np
OFF = "--offline" in sys.argv
cases = [(0.6, 0.0), (0.6, 0.5), (0.6, 0.75), (0.6, 1.0), (0.85, 0.75), (0.85, 1.0)]
steps = [({"panel_1": {"scale": "ft4", "cutoff": c, "expand": e, "em_attack": 0.5, "em_decay": 0.6, "em_sustain": 0.4, "em_release": 0.6}}, 60, 1500) for c, e in cases]
if not OFF: rig.reset(); rig.run(steps, gap=1.2, path="cal_exp.wav"); rig.reset()
x, sr = analyze.load("cal_exp.wav"); st = rig.aligned_starts("cal_exp.wav", x, sr)
for (c, e), t in zip(cases, st):
    out = []
    for k in range(0, 25):
        s = x[int((t+k*0.1)*sr):int((t+k*0.1)*sr)+4096]; f, S = analyze.spectrum(s, sr)
        lvl = 20*np.log10(np.sqrt(np.mean(s**2))+1e-9)
        cen = float((f*S).sum()/S.sum()) if lvl > -70 else 0
        out.append(f"{lvl:.0f}/{cen/1000:.1f}k")
    print(f"cut {c} exp {e}: " + " ".join(out))
