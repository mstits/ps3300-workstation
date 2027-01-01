#!/usr/bin/env python3
"""Build corpus/voice from code: a synthetic singer, no recording of anyone.

Voiced sound is additive: harmonics of a slowly wandering f0 (vibrato plus low-passed jitter),
each weighted by a glottal tilt and an "ah" formant envelope (730, 1090, 2440 Hz). Unvoiced "sss"
is white noise band-passed to 4 to 9 kHz. Every take sits on a quiet noise floor like a room.
Levels, pitches and timing follow the takes the tests were first written against. The same seed
gives the same bytes, so the WAVs can be rebuilt: python3 scripts/synth_voice_corpus.py
"""
import struct
import sys
from pathlib import Path

import numpy as np

SR = 48_000
LEN_S = 25.0
OUT = Path(__file__).resolve().parent.parent / "corpus" / "voice"
FORMANTS = [(730.0, 90.0, 1.0), (1090.0, 110.0, 0.5), (2440.0, 170.0, 0.25)]


def midi_hz(m):
    return 440.0 * 2.0 ** ((np.asarray(m, float) - 69.0) / 12.0)


def lowpassed_noise(rng, n, hz):
    """White noise smoothed by a one-pole filter at `hz`, unit standard deviation."""
    a = np.exp(-2 * np.pi * hz / SR)
    w = rng.standard_normal(n)
    # A one-pole filter as an FFT convolution with its impulse response, to stay vectorised.
    k = int(SR / hz * 8)
    h = (1 - a) * a ** np.arange(k)
    y = np.fft.irfft(np.fft.rfft(w, n + k) * np.fft.rfft(h, n + k), n + k)[:n]
    return y / (y.std() + 1e-12)


def envelope_gain(f):
    """Glottal tilt (-12 dB per octave above 100 Hz) times a cascade of formant resonances."""
    g = 1.0 / (1.0 + (f / 100.0) ** 2)
    for fc, bw, w in FORMANTS:
        g = g * (1.0 + w * 30.0 / np.sqrt((1 - (f / fc) ** 2) ** 2 + (f * bw / fc**2) ** 2) / 30.0)
    return g


def voiced(rng, midi_path, level_db):
    """A sung segment: `midi_path` is the f0 in MIDI per sample; returns samples at `level_db` RMS."""
    n = len(midi_path)
    t = np.arange(n) / SR
    vib = 0.15 * np.sin(2 * np.pi * 5.2 * t + rng.uniform(0, 2 * np.pi)) * np.clip(t / 0.4, 0, 1)
    jit = 0.04 * lowpassed_noise(rng, n, 8.0)
    f0 = midi_hz(midi_path + vib + jit)
    phase = 2 * np.pi * np.cumsum(f0) / SR
    y = np.zeros(n)
    for k in range(1, 60):
        fk = k * f0
        a = np.where(fk < 6000.0, envelope_gain(fk), 0.0)
        if a.max() < 1e-5:
            break
        y += a * np.sin(k * phase)
    shimmer = 1.0 + 0.03 * lowpassed_noise(rng, n, 6.0)
    y *= shimmer * fades(n, 0.06, 0.15)
    return scale(y, level_db)


def hiss(rng, n, level_db):
    """An "sss": white noise band-passed to 4 to 9 kHz."""
    w = rng.standard_normal(n)
    spec = np.fft.rfft(w)
    f = np.fft.rfftfreq(n, 1 / SR)
    spec *= np.exp(-0.5 * ((f - 6500.0) / 1500.0) ** 2)
    y = np.fft.irfft(spec, n) * fades(n, 0.03, 0.05)
    return scale(y, level_db)


def fades(n, a_s, r_s):
    e = np.ones(n)
    a, r = int(a_s * SR), int(r_s * SR)
    e[:a] = np.linspace(0, 1, a) ** 2
    e[n - r :] = np.linspace(1, 0, r) ** 2
    return e


def scale(y, level_db):
    core = y[len(y) // 4 : 3 * len(y) // 4]
    return y * (10 ** (level_db / 20) / (np.sqrt(np.mean(core**2)) + 1e-12))


def floor(rng, level_db=-58.0):
    """Room-like floor: pink-leaning noise at `level_db` RMS."""
    n = int(LEN_S * SR)
    return scale(lowpassed_noise(rng, n, 2000.0) + 0.3 * rng.standard_normal(n), level_db)


def put(x, at_s, seg):
    i = int(at_s * SR)
    x[i : i + len(seg)] += seg[: len(x) - i]


def ramp(points, n):
    """A MIDI path through (fraction, midi) points over n samples."""
    fr, m = zip(*points)
    return np.interp(np.linspace(0, 1, n), fr, m)


def sing1(rng):
    """One held "ah" near A#2 for about 5.8 s, falling slightly as it ends."""
    x = floor(rng)
    n = int(5.8 * SR)
    put(x, 18.6, voiced(rng, ramp([(0, 46.0), (0.93, 45.9), (1, 45.4)], n), -25.0))
    return x


def sing1b(rng):
    """Three sung notes a little over 1 s apart: A#2; G#2 moving up to A#2; A#2 sliding to C3."""
    x = floor(rng)
    put(x, 14.3, voiced(rng, ramp([(0, 46.0), (1, 46.0)], int(2.0 * SR)), -24.0))
    put(x, 17.35, voiced(rng, ramp([(0, 44.0), (0.35, 44.0), (0.5, 46.0), (1, 46.0)], int(2.6 * SR)), -25.0))
    put(x, 21.0, voiced(rng, ramp([(0, 46.0), (0.35, 46.0), (0.5, 48.0), (1, 48.0)], int(2.8 * SR)), -25.0))
    return x


def sing2(rng):
    """A wide swoop up and back over about an octave, "sss" for 3 s, then "ah" near B2."""
    x = floor(rng)
    put(x, 5.8, voiced(rng, ramp([(0, 43.0), (0.5, 55.0), (1, 44.0)], int(4.0 * SR)), -21.0))
    put(x, 10.9, hiss(rng, int(3.2 * SR), -36.0))
    put(x, 15.2, voiced(rng, ramp([(0, 47.0), (1, 47.0)], int(2.0 * SR)), -26.0))
    return x


def paired_a(rng):
    """Voice mode pairs: "ah" near C3 then "sss", seven times, 1.2 s each, from 6 s."""
    x = floor(rng)
    t = 6.0
    for _ in range(7):
        put(x, t, voiced(rng, ramp([(0, 48.0), (1, 48.0)], int(1.2 * SR)), -26.0))
        put(x, t + 1.2, hiss(rng, int(1.0 * SR), -34.0))
        t += 2.3
    return x


def write_wav(path, x):
    pcm = np.clip(np.round(x * 32767), -32768, 32767).astype("<i2").tobytes()
    hdr = b"RIFF" + struct.pack("<I", 36 + len(pcm)) + b"WAVEfmt " + struct.pack("<IHHIIHH", 16, 1, 1, SR, SR * 2, 2, 16)
    path.write_bytes(hdr + b"data" + struct.pack("<I", len(pcm)) + pcm)


def main():
    OUT.mkdir(parents=True, exist_ok=True)
    # Each take keeps its own seed, so adding a take does not change the others.
    for name, make, seed in [("sing1", sing1, 3300), ("sing1b", sing1b, 3301), ("paired_A", paired_a, 3302), ("sing2", sing2, 3303)]:
        x = make(np.random.default_rng(seed))
        write_wav(OUT / f"{name}.wav", x)
        print(f"{name}.wav  peak {20 * np.log10(np.abs(x).max()):.1f} dBFS")
    return 0


if __name__ == "__main__":
    sys.exit(main())
