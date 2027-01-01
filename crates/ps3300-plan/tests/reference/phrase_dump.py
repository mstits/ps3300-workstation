"""Reference phrase files for the Rust port: what phrase.py makes of plans that are already fitted.

    python3 -B phrase_dump.py REPO OUT_DIR PLAN.npz [PLAN.npz ...]

PLAN.npz is an archive stage_dump.py wrote. Its arrays are put back into a plan and handed to
phrase.phrase(), so the phrase file can be compared apart from the fits. Each plan becomes
OUT_DIR/NAME.phrase.json.

The fixtures under tests/fixtures come from

    cd crates/ps3300-plan/tests/fixtures
    python3 -B ../reference/phrase_dump.py REPO . synthetic.npz hiss.npz
"""
import sys
from pathlib import Path
from types import SimpleNamespace

import numpy as np

repo = Path(sys.argv[1])
sys.path.insert(0, str(repo / "scripts" / "measure"))

from planned_speech import laws, phrase  # noqa: E402

SOURCES = list(laws.noise_sources())
SHAPES = [None, "bank", "flat"]


def words(name):
    """What a file says and what made it. The quotes and the accents are there to be written out."""
    return f'the clip "{name}", d\u00e9j\u00e0 vu', "tests/reference/phrase_dump.py, from a saved plan"


def plan_in(path):
    """The parts of a saved plan that phrase.py reads."""
    saved = np.load(path)
    controls = saved["v_controls"]
    voiced = SimpleNamespace(left_knobs=controls[:, 0:3], center_knobs=controls[:, 3:6],
                             center_corner_hz=10 ** controls[:, 8], left_corner_hz=10 ** controls[:, 9])
    noise = SimpleNamespace(right_on=saved["n_right_on"].astype(bool), right_knobs=saved["n_right_knobs"],
                            kind=[None if kind < 0 else SOURCES[kind] for kind in saved["n_kind"]],
                            shape=[SHAPES[shape] for shape in saved["n_shape"]],
                            center_on=saved["n_center_on"].astype(bool), center_knobs=saved["n_center_knobs"])
    return SimpleNamespace(name=path.stem, frames=int(saved["frames"]), classes=saved["classes"], f0=saved["f0"],
                           voiced=voiced, noise=noise, mixer={panel: saved[f"mixer{panel}"] for panel in laws.PANELS})


def main():
    if len(sys.argv) < 4:
        sys.exit(__doc__)
    out = Path(sys.argv[2])
    for path in map(Path, sys.argv[3:]):
        if path.name.startswith(("held-", "h2-", "h3-")):
            sys.exit("phrase_dump: a reserved clip is not read")
        file = phrase.phrase(plan_in(path), *words(path.stem))
        (out / f"{path.stem}{phrase.EXTENSION}").write_bytes(phrase.text(file).encode("utf-8"))
        print(f"{path.stem}: {len(file['frames']['class'])} frames, key {file['key']}, {len(file['noises'])} noises",
              file=sys.stderr)


main()
