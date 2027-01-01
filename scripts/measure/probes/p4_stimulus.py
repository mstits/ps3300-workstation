#!/usr/bin/env python3
"""Probe 4 stimulus: a synthetic voice at 120 Hz that switches between "ee" and "ah" every 0.6 s,
at a steady level, so only the formants move. Usage: p4_stimulus.py OUT_WAV

Source: a 120 Hz sawtooth through a one-pole low-pass at 300 Hz (a falling glottal spectrum).
Three two-pole resonators in cascade set the formants, switched at once at each change:
  ee  F1 270  F2 2290  F3 3010 Hz
  ah  F1 730  F2 1090  F3 2440 Hz
1 s of "ee", then 40 changes, then 0.6 s more. 16-bit mono, 44100 Hz, peak at -6 dBFS.
"""
import sys, wave
import numpy as np
SR = 44100; F0 = 120.0; SEG = 0.6; N_CHANGES = 40
VOWELS = {"ee": [(270, 60), (2290, 90), (3010, 150)], "ah": [(730, 90), (1090, 110), (2440, 170)]}

def coeffs(f, bw):
    r = np.exp(-np.pi * bw / SR); th = 2 * np.pi * f / SR
    return 2 * r * np.cos(th), -r * r, 1 - 2 * r * np.cos(th) + r * r

n_total = int(SR * (1.0 + SEG * N_CHANGES + SEG))
t = np.arange(n_total) / SR
src = 2 * ((t * F0) % 1.0) - 1.0
a = np.exp(-2 * np.pi * 300 / SR); y = np.zeros(n_total); prev = 0.0
for i in range(n_total):
    prev = (1 - a) * src[i] + a * prev; y[i] = prev
change_s = [1.0 + SEG * k for k in range(N_CHANGES)]
vowel_at = np.zeros(n_total, dtype=int)
for k, c in enumerate(change_s):
    vowel_at[int(c * SR):] = (k + 1) % 2  # 0 ee, 1 ah
out = y
for band in range(3):
    co = [coeffs(*VOWELS["ee"][band]), coeffs(*VOWELS["ah"][band])]
    z = np.zeros(n_total); y1 = y2 = 0.0
    for i in range(n_total):
        b1, b2, g = co[vowel_at[i]]
        v = g * out[i] + b1 * y1 + b2 * y2; y2, y1 = y1, v; z[i] = v
    out = z
out = out / np.max(np.abs(out[int(0.05 * SR):])) * 0.5
w = wave.open(sys.argv[1], "wb"); w.setnchannels(1); w.setsampwidth(2); w.setframerate(SR)
w.writeframes((np.clip(out, -1, 1) * 32767).astype("<i2").tobytes()); w.close()
print(f"{n_total / SR:.1f} s, changes at {change_s[0]:.1f} to {change_s[-1]:.1f} s every {SEG} s")
