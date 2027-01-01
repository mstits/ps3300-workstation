"""Six bytes over a PS-3300. Decode a bare, untrimmed WAV against a local calibration."""
import argparse
import json
from pathlib import Path

import numpy as np

from afterimage import PAIRS, bands, capture, dry, interference, score_plan, shape
from analyze import load
from voice_cast import CENTERS

POSITIONS = (221, 327, 434, 540)


def symbols(message):
    if len(message) != 6:
        raise ValueError("Send exactly six bytes")
    return [(b >> shift) & 3 for b in message for shift in (6, 4, 2, 0)]


def unpack(digits):
    if len(digits) != 24 or any(i not in range(4) for i in digits):
        raise ValueError("Expected 24 symbols")
    return bytes(np.array(digits).reshape(-1, 4).dot([64, 16, 4, 1]).astype("uint8"))


def point(ms, code, duration):
    if code not in POSITIONS:
        raise ValueError("Unmeasured resonator setting")
    return dict(time_norm=ms/duration, patch_target={"panel_1": {"reso_1": code/1023}})


def fine(plan, frames):
    duration = plan["duration_ms"]
    plan["keyframes"] = [point(ms, value, duration) for ms, value in
                         [(0, 540), *frames, (duration-400, 540), (duration, 540)]]
    return dict(dry(plan), resolution="fine", fine_rate_hz=10)


def packet(mode, message=None):
    seq = list(map(int, PAIRS["A"])) if message is None else symbols(message)
    label = "A" if message is None else "Carrier"
    if mode == "pair":
        if message is None:
            return dry(interference(label))
        strikes = [(450+1120*i, 840, panel, 60+3*bit)
                   for i, value in enumerate(seq)
                   for panel, bit in enumerate(divmod(value, 2), 1)]
        return dry(score_plan("Interference "+label, strikes, 27880))
    plan = score_plan("Formant ink "+label, [(450+900*i, 560, 1, 60) for i in range(24)], 22600)
    return fine(plan, [(t+900*i, POSITIONS[value]) for i, value in enumerate(seq) for t in (300, 1000)])


def listen(x, sr, mode):
    start, length, step = (660, 320, 900) if mode == "dial" else (580, 640, 1120)
    if len(x) < round((start+23*step+length)*sr/1000) or not np.isfinite(x).all() or np.max(np.abs(x)) >= .99:
        raise ValueError("Need complete, unclipped audio")
    frames = []
    for i in range(24):
        a = round((start+i*step)*sr/1000)
        y = x[a:a+round(length*sr/1000)]
        if np.mean(y*y) < 1e-8:
            raise ValueError(f"Silent symbol {i}")
        frames.append(bands(y, sr))
    return shape(frames)


def observations(folder, mode):
    _, x, sr, _, _ = capture(folder, packet(mode)["trajectory"])
    samples = listen(x, sr, mode)
    labels = np.array(list(PAIRS["A"]), int)
    return np.stack([samples[labels == i] for i in range(4)])


def calibration(folder, mode):
    return observations(folder, mode).mean(axis=1)


def distinct(repeats):
    # Retain the widest sequence with disjoint observed brightness ranges.
    values = repeats**2 @ CENTERS
    kept = []
    for i in np.argsort(values.max(axis=1)):
        if not kept or values[i].min() > values[kept[-1]].max():
            kept.append(int(i))
    if len(kept) < 2:
        raise ValueError("Brightness differences fall within observed variation")
    return kept


def receive(bank, samples):
    distances = np.sum((samples[:, None]-bank)**2, axis=2)
    digits = distances.argmin(axis=1)
    ranked = np.sort(distances, axis=1)
    # Relative separation is diagnostic only. It is not a probability.
    return dict(hex=unpack(digits).hex(), digits=digits.tolist(),
                margin=(ranked[:, 1]-ranked[:, 0]).round(6).tolist(),
                distance=ranked[:, 0].round(6).tolist())


def speech(bank, path, start, steady=False, palette=None):
    # Use a single held key so changing keys cannot explain a timbre change.
    audio, sr = load(path)
    a = round(start*sr)
    n = round(.25*sr)
    x = audio[a:a+48*n]
    if a < 0 or len(x) != 48*n or not np.isfinite(x).all():
        raise ValueError("Need 12 seconds of speech")
    power = np.array([bands(y, sr) for y in x.reshape(-1, n)])
    energy = power.sum(axis=1)
    active = energy > .01*energy.max()
    if active.sum() < 4:
        raise ValueError("Too little active speech")
    targets = shape(power[active])
    choices = None
    if palette is not None:
        level = np.log(targets**2 @ CENTERS)
        lo, hi = np.percentile(level, [10, 90])
        if hi-lo < .05:
            raise ValueError("No clear brightness movement")
        choices = np.rint(np.clip((level-lo)/(hi-lo), 0, 1)*(len(palette)-1)).astype(int)
    scores = targets @ (bank / np.linalg.norm(bank, axis=1)[:, None]).T
    current = int(scores.mean(axis=0).argmax())
    frames = []
    for j, (i, row) in enumerate(zip(np.flatnonzero(active), scores)):
        if choices is not None:
            current = palette[choices[j]]
        elif not steady and row.max() > row[current]+.006:
            current = int(row.argmax())
        at = 600+250*int(i)
        frames.extend([(at, POSITIONS[current]), (at+140, POSITIONS[current])])
    label = "contour" if palette else ("fixed" if steady else "moving")
    plan = score_plan("Mouth "+label, [(450, 12300, 1, 60)], 13700)
    return fine(plan, frames)


def compare_contour(cal_folder, folder, plan, path, start):
    reference = capture(cal_folder, packet("dial")["trajectory"])
    context, audio, sr, offset, _ = capture(folder, plan["trajectory"])
    if context != reference[0]:
        raise ValueError("Different instrument, patch or recording route")
    voice, rate = load(path)

    def trajectory(x, hz, at):
        n = round(.25*hz)
        begin = round(at*hz)
        clip = x[begin:begin+48*n]
        if len(clip) != 48*n:
            raise ValueError("Short take")
        power = np.array([bands(y, hz) for y in clip.reshape(48, n)])
        return power, power.sum(axis=1)

    target, energy = trajectory(voice, rate, start)
    measured, strength = trajectory(audio, sr, offset+.6)
    active = energy > .01*energy.max()
    if strength[active].min() <= 0:
        raise ValueError("Missing carrier")
    x, y = [shape(p[active])**2 @ CENTERS for p in (target, measured)]
    if min(np.std(x), np.std(y)) < 1e-6:
        raise ValueError("No measurable variation")
    return dict(frames=len(x), log_centroid_r=round(float(np.corrcoef(np.log(x), np.log(y))[0, 1]), 3),
                reversed_r=round(float(np.corrcoef(np.log(x[::-1]), np.log(y))[0, 1]), 3),
                measured_hz=np.percentile(y, [5, 50, 95]).round(1).tolist())


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("mode", choices=["pair", "dial"])
    p.add_argument("--calibration", type=Path)
    action = p.add_mutually_exclusive_group(required=True)
    action.add_argument("--train", action="store_true")
    action.add_argument("--send")
    action.add_argument("--decode", type=Path)
    action.add_argument("--speech", type=Path)
    p.add_argument("--start", type=float, default=11.)
    p.add_argument("--check", type=Path)
    style = p.add_mutually_exclusive_group()
    style.add_argument("--steady", action="store_true")
    style.add_argument("--contour", action="store_true")
    p.add_argument("--left-r1-readback", type=int)
    args = p.parse_args()
    if args.check and not args.speech:
        p.error("Check requires a speech plan")
    if args.mode == "dial" and not args.decode and not args.check and args.left_r1_readback != 540:
        p.error("Dial playback requires the verified 540 starting value")
    if args.decode or args.speech:
        if not args.calibration:
            p.error("Supply the calibration session directory")
        bank = calibration(args.calibration, args.mode)
        if args.decode:
            result = receive(bank, listen(*load(args.decode), args.mode))
        elif args.mode == "dial":
            palette = distinct(observations(args.calibration, args.mode)) if args.contour else None
            result = speech(bank, args.speech, args.start, args.steady, palette)
            if args.check:
                result = compare_contour(args.calibration, args.check, result, args.speech, args.start)
        else:
            p.error("Speech needs dial calibration")
    else:
        result = packet(args.mode, None if args.train else args.send.encode("ascii"))
    print(json.dumps(result))
