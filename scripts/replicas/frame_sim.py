"""Replicates Analyzer::frame from crates/ps3300-audio/src/analysis.rs for synthetic tones."""
import numpy as np

SR = 48000
FRAME = int(round(4096 / 48000 * SR))
FFT_LEN = 1 << int(np.ceil(np.log2(FRAME * 4)))
BIN = SR / FFT_LEN
WIN = 0.5 - 0.5 * np.cos(2 * np.pi * np.arange(FRAME) / (FRAME - 1))


def db(x):
    return 20 * np.log10(max(x, 1e-12))


def mag_of(x):
    buf = np.zeros(FFT_LEN)
    buf[:FRAME] = x[:FRAME] * WIN
    return np.abs(np.fft.rfft(buf))


def peak(mag, lo, hi):
    a = max(int(np.floor(lo / BIN)), 1)
    z = min(int(np.ceil(hi / BIN)), len(mag) - 2)
    i = a + int(np.argmax(mag[a:z + 1]))
    l, c, r = (np.log(max(mag[j], 1e-12)) for j in (i - 1, i, i + 1))
    den = l - 2 * c + r
    p = np.clip(0.5 * (l - r) / den, -0.5, 0.5) if abs(den) > 1e-12 else 0.0
    return (i + p) * BIN


def level_at(mag, f):
    k = int(round(f / BIN))
    return max(mag[max(k - 3, 0):k + 4])


def frame(x, expected):
    mag = mag_of(x)
    span = 2 ** (150 / 1200)
    f0 = peak(mag, expected / span, expected * span)
    h1 = db(level_at(mag, f0))
    dom = peak(mag, 40.0, 5000.0)
    ratio = dom / f0
    k = max(round(ratio), 1)
    harmonic = ratio > 0.75 and abs(1200 * np.log2(ratio / k)) <= 40
    return dict(f0=round(f0, 2), dominant=round(dom, 2), dominant_is_harmonic=harmonic,
                octave_below=round(db(level_at(mag, f0 / 2)) - h1, 1),
                fifth_below=round(db(level_at(mag, f0 * 2 / 3)) - h1, 1))


def tone(f0, amps, n=FRAME + 10, phase=0.3):
    t = np.arange(n) / SR
    return sum(a * np.sin(2 * np.pi * f0 * (h + 1) * t + phase * h) for h, a in enumerate(amps))


if __name__ == "__main__":
    print(f"frame {FRAME} samples, fft {FFT_LEN}, padded bin {BIN:.2f} Hz")
    saw = [1 / h for h in range(1, 17)]
    sine = [1.0]
    square = [1 / h if h % 2 else 0 for h in range(1, 17)]
    for midi in (24, 25, 26, 27, 28, 29, 31, 36, 40, 43, 48):
        f0 = 440 * 2 ** ((midi - 69) / 12)
        for name, amps in (("saw", saw), ("square", square), ("sine", sine)):
            r = frame(tone(f0, amps), f0)
            print(f"midi {midi} ({f0:6.1f} Hz) {name:6s} {r}")
