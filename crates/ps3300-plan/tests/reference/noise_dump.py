"""Every solve inside the noise fit and the hiss rules, from the inputs a stage dump holds.

    python3 -B noise_dump.py REPO OUT_DIR DUMP.npz [DUMP.npz ...]

DUMP.npz is what stage_dump.py wrote for a clip. This runs the package's noise fit and its overlay
again on the inputs in that file, stops if the result is not the one in the file to the last bit,
and writes OUT_DIR/NAME.noise.npz:

    solves      one row a call of noise._solve, in the order they ran:
                stretch fit, first row in the two tables below, rows, RIGHT's noise kind (-1 none),
                RIGHT's shape (1 bank, 2 flat), whether CENTER plays, cost of motion, ties,
                most trial points, cost, trial points, Jacobians, why it stopped, rms error in dB
    starts      (rows, 8) the controls each solve was given, before they are held off their bounds
    controls    (rows, 8) the controls each solve ended on
    yardstick   one row a call of noise.cost_of: stretch fits made so far, pieces, end of the
                first piece, cost
    seconds     how long the noise fit and the overlay took

The fixtures under tests/fixtures come from

    python3 -B noise_dump.py REPO crates/ps3300-plan/tests/fixtures \\
        crates/ps3300-plan/tests/fixtures/synthetic.npz crates/ps3300-plan/tests/fixtures/hiss.npz
"""
import sys
import time
from pathlib import Path
from types import SimpleNamespace

import numpy as np

repo = Path(sys.argv[1])
sys.path.insert(0, str(repo / "scripts" / "measure"))

import planned_speech.hiss as hiss  # noqa: E402
import planned_speech.noise as noise  # noqa: E402
from planned_speech import laws, plan  # noqa: E402
from planned_speech.analysis import VOICED  # noqa: E402

SHAPES = {None: 0, "bank": 1, "flat": 2}
FIELDS = ("right_knobs", "right_level_db", "center_knobs", "center_level_db", "model_db", "right_model_db",
          "center_model_db", "error_db")


class Recorder:
    """Wraps the functions the noise fit is made of and keeps what passes through them."""

    def __init__(self, sources):
        self.sources = sources
        self.stretch = -1
        self.solves, self.starts, self.controls, self.yardstick = [], [], [], []
        self.rows = 0
        self.ended = None
        self.inner = dict(solve=noise._solve, stretch=noise.fit_stretch, cost=noise.cost_of,
                          least_squares=noise.least_squares)
        noise._solve = self.solve
        noise.fit_stretch = hiss.fit_stretch = self.fit_stretch
        noise.cost_of = self.cost_of
        noise.least_squares = self.least_squares

    def restore(self):
        noise._solve = self.inner["solve"]
        noise.fit_stretch = hiss.fit_stretch = self.inner["stretch"]
        noise.cost_of = self.inner["cost"]
        noise.least_squares = self.inner["least_squares"]

    def least_squares(self, *args, **kwargs):
        self.ended = self.inner["least_squares"](*args, **kwargs)
        return self.ended

    def solve(self, target, right_source, shape, center_source, start, low, high, weight, motion_cost, anchors,
              over_w, max_nfev=80):
        controls, error = self.inner["solve"](target, right_source, shape, center_source, start, low, high, weight,
                                              motion_cost, anchors, over_w, max_nfev=max_nfev)
        kind = [at for at, levels in enumerate(self.sources.values()) if levels is right_source]
        ended = self.ended
        self.solves.append((self.stretch, self.rows, len(start), kind[0] if kind else -1, SHAPES[shape],
                            int(center_source is not None), motion_cost, len(anchors), max_nfev, ended.cost,
                            ended.nfev, ended.njev or 0, ended.status, error))
        self.starts.append(start.copy())
        self.controls.append(controls.copy())
        self.rows += len(start)
        return controls, error

    def fit_stretch(self, *args, **kwargs):
        self.stretch += 1
        return self.inner["stretch"](*args, **kwargs)

    def cost_of(self, target, pieces, sources, key, cfg):
        cost = self.inner["cost"](target, pieces, sources, key, cfg)
        self.yardstick.append((self.stretch + 1, len(pieces), pieces[0][1], cost))
        return cost


def same(name, got, want):
    """Stop unless two arrays hold the same numbers to the last bit, nan beside nan."""
    if not np.array_equal(np.asarray(got, float), np.asarray(want, float), equal_nan=True):
        sys.exit(f"noise_dump: {name} is not what the stage dump holds; dump the stages again with this package")


def dump(path, out_dir):
    name = path.stem
    if name.startswith(("held-", "h2-", "h3-")):
        sys.exit("noise_dump: a reserved clip is not read")
    with np.load(path) as data:
        had = {key: data[key] for key in data.files}
    classes = had["classes"].astype(int)
    controls = had["v_controls"]
    voiced = SimpleNamespace(keys=had["v_keys"], center_knobs=controls[:, 3:6],
                             center_partials_db=had["v_center_partials"], left_partials_db=had["v_left_partials"])
    cfg = dict(plan.DEFAULT)
    sources = laws.noise_sources()
    kinds = list(sources)
    target, gain_db = had["target"], float(had["gain_db"])
    recorder = Recorder(sources)
    began = time.perf_counter()
    try:
        fitted = noise.fit(target, classes, voiced, gain_db, sources, tail=cfg["tail"])
        for field in FIELDS:
            same(f"{name} {field} before the overlay", getattr(fitted, field), had["n0_" + field])
        same(f"{name} kinds before the overlay", [-1 if kind is None else kinds.index(kind) for kind in fitted.kind],
             had["n0_kind"])
        has_pitch = ~np.isnan(had["f0"])
        if has_pitch.any():
            alone = hiss.noise_alone(had["classes_first"].astype(int), had["an_low"], target, had["periodic_low"],
                                     had["periodic_top"], cfg)
            same(f"{name} noise alone", alone, had["noise_alone"])
            fit_power = hiss.voiced_power(voiced, np.where(classes == VOICED, had["f0"], np.nan), int(had["sr"]))
            same(f"{name} the voiced fit's power", fit_power, had["fit_power"])
            marked = hiss.overlay_frames(classes, has_pitch, target, fit_power, fitted.right_on, cfg)
            same(f"{name} noise over the voice", marked, had["noise_over"])
            hiss.lay_over(fitted, marked, target, fit_power, classes, gain_db, sources, cfg)
    finally:
        recorder.restore()
    seconds = time.perf_counter() - began
    for field in FIELDS:
        same(f"{name} {field}", getattr(fitted, field), had["n_" + field])
    empty = np.zeros((0, noise.CONTROLS))
    np.savez(out_dir / f"{name}.noise.npz", solves=np.array(recorder.solves, dtype=np.float64).reshape(-1, 14),
             starts=np.concatenate([empty] + recorder.starts), controls=np.concatenate([empty] + recorder.controls),
             yardstick=np.array(recorder.yardstick, dtype=np.float64).reshape(-1, 4), seconds=np.float64(seconds))
    print(f"{name}: {recorder.stretch + 1} stretch fits, {len(recorder.solves)} solves in {seconds:.1f} s, "
          f"the same as its stage dump", file=sys.stderr)


def main():
    out_dir = Path(sys.argv[2])
    for path in sys.argv[3:]:
        dump(Path(path), out_dir)


if __name__ == "__main__":
    main()
