"""Probe 1A: pot settle time from a capture of one held key whose pot steps on a schedule.

Usage: p1a_analyze.py WAV SCHED_JSON
SCHED_JSON lists (T_seconds, old_knob_cents, new_knob_cents), T in trajectory time.
Trajectory time 0 is aligned to the first note's audio onset.
"""
import json
import struct
import sys

import numpy as np

BIN = 0.005


def read_wav(path):
    raw = open(path, "rb").read()
    assert raw[:4] == b"RIFF" and raw[8:12] == b"WAVE"
    pos, fmt, data = 12, None, None
    while pos < len(raw):
        cid, size = raw[pos:pos + 4], struct.unpack("<I", raw[pos + 4:pos + 8])[0]
        body = raw[pos + 8:pos + 8 + size]
        if cid == b"fmt ":
            fmt = struct.unpack("<HHIIHH", body[:16])
        elif cid == b"data":
            data = body
        pos += 8 + size + (size & 1)
    tag, ch, sr, _, _, bits = fmt
    if tag in (3, 0xFFFE) and bits == 32:
        x = np.frombuffer(data, dtype="<f4").astype(np.float64)
    elif bits == 16:
        x = np.frombuffer(data, dtype="<i2").astype(np.float64) / 32768.0
    else:
        raise SystemExit(f"unsupported wav format tag={tag} bits={bits}")
    return x.reshape(-1, ch).mean(axis=1), sr


def level_db(x, sr):
    n = int(sr * BIN)
    m = len(x) // n
    r = np.sqrt(np.mean(x[: m * n].reshape(m, n) ** 2, axis=1) + 1e-20)
    return 20 * np.log10(r)


def onsets(lv):
    floor = np.percentile(lv, 5)
    on = lv > floor + 25
    idx = np.flatnonzero(on[1:] & ~on[:-1]) + 1
    keep = []
    for i in idx:
        if on[i:i + 40].mean() > 0.9 and (not keep or i - keep[-1] > 200):
            keep.append(i)
    return [i * BIN for i in keep], floor


def pitch_track(seg, sr, f0):
    lo, hi = f0 * 2 ** (-150 / 1200), f0 * 2 ** (150 / 1200)
    n = len(seg)
    X = np.fft.fft(seg)
    f = np.fft.fftfreq(n, 1 / sr)
    X[(f < lo) | (f > hi)] = 0
    a = np.fft.ifft(2 * X)
    ph = np.unwrap(np.angle(a))
    inst = np.diff(ph) * sr / (2 * np.pi)
    k = int(sr * BIN)
    m = len(inst) // k
    return inst[: m * k].reshape(m, k).mean(axis=1)


def refine_f0(seg, sr, nominal):
    n = len(seg)
    w = np.hanning(n)
    S = np.abs(np.fft.rfft(seg * w, n * 4))
    f = np.fft.rfftfreq(n * 4, 1 / sr)
    band = (f > nominal * 2 ** (-1 / 12)) & (f < nominal * 2 ** (1 / 12))
    return f[band][np.argmax(S[band])]


def main():
    x, sr = read_wav(sys.argv[1])
    sched = json.load(open(sys.argv[2]))
    lv = level_db(x, sr)
    ons, floor = onsets(lv)
    print(f"sr={sr} len={len(x)/sr:.2f}s floor={floor:.1f} dBFS onsets={[round(o,3) for o in ons]}")
    if len(ons) < 2:
        raise SystemExit("expected two note onsets")
    t0 = ons[0]
    print(f"second onset at trajectory time {ons[1]-t0:.3f} s (scheduled 14.000)")
    notes = [(0.0, 13.5, 261.6256), (14.0, 28.0, 1046.502)]
    rows = []
    for start, end, nominal in notes:
        a, b = int((t0 + start + 0.05) * sr), int((t0 + end - 0.05) * sr)
        seg = x[a:b]
        f0 = refine_f0(x[a:a + int(1.5 * sr)], sr, nominal)
        hz = pitch_track(seg, sr, f0)
        tt = start + 0.05 + (np.arange(len(hz)) + 0.5) * BIN
        cents = 1200 * np.log2(np.maximum(hz, 1) / f0)
        for T, old, new in sched:
            if not (start < T < end):
                continue
            pre = (tt > T - 0.5) & (tt < T - 0.05)
            post_end = min(T + 1.9, end - 0.25)
            post = (tt > T + 0.8) & (tt < post_end)
            c_old, c_new = np.median(cents[pre]), np.median(cents[post])
            noise = np.std(cents[post])
            step = c_new - c_old
            win = (tt >= T - 0.1) & (tt <= post_end)
            tw, cw = tt[win] - T, cents[win]
            moved = np.flatnonzero(np.abs(cw - c_old) > max(2.0, 0.1 * abs(step)))
            lat = tw[moved[0]] if len(moved) else float("nan")
            out = np.flatnonzero(np.abs(cw - c_new) > 2.0)
            settle = tw[out[-1]] + BIN if len(out) else 0.0
            frac = (cw - c_old) / step if step else cw * 0
            r10 = tw[np.flatnonzero(frac >= 0.1)[0]] if (frac >= 0.1).any() else float("nan")
            r90 = tw[np.flatnonzero(frac >= 0.9)[0]] if (frac >= 0.9).any() else float("nan")
            over = (np.max(frac[tw > 0]) - 1) * abs(step)
            rows.append((nominal, T, old, new, step, lat, r90 - r10, settle, over, noise, settle - lat))
            if T in (6.0, 12.0, 20.0):
                sel = (tw > lat - 0.03) & (tw < lat + 0.12)
                print(f"trace T={T} key {nominal:.0f}: " + " ".join(f"{v-c_old:+.1f}" for v in cw[sel]))
    print("key_hz  T_s   knob_from>to  sounding_step  first_move_ms  rise10-90_ms  settle_2c_ms  overshoot_c  noise_c  move_to_settled_ms")
    for nominal, T, old, new, step, lat, rise, settle, over, noise, tr in rows:
        print(f"{nominal:7.1f} {T:5.2f}  {old:+4.0f}>{new:+4.0f}     {step:+7.2f}        {lat*1000:7.0f}       {rise*1000:7.0f}       {settle*1000:7.0f}     {over:+6.2f}    {noise:5.2f}   {tr*1000:6.0f}")
    s = np.array([r[10] for r in rows]) * 1000
    print(f"first move to settled ms: median {np.median(s):.0f}, 95th pct {np.percentile(s, 95):.0f}, max {s.max():.0f}, n={len(s)}")


if __name__ == "__main__":
    main()
