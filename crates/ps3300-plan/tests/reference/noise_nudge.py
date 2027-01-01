"""How far the package's own noise fit moves when its input moves by the last bit.

    python3 -B noise_nudge.py REPO SEED DUMP.npz [DUMP.npz ...]

DUMP.npz is what stage_dump.py wrote for a clip. Some solves stop at their limit of trial points,
and some stretches take two noises equally well, so a change in the last bit of one level can end
in another fit. This fits the noise of each clip again with every band level moved one unit in its
last place, up or down at random, and counts what changed in the terms examples/noise_parity.rs
counts a port's differences in. A port cannot be expected closer to the package than the package
is to itself.
"""
import sys
from multiprocessing import Pool
from pathlib import Path
from types import SimpleNamespace

import numpy as np

repo, seed = Path(sys.argv[1]), int(sys.argv[2])
sys.path.insert(0, str(repo / "scripts" / "measure"))

import planned_speech.noise as noise  # noqa: E402
from planned_speech import laws, plan  # noqa: E402

SHAPES = {None: 0, "bank": 1, "flat": 2}
COUNTS = ("fits", "other_choice", "frames", "other_notes", "other_shape", "knobs", "knobs_near", "knobs_frames", "levels",
          "levels_near", "levels_frames", "sounds_near")
SUMS = ("fit_error", "fit_error_before", "error", "error_before", "cost", "cost_before")


def sound_apart(got, want):
    """Rms difference of two predicted spectra over the bands within 30 dB of the louder's peak, dB."""
    floor = max(got.max(), want.max()) - 30.0
    heard = np.maximum(got, want) > floor
    return float(np.sqrt(np.mean((np.maximum(got, floor) - np.maximum(want, floor))[heard] ** 2)))


def nudged(path):
    """One clip: its name, and what changed as {count or sum: value}."""
    if path.name.startswith(("held-", "h2-", "h3-")):
        sys.exit("noise_nudge: a reserved clip is not read")
    with np.load(path) as data:
        had = {key: data[key] for key in data.files}
    voiced = SimpleNamespace(keys=had["v_keys"], center_knobs=had["v_controls"][:, 3:6])
    sources = laws.noise_sources()
    kinds = [None] + list(sources)
    target = had["target"]
    up = np.random.default_rng(seed).random(target.shape) < 0.5
    moved = np.nextafter(target, np.where(up, np.inf, -np.inf))
    fits = []
    inner = noise.fit_stretch

    def fit_stretch(*args, **kwargs):
        fits.append(inner(*args, **kwargs))
        return fits[-1]

    noise.fit_stretch = fit_stretch
    try:
        got = noise.fit(moved, had["classes"].astype(int), voiced, float(had["gain_db"]), sources,
                        tail=plan.DEFAULT["tail"])
    finally:
        noise.fit_stretch = inner
    out = dict.fromkeys(COUNTS + SUMS, 0)
    out["sound_gap"] = 0.0
    for k, fit in enumerate(fits):
        choice = (kinds.index(fit.kind) - 1, SHAPES[fit.shape], int(fit.use_center))
        out["fits"] += 1
        out["other_choice"] += choice != tuple(int(value) for value in had[f"fs{k}_choice"])
        out["fit_error"] += fit.error * len(fit.controls)
        out["fit_error_before"] += float(had[f"fs{k}_error"]) * len(fit.controls)
    kind = np.array([kinds.index(name) - 1 for name in got.kind])
    shape = np.array([SHAPES[name] for name in got.shape])
    right_on, center_on = had["n0_right_on"].astype(bool), had["n0_center_on"].astype(bool)
    for i in np.where(got.right_on | got.center_on | right_on | center_on)[0]:
        out["frames"] += 1
        out["other_notes"] += bool(got.right_on[i] != right_on[i] or got.center_on[i] != center_on[i]
                                   or kind[i] != had["n0_kind"][i])
        out["other_shape"] += bool(shape[i] != had["n0_shape"][i])
        for fields, near in (("knobs", 0.02), ("level_db", 0.5)):
            count, whole = ("knobs" if fields == "knobs" else "levels"), True
            for panel in ("right", "center"):
                now, before = np.atleast_1d(getattr(got, f"{panel}_{fields}")[i], had[f"n0_{panel}_{fields}"][i])
                apart = np.abs(now - before)
                whole &= bool(np.all((apart <= near) | (np.isnan(now) & np.isnan(before))))
                apart = apart[np.isfinite(apart)]
                out[count] += len(apart)
                out[count + "_near"] += int(np.sum(apart <= near))
            out[count + "_frames"] += whole
        if np.isfinite(got.error_db[i]) and np.isfinite(had["n0_error_db"][i]):
            for when, error in (("", got.error_db[i]), ("_before", had["n0_error_db"][i])):
                out["error" + when] += float(error)
                out["cost" + when] += float(error) ** 2
        apart = sound_apart(got.model_db[i], had["n0_model_db"][i])
        out["sounds_near"] += apart <= 1.0
        out["sound_gap"] = max(out["sound_gap"], apart)
    return path.stem, out


def line(out):
    share = lambda part, whole: 100.0 * part / max(whole, 1)  # noqa: E731
    return (f"{out['fits']} stretch fits: {out['other_choice']} with another choice, error a frame together "
            f"{100 * (out['fit_error'] / max(out['fit_error_before'], 1e-9) - 1):+.4f} %; {out['frames']} noise frames: "
            f"other notes {out['other_notes']}, other shape {out['other_shape']}, "
            f"knobs within 0.02 {share(out['knobs_near'], out['knobs']):.1f} % "
            f"(all of them in {share(out['knobs_frames'], out['frames']):.1f} % of the frames), "
            f"levels within 0.5 dB {share(out['levels_near'], out['levels']):.1f} % "
            f"(all in {share(out['levels_frames'], out['frames']):.1f} %), "
            f"sound within 1 dB {share(out['sounds_near'], out['frames']):.1f} % (largest {out['sound_gap']:.2f} dB), "
            f"mean error {out['error'] / max(out['frames'], 1):.4f} dB against {out['error_before'] / max(out['frames'], 1):.4f}, "
            f"cost {100 * (out['cost'] / max(out['cost_before'], 1e-9) - 1):+.2f} %")


def main():
    paths = [Path(path) for path in sys.argv[3:]]
    total = dict.fromkeys(COUNTS + SUMS, 0)
    total["sound_gap"] = 0.0
    with Pool(4) as pool:
        for name, out in pool.imap(nudged, paths):
            print(f"{name}: {line(out)}", file=sys.stderr, flush=True)
            for key, value in out.items():
                total[key] = max(total[key], value) if key == "sound_gap" else total[key] + value
    print(f"all {len(paths)} clips: {line(total)}", file=sys.stderr)


if __name__ == "__main__":
    main()
