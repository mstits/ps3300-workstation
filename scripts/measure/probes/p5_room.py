#!/usr/bin/env python3
"""Probe 5: room response per key from a sine ladder heard by the synth input and the mic.

Usage: p5_room.py NOISE_MIC_WAV RUN_PREFIX [RUN_PREFIX ...]

Each RUN_PREFIX names a capture_last input "both" take: RUN_PREFIX_synth.wav and RUN_PREFIX_mic.wav.
The ladder is p5_ladder.py's: keys 48 to 95 at 8', one a second, each held 0.9 s.

For each key the script finds the note's onset in the synth track, reads the fundamental's exact
frequency there, and measures that one frequency's amplitude in both tracks over 0.30 to 0.85 s
after the onset. Transfer T = mic dB minus synth dB, so the synth's own level per key cancels and
what is left is speaker, room and mic. SNR is the mic's reading over the 90th percentile of the
same frequency in the quiet-room capture.
"""
import sys
import wave

import numpy as np

SR = 44100
KEYS = list(range(48, 96))
OFFSET = -12           # 8' sounds an octave under the key
WIN = (0.30, 0.85)     # seconds after onset
ONSET_DBFS = -55.0
SNR_MIN = 10.0


def read_any(path):
    b = open(path, "rb").read()
    fmt = b.find(b"fmt ")
    if int.from_bytes(b[fmt + 22:fmt + 24], "little") == 32:
        i = b.find(b"data")
        n = int.from_bytes(b[i + 4:i + 8], "little")
        return np.frombuffer(b[i + 8:i + 8 + n], dtype="<f4").astype(float)
    w = wave.open(path)
    return np.frombuffer(w.readframes(w.getnframes()), dtype="<i2").astype(float) / 32768.0


def env_db(x, ms=10):
    n = int(SR * ms / 1000)
    m = len(x) // n
    r = np.sqrt((x[:m * n].reshape(m, n) ** 2).mean(axis=1)) + 1e-12
    return 20 * np.log10(r), n


def onsets(synth):
    e, n = env_db(synth)
    above = e > ONSET_DBFS
    rises = np.flatnonzero(above[1:] & ~above[:-1]) + 1
    if not len(rises):
        sys.exit("no note onset found in the synth track")
    t0 = rises[0] * n / SR
    found = []
    for i in range(len(KEYS)):
        want = t0 + i
        near = [r * n / SR for r in rises if abs(r * n / SR - want) < 0.15]
        if not near:
            sys.exit(f"key {KEYS[i]}: no onset within 150 ms of {want:.2f} s")
        found.append(min(near, key=lambda t: abs(t - want)))
    return np.array(found)


def amp(x, f):
    """Amplitude of one frequency in a Hann-windowed block, in dBFS of a sine's peak."""
    n = np.arange(len(x))
    w = np.hanning(len(x))
    a = 2 * abs(np.sum(x * w * np.exp(-2j * np.pi * f * n / SR))) / w.sum()
    return 20 * np.log10(a + 1e-15)


def refine_f0(x, f_exp):
    pad = 1 << 18
    s = np.abs(np.fft.rfft(x * np.hanning(len(x)), pad))
    f = np.fft.rfftfreq(pad, 1 / SR)
    band = np.flatnonzero((f > f_exp * 2 ** (-50 / 1200)) & (f < f_exp * 2 ** (50 / 1200)))
    k = band[np.argmax(s[band])]
    a, b, c = np.log(s[k - 1:k + 2] + 1e-15)
    return f[k] + 0.5 * (a - c) / (a - 2 * b + c) * (f[1] - f[0])


def noise_levels(mic_noise, freqs):
    w = int((WIN[1] - WIN[0]) * SR)
    hop = SR // 4
    out = []
    for f in freqs:
        vals = [amp(mic_noise[s:s + w], f) for s in range(0, len(mic_noise) - w, hop)]
        out.append(np.percentile(vals, 90))
    return np.array(out)


def run(prefix):
    synth = read_any(prefix + "_synth.wav")
    mic = read_any(prefix + "_mic.wav")
    t = onsets(synth)
    gaps = np.diff(t)
    rows = []
    for key, t_on in zip(KEYS, t):
        a, b = int((t_on + WIN[0]) * SR), int((t_on + WIN[1]) * SR)
        f_exp = 440 * 2 ** ((key + OFFSET - 69) / 12)
        f0 = refine_f0(synth[a:b], f_exp)
        s_db, m_db = amp(synth[a:b], f0), amp(mic[a:b], f0)
        h = (a + b) // 2
        halves = abs((amp(mic[a:h], f0) - amp(synth[a:h], f0)) - (amp(mic[h:b], f0) - amp(synth[h:b], f0)))
        rows.append((key, f0, 1200 * np.log2(f0 / f_exp), s_db, m_db, m_db - s_db, halves))
    return np.array(rows), gaps


def main():
    noise = read_any(sys.argv[1])
    runs = []
    for prefix in sys.argv[2:]:
        rows, gaps = run(prefix)
        print(f"{prefix}: 48 onsets, spacing {gaps.min():.3f} to {gaps.max():.3f} s")
        runs.append(rows)
    freqs = runs[0][:, 1]
    nz = noise_levels(noise, freqs)
    snr = np.min([r[:, 4] for r in runs], axis=0) - nz
    T = np.array([r[:, 5] for r in runs])

    print("\nkey   f0 Hz  cents  synth dB  " + "  ".join(f"mic{i + 1} dB  T{i + 1} dB" for i in range(len(runs)))
          + "  noise dB  SNR")
    for j, key in enumerate(KEYS):
        cols = "  ".join(f"{runs[i][j, 4]:7.1f}  {T[i, j]:6.1f}" for i in range(len(runs)))
        print(f"{key:3d}  {freqs[j]:6.1f}  {runs[0][j, 2]:5.1f}  {runs[0][j, 3]:8.1f}  {cols}  {nz[j]:8.1f}  {snr[j]:4.1f}")

    ok = snr >= SNR_MIN
    print(f"\nkeys with SNR under {SNR_MIN:.0f} dB: {[KEYS[j] for j in np.flatnonzero(~ok)]}")
    if len(runs) >= 2:
        d = T[1] - T[0]
        print(f"run 2 minus run 1, {ok.sum()} keys: median {np.median(d[ok]):+.2f} dB, "
              f"median |d| {np.median(abs(d[ok])):.2f}, max |d| {abs(d[ok]).max():.2f} "
              f"(key {KEYS[int(np.flatnonzero(ok)[np.argmax(abs(d[ok]))])]}), "
              f"over 2 dB: {[KEYS[j] for j in np.flatnonzero(ok & (abs(d) > 2))]}")
        dc = d - np.median(d[ok])
        print(f"  with the median offset removed: max |d| {abs(dc[ok]).max():.2f}, "
              f"over 2 dB: {[KEYS[j] for j in np.flatnonzero(ok & (abs(dc) > 2))]}")
        cents = 1200 * np.log2(runs[1][:, 1] / runs[0][:, 1])
        print(f"  pitch, run 2 against run 1: {cents.min():+.2f} to {cents.max():+.2f} cents")
        halves = np.max([r[:, 6] for r in runs], axis=0)
        for name, band in (("under 400 Hz", freqs < 400), ("400 Hz and up", freqs >= 400)):
            m = ok & band
            print(f"  {name}, {m.sum()} keys: run to run median |d| {np.median(abs(d[m])):.2f}, "
                  f"max {abs(d[m]).max():.2f}, over 2 dB {int((abs(d[m]) > 2).sum())}; "
                  f"within a note, first half against second: median {np.median(halves[m]):.2f}, "
                  f"max {halves[m].max():.2f}")
    Tm = T.mean(axis=0)
    prom = []
    for j in range(1, len(KEYS) - 1):
        if ok[j - 1] and ok[j] and ok[j + 1]:
            prom.append((Tm[j] - (Tm[j - 1] + Tm[j + 1]) / 2, Tm[j] - max(Tm[j - 1], Tm[j + 1]), j))
    prom.sort(reverse=True)
    print("\nlargest peaks over their two neighbours (mean of runs): key, f0, over their mean, over the larger")
    for pm, px, j in prom[:6]:
        print(f"  {KEYS[j]:3d}  {freqs[j]:6.1f} Hz  {pm:+5.1f} dB  {px:+5.1f} dB")
    print(f"\nT range over the ladder: {Tm[ok].min():.1f} to {Tm[ok].max():.1f} dB "
          f"(lowest key {KEYS[int(np.flatnonzero(ok)[np.argmin(Tm[ok])])]}, "
          f"highest key {KEYS[int(np.flatnonzero(ok)[np.argmax(Tm[ok])])]})")


if __name__ == "__main__":
    main()
