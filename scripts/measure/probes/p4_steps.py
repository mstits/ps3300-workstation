#!/usr/bin/env python3
"""Probe 4, second method: delay from each synthetic vowel switch to the synth's resonator change.

Usage: p4_steps.py STIMULUS_WAV MIC_WAV SYNTH_WAV

STIMULUS_WAV is p4_stimulus.py's output: "ee" for 1 s, then a switch every 0.6 s, 40 switches.
MIC_WAV and SYNTH_WAV come from one capture_last call with input both.

The switch times are known in the stimulus file. Where the stimulus lies in the mic track is
found by cross-correlating the stimulus waveform with the mic (phase transform, so the synth's
chord in the room does not pull it), which places each switch in the mic track including the
air path from the speaker. In the synth track, the ratio of the 1700 to 2800 Hz band to the 450
to 1100 Hz band (dB, 5 ms frames, 20 ms Hann window) steps when resonator 2 moves between "ee"
and "ah". For each switch the synth's step time is the crossing of the middle between its median
over 100 to 20 ms before the switch and its median over 200 to 450 ms after it; the delay is
that crossing minus the switch. The 10 to 90% time of the step is read the same way.
"""
import sys
import wave

import numpy as np

SR = 44100
HOP = 0.005
WIN = 0.020
FIRST = 1.0
SEG = 0.6
N = 40


def read_any(path):
    b = open(path, "rb").read()
    fmt = b.find(b"fmt ")
    if int.from_bytes(b[fmt + 22:fmt + 24], "little") == 32:
        i = b.find(b"data")
        n = int.from_bytes(b[i + 4:i + 8], "little")
        return np.frombuffer(b[i + 8:i + 8 + n], dtype="<f4").astype(float)
    w = wave.open(path)
    return np.frombuffer(w.readframes(w.getnframes()), dtype="<i2").astype(float) / 32768.0


def ratio_curve(x):
    w = int(WIN * SR)
    h = int(HOP * SR)
    win = np.hanning(w)
    f = np.fft.rfftfreq(w, 1 / SR)
    hi = (f >= 1700) & (f < 2800)
    lo = (f >= 450) & (f < 1100)
    r = []
    for k in range(0, len(x) - w, h):
        p = np.abs(np.fft.rfft(x[k:k + w] * win)) ** 2 + 1e-20
        r.append(10 * np.log10(p[hi].sum() / p[lo].sum()))
    t = (np.arange(len(r)) * h + w / 2) / SR
    return t, np.array(r)


def locate(stim, mic):
    n = 1 << int(np.ceil(np.log2(len(stim) + len(mic))))
    X = np.fft.rfft(mic, n)
    Y = np.fft.rfft(stim, n)
    c = X * np.conj(Y)
    g = np.fft.irfft(c / (np.abs(c) + 1e-12), n)
    k = int(np.argmax(g[:len(mic)]))
    return k / SR, g[k] / np.median(np.abs(g[:len(mic)]))


def crossing(t, r, t0, lo_frac, hi_frac):
    def med(a, b):
        return np.median(r[(t >= t0 + a) & (t < t0 + b)])
    before = med(-0.100, -0.020)
    after = med(0.200, 0.450)
    if abs(after - before) < 3.0:
        return None, before, after, None
    out = []
    for frac in (0.5, lo_frac, hi_frac):
        level = before + frac * (after - before)
        sel = (t >= t0 - 0.020) & (t < t0 + 0.300)
        tt, rr = t[sel], r[sel]
        s = np.sign(rr - level) * np.sign(after - before)
        idx = np.where((s[:-1] < 0) & (s[1:] >= 0))[0]
        if not len(idx):
            out.append(None)
            continue
        j = idx[0]
        fr = (level - rr[j]) / (rr[j + 1] - rr[j]) if rr[j + 1] != rr[j] else 0.0
        out.append(tt[j] + fr * HOP)
    mid, t10, t90 = out
    rise = (t90 - t10) if (t10 is not None and t90 is not None) else None
    return mid, before, after, rise


def main():
    stim = read_any(sys.argv[1])
    mic = read_any(sys.argv[2])
    syn = read_any(sys.argv[3])
    assert len(mic) == len(syn), "the two tracks must come from one capture_last call"
    offset, strength = locate(stim, mic)
    print(f"stimulus starts {offset:.4f} s into the mic track (correlation peak {strength:.0f} times the median)")
    t, rs = ratio_curve(syn)
    _, rm = ratio_curve(mic)
    rows = []
    for k in range(N):
        ts = offset + FIRST + SEG * k
        if ts + 0.45 > len(syn) / SR:
            break
        mid, b, a, rise = crossing(t, rs, ts, 0.1, 0.9)
        _, mb, ma, _ = crossing(t, rm, ts, 0.1, 0.9)
        kind = "ee to ah" if k % 2 == 0 else "ah to ee"
        rows.append((k, ts, kind, mid, b, a, rise, mb, ma))
    print(f"{'#':>3} {'switch s':>9} {'change':9} {'mic dB':>14} {'synth dB':>14} {'delay ms':>9} {'10-90 ms':>9}")
    delays = {"ee to ah": [], "ah to ee": []}
    rises = []
    for k, ts, kind, mid, b, a, rise, mb, ma in rows:
        d = f"{(mid - ts) * 1000:9.1f}" if mid is not None else "     none"
        rr = f"{rise * 1000:9.1f}" if rise is not None else "        -"
        print(f"{k:3d} {ts:9.3f} {kind:9} {mb:6.1f}>{ma:6.1f} {b:6.1f}>{a:6.1f} {d} {rr}")
        if mid is not None:
            delays[kind].append((mid - ts) * 1000)
        if rise is not None:
            rises.append(rise * 1000)
    allv = np.array(delays["ee to ah"] + delays["ah to ee"])
    print(f"switches read: {len(allv)} of {len(rows)}")
    for name, v in list(delays.items()) + [("all", list(allv))]:
        if v:
            v = np.array(v)
            print(f"{name}: n {len(v)}, median {np.median(v):.1f} ms, 25th to 75th {np.percentile(v, 25):.1f} to "
                  f"{np.percentile(v, 75):.1f}, 95th {np.percentile(v, 95):.1f}, min {v.min():.1f}, max {v.max():.1f}")
    if rises:
        print(f"synth step 10 to 90%: median {np.median(rises):.1f} ms, max {max(rises):.1f}")

    switches = [offset + FIRST + SEG * k for k in range(N) if offset + FIRST + SEG * k + 0.45 <= len(syn) / SR]
    print(f"\nAveraged step over all {len(switches)} switches (each flipped so it rises, 0 before, 1 after):")
    rng = np.random.default_rng(13)
    for name, r in (("mic", rm), ("synth", rs)):
        times, curves_ = averaged_steps(t, r, switches)
        pts = step_points(times, curves_.mean(0))
        boot = []
        for _ in range(1000):
            pick = rng.integers(0, len(curves_), len(curves_))
            p = step_points(times, curves_[pick].mean(0))
            if p[1] is not None:
                boot.append(p[1])
        lo, hi = np.percentile(boot, [2.5, 97.5]) if boot else (np.nan, np.nan)
        fmt = lambda v: f"{v * 1000:6.1f}" if v is not None else "  none"
        print(f"  {name:5}: 10% at {fmt(pts[0])} ms, 50% at {fmt(pts[1])} ms "
              f"(95% interval {lo * 1000:.1f} to {hi * 1000:.1f}), 90% at {fmt(pts[2])} ms after the switch")


def averaged_steps(t, r, switches):
    grid = np.arange(-0.100, 0.450, HOP)
    out = []
    for k, ts in enumerate(switches):
        c = np.interp(ts + grid, t, r)
        before = np.median(c[grid < -0.020])
        after = np.median(c[grid >= 0.200])
        sign = 1.0 if k % 2 == 1 else -1.0
        out.append(sign * (c - before))
    out = np.array(out)
    return grid, out


def step_points(grid, mean_curve):
    before = mean_curve[grid < -0.020].mean()
    after = mean_curve[grid >= 0.200].mean()
    if after - before <= 0:
        return None, None, None
    norm = (mean_curve - before) / (after - before)
    res = []
    for frac in (0.1, 0.5, 0.9):
        sel = grid >= -0.020
        g, n = grid[sel], norm[sel]
        idx = np.where((n[:-1] < frac) & (n[1:] >= frac))[0]
        if not len(idx):
            res.append(None)
            continue
        j = idx[0]
        res.append(g[j] + (frac - n[j]) / (n[j + 1] - n[j]) * HOP)
    return tuple(res)


if __name__ == "__main__":
    main()
