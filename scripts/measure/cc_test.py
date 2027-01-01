import sys; import os; sys.path.insert(0, os.path.dirname(os.path.abspath(__file__))); import rig, analyze, numpy as np
steps = [({"panel_1": {"cutoff": 1.0}}, 57, 1200), ({"panel_1": {"cutoff": 0.15}}, 57, 1200), ({"panel_1": {"cutoff": 1.0}}, 57, 1200),
         ({"panel_1": {"sg_waveform": "triangle"}}, 57, 1200), ({"panel_1": {"sg_waveform": "sawtooth", "scale": "ft4"}}, 57, 1200)]
segs, sr = rig.run(steps, path="cc_test.wav")
x, sr = analyze.load("cc_test.wav")
env = analyze.frames(x, sr, 0.1); on = np.where(20*np.log10(env) > -70)[0]
# find onsets
starts = [on[0]] + [b for a, b in zip(on, on[1:]) if b - a > 3]
for lab, st in zip(["cut 1.0", "cut 0.15", "cut 1.0", "tri", "saw 4ft"], starts):
    s = x[int((st*0.1+0.3)*sr):int((st*0.1+0.3)*sr)+16384]
    f, S = analyze.spectrum(s, sr)
    print(f"{lab:8s} t={st*0.1:5.1f}s rms {20*np.log10(np.sqrt(np.mean(s**2))):6.1f} dB centroid {float((f*S).sum()/S.sum()):6.0f} Hz f0 {analyze.f0(s, sr, 40, 1500):7.1f}")
