#!/usr/bin/env python3
"""Probe 4, formant path by spectral shape: delay that best lines up the synth's spectral envelope
with the voice's. Usage: p4_envelope.py MIC_WAV SYNTH_WAV

Per 5 ms frame (30 ms Hann window): log energy in 16 bands spaced evenly in log frequency from
250 to 3500 Hz, minus the frame's mean over the bands (so level does not count, only shape).
Each band is high-passed over time (its 300 ms running mean subtracted). For each lag from 0 to
200 ms (synth later) the correlation is pooled over all bands and frames where both tracks sound.
"""
import sys
import numpy as np
SR = 44100; HOP = 0.005; WIN = 0.030; MAXLAG = 0.200; WINDOW_S = 3.0; STEP_S = 1.5; HP = 0.300; MIN_R = 0.5

def read_f32(p):
    b = open(p, "rb").read(); i = b.find(b"data"); n = int.from_bytes(b[i+4:i+8], "little")
    return np.frombuffer(b[i+8:i+8+n], dtype="<f4").astype(float)

def shape(x):
    w = int(WIN*SR); h = int(HOP*SR); win = np.hanning(w); f = np.fft.rfftfreq(w, 1/SR)
    edges = np.geomspace(250, 3500, 17)
    idx = [(f >= edges[k]) & (f < edges[k+1]) for k in range(16)]
    E, L = [], []
    for k in range(0, len(x)-w, h):
        seg = x[k:k+w]; p = np.abs(np.fft.rfft(seg*win))**2 + 1e-20
        e = np.array([10*np.log10(p[m].sum()) for m in idx]); E.append(e - e.mean())
        L.append(10*np.log10(np.mean(seg**2) + 1e-24))
    return np.array(E), np.array(L)

def hp(E):
    n = int(HP/HOP); k = np.ones(n)/n
    return E - np.stack([np.convolve(E[:, b], k, "same") for b in range(E.shape[1])], 1)

def best(Em, Es, ok_m, ok_s, i0, i1):
    ml = int(MAXLAG/HOP); rs = []
    for lag in range(ml+1):
        ok = ok_m[i0:i1] & ok_s[i0+lag:i1+lag]
        if ok.sum() < 100: rs.append(-1.0); continue
        a = Em[i0:i1][ok]; b = Es[i0+lag:i1+lag][ok]
        a = a - a.mean(0); b = b - b.mean(0)
        rs.append(float((a*b).sum()/np.sqrt((a*a).sum()*(b*b).sum())))
    rs = np.array(rs); k = int(np.argmax(rs)); fr = 0.0
    if 0 < k < len(rs)-1:
        d = rs[k-1]-2*rs[k]+rs[k+1]
        if d: fr = 0.5*(rs[k-1]-rs[k+1])/d
    return (k+fr)*HOP, rs[k]

m = read_f32(sys.argv[1]); s = read_f32(sys.argv[2]); assert len(m) == len(s)
Em, Lm = shape(m); Es, Ls = shape(s); Em, Es = hp(Em), hp(Es)
ok_m = Lm > -40; ok_s = Ls > -60
nw = int(WINDOW_S/HOP); ns = int(STEP_S/HOP); ml = int(MAXLAG/HOP); got = []
for i0 in range(0, len(Lm)-nw-ml, ns):
    lag, r = best(Em, Es, ok_m, ok_s, i0, i0+nw)
    if r > -1: print(f"{i0*HOP:5.1f}-{(i0+nw)*HOP:5.1f} s  {lag*1000:5.0f} ms  r {r:.2f}")
    if r >= MIN_R: got.append(lag)
lag, r = best(Em, Es, ok_m, ok_s, 0, len(Lm)-ml)
print(f"whole take: {lag*1000:.0f} ms at r {r:.2f}")
if got:
    g = np.array(got)*1000
    print(f"windows at r {MIN_R} or more: n {len(g)}, median {np.median(g):.0f} ms, 25th to 75th {np.percentile(g,25):.0f} to {np.percentile(g,75):.0f}")
