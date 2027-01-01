#!/usr/bin/env python3
"""Probe 4: delay from the voice at the mic to the synth's answer, through the talkbox policy.

Usage: p4_analyze.py MIC_WAV SYNTH_WAV

Both files come from one capture_last call with input both, so they end at the same moment.

Each track is cut into 5 ms frames with a 30 ms Hann window, and three curves are read from it:
  level    RMS in dB. The talkbox maps the voice level onto every panel's volume.
  f2       the 1700 to 2800 Hz band over the 450 to 1100 Hz band, in dB: high for "ee", low for
           "ah". The talkbox moves resonator 2 to the sung F2.
  f1       the 500 to 1000 Hz band over the 200 to 450 Hz band, in dB. Resonator 1 follows F1.
The voice's formants move whatever is sung, so no clean vowel steps are needed: for each 3 s
window, the synth curve is slid against the mic curve from 0 to 200 ms later, and the delay with
the highest correlation of the two curves' frame-to-frame changes is the window's latency, refined
between frames by a parabola through the peak. Only frames where both tracks sound are used, and a
window counts only when its peak correlation is above MIN_R.

A last check reads whether the mic hears the synth through the room: the waveform
cross-correlation of the two tracks. A peak there means the mic's curves also carry the synth's own
sound, which pulls the delay toward the acoustic path.
"""
import sys

import numpy as np

SR = 44100
HOP = 0.005
WIN = 0.030
WINDOW_S = 3.0
STEP_S = 1.5
MAX_LAG_S = 0.200
MIN_R = 0.5


def read_f32(path):
    b = open(path, "rb").read()
    i = b.find(b"data")
    n = int.from_bytes(b[i + 4:i + 8], "little")
    return np.frombuffer(b[i + 8:i + 8 + n], dtype="<f4").astype(float)


def curves(x):
    w = int(WIN * SR)
    h = int(HOP * SR)
    win = np.hanning(w)
    f = np.fft.rfftfreq(w, 1 / SR)

    def band(lo, hi):
        return (f >= lo) & (f < hi)

    b_f2_hi, b_f2_lo = band(1700, 2800), band(450, 1100)
    b_f1_hi, b_f1_lo = band(500, 1000), band(200, 450)
    level, f2, f1 = [], [], []
    for k in range(0, len(x) - w, h):
        seg = x[k:k + w]
        p = np.abs(np.fft.rfft(seg * win)) ** 2 + 1e-20
        level.append(10 * np.log10(np.mean(seg ** 2) + 1e-24))
        f2.append(10 * np.log10(p[b_f2_hi].sum() / p[b_f2_lo].sum()))
        f1.append(10 * np.log10(p[b_f1_hi].sum() / p[b_f1_lo].sum()))
    t = (np.arange(len(level)) * h + w / 2) / SR
    return t, {"level": np.array(level), "f2": np.array(f2), "f1": np.array(f1)}


def best_lag(m, s, mask_m, mask_s, i0, i1):
    """Lag in frames (synth after mic) with the highest masked correlation of first differences."""
    max_lag = int(MAX_LAG_S / HOP)
    dm = np.diff(m)
    ds = np.diff(s)
    rs = []
    for lag in range(0, max_lag + 1):
        a = dm[i0:i1]
        b = ds[i0 + lag:i1 + lag]
        if len(b) < len(a):
            rs.append(-1.0)
            continue
        ok = mask_m[i0:i1] & mask_m[i0 + 1:i1 + 1] & mask_s[i0 + lag:i1 + lag] & mask_s[i0 + lag + 1:i1 + lag + 1]
        if ok.sum() < 100:
            rs.append(-1.0)
            continue
        a, b = a[ok], b[ok]
        a = a - a.mean()
        b = b - b.mean()
        rs.append(float((a * b).sum() / (np.sqrt((a * a).sum() * (b * b).sum()) + 1e-12)))
    rs = np.array(rs)
    k = int(np.argmax(rs))
    frac = 0.0
    if 0 < k < len(rs) - 1:
        y0, y1, y2 = rs[k - 1], rs[k], rs[k + 1]
        den = y0 - 2 * y1 + y2
        if den != 0:
            frac = 0.5 * (y0 - y2) / den
    return (k + frac) * HOP, rs[k]


def summary(v):
    v = np.array(v)
    return (f"n {len(v)}, median {np.median(v) * 1000:.0f} ms, 25th to 75th "
            f"{np.percentile(v, 25) * 1000:.0f} to {np.percentile(v, 75) * 1000:.0f}, "
            f"min {v.min() * 1000:.0f}, max {v.max() * 1000:.0f}")


def main():
    mic = read_f32(sys.argv[1])
    syn = read_f32(sys.argv[2])
    assert len(mic) == len(syn), "the two files must come from one capture_last call"
    t, cm = curves(mic)
    _, cs = curves(syn)
    mask_m = cm["level"] > -40.0
    mask_s = cs["level"] > -60.0
    print(f"take {len(mic) / SR:.1f} s; frames with the mic over -40 dBFS: {mask_m.mean() * 100:.0f}%, "
          f"the synth over -60 dBFS: {mask_s.mean() * 100:.0f}%")
    n_win = int(WINDOW_S / HOP)
    n_step = int(STEP_S / HOP)
    max_lag = int(MAX_LAG_S / HOP)
    results = {k: [] for k in cm}
    print(f"{'window':>11} " + " ".join(f"{k + ' ms':>8} {'r':>5}" for k in cm))
    for i0 in range(0, len(t) - n_win - max_lag - 2, n_step):
        i1 = i0 + n_win
        row = []
        for k in cm:
            lag, r = best_lag(cm[k], cs[k], mask_m, mask_s, i0, i1)
            row.append(f"{lag * 1000:8.0f} {r:5.2f}")
            if r >= MIN_R:
                results[k].append(lag)
        print(f"{t[i0]:5.1f}-{t[i1]:5.1f} " + " ".join(row))
    for k, v in results.items():
        print(f"{k}: " + (summary(v) if v else "no window above r " + str(MIN_R)))
    whole = {}
    for k in cm:
        whole[k] = best_lag(cm[k], cs[k], mask_m, mask_s, 0, len(t) - max_lag - 2)
        print(f"{k}, whole take: {whole[k][0] * 1000:.0f} ms at r {whole[k][1]:.2f}")

    n = 1 << int(np.ceil(np.log2(2 * len(mic))))
    X = np.fft.rfft(mic, n)
    Y = np.fft.rfft(syn, n)
    g = np.fft.irfft(X * np.conj(Y) / (np.abs(X * np.conj(Y)) + 1e-12), n)
    lags = np.concatenate([np.arange(0, n // 2), np.arange(-n // 2, 0)])
    near = np.abs(lags) <= int(0.05 * SR)
    j = np.argmax(np.abs(g[near]))
    peak = np.abs(g[near])[j]
    floor = np.median(np.abs(g[near]))
    print(f"waveform cross-correlation, mic against synth within 50 ms: peak at "
          f"{lags[near][j] / SR * 1000:+.2f} ms (mic later when positive), {peak / floor:.1f} times the median")


if __name__ == "__main__":
    main()
