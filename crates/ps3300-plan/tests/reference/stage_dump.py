"""Reference results for the Rust port: every stage of the Python package on one or more clips.

    python3 -B stage_dump.py REPO OUT_DIR [--wav] CLIP [CLIP ...]

CLIP is a 48 kHz WAV, or `synthetic` or `hiss` for the package's two test clips. For each clip
this writes into OUT_DIR:

    NAME.npz           each stage's arrays, uncompressed
    NAME.events.json   the plan's events before and after they become wire values
    NAME.mid           the control file of that clip alone
    NAME.json          its manifest, as `python3 -m planned_speech` writes it
    NAME.wav           the clip itself, 16 bit, with --wav

With more than one clip it also writes joined.mid and joined.json: all of them as one file.

The fixtures under tests/fixtures come from

    python3 -B stage_dump.py REPO crates/ps3300-plan/tests/fixtures --wav synthetic hiss
"""
import json
import sys
import time
from pathlib import Path

import numpy as np
import scipy
from scipy.io import wavfile

repo = Path(sys.argv[1])
sys.path.insert(0, str(repo / "scripts" / "measure"))

import planned_speech.analysis as analysis  # noqa: E402
import planned_speech.hiss as hiss  # noqa: E402
import planned_speech.noise as noise  # noqa: E402
import planned_speech.plan as plan  # noqa: E402
import planned_speech.voiced as voiced  # noqa: E402
from planned_speech import laws, midi  # noqa: E402
from planned_speech.__main__ import read_clip  # noqa: E402

SOURCES = list(laws.noise_sources())
SHAPES = {None: 0, "bank": 1, "flat": 2}


def load(which):
    """The samples, the rate and the name of a clip."""
    if which in ("synthetic", "hiss"):
        import test_planned_speech as tests
        return (tests.synthetic_clip() if which == "synthetic" else tests.hiss_clip()), 48000, which
    if Path(which).name.startswith(("held-", "h2-", "h3-")):
        sys.exit("stage_dump: a reserved clip is not read")
    samples, rate = read_clip(which)
    return samples, rate, Path(which).stem


def kind_index(kind):
    return -1 if kind is None else SOURCES.index(kind)


def or_nan(knobs):
    return np.full(3, np.nan) if knobs is None else np.asarray(knobs, float)


class Recorder:
    """Wraps the package's stage functions for one clip and keeps what passes through them."""

    def __init__(self):
        self.out = {}
        self.voiced_solves = []
        self.noise_solves = []
        self.stretch_calls = 0
        self.run_calls = 0
        self.undo = []

    def wrap(self, module, name, record):
        inner = getattr(module, name)

        def outer(*args, **kwargs):
            result = inner(*args, **kwargs)
            record(result, *args, **kwargs)
            return result

        setattr(module, name, outer)
        self.undo.append((module, name, inner))

    def restore(self):
        for module, name, inner in reversed(self.undo):
            setattr(module, name, inner)

    def install(self):
        out = self.out

        def pitch(result, *_):
            out["pitch_f0"], out["pitch_strength"] = result

        def candidates(result, *_):
            out["cand_count"] = np.array([len(found) for found in result], dtype=np.int64)
            flat = [pair for found in result for pair in found]
            out["cand_hz"] = np.array([pair[0] for pair in flat], dtype=np.float64)
            out["cand_bw"] = np.array([pair[1] for pair in flat], dtype=np.float64)

        def path(result, *_):
            out["formants_path"] = result.copy()

        def analyzed(result, *_):
            out["an_level"] = result.level.copy()
            out["an_low"] = result.low.copy()
            out["an_hi"] = result.hi.copy()
            out["an_voiced"] = result.voiced.astype(np.uint8)
            out["an_f0"] = result.f0.copy()
            out["an_strength"] = result.strength.copy()
            out["an_formants"] = result.formants.copy()
            out["an_peak_db"] = np.float64(result.peak_db)

        def refined(result, x, sr, f0, voiced_mask):
            out["refine_in_f0"] = np.asarray(f0, float).copy()
            out["refine_in_voiced"] = np.asarray(voiced_mask).astype(np.uint8)
            out["refine_out"] = result.copy()

        def classified(result, *_):
            out["classes_first"] = result.astype(np.int64)

        def periodic(result, x, sr, f0):
            out["pitch_everywhere"] = np.asarray(f0, float).copy()

        def noise_fitted(result, *_, **__):
            for field in ("right_knobs", "right_level_db", "center_knobs", "center_level_db", "model_db",
                          "right_model_db", "center_model_db", "error_db"):
                out["n0_" + field] = getattr(result, field).copy()
            out["n0_center_key"] = result.center_key.astype(np.int64)
            out["n0_right_on"] = result.right_on.astype(np.uint8)
            out["n0_center_on"] = result.center_on.astype(np.uint8)
            out["n0_kind"] = np.array([kind_index(kind) for kind in result.kind], dtype=np.int64)
            out["n0_shape"] = np.array([SHAPES[shape] for shape in result.shape], dtype=np.int64)
            out["n0_splits"] = np.array([[a, b, cuts[0] if cuts else -1] for a, b, cuts in result.splits],
                                        dtype=np.int64).reshape(-1, 3)

        def power(result, *_):
            out["fit_power"] = result.copy()

        def run_fitted(result, harmonics_db, f0, formants, cfg):
            r = self.run_calls
            self.run_calls += 1
            out[f"run{r}_controls"], out[f"run{r}_error"] = result[0].copy(), result[1].copy()
            out[f"run{r}_starts"] = np.array(self.voiced_solves, dtype=np.float64).reshape(-1, 4)
            self.voiced_solves.clear()

        def stretch_fitted(result, target, key, before, after, sources, cfg, right_top, center_top):
            k = self.stretch_calls
            self.stretch_calls += 1
            out[f"fs{k}_target"] = np.asarray(target, float).copy()
            out[f"fs{k}_key"] = np.int64(-1 if key is None else key)
            out[f"fs{k}_before"] = or_nan(before)
            out[f"fs{k}_after"] = or_nan(after)
            out[f"fs{k}_tops"] = np.array([right_top, center_top], dtype=np.float64)
            out[f"fs{k}_controls"] = result.controls.copy()
            out[f"fs{k}_error"] = np.float64(result.error)
            out[f"fs{k}_choice"] = np.array([kind_index(result.kind), SHAPES[result.shape], int(result.use_center)],
                                            dtype=np.int64)
            out[f"fs{k}_solves"] = np.array(self.noise_solves, dtype=np.float64).reshape(-1, 4)
            self.noise_solves.clear()

        self.wrap(analysis, "pitch", pitch)
        self.wrap(analysis, "formant_candidates", candidates)
        self.wrap(analysis, "track_formants", path)
        self.wrap(analysis, "analyze", analyzed)
        self.wrap(analysis, "refine_f0", refined)
        self.wrap(plan, "classify", classified)
        self.wrap(plan, "periodicity", periodic)
        self.wrap(plan, "fit_noise", noise_fitted)
        self.wrap(hiss, "voiced_power", power)
        self.wrap(voiced, "fit_run", run_fitted)
        self.wrap(noise, "fit_stretch", stretch_fitted)
        hiss.fit_stretch = noise.fit_stretch
        self.undo.append((hiss, "fit_stretch", self.undo[-1][2]))
        for module, solves in ((voiced, self.voiced_solves), (noise, self.noise_solves)):
            def solved(result, *_, into=solves, **__):
                into.append((float(result.cost), int(result.nfev), int(result.njev or 0), int(result.status)))
            self.wrap(module, "least_squares", solved)


def plain(value):
    """numpy scalars as what json can write."""
    if isinstance(value, np.bool_):
        return bool(value)
    if isinstance(value, np.integer):
        return int(value)
    if isinstance(value, np.floating):
        return float(value)
    raise TypeError(f"cannot write {type(value)}")


def dump(which, out_dir, with_wav):
    samples, rate, name = load(which)
    recorder = Recorder()
    recorder.install()
    began = time.perf_counter()
    try:
        planned = plan.plan_clip(samples, rate, name=name)
    finally:
        recorder.restore()
    seconds = time.perf_counter() - began
    out = recorder.out
    tracks = planned.tracks
    out["sr"] = np.int64(rate)
    out["frames"] = np.int64(planned.frames)
    out["voiced"] = tracks.voiced.astype(np.uint8)
    out["f0"] = tracks.f0
    out["target"] = planned.noise.target_db
    out["periodic_low"] = planned.periodic_low
    out["periodic_top"] = planned.periodic_top
    out["noise_alone"] = planned.noise_alone.astype(np.uint8)
    out["classes"] = planned.classes.astype(np.int64)
    fit = planned.voiced
    out["harmonics"] = fit.harmonics_db
    out["v_controls"] = fit.controls
    out["v_error"] = fit.error_db
    out["v_keys"] = fit.keys.astype(np.int64)
    out["v_center_partials"] = fit.center_partials_db
    out["v_left_partials"] = fit.left_partials_db
    out["power"] = planned.power
    out["gain_db"] = np.float64(planned.gain_db)
    out["key"] = np.int64(planned.key)
    fitted = planned.noise
    for field in ("right_knobs", "right_level_db", "center_knobs", "center_level_db", "model_db", "right_model_db",
                  "center_model_db", "error_db"):
        out["n_" + field] = getattr(fitted, field)
    out["n_center_key"] = fitted.center_key.astype(np.int64)
    out["n_right_on"] = fitted.right_on.astype(np.uint8)
    out["n_center_on"] = fitted.center_on.astype(np.uint8)
    out["n_kind"] = np.array([kind_index(kind) for kind in fitted.kind], dtype=np.int64)
    out["n_shape"] = np.array([SHAPES[shape] for shape in fitted.shape], dtype=np.int64)
    out["noise_over"] = planned.noise_over.astype(np.uint8)
    for panel in laws.PANELS:
        out[f"mixer{panel}"] = planned.mixer[panel]
    out["plan_seconds"] = np.float64(seconds)
    np.savez(out_dir / f"{name}.npz", **out)

    starts, frames = plan.join([planned])
    events = plan.events([planned], starts, frames)
    sent = plan.quantized([planned], starts, frames)
    data, manifest = plan.control_file([planned])
    (out_dir / f"{name}.mid").write_bytes(data)
    (out_dir / f"{name}.json").write_text(json.dumps(manifest, indent=1))
    record = dict(numpy=np.__version__, scipy=scipy.__version__, name=name, starts=starts, frames=frames,
                  lead_s=plan.lead_s([planned]), events=events, quantized=sent)
    (out_dir / f"{name}.events.json").write_text(json.dumps(record, default=plain))
    if with_wav:
        whole = np.round(samples * 32768.0)
        if not np.array_equal(whole / 32768.0, samples) or np.abs(whole).max() > 32767:
            sys.exit(f"stage_dump: {name} is not exact in 16 bits")
        wavfile.write(out_dir / f"{name}.wav", rate, whole.astype(np.int16))
        again, _ = read_clip(out_dir / f"{name}.wav")
        if not np.array_equal(again, samples):
            sys.exit(f"stage_dump: {name}.wav does not read back as the clip")
    print(f"{name}: {planned.frames} frames, planned in {seconds:.1f} s, {len(sent)} events, "
          f"{recorder.run_calls} voiced stretches, {recorder.stretch_calls} noise stretch fits", file=sys.stderr)
    return planned


def main():
    arguments = sys.argv[2:]
    with_wav = "--wav" in arguments
    arguments = [argument for argument in arguments if argument != "--wav"]
    out_dir = Path(arguments[0])
    plans = [dump(which, out_dir, with_wav) for which in arguments[1:]]
    if len(plans) > 1:
        data, manifest = plan.control_file(plans)
        (out_dir / "joined.mid").write_bytes(data)
        (out_dir / "joined.json").write_text(json.dumps(manifest, indent=1))
        counts = midi.counts(plan.quantized(plans, *plan.join(plans)))
        print(f"joined: {counts}", file=sys.stderr)


if __name__ == "__main__":
    main()
