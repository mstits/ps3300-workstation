"""Test memory in the recorded output of one patch. No ports are opened."""
import argparse
import json
from pathlib import Path

import numpy as np

from analyze import spectrum
from voice_cast import capture, EDGES, shape

TRAIN = "01001110100110100110"
TEST = "11001001011100011010"
PAIRS = {"A": "031213022103320113200231", "B": "120302132310103232010321"}
HIGH = (94, 96, 95, 96, 95, 94, 95, 94, 96, 94, 95, 96, 96, 94, 95,
        95, 96, 94, 96, 95, 94, 95, 94, 96, 94, 96, 95, 94, 95, 96)


def score_plan(name, strikes, duration):
    events = []
    end = [0] * 3
    for at, gate, panel, key in sorted(strikes):
        if not (1 <= panel <= 3 and 48 <= key <= 96 and
                at >= max(300, end[panel-1]+40) and gate >= 100 and at+gate <= duration-300):
            raise ValueError("Outside playback bounds")
        end[panel-1] = at+gate
        for action, t in (("hold", at), ("release", at+gate)):
            events.append(dict(panel=panel, velocity=44, notes=[key],
                               time_norm=t/duration, action=action))
    if not 0 < len(events) <= 128 or duration > 45000:
        raise ValueError("Too many events or invalid duration")
    return dict(name=name, duration_ms=duration,
                keyframes=[dict(time_norm=t, patch_target={}) for t in (0, 1)],
                release_notes_at_end=True, audition_notes=sorted(events, key=lambda e: e["time_norm"]))


def dry(plan):
    return dict(dry_run=True, trajectory=plan,
                level_guard=dict(enabled=True, ceiling_dbfs=-12, hold_ms=120))


def memory(label):
    bits = TRAIN if label == "A" else TEST
    strikes = []
    for i, bit in enumerate(bits):
        at = 450+1050*i
        strikes.append((at, 230, 1, 48 if bit == "0" else 55))
        if label != "Tail":
            strikes.append((at+310, 310, 3, 64))
    return score_plan("Afterimage "+label, strikes, 1000+1050*len(bits))


def top_keys():
    return score_plan("High key response", [(450+620*i, 250, 3, key)
                                           for i, key in enumerate(HIGH)], 19600)


def high_report(folder):
    take = capture(folder, top_keys())
    rows = {key: [] for key in sorted(set(HIGH))}
    for i, key in enumerate(HIGH):
        x = segment(take, 350+620*i, 410)
        env = np.sqrt(np.mean(x.reshape(-1, take[2]//1000)**2, axis=1))
        peak = env.max()
        if peak < max(1e-4, 10*env[:70].mean()):
            raise ValueError("Unclear strike")
        rows[key].append([int(np.flatnonzero(env > peak*q)[0])-100 for q in (.1, .25, .5)])
    return {key: np.percentile(data, [0, 50, 100], axis=0).tolist() for key, data in rows.items()}


def bands(y, sr):
    f, m = spectrum(y, sr)
    return np.histogram(f, EDGES, weights=m*m)[0]


def segment(take, start_ms, length_ms):
    _, audio, sr, offset, _ = take
    begin = round(sr*(offset+start_ms/1000))
    end = begin + round(sr*length_ms/1000)
    if begin < 0 or end > len(audio):
        raise ValueError("Window outside recording")
    return audio[begin:end]


def decode(train, test, labels, truth):
    means = np.array([train[labels == bit].mean(axis=0) for bit in [0, 1]])
    distances = np.sum((test[:, None, :]-means)**2, axis=2)
    predicted = distances.argmin(axis=1)
    return int(np.sum(predicted == truth))


def compare(paths):
    takes = [capture(folder, memory(label)) for folder, label in zip(paths, ("A", "B", "Tail"))]
    if any(t[0] != takes[0][0] for t in takes):
        raise ValueError("Setup changed")
    labels, truth = (np.array(list(bits), int) for bits in [TRAIN, TEST])
    results = {}
    for name, delay in [("before", -170), ("left", 60), ("early", 360), ("late", 490), ("after", 810)]:
        features, levels = [], []
        for take in takes:
            windows = [segment(take, 450+1050*i+delay, 110) for i in range(len(TEST))]
            features.append(shape([bands(w, take[2]) for w in windows]))
            levels.append(round(float(10*np.log10(np.mean(np.square(windows)))), 1))
        results[name] = dict(correct=[decode(features[0], f, labels, truth) for f in features[1:]],
                             total=len(TEST), rms_dbfs=levels)
    return results


def interference(label):
    seq = PAIRS[label]
    strikes = [(450+1120*i, 840, panel, 60+3*bit)
               for i, value in enumerate(seq)
               for panel, bit in enumerate(divmod(int(value), 2), 1)]
    return score_plan("Interference "+label, strikes, 1000+1120*len(seq))


def texture(y, sr):
    # Spectral concentration, then RMS motion in 10 ms windows.
    p = bands(y, sr)
    if p.sum() <= 0 or np.mean(y*y) < 1e-8:
        raise ValueError("No usable carrier")
    power = np.mean(y.reshape(-1, sr//100)**2, axis=1)
    db = 10*np.log10(np.maximum(power, 1e-12))
    return np.array([np.sum((p/p.sum())**2), np.std(db), np.mean(np.abs(np.diff(db))),
                     10*np.log10(np.mean(power))])


def pair_features(paths):
    takes = [capture(folder, interference(k)) for folder, k in zip(paths, PAIRS)]
    if len(takes) != 2 or takes[0][0] != takes[1][0]:
        raise ValueError("Need two matching pair scans")
    features, labels = [], []
    for t, seq in zip(takes, PAIRS.values()):
        features.append(np.stack([texture(segment(t, 450+1120*i+130, 640), t[2])
                                  for i in range(len(seq))]))
        labels.append(np.array(list(seq), int))
    return np.stack(features), np.stack(labels)


def interference_report(paths):
    f, k = pair_features(paths)
    different = np.isin(k, [1, 2])
    hits = [decode(f[0, :, j:j+1], f[1, :, j:j+1], different[0], different[1])
            for j in range(f.shape[2])]
    return dict(correct=hits, total=len(k[1]), medians=[
        [np.median(data[seq == i], axis=0).round(5).tolist() for i in range(4)]
        for data, seq in zip(f, k)])


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    group = parser.add_mutually_exclusive_group(required=True)
    group.add_argument("--plan", choices=["A", "B", "Tail"])
    group.add_argument("--pair", choices=PAIRS)
    group.add_argument("--high", action="store_true")
    group.add_argument("--high-report", type=Path)
    group.add_argument("--report", nargs=2, type=Path)
    group.add_argument("--compare", nargs=3, type=Path, metavar=("A", "B", "TAIL"))
    args = parser.parse_args()
    if args.high_report:
        result = high_report(args.high_report)
    elif args.high:
        result = dry(top_keys())
    elif args.report:
        result = interference_report(args.report)
    elif args.pair:
        result = dry(interference(args.pair))
    elif args.plan:
        result = dry(memory(args.plan))
    else:
        result = compare(args.compare)
    print(json.dumps(result))
