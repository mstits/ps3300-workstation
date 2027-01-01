"""A planned clip as a phrase file, which the app plays from a key (crates/ps3300-core/src/phrase.rs).

The file holds the plan's table frame by frame, the patch the plan expects and the laws the player
needs to work the low-pass out again for another key and to move the vocal tract and the breath.
It holds no audio. See docs/planned-speech.md.
"""
import json
import re

import numpy as np

from . import laws, midi
from .analysis import HOP_S, SILENT, VOICED, runs
from .laws import CENTER, LEFT, PANELS, RIGHT
from .plan import SETUP

FORMAT = "ps3300-phrase"
VERSION = 1
EXTENSION = ".phrase.json"
TUNE_ST = 7.9            # how far COARSE and FINE move a key together, semitones either way
FRAME_MS = 10
LEAD_FRAMES = 2          # how long a press has before the voice opens
MAX_FRAMES = 3000        # the longest phrase the app takes, 30 s
NAME_MAX = 40            # the longest name of one, characters
BUILT_IN = ("Black cat", "Breath", "Fresh bread", "Row your boat", "Wash the cup")  # the phrases the app carries

# The panel controls SETUP does not name, as they stood on the synth while the laws were measured.
# LEFT's RESONANCE INT and RIGHT's CUTOFF shape the sound. The rest belong to modulation that SETUP
# switches off, or move the level by key a little. CENTER's SG MOD EXT stood at 70/127 with no cord in
# its jack. It is shut here, since CENTER's noise switches that path on and a cord would be heard.
# TEMPERAMENT is left out: it belongs to the instrument.
_REST = dict(
    panel_1=dict(reso_intensity=105 / 127, kbd_volume_balance=2 / 63, amp_mod=81 / 127, cutoff_mod_ext=0.0,
                 cutoff_mod_mg1=0.0, mg1_freq=84 / 127, mg1_waveform="saw_2", mg2_freq=73 / 127,
                 sg_mod_ext=65 / 127, sg_mod_mg1=45 / 127, sg_mod_reverse=False, sg_pwm_intensity=67 / 127),
    panel_2=dict(kbd_volume_balance=-2 / 64, amp_mod=1.0, cutoff_mod_ext=17 / 127, cutoff_mod_mg1=0.0,
                 mg2_freq=61 / 127, sg_mod_ext=0.0, sg_mod_reverse=False, sg_pwm_intensity=62 / 127),
    panel_3=dict(cutoff=118 / 127, kbd_volume_balance=3 / 63, amp_mod=1.0, cutoff_mod_ext=1 / 127,
                 cutoff_mod_mg1=0.0, mg2_freq=77 / 127, sg_mod_reverse=False, sg_pwm_intensity=52 / 127),
)


def name_in(path):
    """The name the app gives the phrase in this file: the file's own, less EXTENSION. One the app
    would not take is refused, and so is the name of a phrase it carries: it plays its own."""
    name = path.name.removesuffix(EXTENSION)
    if len(name) > NAME_MAX or name != name.strip() or not re.fullmatch("[A-Za-z0-9 _-]+", name):
        raise ValueError(f"the app cannot take the name {name!r}: a phrase's name is 1 to {NAME_MAX} letters, digits, "
                         "spaces, hyphens or underscores, with no space at either end")
    if name in BUILT_IN:
        raise ValueError(f"the app has its own phrase named {name!r}, and plays that one. Give this file another name")
    return name


def middle_pitch(f0):
    """The pitch a held key stands for, Hz: the middle of these voiced frames' pitch.

    When the movement about it does not fit inside what the tune knobs reach, it moves by as
    little as lets the whole movement fit. A movement wider than both reaches is centred.
    """
    middle = float(np.median(np.log2(f0)))
    semitones = 12 * (np.log2(f0) - middle)
    low = float(semitones.max()) - TUNE_ST
    high = float(semitones.min()) + TUNE_ST
    shift = float(np.clip(0.0, low, high)) if low <= high else float(semitones.max() + semitones.min()) / 2
    return float(2 ** (middle + shift / 12.0))


def _knob(value):
    """A knob from 0 to 1 as its control value."""
    return midi.to_cc("reso_1", float(value))


def _column(on, values):
    """One entry a frame: the value where `on`, else null."""
    return [value if there else None for there, value in zip(on, values)]


def _level(volume):
    """A panel's mixer value a frame, 0 where it is silent."""
    return [0 if np.isnan(v) else int(v) for v in volume]


def _filled_level(volume):
    """RIGHT's mixer value a frame. Its keys open and shut it, so between two noises the value
    moves in a straight line and is in place a frame before the second starts."""
    at, value = [], []
    for a, b in runs(~np.isnan(volume)):
        if at and a - 1 > at[-1]:
            at.append(a - 1)
            value.append(float(volume[a]))
        at.extend(range(a, b))
        value.extend(float(v) for v in volume[a:b])
    if not at:
        return [0] * len(volume)
    return [int(round(v)) for v in np.interp(np.arange(len(volume)), at, value)]


def _right_columns(noise, frames):
    """RIGHT's noise, shape and bands a frame, and the noise kinds it uses in order of first use.

    A frame whose noise goes past the resonators carries the bands of the next frame of its
    stretch that uses them, or else of the last one, so they stand ready.
    """
    kinds = []
    which = [None] * frames
    shaped = [False] * frames
    bands = [None] * frames
    for a, b in runs(noise.right_on):
        start = a
        while start < b:
            end = start
            while end < b and noise.kind[end] == noise.kind[start]:
                end += 1
            if noise.kind[start] not in kinds:
                kinds.append(noise.kind[start])
            banked = [i for i in range(start, end)
                      if noise.shape[i] == "bank" and np.all(np.isfinite(noise.right_knobs[i]))]
            for i in range(start, end):
                which[i] = kinds.index(noise.kind[start])
                shaped[i] = noise.shape[i] == "bank"
                near = [j for j in banked if j >= i][:1] or banked[-1:]
                if near:
                    bands[i] = [_knob(k) for k in noise.right_knobs[near[0]]]
            start = end
    return kinds, which, shaped, bands


def _center_columns(plan, voiced, bend):
    """CENTER's mode, bend, bands and corner a frame. Its noise sits at the pitch of the next
    voiced frame of its stretch, or else of the last one."""
    noise = plan.noise
    mode = np.where(voiced, 1, np.where(noise.center_on, 2, 0))
    bands = [None] * plan.frames
    bends = [None] * plan.frames
    for a, b in runs(mode != 0):
        spoken = [i for i in range(a, b) if mode[i] == 1]
        for i in range(a, b):
            if mode[i] == 1:
                bands[i] = [_knob(k) for k in plan.voiced.center_knobs[i]]
                bends[i] = bend[i]
            else:
                bands[i] = [_knob(k) for k in noise.center_knobs[i]]
                near = [j for j in spoken if j >= i][:1] or spoken[-1:]
                bends[i] = bend[near[0]] if near else None
    corner = _column(voiced, [round(float(hz), 2) for hz in np.nan_to_num(plan.voiced.center_corner_hz)])
    return [int(m) for m in mode], bends, bands, corner


def _laws():
    """The measured laws the player works with, in the file's form."""
    def points(panel, key):
        return [[float(knob), float(octave)] for knob, octave in zip(*laws.CORNER_TABLES[panel, key])]

    left = [float(c) for c in laws.LEFT_BANK["poly"]]
    return dict(resonators=[[left] * 3] + [[[float(c) for c in band] for band in bank.poly]
                                           for bank in (laws.CENTER_BANK, laws.RIGHT_BANK)],
                low_pass=[[dict(key=key, points=points(panel, key)) for key in laws.CORNER_KEYS]
                          for panel in (LEFT, CENTER)],
                low_pass_knob=list(laws.CUTOFF_RANGE),
                mixer_db=[[float(value), float(db)] for value, db in laws.VOLUME],
                noise_volume=[4, 90])


def _patch():
    """Every panel control but TEMPERAMENT, and the mixer's switches on with its volumes shut."""
    patch = {f"panel_{panel}": dict(SETUP[f"panel_{panel}"], **_REST[f"panel_{panel}"]) for panel in PANELS}
    patch["mixer"] = dict(SETUP["mixer"])
    return patch


def phrase(plan, says="", made_by=""):
    """The phrase file of one plan, as a dict. The plan needs its voice and its noise. The app calls a
    phrase by its file's name, so the file holds none.

    The table starts LEAD_FRAMES before the voice, or with RIGHT's noise if that comes first: a key
    press sends CENTER's note then, and the note takes about as long to sound as two frames last. A
    clip cut close to its voice lacks those frames, and quiet ones are put in, as many as MAX_FRAMES
    has room for. The table ends three frames after the last sound, or with the clip.
    """
    if plan.voiced is None or plan.noise is None:
        raise ValueError(f"{plan.name}: a phrase needs the plan's voice and its noise")
    voiced = (plan.classes == VOICED) & ~np.isnan(plan.f0)
    if not voiced.any():
        raise ValueError(f"{plan.name}: a phrase needs a voice to put on the key")
    middle = middle_pitch(plan.f0[voiced])
    # Six decimals: at four, the rounding tips a FINE value that lies between two steps.
    bend = _column(voiced, [round(float(st), 6) for st in 12 * np.log2(np.where(voiced, plan.f0, middle) / middle)])
    kinds, which, shaped, right_bands = _right_columns(plan.noise, plan.frames)
    mode, center_bend, center_bands, center_corner = _center_columns(plan, voiced, bend)
    sounds = voiced | plan.noise.center_on
    start = int(np.argmax(sounds)) - LEAD_FRAMES
    if plan.noise.right_on.any():
        start = min(start, int(np.argmax(plan.noise.right_on)))
    first = max(0, start)
    last = int(np.max(np.where(sounds | plan.noise.right_on)[0]))
    end = min(plan.frames, last + 4)
    missing = min(first - start, max(0, MAX_FRAMES - (end - first)))
    length = missing + end - first
    if length > MAX_FRAMES:
        raise ValueError(f"{plan.name}: {length} frames, and the app takes a phrase of {MAX_FRAMES} at most")
    left = dict(volume=_level(plan.mixer[LEFT]), bend=bend,
                bands=_column(voiced, [[_knob(k) for k in np.nan_to_num(row)] for row in plan.voiced.left_knobs]),
                corner_hz=_column(voiced, [round(float(hz), 2) for hz in np.nan_to_num(plan.voiced.left_corner_hz)]))
    center = dict(volume=_level(plan.mixer[CENTER]), mode=mode, bend=center_bend, bands=center_bands,
                  corner_hz=center_corner)
    right = dict(volume=_filled_level(plan.mixer[RIGHT]), noise=which, shaped=shaped, bands=right_bands)

    def cut(columns, **quiet):
        """The table's part of each column. quiet: what a missing frame holds, null where not named."""
        return {field: [quiet.get(field)] * missing + column[first:end] for field, column in columns.items()}

    def noise(kind):
        cfg = laws.NOISE_KINDS[kind]
        return dict(waveform=cfg["sg_waveform"], scale=cfg["scale"], depth=midi.to_cc("sg_mod_mg1", cfg["sg_mod_mg1"]),
                    keys=list(cfg["keys"]))

    frames = {
        "class": [SILENT] * missing + [int(c) for c in plan.classes[first:end]],
        "left": cut(left, volume=0),
        "center": cut(center, volume=0, mode=0),
        "right": cut(right, volume=right["volume"][0], shaped=False),
    }
    key = int(np.clip(round(81 + 12 * np.log2(middle / 440.0)), 48, 96))
    return dict(format=FORMAT, version=VERSION, says=says, made_by=made_by, patch=_patch(), key=key,
                laws=_laws(), noises=[noise(kind) for kind in kinds], frames=frames)


def text(file):
    """A phrase file's text: one line for each short part and each list of the table. A value that is
    no number is refused, as JSON has no word for one."""
    def short(value):
        return json.dumps(value, separators=(",", ":"), ensure_ascii=False, allow_nan=False)

    parts = [f'  "{field}": {short(value)}' for field, value in file.items() if field != "frames"]
    rows = []
    for field, value in file["frames"].items():
        if isinstance(value, dict):
            lists = ",\n".join(f'      "{name}": {short(column)}' for name, column in value.items())
            rows.append(f'    "{field}": {{\n{lists}\n    }}')
        else:
            rows.append(f'    "{field}": {short(value)}')
    return "{\n" + ",\n".join(parts + ['  "frames": {\n' + ",\n".join(rows) + "\n  }"]) + "\n}\n"


assert HOP_S * 1000 == FRAME_MS, "the app steps a phrase in 10 ms frames"
