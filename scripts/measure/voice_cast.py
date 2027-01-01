"""Rank three-panel voicings from an isolated panel scan, then score a separate take."""
import argparse
import itertools
import json
from pathlib import Path

import numpy as np
from analyze import load, spectrum

EDGES = np.geomspace(70., 7200., 81)
CENTERS = np.sqrt(EDGES[:-1] * EDGES[1:])
TARGETS = [(730, 1090, 2440), (300, 2200, 3000), (350, 800, 2100)]


def capture(folder, performance=None):
    manifest = json.loads((folder / "manifest.json").read_text())
    stem, = [s for s in manifest["stems"] if s["name"] == "synth"]
    event, = manifest["events"]
    if (manifest["state"] != "stopped" or manifest["events_lost"]
            or manifest["start_patch"] != manifest["end_patch"]
            or manifest["midi_mode"]["mode"] != "multi_channel"
            or not manifest["midi_mode"]["read_from_synth"]
            or event["tool"] != "play_trajectory" or event["is_error"]
            or stem["lost_samples"] or stem["reached_cap"] or stem["file"] != "synth.wav"):
        raise ValueError("Need an intact single-trajectory hardware session")
    spec = event["arguments"]["trajectory"]
    # Round only fractional JSON numbers to tolerate transport round trips.
    def canonical(obj):
        return json.loads(json.dumps(obj), parse_float=lambda x: round(float(x), 12))
    if performance is not None and canonical(spec) != canonical(performance):
        raise ValueError("Performance differs from prediction")
    if performance is not None and any(k["patch_target"] for k in spec["keyframes"]):
        if event["arguments"].get("resolution") != "fine" or event["arguments"].get("fine_rate_hz") != 10:
            raise ValueError("Unexpected resonator resolution")
    if any((performance is None and k.get("patch_target")) or k.get("physical") or k.get("note_events") for k in spec["keyframes"]):
        raise ValueError("Only isolated note events are supported")
    signal, sr = load(folder / "synth.wav")
    if not len(signal) or not np.all(np.isfinite(signal)) or np.max(np.abs(signal)) >= .99:
        raise ValueError("Missing or clipped audio")
    context = (manifest["unit"]["key"], manifest["start_patch"], stem["device"],
               stem["channel"], stem["sample_rate"], manifest["firmware"])
    return context, signal, sr, event["offset_s"], spec


def read_take(folder, performance=None):
    context, signal, sr, offset, spec = capture(folder, performance)
    strikes = {}
    for note in spec["audition_notes"]:
        t = offset + spec["duration_ms"] * note["time_norm"] / 1000
        panel = note["panel"]
        key, = note["notes"]
        if panel not in (1, 2, 3) or not 48 <= key <= 96 or note["velocity"] != 44:
            raise ValueError("Unexpected note")
        group = strikes.setdefault(t, {})
        if panel in group or note["action"] not in ("hold", "release"):
            raise ValueError("Ambiguous event")
        group[panel] = (note["action"], key)
    events = sorted(strikes.items())
    if len(events) % 2 or not events:
        raise ValueError("Unpaired strike")
    observations = []
    last = -1.
    for (on, hold), (off, release) in zip(events[::2], events[1::2]):
        gap, length = (.07, .31) if performance else (.22, .45)
        if (on - last < gap or off - on < length or off > len(signal)/sr
                or any(a != "hold" for a, _ in hold.values())
                or release != {p: ("release", k) for p, (_, k) in hold.items()}):
            raise ValueError("Notes overlap, are too short, or lack a release")
        last = off
        # Stay away from the edges. Manifest offsets reflect requests, not acoustic onset.
        y = signal[round(sr*(on+.11)):round(sr*(on+(.30 if performance else .41)))]
        if np.mean(y*y) < 1e-8:
            raise ValueError(f"Quiet note at {on:.3f} s")
        freq, mag = spectrum(y, sr)
        power = np.histogram(freq, EDGES, weights=mag**2)[0]
        observations.append((tuple(hold.get(p, (None, 0))[1] for p in (1, 2, 3)), power))
    return context, observations


def affinity(power, peaks):
    # Equal power per target region. Normalize out overall gain.
    distance = np.log2(CENTERS[:, None] / np.array(peaks))
    target = np.exp(-.5*(distance/.16)**2).sum(axis=1)
    return np.sqrt(power / power.sum(axis=-1, keepdims=True)) @ np.sqrt(target / target.sum())


def candidates(rows):
    banks = [{}, {}, {}]
    for notes, power in rows:
        panel, = [p for p, note in enumerate(notes) if note]
        bank = banks[panel]
        bank.setdefault(notes[panel], []).append(power)
    if any(len(b) < 2 for b in banks):
        raise ValueError("Need multiple keys per panel")
    # Sum measured powers as a first estimate. Simultaneous verification checks the approximation.
    means = [{k: np.mean(v, axis=0) for k, v in b.items()} for b in banks]
    keys = list(itertools.product(*means))
    return keys, np.array([sum(b[k] for b, k in zip(means, row)) for row in keys])


def rank(rows, peaks):
    keys, power = candidates(rows)
    scores = affinity(power, peaks)
    i = scores.argmax()
    return float(scores[i]), keys[i]


def shape(power):
    smooth = np.array([np.convolve(p, [.25, .5, .25], mode="same") for p in power])
    total = smooth.sum(axis=1, keepdims=True)
    if not np.all(np.isfinite(total)) or np.any(total <= 0):
        raise ValueError("Empty spectrum")
    return np.sqrt(smooth / total)


def phrase(rows, path, start, learned=None):
    signal, sr = load(path)
    n = round(.4 * sr)
    offset = round(start * sr)
    if offset < 0 or offset + 16*n > len(signal):
        raise ValueError("Need 6.4 seconds of reference")
    powers = []
    for frame in signal[offset:offset+16*n].reshape(16, n):
        f, m = spectrum(frame, sr)
        powers.append(np.histogram(f, EDGES, weights=m**2)[0])
    power = np.array(powers)
    energy = power.sum(axis=1)
    active = energy > .01 * energy.max()
    if active.sum() < 3:
        raise ValueError("Too little speech")
    target = shape(power[active])
    keys, spectra = candidates(rows)
    scores = target @ shape(spectra).T
    fixed = int(scores.mean(axis=0).argmax())
    previous = fixed
    chosen = []
    for score in scores:
        best = int(score.argmax())
        if score[best] > score[previous] + .012:
            previous = best
        chosen.append(previous)
    # Map the balance of upper to lower bands onto the tested LEFT resonator range.
    high = (target[:, CENTERS > 1100]**2).sum(axis=1)
    low, top = np.percentile(high, [10, 90])
    motion = np.rint(221 + 319*np.clip((high-low)/max(.01, top-low), 0, 1))
    if learned is not None:
        motion = np.where(learned, motion, 540)
    plans = {}
    for mode in ("fixed", "keys", "resonator" if learned is None else "learned"):
        notes, frames = [], []
        def dial(ms, value):
            frames.append(dict(time_norm=ms/7400, patch_target={"panel_1": {"reso_1": int(value)/1023}}
                               if mode in ("resonator", "learned") else {}))
        dial(0, 540)
        for j, frame_index in enumerate(np.flatnonzero(active)):
            when = 450 + int(frame_index)*400
            chord = keys[fixed if mode == "fixed" else chosen[j]]
            if mode in ("resonator", "learned"):
                dial(when, motion[j])
                dial(when+260, motion[j])
            for action, t in (("hold", when), ("release", when+320)):
                for panel, key in enumerate(chord, 1):
                    notes.append(dict(action=action, time_norm=t/7400, notes=[key], panel=panel, velocity=44))
        if mode in ("resonator", "learned"):
            dial(7000, 540)
        dial(7400, 540)
        plans[mode] = dict(name="Speech contour " + mode, duration_ms=7400, keyframes=frames,
                           release_notes_at_end=True, audition_notes=notes)
    return plans, target


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("scan", type=Path)
    parser.add_argument("--check", type=Path)
    parser.add_argument("--extra", type=Path, action="append", default=[])
    parser.add_argument("--phrase", type=Path)
    parser.add_argument("--start", type=float, default=11.)
    parser.add_argument("--mode", choices=["fixed", "keys", "resonator", "learned"], default="keys")
    parser.add_argument("--train", type=Path, nargs=2, metavar=("KEYS", "RESONATOR"))
    parser.add_argument("--left-r1-readback", type=int, help="Exact current LEFT resonator 1 value")
    args = parser.parse_args()
    setup, scan = read_take(args.scan)
    for folder in args.extra:
        context, extra = read_take(folder)
        if context != setup:
            raise ValueError("Incompatible scan")
        scan.extend(extra)
    if args.phrase:
        if args.mode in ("resonator", "learned") and args.left_r1_readback != 540:
            parser.error("Resonator experiment requires the measured starting setting of 540")
        plans, target = phrase(scan, args.phrase, args.start)
        if args.mode == "learned":
            if not args.train:
                parser.error("Learned mode needs two calibration takes")
            scores = []
            for folder, kind in zip(args.train, ("keys", "resonator")):
                context, heard = read_take(folder, plans[kind])
                if context != setup:
                    raise ValueError("Different calibration setup")
                scores.append(np.sum(target*shape([p for _, p in heard]), axis=1))
            plans, target = phrase(scan, args.phrase, args.start, scores[1] > scores[0]+.005)
        plan = plans[args.mode]
        if args.check:
            context, heard = read_take(args.check, plan)
            if context != setup:
                raise ValueError("Incompatible take")
            measured = shape([p for _, p in heard])
            print(args.mode, len(heard), np.mean(np.sum(target*measured, axis=1)),
                  "reversed", np.mean(np.sum(target[::-1]*measured, axis=1)))
        else:
            request = dict(trajectory=plan, level_guard=dict(enabled=True, ceiling_dbfs=-12, hold_ms=120))
            if args.mode in ("resonator", "learned"):
                request.update(resolution="fine", fine_rate_hz=10)
            request["dry_run"] = True
            print(json.dumps(request))
        raise SystemExit
    for target in TARGETS:
        score, keys = rank(scan, target)
        print(target, keys, round(score, 4))
    if args.check:
        context, chords = read_take(args.check)
        if context != setup:
            raise ValueError("Instrument, patch or input differs")
        for keys, power in chords:
            if not all(keys):
                raise ValueError("Expected one note per panel")
            print(keys, [round(float(affinity(power, t)), 4) for t in TARGETS])
