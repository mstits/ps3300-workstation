import sys; import os; sys.path.insert(0, os.path.dirname(os.path.abspath(__file__))); import rig, analyze, harm, numpy as np
OFF = "--offline" in sys.argv
plan = []
for v in [0.0, 0.03, 0.06]: plan.append(("mg2", v, {"sg_waveform": "pwm", "scale": "ft8", "sg_pwm_intensity": 1.0, "mg2_freq": v, "cutoff": 1.0}, 57, 4500))
for kb in [0.0, 0.5, 1.0]:
    for c in [0.04, 0.07, 0.10, 0.14]:
        for n in [48, 72, 96]:
            plan.append(("sine", (kb, c, n), {"sg_waveform": "triangle", "scale": "ft4", "kbd_filter_balance": kb, "cutoff": c}, n, 700))
steps = [({"panel_1": p}, n, h) for _, _, p, n, h in plan]
if not OFF:
    rig.reset(); rig.run(steps, gap=0.5, path="cal_sine.wav"); rig.reset()
x, sr = analyze.load("cal_sine.wav"); st = rig.aligned_starts("cal_sine.wav", x, sr)
rows = []
for (kind, val, p, n, h), t in zip(plan, st):
    if kind == "mg2":
        hop = 0.01; nn = int(sr*0.04); b = []
        for k in range(int(4.0/hop)):
            s = x[int((t+0.2+k*hop)*sr):int((t+0.2+k*hop)*sr)+nn]; f, S = analyze.spectrum(s, sr); b.append(S[(f > 180) & (f < 260)].max())
        sig = np.log(np.array(b)+1e-9); sig -= sig.mean(); ff = np.fft.rfftfreq(len(sig)*8, hop); SS = np.abs(np.fft.rfft(sig*np.hanning(len(sig)), len(sig)*8))
        m = ff > 0.1; print(f"MG2 {val}: {ff[m][np.argmax(SS[m])]:.2f} Hz")
        continue
    seg = x[int((t+0.2)*sr):int((t+0.2)*sr)+16384]
    f0 = 440*2**((n-69)/12)*2**(-27/1200); hh = harm.harmonics(seg, sr, f0, 7)
    rows.append((val, 20*np.log10(hh[2,1]/hh[0,1]), 20*np.log10(hh[0,1]), 20*np.log10(np.sqrt(np.mean(seg**2)))))
print("kbd  cut   note   H3 rel H1   H1 level")
for (kb, c, n), h3, h1, l in rows: print(f"{kb:.1f}  {c:.2f}  {n:3d}   {h3:+6.1f}     {h1:6.1f}")
