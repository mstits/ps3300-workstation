import numpy as np, analyze
def harmonics(seg, sr, f0, kmax=200):
    f, S = analyze.spectrum(seg, sr); out = []
    for k in range(1, kmax+1):
        fk = k*f0
        if fk > sr/2*0.9: break
        m = (f > fk*0.985) & (f < fk*1.015)
        out.append((fk, S[m].max() if m.any() else 1e-9))
    return np.array(out)
def onsets(x, sr, hop=0.05, gap=4):
    env = analyze.frames(x, sr, hop); on = np.where(20*np.log10(env) > -70)[0]
    return [ (on[0]) * hop ] + [b*hop for a, b in zip(on, on[1:]) if b - a > gap]
