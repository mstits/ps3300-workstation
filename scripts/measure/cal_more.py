import sys, json; import os; sys.path.insert(0, os.path.dirname(os.path.abspath(__file__))); import rig, analyze, harm, numpy as np
OFF = "--offline" in sys.argv
plan = []
# A: expand at sustain 1.0, cutoff 0.3 (steady state) on A3 @16ft
for e in [0.0, 0.3, 0.6, 1.0]: plan.append(("expand", e, {"scale": "ft16", "cutoff": 0.3, "expand": e}, 57, 1200))
# B: reso intensity at 0.6 (1.2 kHz)
for r in [0.6, 0.75, 0.9]: plan.append(("resoint", r, {"expand": 0.0, "cutoff": 1.0, "reso_intensity": r, "reso_1": 0.6, "reso_2": 0.6, "reso_3": 0.6}, 57, 1200))
# C: sine design, triangle at 4ft
for kb in [0.0, 0.5, 1.0]:
    for c in [0.03, 0.06, 0.09, 0.12]:
        for n in [48, 72, 96]:
            plan.append(("sine", (kb, c, n), {"reso_intensity": 0.0, "sg_waveform": "triangle", "scale": "ft4", "kbd_filter_balance": kb, "cutoff": c}, n, 700))
# D: MG2 low end (PWM)
for v in [0.0, 0.03, 0.06]: plan.append(("mg2", v, {"kbd_filter_balance": 0.0, "cutoff": 1.0, "sg_waveform": "pwm", "scale": "ft8", "sg_pwm_intensity": 1.0, "mg2_freq": v}, 57, 4500))
steps = [({"panel_1": p}, n, h) for _, _, p, n, h in plan]
if not OFF:
    rig.reset(); rig.run(steps, gap=0.7, path="cal_more.wav"); rig.reset()
x, sr = analyze.load("cal_more.wav"); st = harm.onsets(x, sr, 0.01, 40)
print(len(st), "onsets for", len(plan))
ref = None; out = []
for (kind, val, p, n, h), t in zip(plan, st):
    seg = x[int((t+0.25)*sr):int((t+0.25)*sr)+16384]
    if kind == "expand":
        f, S = analyze.spectrum(seg, sr); print(f"expand {val}: centroid {float((f*S).sum()/S.sum()):6.0f} Hz")
    elif kind == "resoint":
        hh = harm.harmonics(seg, sr, 54.2); print(f"reso int {val}: level near 1.2k vs 300 Hz: {20*np.log10(hh[21:23,1].max()/hh[4:6,1].max()):+5.1f} dB, rms {20*np.log10(np.sqrt(np.mean(seg**2))):.1f}")
    elif kind == "sine":
        f0 = 440*2**((n-69)/12)*2**(-27/1200); hh = harm.harmonics(seg, sr, f0, 7)
        h3 = 20*np.log10(hh[2,1]/hh[0,1]); lvl = 20*np.log10(np.sqrt(np.mean(seg**2)))
        out.append((val, round(h3,1), round(lvl,1)))
    else:
        hop = 0.01; nn = int(sr*0.04); b = []
        for k in range(int(4.0/hop)):
            s = x[int((t+0.2+k*hop)*sr):int((t+0.2+k*hop)*sr)+nn]; f, S = analyze.spectrum(s, sr); b.append(S[(f > 180) & (f < 260)].max())
        sig = np.log(np.array(b)+1e-9); sig -= sig.mean(); ff = np.fft.rfftfreq(len(sig)*8, hop); SS = np.abs(np.fft.rfft(sig*np.hanning(len(sig)), len(sig)*8))
        m = ff > 0.1; print(f"MG2 {val}: {ff[m][np.argmax(SS[m])]:.2f} Hz")
print("sine grid (kbd, cutoff, note) -> H3 dB rel H1, level dB")
for v, h3, l in out: print(v, h3, l)
