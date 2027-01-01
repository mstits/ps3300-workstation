import sys; import os; sys.path.insert(0, os.path.dirname(os.path.abspath(__file__))); import rig, analyze, harm, numpy as np
OFF = "--offline" in sys.argv
B = dict(rig.BASE)
B.update(sg_waveform="sawtooth", scale="ft4", cutoff=0.62, peak=0.3, expand=0.0, em_attack=0.0, em_decay=1.0, em_sustain=0.0, em_release=0.3)
JUMP = {"all_panels": B, "panel_1": {"fine_cents": -4.5}, "panel_2": {"fine_cents": 0.0}, "panel_3": {"fine_cents": 4.5},
        "mixer": {"ch1_on": True, "ch2_on": True, "ch3_on": True, "ch1_volume": 0.68, "ch2_volume": 0.68, "ch3_volume": 0.68}}
steps = [(JUMP, [60, 64, 67], 4000), (None, [60], 600)]
if not OFF: rig.run(steps, gap=1.2, path="proto_jump.wav")
x, sr = analyze.load("proto_jump.wav"); st = rig.aligned_starts("proto_jump.wav", x, sr)
for (p, notes, hold), t in zip(steps, st):
    n = int(sr*0.005); e = x[int((t-0.05)*sr):int((t+hold/1000+0.6)*sr)]
    db = 20*np.log10(np.array([np.sqrt(np.mean(e[j:j+n]**2))+1e-9 for j in range(0, len(e)-n, n)]))
    pk = db.max(); lin = 10**((db-pk)/20); rise = (np.argmax(lin > 0.9) - np.argmax(lin > 0.1))*5
    off = int((0.05+hold/1000)/0.005)
    held = {s: round(float(db[min(int((0.05+s)/0.005), off-1)] - pk), 1) for s in (0.5, 1.0, 2.0, 3.5) if s < hold/1000}
    rel = np.argmax(db[off:] < db[off-2] - 20)*5
    seg = x[int((t+0.2)*sr):int((t+0.2)*sr)+16384]; f, S = analyze.spectrum(seg, sr)
    print(f"{str(notes):12s} rise {rise} ms, level vs peak {held}, release to -20 dB {rel} ms, centroid {float((f*S).sum()/S.sum()):.0f} Hz, peak {pk:.1f} dB")
