"""Makes the sound of a score.

The voice is a sum of sines, the harmonics of a moving pitch. At every millisecond each harmonic
has the level and the phase that the mouth gives a tone at its frequency: a product of resonances,
F1 to F8, each worked out from its centre and width by the textbook formula for a tuned circuit.
The hiss of a consonant, the burst of a stop and breath are white noise cut into narrow bands, each
band turned up and down by a curve. Both are read off formulas, and nothing here feeds its own
output back, so no sound outlasts the score and a rest is digital silence.
"""
import struct

import numpy as np

from . import sounds

RATE = 48000
PER_MS = RATE // 1000
PEAK_DB = -3.0

# The resonances over F3 stand still, about 900 Hz apart: Hz, and their widths. Own. An even tube
# 17.5 cm long has its fourth at 3500 Hz. The planner looks for a third formant up to 3800 Hz and
# took that one for it, so the fourth stands over its reach.
UPPER = np.array([[3900, 280], [4800, 350], [5700, 400], [6600, 500], [7500, 600]], float)
# The harmonics fade out between these, far under half the sample rate.
TOP_HZ = (9000.0, 10500.0)
# How much darker a voice is at 3 kHz than a plain sawtooth-like one, dB, by stress: a voice pressed
# harder is brighter.
DARKER = {1: 1.0, 0: 4.0, -1: 8.0}
LOUDER = {1: 1.5, 0: 0.0, -1: -3.0}
# How much of the difference in loudness between "ah" and another vowel is taken out.
EVENED = 0.6
# ms the formants take between a vowel and the consonant beside it, by where the mouth closes.
MOVE = {"lips": 40.0, "tip": 45.0, "back": 55.0}
VOWEL_TO_VOWEL = 40.0
# Vibrato of a sung note over 350 ms long: rate, cents either way, and ms before it starts.
VIBRATO_HZ, VIBRATO_CENTS, VIBRATO_AFTER = 5.2, 15.0, 200.0
NOTE_CHANGE_MS = 50

BANDS_AN_OCTAVE = 8
BAND_HZ = 200.0 * 2.0 ** (np.arange(0, 50) / BANDS_AN_OCTAVE)     # 200 Hz to 14 kHz

VOWELS = {**sounds.VOWELS, **sounds.SCHWA, **sounds.GLIDES}


def ease(x):
    """0 to 1 with no corner at either end."""
    x = np.clip(x, 0.0, 1.0)
    return x * x * (3.0 - 2.0 * x)


def along(t, at, values):
    """Values at the times `t` on a line through the points (at, values) that rests at each one."""
    at, values = np.asarray(at, float), np.asarray(values, float)
    if len(at) == 1:
        return np.full(len(t), values[0])
    i = np.clip(np.searchsorted(at, t, side="right") - 1, 0, len(at) - 2)
    share = ease((t - at[i]) / np.maximum(at[i + 1] - at[i], 1e-9))
    return values[i] + (values[i + 1] - values[i]) * share


def is_open(name):
    """Whether the mouth lets the voice through: a vowel, or a consonant such as "l"."""
    return name in VOWELS or name in sounds.SMOOTH


def is_open_or_hiss(name):
    """Whether the breath gets out all through the sound, as it does not in a stop."""
    return is_open(name) or name in sounds.FRICATIVES


def ends(name):
    """The formants an open sound starts with, those it ends with, and its widths."""
    if name in VOWELS:
        entry = VOWELS[name]
        return np.array(entry[0], float), np.array(entry[-2], float), np.array(entry[-1], float)
    smooth = sounds.SMOOTH[name]
    formants = np.array(smooth["formants"], float)
    return formants, formants, np.array(smooth["widths"], float)


def closed_entry(name):
    """The table's entry of a consonant that hinders the breath, or None for any other sound."""
    for table in (sounds.FRICATIVES, sounds.STOPS, sounds.AFFRICATES):
        if name in table:
            return table[name]
    return None


def release_ms(sound):
    """How long before a stop's end its mouth opens, 0 for one that stays shut."""
    if sound.name in sounds.AFFRICATES:
        return min(sounds.AFFRICATES[sound.name]["noise_ms"], 0.8 * sound.ms)
    entry = sounds.STOPS[sound.name]
    return min(entry["burst_ms"] + entry["breath_ms"], 0.8 * sound.ms)


def locus(sound, beside):
    """The formants next to a closed consonant on the side of the sound `beside`."""
    own = np.array(closed_entry(sound.name)["locus"], float)
    if beside is None or not is_open(beside.name):
        return own
    first, last, _ = ends(beside.name)
    vowel = first if beside.start_ms >= sound.end_ms - 0.5 else last
    return own + np.array(sounds.SHARE[sounds.place(sound.name)]) * (vowel - own)


def through_breath(score, i, step):
    """The nearest sound before (step -1) or after (step 1) sound i that is no "h", or None."""
    i += step
    while 0 <= i < len(score.sounds) and score.sounds[i].name == sounds.BREATH:
        i += step
    return score.sounds[i] if 0 <= i < len(score.sounds) else None


def move_ms(sound, beside):
    """How long an open sound's formants take to or from the sound beside it, inside the first."""
    if beside is None or beside.name == sounds.REST:
        return 0.0
    if beside.name in sounds.SMOOTH:
        return float(sounds.SMOOTH[beside.name]["move"])
    if closed_entry(beside.name):
        return MOVE[sounds.place(beside.name)]
    return VOWEL_TO_VOWEL


def formant_tracks(score, t):
    """F1 to F3 and their widths at the times `t`: two arrays, (times, 3)."""
    points = []     # (ms, formants, widths)
    for i, sound in enumerate(score.sounds):
        before, after = through_breath(score, i, -1), through_breath(score, i, 1)
        start, end = sound.start_ms, sound.end_ms
        if sound.name in VOWELS:
            first, last, widths = ends(sound.name)
            into, out = move_ms(sound, before), move_ms(sound, after)
            most = 0.85 * sound.ms
            if into + out > most:
                into, out = into * most / (into + out), out * most / (into + out)
            points.append((start + into, first, widths))
            if sound.name in sounds.GLIDES:
                points.append((start + max(into, 0.35 * sound.ms), first, widths))
            points.append((end - out, last, widths))
        elif sound.name in sounds.SMOOTH:
            formants, _, widths = ends(sound.name)
            points.append((start + 0.3 * sound.ms, formants, widths))
            points.append((end - 0.25 * sound.ms, formants, widths))
        elif closed_entry(sound.name):
            widths = np.array(closed_entry(sound.name)["widths"], float)
            opens = end - (10.0 if sound.name in sounds.FRICATIVES else release_ms(sound))
            points.append((start + 5.0, locus(sound, before), widths))
            points.append((max(opens, start + 6.0), locus(sound, after), widths))
    if not points:
        raise ValueError("a score of rests and breath alone has no mouth to shape")
    at = np.maximum.accumulate([point[0] for point in points]) + np.arange(len(points)) * 1e-6
    formants = np.column_stack([along(t, at, [point[1][k] for point in points]) for k in range(3)])
    widths = np.column_stack([along(t, at, [point[2][k] for point in points]) for k in range(3)])
    return formants, widths


def mouth(hz, formants, widths, nose_gap):
    """The complex gain of the mouth and nose. hz: (times, n). formants, widths: (times, 3).
    nose_gap: (times,) Hz of the gap the nose cuts, NOSE_POLE where the nose is shut off.

    One resonance at c with width b passes a tone at f by c^2 / (c^2 - f^2 + i b f).
    """
    gain = np.ones(hz.shape, complex)
    for k in range(3):
        c, b = formants[:, k:k + 1], widths[:, k:k + 1]
        gain = gain * c * c / (c * c - hz * hz + 1j * b * hz)
    for c, b in UPPER:
        gain = gain * c * c / (c * c - hz * hz + 1j * b * hz)
    pole, gap, width = sounds.NOSE_POLE, nose_gap[:, None], sounds.NOSE_WIDTH
    gain = gain * (gap * gap - hz * hz + 1j * width * hz) / (gap * gap)
    return gain * pole * pole / (pole * pole - hz * hz + 1j * width * hz)


def source_db(hz, darker):
    """The level of the voice's harmonics before the mouth, dB: 6 dB down an octave, as a buzz heard
    from outside the lips, and `darker` dB more at 3 kHz."""
    return -20.0 * np.log10(hz / 100.0) - darker * np.log2(np.maximum(hz, 300.0) / 300.0) / np.log2(10.0)


def pitch_track(score, t):
    """The pitch at the times `t`, Hz."""
    if score.notes:
        hz = np.zeros(len(t))
        note = next(sound.pitch for sound in score.sounds if sound.pitch)[0]
        bend = np.zeros(len(t))
        for sound in score.sounds:
            inside = (t >= sound.start_ms) & (t < sound.end_ms)
            share = (t[inside] - sound.start_ms) / sound.ms
            first, last = sound.pitch or (note, note)
            hz[inside] = first * (last / first) ** ease(share)
            note = last
            if sound.name in VOWELS and sound.ms > 350.0:
                since = t[inside] - sound.start_ms - VIBRATO_AFTER
                depth = VIBRATO_CENTS * ease(since / 200.0) * ease((sound.end_ms - t[inside]) / 80.0)
                bend[inside] = depth * np.sin(2.0 * np.pi * VIBRATO_HZ * since / 1000.0)
        hz[hz == 0.0] = note
        steps = np.log2(hz)
        taper = np.hanning(NOTE_CHANGE_MS + 3)[1:-1]
        half = len(taper) // 2
        steps = np.convolve(np.pad(steps, half, mode="edge"), taper / taper.sum(), mode="valid")
        return 2.0 ** (steps + bend / 1200.0)
    at, octave = [], []
    for sound in score.sounds:
        if sound.pitch:
            first, last = sound.pitch
            if first == last:
                at.append(sound.start_ms + sound.ms / 2)
                octave.append(np.log2(first))
            else:
                at += [sound.start_ms, sound.end_ms - 1e-3]
                octave += [np.log2(first), np.log2(last)]
    return 2.0 ** along(t, at, octave)


def has_voice(score, i):
    """Whether sound i is voiced. A "b", "d", "g" or "jh" hums through its closure only after an open
    sound or a voiced hiss."""
    if not 0 <= i < len(score.sounds):
        return False
    name = score.sounds[i].name
    if is_open(name):
        return True
    if name in sounds.FRICATIVES:
        return sounds.FRICATIVES[name]["voice"] is not None
    entry = sounds.STOPS.get(name) or sounds.AFFRICATES.get(name)
    if entry is None or entry["bar"] is None or i == 0:
        return False
    return is_open_or_hiss(score.sounds[i - 1].name) and has_voice(score, i - 1)


def step_track(t, spans, blend_ms):
    """A track that holds each span's value and passes to the next over blend_ms. spans: (start,
    end, value), in order; a gap between two of them is crossed in its middle."""
    if not spans:
        return np.zeros(len(t))
    out = np.full(len(t), float(spans[0][2]))
    for (_, end, value), (start, _, following) in zip(spans[:-1], spans[1:]):
        middle = (end + start) / 2
        out += (following - value) * ease((t - middle) / blend_ms + 0.5)
    return out


def voice_tracks(score, t, pitch):
    """What the voice does at the times `t`, one a millisecond, at this pitch: its amplitude (0 where
    silent), its darkness in dB, how far the mouth is closed (0 to 1), and the nose's gap in Hz."""
    levels, dark, shut, gap = [], [], [], []
    on = np.zeros(len(t))
    for i, sound in enumerate(score.sounds):
        span = (sound.start_ms, sound.end_ms)
        level = sound.level_db + LOUDER[sound.stress]
        nasal = sound.name in sounds.SMOOTH and sounds.SMOOTH[sound.name].get("nasal", False)
        if not has_voice(score, i):
            continue
        entry = closed_entry(sound.name)
        stop = entry is not None and sound.name not in sounds.FRICATIVES
        if sound.name in sounds.SMOOTH:
            level += sounds.SMOOTH[sound.name]["level"]
        elif entry is not None:
            level += entry["bar"] if stop else entry["voice"]
        else:
            level += vowel_lift(sound.name, float(pitch[min(int((sound.start_ms + sound.end_ms) / 2), len(t) - 1)]))
        # The hum behind a shut mouth runs to the moment the mouth opens, own.
        end = sound.end_ms - (release_ms(sound) if stop else 0.0)
        levels.append((*span, level))
        dark.append((*span, DARKER[sound.stress] + (0.0 if is_open(sound.name) else 3.0)))
        shut.append((*span, 1.0 if stop else 0.0))
        gap.append((*span, sounds.NOSE_GAP if nasal else sounds.NOSE_POLE))
        goes_on = has_voice(score, i - 1) and is_open_or_hiss(score.sounds[i - 1].name)
        rise = 1.0 if goes_on else ease((t - sound.start_ms) / 10.0)
        if has_voice(score, i + 1) and end == sound.end_ms:
            fall = 1.0
        else:
            last = i + 1 == len(score.sounds) or score.sounds[i + 1].name == sounds.REST
            # A hum is gone when the burst starts. Any other voice runs 6 ms into the sound after it.
            fade, over = (10.0, 0.0) if stop else (18.0, 6.0)
            fall = ease((end - t) / min(60.0, sound.ms / 2)) if last else ease((end + over - t) / fade)
        inside = (t >= sound.start_ms) & (t < sound.end_ms + 8.0)
        on = np.maximum(on, np.where(inside, rise * fall, 0.0))
    amplitude = on * 10.0 ** (step_track(t, levels, 24.0) / 20.0)
    return amplitude, step_track(t, dark, 40.0), step_track(t, shut, 14.0), step_track(t, gap, 16.0)


def vowel_rms(name, pitch=120.0):
    """The loudness a vowel has at this pitch before any scaling."""
    hz = np.arange(1, int(TOP_HZ[0] / pitch))[None, :] * pitch
    formants, _, widths = ends(name)
    gain = np.abs(mouth(hz, formants[None, :], widths[None, :], np.array([sounds.NOSE_POLE])))
    return float(np.sqrt(np.sum((gain * 10.0 ** (source_db(hz, DARKER[0]) / 20.0)) ** 2) / 2.0))


def vowel_lift(name, pitch):
    """dB a vowel at this pitch is raised toward the loudness of an ordinary "ah". Where no harmonic
    falls near its first formant a vowel comes out quiet, and a sung line would drop on it."""
    return EVENED * 20.0 * np.log10(vowel_rms("ah") / vowel_rms(name, pitch))


def voice(score, t, count):
    """The voiced sound of a score, `count` samples, and the pitch's phase at each of them."""
    pitch = pitch_track(score, t)
    formants, widths = formant_tracks(score, t)
    amplitude, darker, shut, gap = voice_tracks(score, t, pitch)
    now = np.arange(count) / PER_MS
    turns = np.cumsum(np.interp(now, t, pitch)) / RATE
    turn = np.exp(2j * np.pi * turns)
    sound = np.zeros(count)
    if not amplitude.any():
        return sound, turns
    tone = np.ones(count, complex)
    for k in range(1, int(TOP_HZ[1] / pitch.min()) + 1):
        tone = tone * turn
        hz = k * pitch
        level = source_db(hz, darker)
        # A shut mouth lets through only what the cheeks and throat pass on, the lowest harmonics.
        level = level - shut * 24.0 * np.log2(np.maximum(hz, 160.0) / 160.0)
        fade = 1.0 - ease((hz - TOP_HZ[0]) / (TOP_HZ[1] - TOP_HZ[0]))
        gain = mouth(hz[:, None], formants, widths, gap)[:, 0] * amplitude * fade * 10.0 ** (level / 20.0)
        sound += np.interp(now, t, gain.real) * tone.imag + np.interp(now, t, gain.imag) * tone.real
    return sound / vowel_rms("ah"), turns       # the 0 dB of every level in sounds.py


def curve_db(points, hz):
    """A noise curve's level at each frequency, falling away past its ends."""
    at, db = np.log2([point[0] for point in points]), np.array([point[1] for point in points], float)
    x = np.log2(hz)
    beyond = np.maximum(at[0] - x, 0.0) * 18.0 + np.maximum(x - at[-1], 0.0) * 40.0
    return np.interp(x, at, db) - beyond


def burst_curve(entry, front_hz):
    """The noise curve of a stop's burst. That of "k" and "g" stands at the second formant where the
    mouth opens, with a weaker one over it."""
    if entry["burst"] != "k":
        return sounds.HISS[entry["burst"]]
    return tuple((front_hz * ratio, db) for ratio, db in (
        (0.5, -26), (0.8, -9), (1.0, 0), (1.25, -8), (1.8, -18), (2.5, -13), (4.0, -24)))


def noise_gains(score, t):
    """The gain of every noise band at the times `t`: (times, bands), for noises that sound alone and
    for those over a voice."""
    # Band powers of white noise with unit power per Hz, so that a gain curve can be levelled.
    power = BAND_HZ * (2.0 ** (0.5 / BANDS_AN_OCTAVE) - 2.0 ** (-0.5 / BANDS_AN_OCTAVE))
    formants, widths = formant_tracks(score, t)
    open_wide = widths + np.array([250.0, 60.0, 60.0])
    through = np.abs(mouth(np.repeat(BAND_HZ[None, :], len(t), axis=0), formants, open_wide,
                           np.full(len(t), sounds.NOSE_POLE)))
    # Breath is strongest near 1 kHz: under it the open throat behind takes the first formant away.
    through = through * np.minimum(BAND_HZ / 1000.0, 1.0) * (np.maximum(BAND_HZ, 1000.0) / 1000.0) ** -0.5
    through = through / np.sqrt(np.sum(through ** 2 * power, axis=1, keepdims=True))
    alone, over = np.zeros((len(t), len(BAND_HZ))), np.zeros((len(t), len(BAND_HZ)))

    def shaped(points):
        """A noise curve as band gains of unit power."""
        gain = 10.0 ** (curve_db(points, BAND_HZ) / 20.0)
        return gain / np.sqrt(np.sum(gain ** 2 * power))

    def swell(start, end, rise, fall):
        """Up from `start` over `rise` ms, down to nothing at `end` over `fall`."""
        return ease((t - start) / rise) * ease((end - t) / fall)

    for i, sound in enumerate(score.sounds):
        entry = closed_entry(sound.name)
        lift = sound.level_db
        if sound.name == sounds.BREATH:
            alone += 10.0 ** ((sounds.BREATH_LEVEL + lift) / 20.0) * swell(
                sound.start_ms, sound.end_ms + 12.0, 25.0, 20.0)[:, None] * through
        elif sound.name in sounds.FRICATIVES:
            into = over if entry["voice"] is not None else alone
            into += 10.0 ** ((entry["level"] + lift) / 20.0) * swell(
                sound.start_ms, sound.end_ms + 6.0, entry["rise"], entry["fall"])[:, None] * shaped(
                sounds.HISS[entry["noise"]])
        elif sound.name in sounds.AFFRICATES:
            opens = sound.end_ms - release_ms(sound)
            alone += 10.0 ** ((entry["level"] + lift) / 20.0) * swell(
                opens, sound.end_ms + 6.0, 4.0, 35.0)[:, None] * shaped(sounds.HISS[entry["noise"]])
        elif sound.name in sounds.STOPS and entry["burst"]:
            opens = sound.end_ms - release_ms(sound)
            after = through_breath(score, i, 1)
            front = locus(sound, after)[1]
            burst = swell(opens, opens + entry["burst_ms"] + 4.0, 1.5, 0.7 * entry["burst_ms"])
            alone += 10.0 ** ((entry["level"] + lift) / 20.0) * burst[:, None] * shaped(burst_curve(entry, front))
            if entry["breath"] is not None:
                breath = swell(opens + 0.4 * entry["burst_ms"], sound.end_ms + 10.0, 12.0, 25.0)
                alone += 10.0 ** ((entry["breath"] + lift) / 20.0) * breath[:, None] * through
    return alone, over


def noise(score, t, turns, count):
    """The hisses, bursts and breath of a score. A hiss over a voice swells once a turn of it."""
    alone, over = noise_gains(score, t)
    if not alone.any() and not over.any():
        return np.zeros(count)
    # The noise is as long as a power of two, so that its spectrum is quick to take.
    size = 1 << int(np.ceil(np.log2(count)))
    white = np.random.default_rng(score.seed).standard_normal(size) * np.sqrt(RATE / 2.0)
    spectrum = np.fft.rfft(white)
    hz = np.fft.rfftfreq(size, 1.0 / RATE)
    place = np.log2(np.maximum(hz, 1.0) / BAND_HZ[0]) * BANDS_AN_OCTAVE
    now = np.arange(count) / PER_MS
    swells = 1.0 + 0.6 * np.cos(2.0 * np.pi * turns)
    out = np.zeros(count)
    for band in range(len(BAND_HZ)):
        # Each band is a triangle that ends where its neighbours peak, so together they are flat.
        share = np.maximum(0.0, 1.0 - np.abs(place - band))
        cut = np.fft.irfft(spectrum * share, size)[:count]
        out += cut * (np.interp(now, t, alone[:, band]) + np.interp(now, t, over[:, band]) * swells)
    return out


def render(score):
    """A score as samples at RATE, its peak at PEAK_DB under full scale."""
    # The last 20 ms let the last noise close.
    count = int(np.ceil((score.ms + 20.0) * PER_MS))
    t = np.arange(0.0, count / PER_MS + 2.0)
    voiced, turns = voice(score, t, count)
    sound = voiced + noise(score, t, turns, count)
    return sound * 10.0 ** (PEAK_DB / 20.0) / np.max(np.abs(sound))


def wav_bytes(samples):
    """Samples as a 16-bit mono WAV file."""
    pcm = np.round(samples * 32767.0).astype("<i2").tobytes()
    head = b"RIFF" + struct.pack("<I", 36 + len(pcm)) + b"WAVEfmt "
    head += struct.pack("<IHHIIHH", 16, 1, 1, RATE, RATE * 2, 2, 16)
    return head + b"data" + struct.pack("<I", len(pcm)) + pcm
