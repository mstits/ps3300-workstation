import sys; import os; sys.path.insert(0, os.path.dirname(os.path.abspath(__file__))); import rig, analyze, harm, numpy as np
OFF = "--offline" in sys.argv
C = [1.0, 0.6, 0.5, 0.4, 0.3]
steps = [({"panel_1": {"scale": "ft4", "peak": 0.0, "cutoff": c}}, 60, 900) for c in C]
steps += [({"panel_1": {"cutoff": 0.4, "peak": p}}, 60, 900) for p in [0.25, 0.5]]
if not OFF: rig.reset(); rig.run(steps, gap=0.5, path="cal_c4cut.wav"); rig.reset()
x, sr = analyze.load("cal_c4cut.wav"); st = rig.aligned_starts("cal_c4cut.wav", x, sr)
ref = None
for i, t in enumerate(st):
    seg = x[int((t+0.35)*sr):int((t+0.35)*sr)+32768]; h = harm.harmonics(seg, sr, 257.6, 80)
    if ref is None: ref = h; continue
    m = min(len(h), len(ref)); g = np.convolve(20*np.log10(h[:m,1]/ref[:m,1]), np.ones(3)/3, mode="same")
    idx = next((k for k in range(m) if g[k] < -6), None)
    lab = f"cutoff {C[i]}" if i < len(C) else f"cutoff 0.4 peak {[0.25,0.5][i-len(C)]}"
    print(f"{lab:24s} -6 dB at {h[idx,0] if idx is not None else float('nan'):7.0f} Hz, max boost {g.max():+.1f} dB at {h[int(np.argmax(g)),0]:.0f} Hz")
