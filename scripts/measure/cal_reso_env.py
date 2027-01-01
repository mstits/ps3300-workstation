import sys; import os; sys.path.insert(0, os.path.dirname(os.path.abspath(__file__))); import rig, analyze, harm, numpy as np
OFF = "--offline" in sys.argv
R = [0.0, 0.2, 0.4, 0.6, 0.8, 1.0]
steps = [({"panel_1": {"scale": "ft16", "cutoff": 1.0, "reso_intensity": 0.0}}, 57, 900)]
steps += [({"panel_1": {"reso_intensity": 1.0, "reso_1": v, "reso_2": v, "reso_3": v}}, 57, 900) for v in R]
steps += [({"panel_1": {"reso_intensity": 0.5, "reso_1": 0.5, "reso_2": 0.5, "reso_3": 0.5}}, 57, 900)]
A = [0.2, 0.4, 0.6, 0.8]
steps += [({"panel_1": {"reso_intensity": 0.0, "scale": "ft8", "em_attack": a}}, 57, 2500) for a in A]
D = [0.2, 0.4, 0.6]
steps += [({"panel_1": {"em_attack": 0.0, "em_sustain": 0.0, "em_decay": d}}, 57, 2500) for d in D]
REL = [0.2, 0.4, 0.6]
steps += [({"panel_1": {"em_sustain": 1.0, "em_decay": 1.0, "em_release": r}}, 57, 600) for r in REL]
if not OFF:
    rig.reset(); rig.run(steps, gap=3.0, path="cal_reso_env.wav"); rig.reset()
x, sr = analyze.load("cal_reso_env.wav"); st = harm.onsets(x, sr, 0.01, 60)
print(len(st), "onsets", [round(t,1) for t in st])
# Resonator: spectral envelope ratio vs reference
ref = None
for i, lab in enumerate(["off"] + [f"reso {v}" for v in R] + ["int 0.5 @0.5"]):
    t = st[i]; seg = x[int((t+0.3)*sr):int((t+0.3)*sr)+32768]
    h = harm.harmonics(seg, sr, 54.2)
    if ref is None: ref = h; continue
    m = min(len(h), len(ref)); g = 20*np.log10(h[:m,1]/ref[:m,1]); sm = np.convolve(g, np.ones(5)/5, mode="same")
    k = int(np.argmax(sm)); print(f"{lab:14s} peak gain {sm[k]:+5.1f} dB at {h[k,0]:7.0f} Hz; rms {20*np.log10(np.sqrt(np.mean(seg**2))):.1f}")
# Envelopes
def env_db(t0, dur):
    seg = x[int(t0*sr):int((t0+dur)*sr)]; n = int(sr*0.005)
    return 20*np.log10(np.array([np.sqrt(np.mean(seg[j:j+n]**2))+1e-9 for j in range(0, len(seg)-n, n)]))
base = 8
for j, a in enumerate(A):
    e = env_db(st[base+j]-0.05, 2.6); pk = e.max(); lin = 10**((e-pk)/20)
    t10 = np.argmax(lin > 0.1)*0.005; t90 = np.argmax(lin > 0.9)*0.005
    print(f"attack {a}: 10-90% rise {1000*(t90-t10):6.0f} ms")
for j, d in enumerate(D):
    e = env_db(st[base+4+j]-0.05, 2.6); pk = int(np.argmax(e)); after = e[pk:] - e[pk]
    t20 = np.argmax(after < -20)*0.005
    print(f"decay {d}: time to -20 dB {1000*t20:6.0f} ms (sustain 0)")
for j, r in enumerate(REL):
    e = env_db(st[base+7+j]-0.05, 3.5); n_on = int(0.65/0.005); top = np.median(e[20:n_on-10])
    after = e[n_on:] - top; t20 = np.argmax(after < -20)*0.005
    print(f"release {r}: time to -20 dB after key-off {1000*t20:6.0f} ms (approx, key-off at 0.6s)")
