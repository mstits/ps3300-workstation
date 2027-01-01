"""The voiced part of a clip, fitted to two panels that hold one sawtooth key each.

LEFT    the voice source and the first formant: its three resonators (each 9 dB over its dry path
        at the RESONANCE INT the player keeps, which is never written; 21 dB when all three sit
        together), its low-pass corner and its mixer level.
CENTER  the upper formants: the same key and pitch, three resonators at RESONANCE INT 1.0, its
        low-pass corner and its mixer level.

The ten controls of every frame in a voiced stretch are fitted together against the voice's
harmonics, with a cost on how far a resonator or a corner moves in 10 ms, so a band glides where a
frame-by-frame fit would jump across the spectrum.
"""
from dataclasses import dataclass

import numpy as np
from scipy.optimize import least_squares
from scipy.sparse import lil_matrix

from . import laws, midi
from .analysis import VOICED, harmonic_amps, runs
from .laws import CENTER, LEFT

# How many harmonics of a frame are read, and the highest frequency the fit aims at.
HARMONICS = 60
FIT_TOP_HZ = 5500.0
# One row of the fit, per frame: LEFT's knobs 1 to 3, CENTER's knobs 1 to 3, CENTER's level,
# LEFT's level, log10 of CENTER's corner, log10 of LEFT's corner.
CONTROLS = 10
DEFAULT = dict(
    floor_db=50.0,      # the target and the fit are floored this far under a frame's strongest harmonic, dB
    mu_band=10.0,       # cost of moving a band, per octave it moves in 10 ms; quiet frames pay down to a quarter
    mu_corner=5.0,      # cost of moving a low-pass corner, per octave it moves in 10 ms
    periods=4.0,        # pitch periods in the window a frame's harmonics are read from
    starts=4,           # how many of the four starting points are fitted, the best one kept
    left_lo=150.0,      # lowest centre of a LEFT band, Hz
    left_hi=9000.0,     # highest centre of a LEFT band, Hz
    center_lo=250.0,    # lowest centre of a CENTER band, Hz
    center_hi=4800.0,   # highest centre of a CENTER band, Hz
)

_LOG2_10 = np.log2(10.0)


@dataclass(eq=False)
class VoicedFit:
    """The voiced fit of a clip, one row a frame; nan (keys: 0) where a frame is not in a
    voiced stretch. The controls are as their 7-bit values will land."""

    controls: np.ndarray            # (frames, CONTROLS)
    left_knobs: np.ndarray          # (frames, 3) LEFT's resonator knobs
    center_knobs: np.ndarray        # (frames, 3) CENTER's resonator knobs
    center_level_db: np.ndarray     # dB against the law's level at mixer value 40
    left_level_db: np.ndarray
    center_corner_hz: np.ndarray    # -6 dB corner of CENTER's low-pass
    left_corner_hz: np.ndarray
    error_db: np.ndarray            # weighted rms error of the fit before the 7-bit rounding
    center_partials_db: np.ndarray  # (frames, HARMONICS) what the laws predict of CENTER, -200 where none
    left_partials_db: np.ndarray
    harmonics_db: np.ndarray        # (frames, HARMONICS) the voice's harmonics, the target
    keys: np.ndarray                # the key each frame's stretch holds on both panels


def left_hz(knob):
    """Centre of a LEFT band, Hz, at this knob position."""
    c0, c1, c2 = laws.LEFT_BANK["poly"]
    return 10 ** (c0 + c1 * knob + c2 * knob * knob)


def left_knob(hz):
    """Knob position that puts a LEFT band's centre at `hz`."""
    return laws.bisect(left_hz, hz)


def center_hz(band, knob):
    """Centre of one CENTER band, Hz, at this knob position."""
    c0, c1, c2 = laws.CENTER_BANK.poly[band]
    return 10 ** (c0 + c1 * knob + c2 * knob * knob)


def center_knob(band, hz):
    """Knob position that puts one CENTER band's centre at `hz`."""
    return laws.bisect(lambda knob: center_hz(band, knob), hz)


def _band_pass(freqs, centre, q):
    """Complex gain of one resonator."""
    w = freqs / centre
    return (1j * w / q) / (1 - w * w + 1j * w / q)


def left_db(freqs, knob_1, knob_2, knob_3):
    """LEFT's three bands at the player's RESONANCE INT, dB against LEFT's dry path."""
    bank = laws.LEFT_BANK
    gain = 1 + 0j
    for knob in (knob_1, knob_2, knob_3):
        centre = left_hz(knob)
        q = np.clip(bank["q0"] + bank["q1"] * np.log2(centre / 500.0), 2.5, 8.0)
        gain = gain + bank["ratio"] * _band_pass(freqs, centre, q)
    return 20 * np.log10(np.abs(gain) + 1e-9)


def center_db(freqs, knob_1, knob_2, knob_3):
    """CENTER's three bands at RESONANCE INT 1.0, dB against CENTER at INT 0."""
    bank = laws.CENTER_BANK
    gain = bank.dry + 0j
    for band, knob in enumerate((knob_1, knob_2, knob_3)):
        gain = gain + bank.wet * _band_pass(freqs, center_hz(band, knob), 4.7)
    return 20 * np.log10(np.abs(gain) + 1e-9)


def source_db(freqs, harmonic):
    """A sawtooth key's partials on CENTER at INT 0, low-pass open, mixer value 40 (dBFS)."""
    return np.interp(np.log(freqs), laws.SAW_LOG_HZ, laws.SAW_PATH_DB) - 20 * np.log10(harmonic)


def _low_pass(freqs, log_corner):
    """Attenuation of a panel's low-pass, dB, with its corner given as the fit holds it: log10 of Hz."""
    return laws.lp_db(freqs, 10 ** log_corner)


def partials(controls, freqs, harmonic):
    """What the laws predict of each panel, dB per partial: (CENTER, LEFT).

    controls: (frames, CONTROLS). freqs: (frames, partials) Hz. harmonic: (1, partials) numbers.
    """
    left_1, left_2, left_3, center_1, center_2, center_3, center_level, left_level, center_corner, left_corner = [
        controls[:, j:j + 1] for j in range(CONTROLS)]
    source = source_db(freqs, harmonic)
    left = (source + laws.LEFT_DRY_DB + left_db(freqs, left_1, left_2, left_3) + _low_pass(freqs, left_corner)
            + left_level)
    center = (source + center_db(freqs, center_1, center_2, center_3) + _low_pass(freqs, center_corner)
              + center_level)
    return center, left


def _filled(track, low, high, default):
    """A formant track with its gaps drawn straight across and held within `low` to `high`; a
    track with nothing in it becomes `default` throughout."""
    track = np.array(track, float)
    known = np.isfinite(track)
    if not known.any():
        return np.full(len(track), default)
    track = np.interp(np.arange(len(track)), np.where(known)[0], track[known])
    return np.clip(track, low, high)


def _weights(freqs, f0, have):
    """How much each harmonic the frame has counts: by ear band and not by harmonic. Where
    several harmonics share one band of the ear they share its weight."""
    ear_band_hz = 24.7 * (4.37 * freqs / 1000.0 + 1.0)
    return np.sqrt(np.minimum(1.0, f0[:, None] / ear_band_hz)) * have


def _sparsity(frames, count):
    """Which residuals depend on which unknowns: a frame's partials on that frame's ten controls,
    and each motion cost on the same control in two neighbouring frames."""
    pattern = lil_matrix((frames * count + (frames - 1) * 8, frames * CONTROLS), dtype=int)
    for i in range(frames):
        pattern[i * count:(i + 1) * count, i * CONTROLS:(i + 1) * CONTROLS] = 1
    bands_at = frames * count
    corners_at = bands_at + (frames - 1) * 6
    for i in range(frames - 1):
        for j in range(6):
            pattern[bands_at + i * 6 + j, i * CONTROLS + j] = 1
            pattern[bands_at + i * 6 + j, (i + 1) * CONTROLS + j] = 1
        for j in range(2):
            pattern[corners_at + i * 2 + j, i * CONTROLS + 8 + j] = 1
            pattern[corners_at + i * 2 + j, (i + 1) * CONTROLS + 8 + j] = 1
    return pattern


def fit_run(target_db, f0, formants, cfg):
    """Fit one voiced stretch.

    target_db: (frames, HARMONICS) harmonic amplitudes in dB. f0: (frames,) Hz. formants:
    (frames, 3) Hz from the tracker, used only to start the fit. Returns the controls, (frames,
    CONTROLS), and the weighted rms error of each frame in dB.
    """
    frames = len(f0)
    count = int(min(HARMONICS, np.floor(FIT_TOP_HZ / f0.min())))
    harmonic = np.arange(1, count + 1)[None, :]
    freqs = harmonic * f0[:, None]
    have = (freqs <= FIT_TOP_HZ) & (target_db[:, :count] > -110)
    raw = np.where(have, target_db[:, :count], -200.0)
    peak = raw.max(axis=1, keepdims=True)
    floor = peak - cfg["floor_db"]
    target = np.maximum(raw, floor)
    weight = _weights(freqs, f0, have)
    # A quiet frame may move its bands more freely.
    loud = np.clip((peak[:, 0] - (peak.max() - 30.0)) / 30.0, 0.25, 1.0)
    band_cost = cfg["mu_band"] * np.sqrt(loud[:-1] * loud[1:])
    left_low = left_knob(cfg["left_lo"])
    left_high = left_knob(cfg["left_hi"])
    center_low = [center_knob(band, cfg["center_lo"]) for band in range(3)]
    center_high = [center_knob(band, cfg["center_hi"]) for band in range(3)]
    # LEFT's corner never comes under 1.15 times the pitch, so the fundamental always passes.
    left_corner_low = np.log10(np.maximum(1.15 * f0, 180.0))
    low = np.tile(np.array([left_low] * 3 + center_low + [-90.0, -90.0, np.log10(700.0), 0.0]), (frames, 1))
    low[:, 9] = left_corner_low
    high = np.tile(np.array([left_high] * 3 + center_high + [60.0, 60.0, np.log10(6000.0), np.log10(3000.0)]),
                   (frames, 1))

    def miss(controls):
        """Weighted dB by which the two panels together miss each harmonic."""
        center, left = partials(controls, freqs, harmonic)
        both = 10 * np.log10(10 ** (center / 10) + 10 ** (left / 10) + 1e-20)
        return (np.maximum(both, floor) - target) * weight

    def residuals(flat):
        """What the solver squares: the miss, then the cost of moving a band or a corner between
        neighbouring frames."""
        controls = flat.reshape(frames, CONTROLS)
        r = [miss(controls).ravel()]
        if frames > 1:
            octaves = np.column_stack([np.log2(left_hz(controls[:, band])) for band in range(3)]
                                      + [np.log2(center_hz(band, controls[:, 3 + band])) for band in range(3)])
            r.append((np.diff(octaves, axis=0) * band_cost[:, None]).ravel())
            r.append((np.diff(controls[:, 8:10], axis=0) * _LOG2_10 * cfg["mu_corner"]).ravel())
        return np.concatenate(r)

    f1 = _filled(formants[:, 0], 220.0, 1100.0, 500.0)
    f2 = _filled(formants[:, 1], 750.0, 2800.0, 1500.0)
    f3 = _filled(formants[:, 2], 1600.0, 3800.0, 2600.0)
    on_f1 = np.array([left_knob(hz) for hz in f1])
    parked = left_knob(7000.0)
    over_f3 = np.clip(f3 * 1.22, 3300.0, 4500.0)

    def start(kind):
        """One of four places to start from: how many of LEFT's bands sit on the first formant,
        and where CENTER's three go."""
        controls = np.zeros((frames, CONTROLS))
        left_on_f1 = (1, 2, 3, 1)[kind]
        controls[:, 0] = on_f1
        controls[:, 1] = on_f1 if left_on_f1 >= 2 else parked
        controls[:, 2] = on_f1 if left_on_f1 >= 3 else parked
        # The last start puts a CENTER band under the valley, where it cancels the skirts that
        # fill it.
        center_at = [(f2, f3, over_f3), (f2, f3, over_f3), (f2 * 0.94, f2 * 1.08, f3), (f1, f2, f3)][kind]
        for band in range(3):
            controls[:, 3 + band] = [
                center_knob(band, float(np.clip(hz, cfg["center_lo"] * 1.02, cfg["center_hi"] * 0.98)))
                for hz in center_at[band]]
        controls[:, 8] = np.log10(4000.0)
        controls[:, 9] = np.clip(np.log10(np.clip(1.5 * f1, 500.0, 2500.0)), left_corner_low + 0.01, None)
        center, left = partials(controls, freqs, harmonic)
        # Each level starts 2 dB under the most its panel's part of the target asks.
        left_gap = np.where((freqs < 1.25 * f1[:, None]) & have, target - left, -1e9).max(axis=1)
        center_gap = np.where((freqs > 0.8 * f2[:, None]) & (freqs < 4000.0) & have, target - center, -1e9).max(axis=1)
        controls[:, 7] = np.where(left_gap > -1e8, left_gap - 2.0, -40.0)
        controls[:, 6] = np.where(center_gap > -1e8, center_gap - 2.0, -40.0)
        return np.clip(controls, low + 1e-6, high - 1e-6)

    pattern = _sparsity(frames, count)
    # A step the solver takes as one unit: 0.05 of a knob, 3 dB of level, 0.1 of a corner's log10.
    scale = np.tile([0.05] * 6 + [3.0, 3.0, 0.1, 0.1], frames)
    best = None
    for kind in range(cfg["starts"]):
        solved = least_squares(residuals, start(kind).ravel(), jac_sparsity=pattern, bounds=(low.ravel(), high.ravel()),
                               method="trf", tr_solver="lsmr", x_scale=scale, max_nfev=150)
        if best is None or solved.cost < best.cost:
            best = solved
    controls = best.x.reshape(frames, CONTROLS)
    r = miss(controls)
    error = np.sqrt(np.sum(r ** 2, axis=1) / np.maximum(np.sum(weight ** 2, axis=1), 1e-9))
    return controls, error


def quantize_run(controls, key):
    """The fitted controls as their 7-bit values will land on the held `key`."""
    landed = controls.copy()
    for j in range(6):
        landed[:, j] = [midi.from_cc("reso_1", midi.to_cc("reso_1", float(knob))) for knob in controls[:, j]]
    for j, panel in ((8, CENTER), (9, LEFT)):
        for i in range(len(controls)):
            knob = laws.cutoff_knob(panel, float(10 ** controls[i, j]), key)
            knob = midi.from_cc("cutoff", midi.to_cc("cutoff", knob))
            landed[i, j] = np.log10(laws.cutoff_f6(panel, knob, key))
    return landed


def fit_voiced(x, sr, tracks, classes, cfg):
    """Fit every voiced stretch of a clip. Each stretch holds one key: the one whose 8' pitch is
    nearest the middle of the stretch's pitch range, within 48 to 84 (key 81 sounds 440 Hz)."""
    frames = tracks.frames
    f0 = tracks.f0
    voiced = classes == VOICED
    harmonics_db = harmonic_amps(x, sr, f0, voiced, HARMONICS, cfg["periods"])
    controls = np.full((frames, CONTROLS), np.nan)
    error = np.full(frames, np.nan)
    keys = np.zeros(frames, int)
    center_partials = np.full((frames, HARMONICS), -200.0)
    left_partials = np.full((frames, HARMONICS), -200.0)
    for a, b in runs(voiced & ~np.isnan(f0)):
        middle = np.sqrt(f0[a:b].max() * f0[a:b].min())
        key = int(np.clip(round(81 + 12 * np.log2(middle / 440.0)), 48, 84))
        fitted, fit_error = fit_run(harmonics_db[a:b], f0[a:b], tracks.formants[a:b], cfg)
        landed = quantize_run(fitted, key)
        controls[a:b] = landed
        error[a:b] = fit_error
        keys[a:b] = key
        harmonic = np.arange(1, HARMONICS + 1)[None, :]
        freqs = harmonic * f0[a:b, None]
        in_range = freqs < sr / 2 - 300
        center, left = partials(landed, np.where(in_range, freqs, 1000.0), harmonic)
        center_partials[a:b] = np.where(in_range, center, -200.0)
        left_partials[a:b] = np.where(in_range, left, -200.0)
    return VoicedFit(controls=controls, left_knobs=controls[:, 0:3], center_knobs=controls[:, 3:6],
                     center_level_db=controls[:, 6], left_level_db=controls[:, 7],
                     center_corner_hz=10 ** controls[:, 8], left_corner_hz=10 ** controls[:, 9], error_db=error,
                     center_partials_db=center_partials, left_partials_db=left_partials, harmonics_db=harmonics_db,
                     keys=keys)
