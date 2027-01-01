"""Probe 1B: does a chord on a just-retuned panel bend at onset? And how pure is it once held?

Usage: p1b_analyze.py WAV SCHED_JSON PLAY_RESULT_JSON
Per chord note: early pitch (15 to 75 ms after onset) minus held pitch (150 to 297.5 ms after
onset, one window at every tempo so the comparison does not change with the beat), and held interval to the chord root minus its 5-limit just target.
"""
import json
import struct
import sys

import numpy as np

BIN = 0.005


def read_wav(path):
    raw = open(path, "rb").read()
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
    assert bits == 32
    return np.frombuffer(data, dtype="<f4").astype(np.float64).reshape(-1, ch).mean(axis=1), sr


def level_db(x, sr):
    n = int(sr * BIN)
    m = len(x) // n
    return 20 * np.log10(np.sqrt(np.mean(x[: m * n].reshape(m, n) ** 2, axis=1) + 1e-20))


def block_onsets(lv, floor):
    on = lv > floor + 25
    out, quiet = [], 0
    for i, v in enumerate(on):
        if v and quiet >= int(1.0 / BIN):
            out.append(i * BIN)
        quiet = 0 if v else quiet + 1
    return out


def refine_onset(lv, t):
    a, b = int((t - 0.06) / BIN), int((t + 0.06) / BIN)
    d = np.diff(lv[a:b])
    j = int(np.argmax(d))
    return (a + j + 1) * BIN if d[j] > 6 else t, float(d[j])


def weighted_freq(x, sr, a, b, fc, half):
    pad = 1 << int(np.ceil(np.log2((b - a) * 2)))
    seg = np.zeros(pad)
    seg[: b - a] = x[a:b]
    X = np.fft.fft(seg)
    f = np.fft.fftfreq(pad, 1 / sr)
    X[(f < fc - half) | (f > fc + half)] = 0
    an = np.fft.ifft(2 * X)[: b - a]
    inst = np.diff(np.unwrap(np.angle(an))) * sr / (2 * np.pi)
    w = np.abs(an[1:]) ** 2
    return inst, w


def mean_in(inst, w, sr, t0, t1):
    a, b = int(t0 * sr), int(t1 * sr)
    return float(np.sum(inst[a:b] * w[a:b]) / np.sum(w[a:b]))


def main():
    x, sr = read_wav(sys.argv[1])
    sched = json.load(open(sys.argv[2]))
    res = json.loads(json.load(open(sys.argv[3]))[0]["text"])
    placements = res["plan"]["tuning"]["placements"]
    lv = level_db(x, sr)
    floor = np.percentile(lv, 5)
    blocks = block_onsets(lv, floor)
    starts = [c for c in sched if c["i"] == 0]
    print(f"floor {floor:.1f} dBFS, block onsets {[round(b, 3) for b in blocks]}")
    assert len(blocks) == len(starts), f"expected {len(starts)} blocks, found {len(blocks)}"
    rows = []
    for c, pl in zip(sched, placements):
        b = blocks[[s["bpm"] for s in starts].index(c["bpm"])]
        first = next(s for s in starts if s["bpm"] == c["bpm"])
        exp = b + c["t"] - first["t"]
        on, jump = refine_onset(lv, exp)
        keys, ji = c["keys"], c["ji"]
        nom = [440 * 2 ** ((k - 69) / 12) * 2 ** ((j - 100 * (k - keys[0])) / 1200) for k, j in zip(keys, ji)]
        a, e = int((on - 0.02) * sr), int((on + c["dur"]) * sr)
        early, late = [], []
        for i, fc in enumerate(nom):
            gaps = [abs(fc - g) for jj, g in enumerate(nom) if jj != i]
            half = min(min(gaps) / 2, fc * (2 ** (80 / 1200) - 1))
            inst, w = weighted_freq(x, sr, a, e, fc, half)
            fe = mean_in(inst, w, sr, 0.035, 0.095)
            fl = mean_in(inst, w, sr, 0.17, 0.3175)
            early.append(fe)
            late.append(fl)
        bends = [1200 * np.log2(fe / fl) for fe, fl in zip(early, late)]
        ivl = [1200 * np.log2(late[i] / late[0]) - ji[i] for i in range(1, len(keys))]
        rows.append((c["bpm"], c["i"], c["chord"], pl["panel"], on - exp, jump, bends, ivl))
    print("bpm  #  chord panel onset_shift_ms  bend_cents(root,3rd,5th)    held_interval_error_cents(3rd,5th)")
    for bpm, i, ch, p, sh, jump, bends, ivl in rows:
        print(f"{bpm:3d} {i}  {ch:3s}   {p}      {sh*1000:+5.0f}        {' '.join(f'{v:+6.2f}' for v in bends)}          {' '.join(f'{v:+6.2f}' for v in ivl)}")
    print()
    for bpm in sorted({c["bpm"] for c in sched}):
        r = [row for row in rows if row[0] == bpm]
        bends = np.abs(np.concatenate([row[6] for row in r]))
        ivl = np.abs(np.concatenate([row[7] for row in r]))
        print(f"{bpm:3d} BPM: |bend| median {np.median(bends):.2f} max {bends.max():.2f} cents;"
              f" |interval error| median {np.median(ivl):.2f} max {ivl.max():.2f} cents; chords over 2 cents bend: {sum(np.max(np.abs(row[6])) > 2 for row in r)}/{len(r)}")


if __name__ == "__main__":
    main()
