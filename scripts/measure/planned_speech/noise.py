"""The unvoiced part of a clip, fitted to two panels at once, one unvoiced stretch at a time.

RIGHT   a key cluster under noise on its pitch (six measured kinds), through its three resonators
        at RESONANCE INT 1.0 or bypassed at INT 0: bursts and frication.
CENTER  the next voiced stretch's own key held early under noise on its pitch, through CENTER's
        resonators at RESONANCE INT 1.0: aspiration on the formants the vowel will use. When the
        voice starts, the noise switch turns off on the held key (measured: the switch acts within
        10 ms and makes no new attack).

Each frame's target is its own sixth-octave band spectrum from 250 Hz up, read from 12 ms of the
clip and smoothed over neither bands nor frames, so a burst one frame long keeps its shape beside
the aspiration after it. The eight controls of every frame in a stretch (three band knobs and a
level per panel) are fitted together with a cost on how far a band moves in 10 ms, and CENTER's
bands are tied to where the voiced fit puts them in the voiced frame next to the stretch, so the
bands do not jump when the voice starts.

A band the fit puts over the clip counts `over_w` times a band it leaves under. So the fit would
sooner leave a band short than fill one the clip keeps quiet.
"""
import itertools
from dataclasses import dataclass

import numpy as np
from scipy.optimize import least_squares
from scipy.sparse import lil_matrix

from . import laws
from .analysis import HOP_S, UNVOICED, VOICED, runs
from .laws import CENTER_BANK, GRID, RIGHT, RIGHT_BANK, center_noise_src

BANDS = len(GRID)
# Three points across each band, where a bank's gain is read and averaged.
_ACROSS_BAND = 2 ** (np.array([-1, 0, 1]) / 18.0)
_POINTS_HZ = (GRID[:, None] * _ACROSS_BAND[None, :]).ravel()
# One row of the fit, per frame: RIGHT's knobs 1 to 3, RIGHT's level, CENTER's knobs 1 to 3,
# CENTER's level.
CONTROLS = 8
DEFAULT = dict(
    mu=2.0,             # cost of moving a band, per octave it moves in 10 ms
    mu_anchor=2.0,      # pull of CENTER's bands toward the voiced fit's beside the stretch, per octave apart
    over_w=2.5,         # a band the fit puts over the clip counts this many times a band it leaves under
    r_lo=420.0,         # lowest centre of a RIGHT band, Hz
    r_hi=9000.0,        # highest centre of a RIGHT band, Hz
    c_lo=300.0,         # lowest centre of a CENTER band, Hz
    c_hi=6000.0,        # highest centre of a CENTER band, Hz
    layer_cost=0.25,    # dB added to the error of a fit that uses both panels
    top=2,              # how many of the choices made on the average spectrum are fitted frame by frame
    key_default=55,     # the key CENTER holds under noise when no voiced stretch is beside the stretch
    split=3,            # the most frames a burst cut off the front of a stretch may have, 0 to never cut
    split_gain=0.15,    # the share of the cost a cut must save before it is made
)
# How far under a frame's strongest band its target and the fit are floored, dB.
FLOOR_DB = 30.0
# A band centred over TOP_BANDS_HZ counts TOP_BANDS_WEIGHT of what any other band counts.
TOP_BANDS_HZ = 9000.0
TOP_BANDS_WEIGHT = 0.7
_BAND_WEIGHT = np.where(GRID > TOP_BANDS_HZ, TOP_BANDS_WEIGHT, 1.0)


@dataclass(eq=False)
class StretchFit:
    """One unvoiced stretch, or one piece of it, as fitted."""

    controls: np.ndarray    # (frames, CONTROLS)
    error: float            # weighted rms error in dB, with the cost of a second panel added
    kind: str               # RIGHT's noise kind, or None when RIGHT is silent
    shape: str              # "bank": RIGHT through its resonators; "flat": RIGHT bypassed
    use_center: bool


@dataclass(eq=False)
class NoiseFit:
    """The noise fit of a clip, one row a frame; nan, None, False or 0 where a panel makes no
    noise. Knobs are as their 7-bit values will land. Levels are dB against the law's level at
    mixer value 40."""

    right_knobs: np.ndarray       # (frames, 3), nan too where RIGHT is bypassed
    right_level_db: np.ndarray
    center_knobs: np.ndarray      # (frames, 3)
    center_level_db: np.ndarray
    center_key: np.ndarray        # the key CENTER holds under noise
    right_on: np.ndarray          # bool
    center_on: np.ndarray         # bool
    model_db: np.ndarray          # (frames, BANDS) what the laws predict of the noise, -200 where none
    right_model_db: np.ndarray
    center_model_db: np.ndarray
    target_db: np.ndarray         # (frames, BANDS) the clip's band levels
    error_db: np.ndarray
    kind: list                    # RIGHT's noise kind
    shape: list                   # "bank" or "flat"
    splits: list                  # (first frame, end frame, where the stretch was cut) per stretch
    settings: dict                # the settings the fit ran with


def band_hz(bank, knobs):
    """Centres of a bank's three bands, Hz, for (frames, 3) knob positions."""
    return np.column_stack([
        10 ** (bank.poly[band][0] + bank.poly[band][1] * knobs[:, band] + bank.poly[band][2] * knobs[:, band] ** 2)
        for band in range(3)])


def bank_db(bank, knobs):
    """Band-averaged power gain of a bank at RESONANCE INT 1.0 against the same panel at INT 0,
    dB: (frames, 3) knobs to (frames, BANDS).

    RIGHT's bands are wider at the bottom: Q 3.4 at 405 Hz, 4.8 from 920 Hz up. CENTER's are 4.7.
    """
    centre = band_hz(bank, knobs)
    if bank.panel == RIGHT:
        q = np.clip(3.4 + 1.4 * np.log(centre / 405.0) / np.log(921.0 / 405.0), 3.0, 4.8)
    else:
        q = np.full_like(centre, 4.7)
    w = _POINTS_HZ[None, None, :] / centre[:, :, None]
    gain = bank.dry + np.sum(bank.wet * (1j * w / q[:, :, None]) / (1 - w * w + 1j * w / q[:, :, None]), axis=1)
    return 10 * np.log10((np.abs(gain) ** 2).reshape(len(knobs), BANDS, 3).mean(axis=2) + 1e-12)


def targets(x, sr, frames):
    """Band levels of every frame of a clip, dB, from 12 ms centred on the frame's start."""
    hop = int(HOP_S * sr)
    width = int(0.012 * sr)
    padded = np.concatenate([np.zeros(width // 2), x, np.zeros(width + hop)])
    return np.array([laws.band_levels(padded[i * hop:i * hop + width], sr, nfft=2048) for i in range(frames)])


def model(controls, right_source, shape, center_source):
    """What the laws predict, dB by band: both panels together, RIGHT alone, CENTER alone.

    A source of None leaves that panel out. `shape` is RIGHT's: "bank" or "flat".
    """
    right = np.full((len(controls), BANDS), -300.0)
    center = np.full((len(controls), BANDS), -300.0)
    if right_source is not None:
        bank = bank_db(RIGHT_BANK, controls[:, 0:3]) if shape == "bank" else 0.0
        right = right_source[None, :] + controls[:, 3:4] + bank
    if center_source is not None:
        center = center_source[None, :] + controls[:, 7:8] + bank_db(CENTER_BANK, controls[:, 4:7])
    return 10 * np.log10(10 ** (right / 10) + 10 ** (center / 10) + 1e-30), right, center


def _peaks(need_db, low, high, count=3, apart=0.45, default=(700.0, 1800.0, 3000.0)):
    """The `count` band centres within `low` to `high` Hz that most need lifting, more than
    `apart` octaves from each other, sorted. Short of that many, defaults fill in."""
    out = []
    for band in np.argsort(-need_db):
        if low <= GRID[band] <= high and all(abs(np.log2(GRID[band] / other)) > apart for other in out):
            out.append(float(GRID[band]))
        if len(out) == count:
            break
    for hz in default:
        if len(out) < count and low <= hz <= high:
            out.append(hz)
    while len(out) < count:
        out.append(float(np.sqrt(low * high)))
    return sorted(out)


def _miss(model_db, floor, floored, over_w):
    """dB by which a model misses a floored target, band by band, with a band over the target
    counted `over_w` times."""
    miss = np.maximum(model_db, floor) - floored
    return np.where(miss > 0, miss * over_w, miss)


def _solve(target, right_source, shape, center_source, start, low, high, weight, motion_cost, anchors, over_w,
           max_nfev=80):
    """Fit the controls of some frames to their band levels.

    target: (frames, BANDS). start: (frames, CONTROLS); controls of a panel that is left out, and
    RIGHT's knobs when it is bypassed, stay as they start. anchors: (frame, CENTER knobs, weight)
    ties that hold CENTER's bands near the voiced fit's. Returns the controls and the weighted rms
    error in dB.
    """
    frames = len(target)
    peak = target.max(axis=1, keepdims=True)
    floor = peak - FLOOR_DB
    floored = np.maximum(target, floor)
    free = np.ones(CONTROLS, bool)
    if right_source is None:
        free[0:4] = False
    elif shape != "bank":
        free[0:3] = False
    if center_source is None:
        free[4:8] = False
    free_at = np.where(free)[0]
    unknowns = len(free_at)
    right_moves = right_source is not None and shape == "bank"
    center_moves = center_source is not None

    def unpack(flat):
        """The solver's unknowns put back among the controls that stay where they started."""
        controls = start.copy()
        controls[:, free_at] = flat.reshape(frames, unknowns)
        return controls

    def residuals(flat):
        """What the solver squares: the weighted miss, then each cost on motion and each tie."""
        controls = unpack(flat)
        both, _, _ = model(controls, right_source, shape, center_source)
        r = [(_miss(both, floor, floored, over_w) * weight).ravel()]
        if frames > 1:
            if right_moves:
                r.append((np.diff(np.log2(band_hz(RIGHT_BANK, controls[:, 0:3])), axis=0) * motion_cost).ravel())
            if center_moves:
                r.append((np.diff(np.log2(band_hz(CENTER_BANK, controls[:, 4:7])), axis=0) * motion_cost).ravel())
        if center_moves:
            for frame, knobs, tie in anchors:
                here = np.log2(band_hz(CENTER_BANK, controls[frame:frame + 1, 4:7])[0])
                r.append((here - np.log2(band_hz(CENTER_BANK, knobs[None, :])[0])) * tie)
        return np.concatenate(r)

    flat_start = np.clip(start[:, free_at], low[free_at] + 1e-6, high[free_at] - 1e-6).ravel()
    pattern = lil_matrix((len(residuals(flat_start)), frames * unknowns), dtype=int)
    for i in range(frames):
        pattern[i * BANDS:(i + 1) * BANDS, i * unknowns:(i + 1) * unknowns] = 1
    row = frames * BANDS
    for group in ((0, 1, 2) if right_moves else (), (4, 5, 6) if center_moves else ()):
        if not group or frames < 2:
            continue
        columns = [int(np.where(free_at == control)[0][0]) for control in group]
        for i in range(frames - 1):
            for column in columns:
                pattern[row, i * unknowns + column] = 1
                pattern[row, (i + 1) * unknowns + column] = 1
                row += 1
    if center_moves:
        columns = [int(np.where(free_at == control)[0][0]) for control in (4, 5, 6)]
        for frame, _, _ in anchors:
            for column in columns:
                pattern[row, frame * unknowns + column] = 1
                row += 1
    scale = np.array([0.05, 0.05, 0.05, 3.0, 0.05, 0.05, 0.05, 3.0])[free_at]
    bounds = (np.tile(low[free_at], frames), np.tile(high[free_at], frames))
    if frames * unknowns <= 2:
        # With one or two unknowns the sparse solver has too little to work on.
        solved = least_squares(residuals, flat_start, bounds=bounds, method="trf", x_scale=np.tile(scale, frames),
                               max_nfev=max_nfev)
    else:
        solved = least_squares(residuals, flat_start, jac_sparsity=pattern, bounds=bounds, method="trf",
                               tr_solver="lsmr", x_scale=np.tile(scale, frames), max_nfev=max_nfev)
    controls = unpack(solved.x)
    both, _, _ = model(controls, right_source, shape, center_source)
    error = float(np.sqrt(np.sum((_miss(both, floor, floored, over_w) * weight) ** 2) / np.sum(weight ** 2)))
    return controls, error


def _frame_weight(total_db):
    """How much each frame of a stretch counts, by its level: 1 within 10 dB of the stretch's
    loudest frame, falling to 0.35 at 23 dB under it."""
    return np.clip((total_db - (total_db.max() - 30.0)) / 20.0, 0.35, 1.0)


def _sources_of(piece, sources, key):
    """The measured source of each panel a fitted piece uses, None for a panel it leaves out."""
    right_source = sources[piece.kind] if piece.kind is not None else None
    center_source = center_noise_src(key) if piece.use_center else None
    return right_source, center_source


def cost_of(target, pieces, sources, key, cfg):
    """One yardstick for a stretch made in one piece or in several.

    Each frame's own band levels, floored FLOOR_DB under its peak and weighted as the fit weights
    them, against the model with each frame put at its own power. pieces: (first frame, end
    frame, StretchFit).
    """
    total = 10 * np.log10(np.sum(10 ** (target / 10), axis=1))
    weight = _frame_weight(total)[:, None] * _BAND_WEIGHT[None, :]
    floor = target.max(axis=1, keepdims=True) - FLOOR_DB
    floored = np.maximum(target, floor)
    cost = 0.0
    for a, b, piece in pieces:
        right_source, center_source = _sources_of(piece, sources, key)
        both, _, _ = model(piece.controls, right_source, piece.shape, center_source)
        lift = total[a:b] - 10 * np.log10(np.sum(10 ** (both / 10), axis=1) + 1e-20)
        miss = _miss(both + lift[:, None], floor[a:b], floored[a:b], cfg["over_w"])
        cost += float(np.sum((miss * weight[a:b]) ** 2))
    return cost / float(np.sum(weight ** 2))


def fit_stretch(target, key, before, after, sources, cfg, right_top, center_top):
    """Fit one unvoiced stretch, or one piece of one.

    target: (frames, BANDS) the stretch's band levels. key: the key CENTER holds under noise, or
    None to leave CENTER out and fit RIGHT alone. before, after: CENTER's knobs in the voiced
    frame just before and just after the stretch, or None. right_top, center_top: the most each
    level may ask. The kind, the shape and whether CENTER joins in are chosen on the stretch's
    average spectrum first, and the best `top` choices are then fitted frame by frame.
    """
    frames = len(target)
    total = 10 * np.log10(np.sum(10 ** (target / 10), axis=1))
    frame_weight = _frame_weight(total)
    mean_power = np.sum(10 ** (target / 10) * (frame_weight ** 2)[:, None], axis=0) / np.sum(frame_weight ** 2)
    average = 10 * np.log10(mean_power + 1e-20)[None, :]
    weight = frame_weight[:, None] * _BAND_WEIGHT[None, :]
    average_weight = _BAND_WEIGHT[None, :]
    low = np.array([RIGHT_BANK.knob(band, cfg["r_lo"]) for band in range(3)] + [-90.0]
                   + [CENTER_BANK.knob(band, cfg["c_lo"]) for band in range(3)] + [-90.0])
    high = np.array([RIGHT_BANK.knob(band, cfg["r_hi"]) for band in range(3)] + [right_top]
                    + [CENTER_BANK.knob(band, cfg["c_hi"]) for band in range(3)] + [center_top])
    center_source = center_noise_src(key) if key is not None else None
    anchor = after if after is not None else before
    floored_average = np.maximum(average[0], average[0].max() - FLOOR_DB)

    def start(right_source, shape, with_center, right_from=None):
        """Where the fit of the average spectrum starts: RIGHT's bands on the places that most
        need lifting, or as `right_from` has them, and CENTER's on what RIGHT leaves over."""
        controls = np.zeros((1, CONTROLS))
        controls[0, 3] = -90.0
        controls[0, 7] = -90.0
        controls[0, 0:3] = [RIGHT_BANK.knob(band, hz) for band, hz in enumerate((1500.0, 3000.0, 5500.0))]
        if anchor is not None:
            controls[0, 4:7] = anchor
        else:
            controls[0, 4:7] = [CENTER_BANK.knob(band, hz) for band, hz in enumerate((700.0, 1800.0, 2800.0))]
        left_over = average[0].copy()
        if right_source is not None:
            if shape == "bank":
                places = _peaks(average[0] - right_source, cfg["r_lo"] * 1.2, cfg["r_hi"] * 0.95)
                controls[0, 0:3] = [RIGHT_BANK.knob(band, hz) for band, hz in enumerate(places)]
                bank = bank_db(RIGHT_BANK, controls[:, 0:3])[0]
                controls[0, 3] = float(np.mean(floored_average - right_source - bank))
            else:
                controls[0, 3] = float(np.mean(floored_average - right_source))
            if right_from is not None:
                controls[0, 0:4] = right_from[0, 0:4]
            right = model(controls, right_source, shape, None)[0][0]
            left_over = 10 * np.log10(np.maximum(10 ** (average[0] / 10) - 10 ** (right / 10),
                                                 10 ** ((average[0].max() - 40) / 10)))
        if with_center:
            places = _peaks(left_over if right_source is not None else average[0], 800.0,
                            min(cfg["c_hi"] * 0.95, 4800.0), apart=0.3)
            if anchor is not None:
                # Each band takes the peak nearest where the voiced fit has that band.
                anchor_octaves = np.log2(band_hz(CENTER_BANK, np.asarray(anchor, float)[None, :])[0])
                places = list(min(itertools.permutations(places),
                                  key=lambda order: float(np.sum(np.abs(np.log2(order) - anchor_octaves)))))
            controls[0, 4:7] = [CENTER_BANK.knob(band, hz) for band, hz in enumerate(places)]
            bank = bank_db(CENTER_BANK, controls[:, 4:7])[0]
            if right_source is not None:
                level = np.max(left_over - center_source - bank) - 3.0
            else:
                level = np.mean(floored_average - center_source - bank)
            controls[0, 7] = float(np.clip(level, -80.0, center_top - 1.0))
        return np.clip(controls, low + 1e-6, high - 1e-6)

    def solve_average(right_source, shape, source_center, start_at, max_nfev):
        """Fit one frame, the stretch's average spectrum, with no cost on motion and no ties."""
        return _solve(average, right_source, shape, source_center, start_at, low, high, average_weight, 0.0, [],
                      cfg["over_w"], max_nfev=max_nfev)

    right_alone = []
    for kind, right_source in sources.items():
        for shape in ("bank", "flat"):
            controls, error = solve_average(right_source, shape, None, start(right_source, shape, False), 50)
            right_alone.append((error, kind, shape, controls))
    right_alone.sort(key=lambda choice: choice[0])
    # (score, kind, shape, whether CENTER joins in, controls on the average spectrum)
    choices = [(error, kind, shape, False, controls) for error, kind, shape, controls in right_alone[:3]]
    if center_source is not None:
        for _, kind, shape, controls in right_alone[:4]:
            right_source = sources[kind]
            layered, error = solve_average(right_source, shape, center_source,
                                           start(right_source, shape, True, right_from=controls), 60)
            choices.append((error + cfg["layer_cost"], kind, shape, True, layered))
        alone, error = solve_average(None, "bank", center_source, start(None, "bank", True), 60)
        choices.append((error, None, "bank", True, alone))
    choices.sort(key=lambda choice: choice[0])
    anchors = []
    if before is not None:
        anchors.append((0, np.asarray(before, float), cfg["mu_anchor"]))
    if after is not None:
        anchors.append((frames - 1, np.asarray(after, float), cfg["mu_anchor"]))
    best = None
    for _, kind, shape, use_center, on_average in choices[:cfg["top"]]:
        right_source = sources[kind] if kind is not None else None
        source_center = center_source if use_center else None
        start_at = np.repeat(on_average, frames, axis=0)
        both, _, _ = model(start_at, right_source, shape, source_center)
        # Every frame starts at its own power.
        lift = total - 10 * np.log10(np.sum(10 ** (both / 10), axis=1))
        start_at[:, 3] += lift
        start_at[:, 7] += lift
        start_at = np.clip(start_at, low + 1e-6, high - 1e-6)
        controls, error = _solve(target, right_source, shape, source_center, start_at, low, high, weight, cfg["mu"],
                                 anchors if use_center else [], cfg["over_w"], max_nfev=70)
        error += cfg["layer_cost"] if (use_center and kind is not None) else 0.0
        if best is None or error < best.error:
            best = StretchFit(controls=controls, error=error, kind=kind, shape=shape, use_center=use_center)
    return best


def level_top(gain_db):
    """The most a level may ask, dB against the law's level at mixer value 40: mixer value 90
    under the plan's common gain."""
    return laws.vol_db(90) - laws.vol_db(laws.REF_CC) - gain_db


def fit(target, classes, voiced_fit, gain_db, sources, tail=1, **over):
    """Fit every unvoiced stretch of a clip.

    target: (frames, BANDS) from targets(). classes: SILENT, VOICED or UNVOICED per frame.
    voiced_fit: the VoicedFit, for its keys and CENTER knobs, or None. gain_db: the plan's common
    gain, which bounds what a mixer volume can give. tail: how many frames RIGHT may run on into
    a voiced stretch. over: settings that replace those of DEFAULT.
    """
    cfg = dict(DEFAULT)
    cfg.update(over)
    frames = len(classes)
    top = level_top(gain_db)
    right_knobs = np.full((frames, 3), np.nan)
    right_level = np.full(frames, np.nan)
    center_knobs = np.full((frames, 3), np.nan)
    center_level = np.full(frames, np.nan)
    model_db = np.full((frames, BANDS), -200.0)
    right_model = np.full((frames, BANDS), -200.0)
    center_model = np.full((frames, BANDS), -200.0)
    error = np.full(frames, np.nan)
    kind = [None] * frames
    shape = [None] * frames
    right_on = np.zeros(frames, bool)
    center_on = np.zeros(frames, bool)
    center_key = np.zeros(frames, int)
    splits = []

    def voiced_knobs(frame):
        """CENTER's knobs in a voiced frame beside a stretch, or None when there is no such frame."""
        if voiced_fit is None or not 0 <= frame < frames or classes[frame] != VOICED:
            return None
        knobs = voiced_fit.center_knobs[frame]
        return knobs if np.all(np.isfinite(knobs)) else None

    for a, b in runs(classes == UNVOICED):
        after = voiced_knobs(b)
        before = voiced_knobs(a - 1)
        if after is not None:
            key = int(voiced_fit.keys[b])
        elif before is not None:
            key = int(voiced_fit.keys[a - 1])
        else:
            key = cfg["key_default"]
        whole = fit_stretch(target[a:b], key, before, after, sources, cfg, top, top)
        pieces = [(0, b - a, whole)]
        if cfg["split"] and b - a >= 3:
            # A stop is two shapes, its burst and its aspiration. Cut the stretch in two where
            # that fits better by more than split_gain of the cost.
            best = cost_of(target[a:b], pieces, sources, key, cfg) * (1.0 - cfg["split_gain"])
            for cut in range(1, min(cfg["split"], b - a - 2) + 1):
                burst = fit_stretch(target[a:a + cut], key, before, None, sources, cfg, top, top)
                rest = fit_stretch(target[a + cut:b], key, None, after, sources, cfg, top, top)
                two = [(0, cut, burst), (cut, b - a, rest)]
                cost = cost_of(target[a:b], two, sources, key, cfg)
                if cost < best:
                    best = cost
                    pieces = two
        splits.append((a, b, [piece[0] for piece in pieces][1:]))
        for piece_from, piece_to, piece in pieces:
            first = a + piece_from
            end = a + piece_to
            controls = piece.controls.copy()
            # The knobs as their 7-bit values will land.
            for j in (0, 1, 2, 4, 5, 6):
                controls[:, j] = np.round(controls[:, j] * 127.0) / 127.0
            right_source, center_source = _sources_of(piece, sources, key)
            both, right, center = model(controls, right_source, piece.shape, center_source)
            # Each frame is put at its own measured power, as far as the mixer can give it.
            wanted = 10 * np.log10(np.sum(10 ** (target[first:end] / 10), axis=1) + 1e-20)
            lift = wanted - 10 * np.log10(np.sum(10 ** (both / 10), axis=1) + 1e-20)
            if right_source is not None:
                controls[:, 3] = np.minimum(controls[:, 3] + lift, top)
            if center_source is not None:
                controls[:, 7] = np.minimum(controls[:, 7] + lift, top)
            both, right, center = model(controls, right_source, piece.shape, center_source)
            for i in range(first, end):
                k = i - first
                if right_source is not None:
                    right_knobs[i] = controls[k, 0:3] if piece.shape == "bank" else np.nan
                    right_level[i] = controls[k, 3]
                    kind[i] = piece.kind
                    shape[i] = piece.shape
                    right_on[i] = True
                    right_model[i] = right[k]
                if center_source is not None:
                    center_knobs[i] = controls[k, 4:7]
                    center_level[i] = controls[k, 7]
                    center_on[i] = True
                    center_key[i] = key
                    center_model[i] = center[k]
                model_db[i] = both[k]
                error[i] = piece.error
        last = pieces[-1][2]
        if last.kind is not None and b - a >= 2:
            # RIGHT runs on into the voice, falling 4 dB a frame: the voice starts while the
            # burst is still sounding.
            for j in range(tail):
                i = b + j
                if not (i < frames and classes[i] == VOICED):
                    break
                right_knobs[i] = right_knobs[b - 1]
                right_level[i] = right_level[b - 1] - 4.0 * (j + 1)
                kind[i] = last.kind
                shape[i] = last.shape
                right_on[i] = True
                right_model[i] = right[-1] - 4.0 * (j + 1)
                model_db[i] = right_model[i]
                error[i] = last.error
    return NoiseFit(right_knobs=right_knobs, right_level_db=right_level, center_knobs=center_knobs,
                    center_level_db=center_level, center_key=center_key, right_on=right_on, center_on=center_on,
                    model_db=model_db, right_model_db=right_model, center_model_db=center_model, target_db=target,
                    error_db=error, kind=kind, shape=shape, splits=splits, settings=cfg)
