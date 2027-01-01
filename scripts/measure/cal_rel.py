import sys; import os; sys.path.insert(0, os.path.dirname(os.path.abspath(__file__))); import rig, analyze, numpy as np
OFF = "--offline" in sys.argv
R = [0.0, 0.1, 0.2, 0.3]
steps = [({"all_panels": {"em_release": r}}, [60], 800) for r in R]
if not OFF: rig.run(steps, gap=1.0, path="cal_rel.wav")
x, sr = analyze.load("cal_rel.wav"); st = rig.aligned_starts("cal_rel.wav", x, sr)
for r, t in zip(R, st):
    n = int(sr*0.005); e = x[int(t*sr):int((t+2.0)*sr)]
    db = 20*np.log10(np.array([np.sqrt(np.mean(e[j:j+n]**2))+1e-9 for j in range(0, len(e)-n, n)]))
    # key-off is the first sharp drop after 0.6 s
    d = np.diff(db); off = 120 + int(np.argmin(d[120:220]))
    lvl = np.median(db[off-20:off-2]); rel = np.argmax(db[off:] < lvl - 20)*5
    print(f"release {r}: to -20 dB in {rel} ms")
