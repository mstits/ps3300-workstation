"""Noise where the clip has noise, whatever the frame was classed as.

A frame is classed by the pitch tracker, which reads 40 ms at a time. So it goes on calling
frames voiced just after a voice stops and through a short closure, and a weak voice bar keeps a
fricative voiced. A frame classed voiced is planned as voice alone, and the noise in it would not
be played. Two rules put the noise back. Each looks only at a voiced frame whose high bands are
within `hiss_within_db` of the clip's loudest frame:

noise alone   when the frame's low band is not periodic at the pitch, or its level from
              `hiss_lo_hz` up stands well over its low band and is not clearly periodic either.
              The frame is classed UNVOICED before anything is fitted, and is fitted as any other
              noise frame.
overlay       when the clip stands well over what the voiced fit gives from `overlay_trig_hz` up.
              The frame stays voiced and RIGHT plays noise on top of the voice, at the level of
              what the voiced fit leaves over from `overlay_lo_hz` up. Next to a noise stretch
              the overlay keeps that stretch's noise kind and bands, so RIGHT's keys hold across
              the boundary. Alone inside a voice it gets its own fit of RIGHT.

The voiced fit aims at nothing above voiced.FIT_TOP_HZ. So a trigger from 5 kHz up starts an
overlay on hiss the fit never tried to make, and not on a vowel's formants.
"""
import numpy as np

from . import laws
from .analysis import UNVOICED, VOICED, runs
from .laws import GRID
from .noise import fit_stretch, level_top, model
from .voiced import HARMONICS

DEFAULT = dict(
    hiss_lo_hz=1500.0,          # the noise-alone rule reads a frame's hiss in the grid bands centred here or higher
    hiss_within_db=30.0,        # a rule looks at a frame whose high bands are within this of the clip's loudest frame
    alone_low_per=0.5,          # noise alone when the low band is less periodic than this
    alone_dom_db=6.0,           # or when the hiss stands this far over the low band
    alone_top_per=0.7,          # and the top band's envelope is less periodic than this
    overlay_lo_hz=3000.0,       # an overlay's noise is shaped and levelled in the bands centred here or higher
    overlay_trig_hz=5000.0,     # an overlay starts on the bands centred here or higher
    overlay_db=8.0,             # where the clip stands this far over the voiced fit
    overlay_min_run=2,          # a shorter run of overlay frames is dropped, unless RIGHT's noise is beside it
)


def level_db(levels, from_hz=0.0):
    """Each frame's level in the grid bands centred at `from_hz` or higher, dB, from (frames,
    bands) levels in dB."""
    return 10 * np.log10(np.sum(10 ** (levels[:, GRID >= from_hz] / 10), axis=1) + 1e-20)


def noise_alone(classes, low_db, target, periodic_low, periodic_top, cfg):
    """The voiced frames to plan as noise alone, as a mask over the frames.

    classes: SILENT, VOICED or UNVOICED per frame, before the rule. low_db: each frame's level
    from 80 to 900 Hz (Tracks.low). target: (frames, bands) the clip's band levels.
    periodic_low, periodic_top: from analysis.periodicity().
    """
    count = len(classes)
    top_db = level_db(target, cfg["hiss_lo_hz"])
    loud = (classes == VOICED) & (top_db > float(np.max(level_db(target))) - cfg["hiss_within_db"])
    no_voice = periodic_low < cfg["alone_low_per"]
    hiss_leads = (top_db - low_db >= cfg["alone_dom_db"]) & (periodic_top < cfg["alone_top_per"])
    alone = np.zeros(count, bool)
    for a, b in runs(loud & (no_voice | hiss_leads)):
        # One such frame with voice on both sides stays voiced: the overlay can serve it.
        inside_a_voice = b - a == 1 and 0 < a and b < count and classes[a - 1] == VOICED and classes[b] == VOICED
        if not inside_a_voice:
            alone[a:b] = True
    # One or two voiced frames left beside a frame that was moved are too short to be a voice.
    for a, b in runs((classes == VOICED) & ~alone):
        if b - a <= 2 and ((a > 0 and alone[a - 1]) or (b < count and alone[b])):
            alone[a:b] = True
    return alone


def voiced_power(voiced, f0, sr):
    """Mean-square power the voiced fit predicts in each grid band, (frames, bands): zero where
    no voice is fitted.

    The two panels run free of each other, so their partials add in power. f0: Hz, nan where the
    frame is not voiced.
    """
    out = np.zeros((len(f0), len(GRID)))
    for i in np.where(~np.isnan(f0) & (voiced.keys > 0))[0]:
        partial_hz = np.arange(1, HARMONICS + 1) * f0[i]
        # A sine of amplitude 1 has power 1/2.
        power = (10 ** (voiced.center_partials_db[i] / 10) + 10 ** (voiced.left_partials_db[i] / 10)) / 2.0
        band = np.searchsorted(laws.EDGES, partial_hz) - 1
        inside = (band >= 0) & (band < len(GRID)) & (partial_hz < sr / 2 - 300)
        np.add.at(out[i], band[inside], power[inside])
    return out


def overlay_frames(classes, has_pitch, target, fit_power, right_on, cfg):
    """The voiced frames RIGHT's noise is laid over, as a mask over the frames.

    has_pitch: the frames the tracker gave a pitch. fit_power: from voiced_power(). right_on:
    where the noise fit already has RIGHT sounding.
    """
    count = len(classes)
    trigger = GRID >= cfg["overlay_trig_hz"]
    clip_db = level_db(target, cfg["overlay_trig_hz"])
    fit_db = 10 * np.log10(np.sum(fit_power[:, trigger], axis=1) + 1e-20)
    loud = clip_db > float(np.max(level_db(target))) - cfg["hiss_within_db"]
    marked = (classes == VOICED) & has_pitch & loud & (clip_db - fit_db >= cfg["overlay_db"])
    for a, b in runs(marked):
        # A short run alone inside a voice is dropped.
        beside_noise = ((a > 0 and classes[a - 1] == UNVOICED and right_on[a - 1])
                        or (b < count and classes[b] == UNVOICED and right_on[b]))
        if b - a < cfg["overlay_min_run"] and not beside_noise:
            marked[a:b] = False
    return marked


def lay_over(noise, marked, target, fit_power, classes, gain_db, sources, cfg):
    """Put RIGHT's noise on top of the voice in the frames `marked`. Changes `noise` in place.

    noise: the NoiseFit of the clip. target: (frames, bands) the clip's band levels. fit_power:
    from voiced_power(). gain_db: the plan's common gain. sources: laws.noise_sources().
    """
    count = len(classes)
    shaped = GRID >= cfg["overlay_lo_hz"]
    # What the voiced fit leaves over, power per band, and its level in the shaped bands.
    left_over = np.maximum(10 ** (target / 10) - fit_power, 1e-16)
    left_over_db = np.where(shaped[None, :], 10 * np.log10(left_over), -160.0)
    wanted = 10 * np.log10(np.sum(left_over[:, shaped], axis=1))
    top = level_top(gain_db)
    for a, b in runs(marked):
        if b < count and classes[b] == UNVOICED and noise.right_on[b]:
            beside = b
        elif a > 0 and classes[a - 1] == UNVOICED and noise.right_on[a - 1]:
            beside = a - 1
        else:
            beside = None
        if beside is not None:
            # The neighbouring noise stretch's kind and bands, held, at each frame's own level.
            held = noise.right_model_db[beside] - noise.right_level_db[beside]
            held_db = 10 * np.log10(np.sum(10 ** (held[shaped] / 10)) + 1e-20)
            for i in range(a, b):
                level = float(min(wanted[i] - held_db, top))
                noise.right_knobs[i] = noise.right_knobs[beside]
                noise.right_level_db[i] = level
                noise.kind[i] = noise.kind[beside]
                noise.shape[i] = noise.shape[beside]
                noise.right_model_db[i] = held + level
                noise.model_db[i] = noise.right_model_db[i]
                noise.error_db[i] = noise.error_db[beside]
                noise.right_on[i] = True
        else:
            # RIGHT alone, fitted to what is left over as a noise stretch is fitted.
            fitted = fit_stretch(left_over_db[a:b], None, None, None, sources, noise.settings, top, top)
            controls = fitted.controls.copy()
            # The knobs as their 7-bit values will land.
            controls[:, 0:3] = np.round(controls[:, 0:3] * 127.0) / 127.0
            source = sources[fitted.kind]
            _, right, _ = model(controls, source, fitted.shape, None)
            fitted_db = 10 * np.log10(np.sum(10 ** (right[:, shaped] / 10), axis=1) + 1e-20)
            controls[:, 3] = np.minimum(controls[:, 3] + wanted[a:b] - fitted_db, top)
            _, right, _ = model(controls, source, fitted.shape, None)
            for i in range(a, b):
                k = i - a
                noise.right_knobs[i] = controls[k, 0:3] if fitted.shape == "bank" else np.nan
                noise.right_level_db[i] = controls[k, 3]
                noise.kind[i] = fitted.kind
                noise.shape[i] = fitted.shape
                noise.right_model_db[i] = right[k]
                noise.model_db[i] = right[k]
                noise.error_db[i] = fitted.error
                noise.right_on[i] = True
