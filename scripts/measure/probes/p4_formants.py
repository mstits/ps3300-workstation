#!/usr/bin/env python3
"""Probe 4, formant path: delay from the sung F1 and F2 to the synth's resonator peaks.

Usage: p4_formants.py MIC_WAV SYNTH_WAV

Both tracks are brought to 11025 Hz (FFT low-pass at 5 kHz, every 4th sample kept), cut into
25 ms frames every 5 ms, pre-emphasised, Hamming-windowed and fitted with an order-12 LPC. The
fit's pole angles with a bandwidth under 400 Hz are the formants: F1 the lowest from 200 to
1000 Hz, F2 the lowest above F1 + 200 Hz and under 3000 Hz. On the synth these are the peaks the
three resonators make on the held chord, so the same fit reads where the talkbox put them.

Each track's F1 and F2, in octaves, is high-passed by subtracting its 300 ms running mean, so slow
drift does not count and the movement does. For each 3 s window the synth track is slid 0 to
200 ms later than the mic's, and the delay with the highest correlation over frames where both
fits found the formant is the window's latency, refined by a parabola. A window counts at r of
MIN_R or more.

Last, whether the mic hears the synth: the mic's average spectrum, over frames where the synth
sounds, at the held chord's partials (multiples of 65.41 Hz) against the bins between them.
"""
import sys

import numpy as np

SR = 44100
DEC = 4
FS = SR // DEC
HOP = 0.005
WIN = 0.025
ORDER = 12
WINDOW_S = 3.0
STEP_S = 1.5
MAX_LAG_S = 0.200
MIN_R = 0.5
HP_S = 0.300


def read_f32(path):
    b = open(path, "rb").read()
    i = b.find(b"data")
    n = int.from_bytes(b[i + 4:i + 8], "little")
    return np.frombuffer(b[i + 8:i + 8 + n], dtype="<f4").astype(float)


def decimate(x):
    X = np.fft.rfft(x)
    f = np.fft.rfftfreq(len(x), 1 / SR)
    X[f > 5000] = 0
    return np.fft.irfft(X, len(x))[::DEC]


def lpc(frame, order):
    r = np.correlate(frame, frame, "full")[len(frame) - 1:len(frame) + order]
    if r[0] <= 0:
        return None
    a = np.zeros(order + 1)
    a[0] = 1.0
    e = r[0]
    for i in range(1, order + 1):
        k = -(r[i] + np.dot(a[1:i], r[i - 1:0:-1])) / e
        a[1:i] = a[1:i] + k * a[i - 1:0:-1]
        a[i] = k
        e *= 1 - k * k
        if e <= 0:
            return None
    return a


def formants(x):
    y = decimate(x)
    w = int(WIN * FS)
    h = int(HOP * FS)
    win = np.hamming(w)
    f1s, f2s, lv = [], [], []
    for k in range(0, len(y) - w, h):
        seg = y[k:k + w]
        lv.append(10 * np.log10(np.mean(seg ** 2) + 1e-24))
        pre = np.append(seg[0], seg[1:] - 0.97 * seg[:-1]) * win
        a = lpc(pre, ORDER)
        f1 = f2 = np.nan
        if a is not None:
            roots = np.roots(a)
            roots = roots[np.imag(roots) > 0]
            freq = np.angle(roots) * FS / (2 * np.pi)
            bw = -np.log(np.abs(roots)) * FS / np.pi
            cand = np.sort(freq[(bw < 400) & (freq > 200)])
            low = cand[cand < 1000]
            if len(low):
                f1 = low[0]
                hi = cand[(cand > f1 + 200) & (cand < 3000)]
                if len(hi):
                    f2 = hi[0]
        f1s.append(f1)
        f2s.append(f2)
    t = (np.arange(len(lv)) * h + w / 2) / FS
    return t, np.array(lv), np.log2(np.array(f1s)), np.log2(np.array(f2s))


def highpass(v):
    n = int(HP_S / HOP)
    ok = ~np.isnan(v)
    filled = np.where(ok, v, 0.0)
    c = np.convolve(filled, np.ones(n), "same")
    cnt = np.convolve(ok.astype(float), np.ones(n), "same")
    mean = np.where(cnt > 0, c / np.maximum(cnt, 1), np.nan)
    return v - mean


def best_lag(m, s, i0, i1):
    max_lag = int(MAX_LAG_S / HOP)
    rs = []
    for lag in range(0, max_lag + 1):
        a = m[i0:i1]
        b = s[i0 + lag:i1 + lag]
        if len(b) < len(a):
            rs.append(-1.0)
            continue
        ok = ~np.isnan(a) & ~np.isnan(b)
        if ok.sum() < 100:
            rs.append(-1.0)
            continue
        a, b = a[ok] - a[ok].mean(), b[ok] - b[ok].mean()
        rs.append(float((a * b).sum() / (np.sqrt((a * a).sum() * (b * b).sum()) + 1e-12)))
    rs = np.array(rs)
    k = int(np.argmax(rs))
    frac = 0.0
    if 0 < k < len(rs) - 1:
        y0, y1, y2 = rs[k - 1], rs[k], rs[k + 1]
        den = y0 - 2 * y1 + y2
        if den != 0:
            frac = 0.5 * (y0 - y2) / den
    return (k + frac) * HOP, rs[k], int(np.sum(~np.isnan(m[i0:i1])))


def summary(v):
    v = np.array(v)
    return (f"n {len(v)}, median {np.median(v) * 1000:.0f} ms, 25th to 75th "
            f"{np.percentile(v, 25) * 1000:.0f} to {np.percentile(v, 75) * 1000:.0f}, "
            f"min {v.min() * 1000:.0f}, max {v.max() * 1000:.0f}")


def leakage(mic, syn):
    w = 8192
    f = np.fft.rfftfreq(w, 1 / SR)
    acc = np.zeros(len(f))
    count = 0
    for k in range(0, len(mic) - w, w // 2):
        if 10 * np.log10(np.mean(syn[k:k + w] ** 2) + 1e-24) > -45:
            acc += np.abs(np.fft.rfft(mic[k:k + w] * np.hanning(w))) ** 2
            count += 1
    if not count:
        return "no frames with the synth over -45 dBFS"
    spec = 10 * np.log10(acc / count + 1e-24)
    on, off = [], []
    for n in range(2, 40):
        fc = 65.41 * n
        j = int(round(fc / (SR / w)))
        on.append(spec[j - 1:j + 2].max())
        off.append(np.median(spec[j + 6:j + 12]))
    d = np.array(on) - np.array(off)
    return (f"{count} blocks; the mic at the chord's partials stands {np.median(d):.1f} dB over the bins "
            f"between them (median of 38 partials, largest {d.max():.1f} dB)")


def main():
    mic = read_f32(sys.argv[1])
    syn = read_f32(sys.argv[2])
    assert len(mic) == len(syn), "the two files must come from one capture_last call"
    t, lm, m1, m2 = formants(mic)
    _, ls, s1, s2 = formants(syn)
    gate_m = lm > -40.0
    gate_s = ls > -60.0
    for v in (m1, m2):
        v[~gate_m] = np.nan
    for v in (s1, s2):
        v[~gate_s] = np.nan
    print(f"F1 found on {np.mean(~np.isnan(m1)) * 100:.0f}% (mic) and {np.mean(~np.isnan(s1)) * 100:.0f}% (synth) "
          f"of frames; F2 on {np.mean(~np.isnan(m2)) * 100:.0f}% and {np.mean(~np.isnan(s2)) * 100:.0f}%")
    print(f"median F1 mic {2 ** np.nanmedian(m1):.0f} Hz, synth {2 ** np.nanmedian(s1):.0f} Hz; "
          f"F2 mic {2 ** np.nanmedian(m2):.0f} Hz, synth {2 ** np.nanmedian(s2):.0f} Hz")
    h = {"f1": (highpass(m1), highpass(s1)), "f2": (highpass(m2), highpass(s2))}
    n_win = int(WINDOW_S / HOP)
    n_step = int(STEP_S / HOP)
    max_lag = int(MAX_LAG_S / HOP)
    res = {k: [] for k in h}
    print(f"{'window':>11} " + " ".join(f"{k + ' ms':>7} {'r':>5}" for k in h))
    for i0 in range(0, len(t) - n_win - max_lag, n_step):
        i1 = i0 + n_win
        row = []
        for k, (a, b) in h.items():
            lag, r, n = best_lag(a, b, i0, i1)
            row.append(f"{lag * 1000:7.0f} {r:5.2f}")
            if r >= MIN_R:
                res[k].append(lag)
        print(f"{t[i0]:5.1f}-{t[i1]:5.1f} " + " ".join(row))
    for k, v in res.items():
        print(f"{k}: " + (summary(v) if v else f"no window at r {MIN_R} or more"))
    for k, (a, b) in h.items():
        lag, r, _ = best_lag(a, b, 0, len(t) - max_lag)
        print(f"{k}, whole take: {lag * 1000:.0f} ms at r {r:.2f}")
    print("mic hears the synth? " + leakage(mic, syn))


if __name__ == "__main__":
    main()
