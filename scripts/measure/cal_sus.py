import sys; import os; sys.path.insert(0, os.path.dirname(os.path.abspath(__file__))); import rig, analyze, numpy as np
OFF = "--offline" in sys.argv
S = [1.0, 0.9, 0.8, 0.7, 0.6, 0.5, 0.3]
steps = [({"panel_1": {"scale": "ft4", "em_attack": 0.0, "em_decay": 0.3, "em_sustain": s}}, 60, 1300) for s in S]
steps += [({"panel_1": {"em_sustain": 1.0, "em_decay": 1.0, "expand": e, "cutoff": 0.2}}, 60, 1000) for e in [0.0, 0.5, 0.75, 1.0]]
if not OFF: rig.reset(); rig.run(steps, gap=0.6, path="cal_sus.wav"); rig.reset()
x, sr = analyze.load("cal_sus.wav"); st = rig.aligned_starts("cal_sus.wav", x, sr)
ref = None
for i, t in enumerate(st):
    seg = x[int((t+0.7)*sr):int((t+0.9)*sr)]; lvl = 20*np.log10(np.sqrt(np.mean(seg**2)))
    if i < len(S):
        ref = ref if ref is not None else lvl
        print(f"sustain {S[i]}: {lvl-ref:+6.1f} dB vs 1.0")
    else:
        f, SS = analyze.spectrum(x[int((t+0.4)*sr):int((t+0.4)*sr)+16384], sr)
        print(f"cutoff 0.2 expand {[0.0,0.5,0.75,1.0][i-len(S)]}: level {lvl:6.1f} dB centroid {float((f*SS).sum()/SS.sum()):6.0f} Hz")
