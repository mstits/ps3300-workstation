"""What the synth does, as measured on one PS-3300 on 2026-12-29 and 2026-12-30.

The figures here were read from that instrument's own return with a panel's mixer volume at 40. A
second unit, or this one after service, will differ: measure again before trusting a plan on it.
One figure is assumed and not measured: the level of RIGHT's three-key noise clusters (NOISE_KINDS).

The measurements are in data/, where P1, P2 and P3 are LEFT, CENTER and RIGHT:

  resonator-bands.json   CENTER's and RIGHT's band centres by knob at RESONANCE INT 1.0
  sawtooth-spectra.npz   harmonic levels of one sawtooth key under each setting tried, as
                         "<setting>/f", "/db", "/f0" and "/rms"; "P2 INT 0" is CENTER with its
                         resonators out and its low-pass open
  lowpass-corners.json   the low-pass: its -6 dB corner by CUTOFF knob on keys 48, 60 and 72
  left-bank.json         LEFT's resonators at the RESONANCE INT the player keeps
  center-noise.npz       band levels of CENTER keys under noise on their pitch
  right-noise.npz        band levels of RIGHT's key-cluster noises
  keygain.json           optional and not measured yet: dB by panel and key over what these laws say

The planner reads part of each file. The rest is the record of the same measurements.
"""
import json
from pathlib import Path

import numpy as np

DATA = Path(__file__).resolve().parent / "data"

LEFT, CENTER, RIGHT = 1, 2, 3
PANELS = (LEFT, CENTER, RIGHT)
# Every level in this module was measured with the panel's mixer volume at this control value.
REF_CC = 40
# LEFT at the player's RESONANCE INT with its bands parked at the top, against CENTER at INT 0.
LEFT_DRY_DB = -8.9


def _json(name):
    """One of the measurement files in data/, parsed."""
    return json.loads((DATA / name).read_text())


def _arrays(name, keys=None):
    """Arrays of one .npz in the file's own order, or only those named in `keys`."""
    with np.load(DATA / name, allow_pickle=False) as data:
        return {key: data[key] for key in (data.files if keys is None else keys)}


_BANDS = _json("resonator-bands.json")
# Dry path and summed band gain at RESONANCE INT 1.0, against the same panel at INT 0.
_BANK_GAINS = {CENTER: (0.146, -1.987), RIGHT: (0.123, -2.007)}


class Bank:
    """CENTER's or RIGHT's three resonators at RESONANCE INT 1.0.

    poly holds, per band, the coefficients of log10 of the band centre in Hz as a quadratic in the
    knob. dry and wet are linear gains against the same panel at INT 0. LEFT is not here: it stays
    at the player's own INT and has its own law (LEFT_BANK).
    """

    def __init__(self, panel):
        """Read the panel's measured band centres and gains. Only CENTER and RIGHT have them."""
        if panel not in _BANK_GAINS:
            raise ValueError(f"no resonator bank was measured for panel {panel}")
        self.panel = panel
        self.poly = []
        for band in "123":
            measured = _BANDS[f"P{panel}"]["bands"][band]
            if panel == CENTER:
                # CENTER takes LEFT's curvature, which fits its four measured points within
                # 4 cents, and a line fitted through what is left.
                knobs = np.array(measured["knob"])
                log_hz = np.log10(measured["hz"])
                slope, offset = np.polyfit(knobs, log_hz + 0.029968 * knobs * knobs, 1)
                self.poly.append((float(offset), float(slope), -0.029968))
            else:
                self.poly.append(tuple(measured["poly_log10hz"]))
        self.dry, self.wet = _BANK_GAINS[panel]

    def hz(self, band, knob):
        """Centre of one band, Hz, at this knob position (0 to 1)."""
        c0, c1, c2 = self.poly[band]
        return 10 ** (c0 + c1 * knob + c2 * knob * knob)

    def knob(self, band, hz):
        """Knob position that puts one band's centre at `hz`."""
        return bisect(lambda knob: self.hz(band, knob), hz)


def bisect(law, target, low=0.0, high=1.0):
    """Where a rising law reaches `target`, by 30 halvings between `low` and `high`."""
    for _ in range(30):
        mid = (low + high) / 2
        if law(mid) < target:
            low = mid
        else:
            high = mid
    return (low + high) / 2


CENTER_BANK = Bank(CENTER)
RIGHT_BANK = Bank(RIGHT)
# LEFT's bank: "poly" as in Bank.poly but one curve for all three bands, "ratio" the gain of a
# band against the dry path, and Q as q0 + q1 * log2(centre / 500 Hz).
LEFT_BANK = _json("left-bank.json")

# The mixer volume law, (control value, dB against value 100), checked on CENTER within 0.5 dB.
VOLUME = np.array([(0, -70.0), (4, -60.0), (8, -50.0), (12, -43.9), (16, -38.9), (20, -34.1), (24, -29.7),
                    (28, -25.7), (32, -22.2), (36, -19.0), (40, -16.2), (44, -13.7), (50, -10.6), (56, -8.0),
                    (64, -5.3), (70, -3.8), (80, -2.0), (90, -0.8), (100, 0.0), (127, 0.0)])


def vol_db(cc):
    """Level of a mixer volume control value, dB against value 100."""
    return float(np.interp(cc, VOLUME[:, 0], VOLUME[:, 1]))


def vol_cc(db):
    """Smallest control value whose level is at least `db` (dB against value 100); never over 100."""
    return float(np.interp(min(db, 0.0), VOLUME[:19, 1], VOLUME[:19, 0]))


def _sawtooth_path(setting):
    """A panel's path as a sawtooth key's harmonics show it: log of each harmonic's frequency and
    its level with the sawtooth's own 1/h slope taken out, smoothed over five harmonics."""
    measured = _arrays("sawtooth-spectra.npz", (f"{setting}/f", f"{setting}/db"))
    hz = measured[f"{setting}/f"]
    harmonic = np.arange(1, len(hz) + 1)
    path_db = measured[f"{setting}/db"] + 20 * np.log10(harmonic)
    box = np.ones(5) / 5
    return np.log(hz), np.convolve(np.pad(path_db, 2, mode="edge"), box, mode="valid")


# CENTER at RESONANCE INT 0 with its low-pass open: dBFS at mixer value 40.
SAW_LOG_HZ, SAW_PATH_DB = _sawtooth_path("P2 INT 0")

# Noise is read as band levels on a sixth-octave grid, 250 Hz to 11.3 kHz.
GRID = 250.0 * 2 ** (np.arange(0, 34) / 6.0)
EDGES = GRID[0] * 2 ** ((np.arange(0, 35) - 0.5) / 6.0)


def band_levels(segment, sr, nfft=4096):
    """Mean-square power in each grid band of one frame under a Hann window, dB.

    A sine of amplitude A reads 20 log10(A) - 3.
    """
    window = np.hanning(len(segment))
    spectrum = np.fft.rfft(segment * window, nfft)
    power = (np.abs(spectrum) ** 2) * 2 / (nfft * np.sum(window ** 2))
    hz = np.fft.rfftfreq(nfft, 1 / sr)
    out = np.empty(len(GRID))
    for band in range(len(GRID)):
        inside = (hz >= EDGES[band]) & (hz < EDGES[band + 1])
        out[band] = 10 * np.log10(power[inside].sum() + 1e-16) if inside.any() else -160.0
    return out


# How the file sets RIGHT up for each kind of key-cluster noise. The three-key clusters were not
# recorded themselves: their levels in right-noise.npz are twelve-key recordings less 6 dB.
NOISE_KINDS = {
    "hi3_saw4": dict(keys=[85, 89, 93], sg_waveform="sawtooth", scale="ft4", sg_mod_mg1=1.0),
    "hi3_pulse4": dict(keys=[85, 89, 93], sg_waveform="pulse", scale="ft4", sg_mod_mg1=0.25),
    "hi3_saw2": dict(keys=[85, 89, 93], sg_waveform="sawtooth", scale="ft2", sg_mod_mg1=0.25),
    "mid3_saw4": dict(keys=[73, 77, 81], sg_waveform="sawtooth", scale="ft4", sg_mod_mg1=0.25),
    "lo3_saw4": dict(keys=[61, 65, 69], sg_waveform="sawtooth", scale="ft4", sg_mod_mg1=0.25),
    "one_saw4": dict(keys=[90], sg_waveform="sawtooth", scale="ft4", sg_mod_mg1=1.0),
}


def noise_sources():
    """Band levels of each noise kind RIGHT makes at RESONANCE INT 0, dBFS at mixer value 40.

    The kinds come in the file's order. The fit tries them in that order and keeps the first of
    equals, so the order is part of the result.
    """
    return {kind: levels for kind, levels in _arrays("right-noise.npz").items() if kind != "grid"}


_CENTER_NOISE = _arrays("center-noise.npz", [f"C_noise_keys_{key}_depth_1.0" for key in (50, 55, 62)])


def center_noise_src(key):
    """Band levels of one CENTER key under noise on its pitch at full depth: RESONANCE INT 0,
    low-pass open, dBFS at mixer value 40.

    Measured on keys 50, 55 and 62. Other keys are read off the line through those.
    """
    on_50, on_55, on_62 = _CENTER_NOISE.values()
    return on_55 + (float(np.clip(key, 46, 68)) - 55.0) * (on_62 - on_50) / 12.0


# The low-pass: attenuation in dB against the open filter, by frequency over the -6 dB corner.
_LOWPASS_RATIO = np.array([0.1, 0.5, 0.6, 0.72, 0.84, 0.96, 1.0, 1.09, 1.21, 1.33, 1.45, 1.57, 1.69, 1.93, 2.17,
                           2.41, 2.65, 2.9, 4.0, 8.0])
_LOWPASS_DB = np.array([0.0, 0.5, 0.5, -1.0, -3.0, -5.0, -6.0, -8.0, -11.0, -15.0, -19.0, -22.0, -23.0, -24.0,
                        -26.0, -32.0, -40.0, -42.0, -44.0, -48.0])


def lp_db(freqs, f6):
    """Attenuation of the low-pass at `freqs` when its -6 dB corner is at `f6` Hz, dB."""
    return np.interp(np.log(np.asarray(freqs, float) / f6), np.log(_LOWPASS_RATIO), _LOWPASS_DB)


_CORNERS = _json("lowpass-corners.json")
CORNER_KEYS = (48, 60, 72)
# The CUTOFF knob positions a plan stays between.
CUTOFF_RANGE = (0.05, 0.75)


def _corner_table(panel, key):
    """Measured CUTOFF knob positions and log2 of the corner there, for one panel and held key.

    A knob position where no corner could be read is left out.
    """
    rows = [(row["cutoff"], row["f6"]) for row in _CORNERS[f"P{panel} key {key}"] if row["f6"]]
    return np.array([row[0] for row in rows]), np.log2([row[1] for row in rows])


CORNER_TABLES = {(panel, key): _corner_table(panel, key) for panel in (LEFT, CENTER) for key in CORNER_KEYS}


def cutoff_f6(panel, knob, key):
    """-6 dB corner in Hz of LEFT's or CENTER's low-pass at this knob on this held key, with KBD
    FILTER BALANCE at 0.

    Between measured knob positions the corner is interpolated in log2, past the ends it follows
    the end slope. Between the three measured keys it is interpolated, outside them it follows the
    slope from key 48 to key 72.
    """
    if (panel, CORNER_KEYS[0]) not in CORNER_TABLES:
        raise ValueError(f"no low-pass corner was measured for panel {panel}")
    log_corner = []
    for measured_key in CORNER_KEYS:
        knobs, log_hz = CORNER_TABLES[panel, measured_key]
        slope_low = (log_hz[1] - log_hz[0]) / (knobs[1] - knobs[0])
        slope_high = (log_hz[-1] - log_hz[-2]) / (knobs[-1] - knobs[-2])
        value = np.interp(knob, knobs, log_hz)
        if knob < knobs[0]:
            value = log_hz[0] + slope_low * (knob - knobs[0])
        if knob > knobs[-1]:
            value = log_hz[-1] + slope_high * (knob - knobs[-1])
        log_corner.append(value)
    if 48 <= key <= 72:
        return float(2 ** np.interp(key, CORNER_KEYS, log_corner))
    return float(2 ** (log_corner[1] + (log_corner[2] - log_corner[0]) / 24.0 * (key - 60)))


def cutoff_knob(panel, f6, key):
    """CUTOFF knob position inside CUTOFF_RANGE that puts the corner at `f6` Hz on this held key."""
    return bisect(lambda knob: cutoff_f6(panel, knob, key), f6, *CUTOFF_RANGE)


def key_gain_table():
    """dB a key on a panel reads over what these laws say, as {panel: {key: dB}} with text keys.

    No table has been measured, so the file is absent and every correction is 0 dB.
    """
    path = DATA / "keygain.json"
    return json.loads(path.read_text()) if path.exists() else {}
