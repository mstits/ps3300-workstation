import sys; import os; sys.path.insert(0, os.path.dirname(os.path.abspath(__file__))); import rig, analyze, harm, numpy as np
OFF = "--offline" in sys.argv
M1 = [0.1, 0.3, 0.45, 0.6]
DEP = [0.01, 0.03, 0.06, 0.12]
M2 = [0.1, 0.3, 0.5, 0.7]
steps = [({"panel_1": {"scale": "ft8", "sg_mod_on": True, "sg_mod_mg1": 0.03, "mg1_waveform": "triangle", "mg1_freq": v}}, 57, 3000) for v in M1]
steps += [({"panel_1": {"sg_mod_mg1": d, "mg1_freq": 0.2}}, 57, 3000) for d in DEP]
steps += [({"panel_1": {"sg_mod_on": False, "sg_mod_mg1": 0.0, "sg_waveform": "pwm", "sg_pwm_intensity": 1.0, "mg2_freq": v}}, 57, 3000) for v in M2]
if not OFF:
    rig.reset(); rig.run(steps, gap=0.8, path="cal_mg.wav"); rig.reset()
x, sr = analyze.load("cal_mg.wav"); st = harm.onsets(x, sr, 0.01, 40)
print(len(st), "onsets")
def rate(sig, hop):
    sig = sig - np.nanmean(sig); sig = np.nan_to_num(sig); f = np.fft.rfftfreq(len(sig)*8, hop); S = np.abs(np.fft.rfft(sig*np.hanning(len(sig)), len(sig)*8))
    m = f > 0.15; return f[m][np.argmax(S[m])]
def track(t0, hop=0.01, dur=2.6):
    n = int(sr*0.06)
    return np.array([analyze.f0(x[int((t0+k*hop)*sr):int((t0+k*hop)*sr)+n], sr, 60, 500) for k in range(int(dur/hop))])
for i, v in enumerate(M1):
    tr = track(st[i]+0.2); c = 1200*np.log2(tr/np.nanmedian(tr))
    print(f"MG1 freq {v}: rate {rate(c, 0.01):7.2f} Hz  (p-p {np.nanpercentile(c,98)-np.nanpercentile(c,2):5.0f} c)")
for j, d in enumerate(DEP):
    tr = track(st[len(M1)+j]+0.2); c = 1200*np.log2(tr/np.nanmedian(tr))
    print(f"MG1 depth {d}: p-p {np.nanpercentile(c,98)-np.nanpercentile(c,2):6.0f} cents, rate {rate(c,0.01):.2f} Hz")
for j, v in enumerate(M2):
    t0 = st[len(M1)+len(DEP)+j] + 0.2; hop = 0.01; n = int(sr*0.04); b = []
    for k in range(int(2.6/hop)):
        s = x[int((t0+k*hop)*sr):int((t0+k*hop)*sr)+n]; f, S = analyze.spectrum(s, sr); b.append(S[(f > 180) & (f < 260)].max())
    print(f"MG2 freq {v}: PWM rate {rate(np.log(np.array(b)+1e-9), hop):6.2f} Hz")
