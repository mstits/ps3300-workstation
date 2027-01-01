import sys, os; sys.path.insert(0, os.path.dirname(os.path.abspath(__file__))); import rig, analyze, numpy as np
OFF = "--offline" in sys.argv
D = [0.7, 0.8, 0.9, 1.0]
steps = [({"panel_1": {"scale": "ft4", "em_attack": 0.0, "em_sustain": 0.0, "em_decay": d, "em_release": 0.3}}, 60, 9000) for d in D]
if not OFF: rig.reset(); rig.run(steps, gap=1.0, path="cal_decay.wav"); rig.reset()
x, sr = analyze.load("cal_decay.wav"); st = rig.aligned_starts("cal_decay.wav", x, sr)
for d, t in zip(D, st):
    n = int(sr*0.05); seg = x[int(t*sr):int((t+9.0)*sr)]
    db = 20*np.log10(np.array([np.sqrt(np.mean(seg[j:j+n]**2))+1e-9 for j in range(0, len(seg)-n, n)]))
    pk = db[:10].max(); after = db - pk
    marks = {lvl: (np.argmax(after < lvl)*0.05 if (after < lvl).any() else None) for lvl in (-6, -12, -20, -40)}
    print(f"decay {d}: " + "  ".join(f"{k} dB at {v:.2f}s" if v else f"{k} dB not reached in 9 s" for k, v in marks.items()))
