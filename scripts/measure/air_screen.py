"""Offline falsification test for a proposed RIGHT attack cue.

Compare four short spectral readings with their time average. Bright source
windows are proxies, not labelled consonants. Selection uses whole-clip level
as in right_events.py. Only the selected 25 ms enters each decision.
Use --coupling to reproduce the rejected phase coupling experiment.
No audio output, model export, port access or changes to live settings.
"""
import argparse
import json
from pathlib import Path

import numpy as np

from right_events import bursts
import speech_return as sr


RATE = 48_000
WIDTH = RATE * 25 // 1000
FRAME = RATE // 100
EDGES = (100, 900, 3000, 5000, 7900)
WINDOW = np.hanning(FRAME)
BINS = np.searchsorted(np.fft.rfftfreq(FRAME, 1/RATE), EDGES)
SHORT = RATE // 200
SHORT_WINDOW = np.hanning(SHORT)
HZ = np.fft.rfftfreq(SHORT, 1/RATE)
LOW = np.flatnonzero((HZ >= 200) & (HZ <= 2000))
HIGH = np.flatnonzero((HZ >= 3000) & (HZ < 7900))
SUM_BINS = LOW[:, None] + HIGH[None, :]


def check_split(train, test):
    if not train or not test or train.keys() & test.keys():
        raise ValueError("Need separate speakers in both sets")
    seen = set()
    for x in (*train.values(), *test.values()):
        # Hashes only exist during this process. Refuse repeat clips even
        # under different speaker labels. Do not retain copies of the audio.
        key = hash(np.ascontiguousarray(x, dtype=np.float64).tobytes())
        if key in seen:
            raise ValueError("Duplicate input audio")
        seen.add(key)


def validate(x):
    if x.shape != (WIDTH,) or not np.isfinite(x).all() or not np.any(x):
        raise ValueError("Expected a non-silent finite 25 ms mono window")


def pulses(x, rng):
    """Same duration and RMS. The second also preserves every DFT magnitude."""
    validate(x)
    white = rng.standard_normal(WIDTH)
    white *= np.linalg.norm(x) / np.linalg.norm(white)
    spectrum = np.fft.rfft(x)
    phase = rng.uniform(-np.pi, np.pi, len(spectrum)-2)
    spectrum[1:-1] *= np.exp(1j * phase)
    return white, np.fft.irfft(spectrum, n=WIDTH)


def local_pulses(x, rng):
    """Harder validation only. Copy energy each 1 ms or DFT magnitudes each 5 ms."""
    validate(x)
    parts = x.reshape(25, RATE//1000)
    noise = rng.standard_normal(parts.shape)
    noise *= (np.linalg.norm(parts, axis=1) / np.linalg.norm(noise, axis=1))[:, None]
    spectrum = np.fft.rfft(x.reshape(5, RATE//200))
    phase = rng.uniform(-np.pi, np.pi, spectrum[:, 1:-1].shape)
    spectrum[:, 1:-1] *= np.exp(1j * phase)
    return noise.ravel(), np.fft.irfft(spectrum, n=RATE//200).ravel()


def features(x):
    validate(x)
    frames = np.lib.stride_tricks.sliding_window_view(x, FRAME)[::FRAME//2]
    power = abs(np.fft.rfft(frames * WINDOW, axis=1))**2
    bands = np.stack([power[:, lo:hi].sum(axis=1) for lo, hi in zip(BINS[:-1], BINS[1:])], axis=1)
    total = bands.sum()
    if not total > 0:
        raise ValueError("No energy in the analysis bands")
    return 10 * np.log10(np.maximum(bands / total, 1e-8))


def bicoherence(spectrum):
    """Mean normalized coupling across five 5 ms frames. Silent pairs contribute zero."""
    pair = spectrum[:, LOW, None] * spectrum[:, None, HIGH]
    summed = spectrum[:, SUM_BINS]
    cross = np.sum(pair * summed.conj(), axis=0)
    norm = np.linalg.norm(pair, axis=0) * np.linalg.norm(summed, axis=0)
    values = np.divide(abs(cross), norm, out=np.zeros_like(norm), where=norm > 0)
    if not (values <= 1 + 1e-10).all():
        raise ValueError("Invalid bicoherence")
    return values.mean()


def coupled_features(x):
    ordered = features(x).ravel()
    spectrum = np.fft.rfft(x.reshape(5, SHORT) * SHORT_WINDOW, axis=1)
    return np.r_[ordered, bicoherence(spectrum)]


def decision(train, is_source):
    """Fit on training rows only. Give real and substituted events equal weight."""
    if not is_source.any() or is_source.all():
        raise ValueError("Need original and substituted examples")
    mean = train.mean(axis=0)
    scale = np.maximum(train.std(axis=0), 1e-6)
    x = (train - mean) / scale
    pos, neg = x[is_source], x[~is_source]
    second = (pos.T @ pos / len(pos) + neg.T @ neg / len(neg)) / 2
    direction = np.linalg.solve(second + .1*np.eye(x.shape[1]), pos.mean(axis=0)-neg.mean(axis=0))
    cutoff = np.max(neg @ direction)

    def accepts(rows):
        return ((rows-mean)/scale) @ direction > cutoff + 1e-10

    return accepts


def examples(clips, windows, seed, *, local_seed=None, extract=features):
    rng = np.random.default_rng(seed)
    local = np.random.default_rng(local_seed) if local_seed is not None else None
    rows, labels, events = [], [], []
    for speaker, clip in clips.items():
        for start, stop in windows[speaker]:
            if stop - start < 25:
                continue
            at = start * RATE // 1000
            x = clip[at:at+WIDTH]
            events.append((speaker, start))
            labels.append("source")
            rows.append(extract(x))
            for _ in range(8):
                for label, pulse in zip(("white", "phase"), pulses(x, rng), strict=True):
                    labels.append(label)
                    rows.append(extract(pulse))
                if local is not None:
                    for label, pulse in zip(("white_1ms", "phase_5ms"), local_pulses(x, local), strict=True):
                        labels.append(label)
                        rows.append(extract(pulse))
    if not events:
        raise ValueError("No eligible events")
    return np.stack(rows), np.array(labels), events


def screen(root, *, coupling=False):
    train, test, windows = {}, {}, {}
    for group, count in (("F", 9), ("M", 11)):
        for i in range(1, count+1):
            name = f"{group}{i:02}"
            path = root / f"Reeds56-MT9L-Panelist-{name}.wav"
            rate, clip = sr.read(path)
            if rate != RATE:
                raise ValueError(f"{name} needs a 48 kHz source")
            split = train if i <= 5 else test
            split[name] = clip
            windows[name] = bursts(sr.high_band(path))
    return compare(train, test, windows, coupling=coupling)


def compare(train, test, windows, *, coupling=False):
    check_split(train, test)
    extract = coupled_features if coupling else features
    fit, tags, original = examples(train, windows, 74001, extract=extract)
    held, labels, events = examples(test, windows, 74002, local_seed=74003, extract=extract)
    is_source = tags == "source"
    report = {"training_events": len(original), "held_out_events": len(events)}
    if coupling:
        means = dict(zip(original, fit[is_source, -1].tolist(), strict=True))
        report.update(pairs=SUM_BINS.size, training_m03_8430_mean=means.get(("M03", 8430)))
        methods = (("ordered", lambda x: x[:, :-1]), ("coupling", lambda x: x[:, -1:]),
                   ("combined", lambda x: x))
    else:
        methods = (("average", lambda x: x.mean(axis=1)),
                   ("ordered", lambda x: x.reshape(len(x), -1)))
    for method, vector in methods:
        training = vector(fit)
        accepts = decision(training, is_source)
        hit = accepts(vector(held))
        fitted = accepts(training)
        named = dict(zip(original, fitted[is_source].tolist(), strict=True))
        counts = {}
        for kind in ("source", "white", "phase", "white_1ms", "phase_5ms"):
            selected = labels == kind
            counts[kind] = dict(accepted=int(hit[selected].sum()), total=int(selected.sum()))
        phase_hits = hit[labels == "phase_5ms"].reshape(len(events), -1).any(axis=1)
        counts["sources_without_matching_phase_5ms_hit"] = int((hit[labels == "source"] & ~phase_hits).sum())
        counts["held_out_speakers_with_hit"] = len({speaker for (speaker, _), yes in
            zip(events, hit[labels == "source"], strict=True) if yes})
        counts["training_m03_8430"] = named.get(("M03", 8430))
        if coupling:
            counts.update(training_sources=int(fitted[is_source].sum()),
                          training_controls=int(fitted[~is_source].sum()))
        report[method] = counts
    return report


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("recordings", type=Path)
    parser.add_argument("--coupling", action="store_true",
                        help="compare ordered power, mean bicoherence and both together")
    args = parser.parse_args()
    try:
        print(json.dumps(screen(args.recordings, coupling=args.coupling), indent=2, allow_nan=False))
    except (OSError, ValueError) as exc:
        parser.error(str(exc))
