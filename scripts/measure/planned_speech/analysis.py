"""What a speech clip holds, read every 10 ms: level, voicing, pitch, formants, harmonics and how
periodic it is.

The pitch path and the formant path are both chosen over the whole clip, working back from its
last frame. So this serves a replay of a finished clip and cannot follow a live voice.
"""
from dataclasses import dataclass
from itertools import combinations

import numpy as np
from scipy.signal import butter, get_window, hilbert, lfilter, resample_poly, sosfiltfilt

HOP_S = 0.010
# What a frame is taken to be.
SILENT, VOICED, UNVOICED = 0, 1, 2


@dataclass(eq=False)
class Tracks:
    """One value a frame, on the clip's own clock."""

    frames: int
    level: np.ndarray       # dB, mean square of 20 ms
    low: np.ndarray         # dB within 80 to 900 Hz, where a voice's first harmonics are
    hi: np.ndarray          # dB within 2 to 10 kHz, where a consonant's noise is
    voiced: np.ndarray      # bool
    f0: np.ndarray          # Hz, nan where unvoiced
    strength: np.ndarray    # how periodic the frame is at its pitch, up to 1
    formants: np.ndarray    # (frames, 3) Hz, nan where no three resonances were found
    peak_db: float          # level of the loudest frame


def runs(mask):
    """The stretches of true frames in `mask`, each as (first frame, frame after the last)."""
    out = []
    i = 0
    n = len(mask)
    while i < n:
        if mask[i]:
            j = i
            while j < n and mask[j]:
                j += 1
            out.append((i, j))
            i = j
        else:
            i += 1
    return out


def _frames(x, sr, win_s, hop_s=HOP_S):
    """`x` as overlapping windows of `win_s`, one every `hop_s`, and how many there are.

    Window i starts half a window before sample i * hop, so it is centred on its frame's start.
    """
    width = int(round(win_s * sr))
    hop = int(round(hop_s * sr))
    count = 1 + max(0, (len(x) - 1) // hop)
    padded = np.concatenate([np.zeros(width // 2), x, np.zeros(width)])
    index = np.arange(count)[:, None] * hop + np.arange(width)[None, :]
    return padded[index], count


def level_db(x, sr, win_s=0.020):
    """Mean-square level of each frame, dB."""
    windows, _ = _frames(x, sr, win_s)
    return 10 * np.log10(np.mean(windows * windows, axis=1) + 1e-12)


def band_db(x, sr, lo, hi, win_s=0.010):
    """Mean-square level of each frame within `lo` to `hi` Hz, dB."""
    sos = butter(4, [lo, min(hi, sr / 2 - 100)], btype="band", fs=sr, output="sos")
    windows, _ = _frames(sosfiltfilt(sos, x), sr, win_s)
    return 10 * np.log10(np.mean(windows * windows, axis=1) + 1e-12)


def pitch(x, sr, fmin=70.0, fmax=420.0, win_s=0.040):
    """Pitch of each frame in Hz and how periodic the frame is there.

    The score of a lag is the normalised autocorrelation of the clip under 1 kHz. The lag of each
    frame is the one on the best path through the whole clip, where a jump in pitch between frames
    costs 1.2 an octave and longer lags give up 0.02 an octave, against a drop to the octave below.
    """
    sos = butter(4, 1000, btype="low", fs=sr, output="sos")
    decimate = 4
    y = resample_poly(sosfiltfilt(sos, x), 1, decimate)
    rate = sr // decimate
    windows, count = _frames(y, rate, win_s)
    windows = windows - windows.mean(axis=1, keepdims=True)
    width = windows.shape[1]
    lags = np.arange(int(rate / fmax), int(rate / fmin) + 1)
    score = np.zeros((count, len(lags)))
    for j, lag in enumerate(lags):
        early = windows[:, :width - lag]
        late = windows[:, lag:]
        energy = np.sum(early * early, axis=1) * np.sum(late * late, axis=1)
        score[:, j] = np.sum(early * late, axis=1) / np.sqrt(energy + 1e-12)
    log_hz = np.log2(rate / lags)
    gain = score - 0.02 * np.log2(lags / lags[0])
    jump = -1.2 * np.abs(log_hz[:, None] - log_hz[None, :])      # [to, from]
    best = np.full((count, len(lags)), -1e9)
    came_from = np.zeros((count, len(lags)), dtype=int)
    best[0] = gain[0]
    for i in range(1, count):
        total = best[i - 1][None, :] + jump
        came_from[i] = np.argmax(total, axis=1)
        best[i] = gain[i] + total[np.arange(len(lags)), came_from[i]]
    path = np.zeros(count, dtype=int)
    path[-1] = int(np.argmax(best[-1]))
    for i in range(count - 1, 0, -1):
        path[i - 1] = came_from[i, path[i]]
    strength = score[np.arange(count), path]
    return rate / lags[path], strength


def _lpc(frame, order):
    """Linear-prediction coefficients of one windowed frame, or None for a silent or degenerate one."""
    r = np.correlate(frame, frame, "full")[len(frame) - 1:len(frame) + order]
    if r[0] <= 0:
        return None
    a = np.zeros(order + 1)
    a[0] = 1.0
    error = r[0]
    for i in range(1, order + 1):
        acc = r[i] + np.dot(a[1:i], r[i - 1:0:-1])
        k = -acc / error
        grown = a.copy()
        grown[1:i] = a[1:i] + k * a[i - 1:0:-1]
        grown[i] = k
        a = grown
        error *= (1 - k * k)
        if error <= 0:
            return None
    return a


def formant_candidates(x, sr, rate=11000, order=12, win_s=0.025):
    """Per frame, the resonances linear prediction finds: sorted (centre Hz, bandwidth Hz) pairs
    with a centre within 180 to 5200 Hz and a bandwidth under 700 Hz."""
    common = np.gcd(sr, rate)
    y = resample_poly(x, rate // common, sr // common)
    y = lfilter([1, -0.97], [1], y)
    windows, count = _frames(y, rate, win_s)
    taper = get_window("hamming", windows.shape[1])
    out = []
    for i in range(count):
        a = _lpc(windows[i] * taper, order)
        found = []
        if a is not None:
            for root in np.roots(a):
                if root.imag <= 0:
                    continue
                centre = np.angle(root) * rate / (2 * np.pi)
                width = -np.log(max(abs(root), 1e-9)) * rate / np.pi
                if 180 < centre < 5200 and width < 700:
                    found.append((centre, width))
        out.append(sorted(found))
    return out


def track_formants(candidates):
    """F1 to F3 of every frame, Hz, nan where a frame has no three candidates in range.

    Each frame offers every ordered choice of three of its candidates that fits the ranges below.
    The choices are joined into the path that costs least over the whole clip: narrow resonances
    near the usual places cost little, and a jump between frames costs 6 an octave, less across a
    gap of frames that offer nothing.
    """
    count = len(candidates)
    usual = np.array([550.0, 1650.0, 2750.0])
    lowest = np.array([200.0, 700.0, 1500.0])
    highest = np.array([1100.0, 2800.0, 3800.0])
    choices = []
    for found in candidates:
        options = []
        if len(found) >= 3:
            for trio in combinations(range(len(found)), 3):
                centres = np.array([found[k][0] for k in trio])
                widths = np.array([found[k][1] for k in trio])
                if np.all(centres >= lowest) and np.all(centres <= highest):
                    local = np.sum(widths) / 400.0 + 0.3 * np.sum(np.abs(np.log2(centres / usual)))
                    options.append((centres, local))
        choices.append(options)
    formants = np.full((count, 3), np.nan)
    with_options = [i for i in range(count) if choices[i]]
    if not with_options:
        return formants
    cost = np.array([option[1] for option in choices[with_options[0]]])
    came_from = [None]
    for a, b in zip(with_options[:-1], with_options[1:]):
        before = np.array([option[0] for option in choices[a]])
        after = np.array([option[0] for option in choices[b]])
        jump = np.sum(np.abs(np.log2(after[:, None, :] / before[None, :, :])), axis=2)   # [to, from]
        jump_cost = 6.0 / (1 + 0.5 * (b - a - 1))
        total = cost[None, :] + jump_cost * jump
        back = np.argmin(total, axis=1)
        cost = total[np.arange(len(after)), back] + np.array([option[1] for option in choices[b]])
        came_from.append(back)
    k = int(np.argmin(cost))
    for j in range(len(with_options) - 1, -1, -1):
        i = with_options[j]
        formants[i] = choices[i][k][0]
        if came_from[j] is not None:
            k = int(came_from[j][k])
    return formants


def _median_of_five(v):
    """Each value that is not nan replaced by the median of the values within two frames of it."""
    out = v.copy()
    for i in range(len(v)):
        near = v[max(0, i - 2):i + 3]
        near = near[~np.isnan(near)]
        if len(near) and not np.isnan(v[i]):
            out[i] = np.median(near)
    return out


def analyze(x, sr):
    """The tracks of a clip before any decision about consonants: see Tracks."""
    level = level_db(x, sr)
    count = len(level)
    f0, strength = pitch(x, sr)
    low = band_db(x, sr, 80, 900, 0.020)[:count]
    hi = band_db(x, sr, 2000, 10000, 0.010)[:count]
    peak_db = np.max(level)
    voiced = (strength[:count] > 0.55) & (low > np.max(low) - 32) & (level > peak_db - 40)
    # A one-frame dropout inside a voiced stretch is closed, and a stretch under three frames is
    # dropped: neither is long enough to be a decision about the voice.
    for i in range(1, count - 1):
        if not voiced[i] and voiced[i - 1] and voiced[i + 1]:
            voiced[i] = True
    length = 0
    for i in range(count + 1):
        if i < count and voiced[i]:
            length += 1
        else:
            if 0 < length < 3:
                voiced[i - length:i] = False
            length = 0
    formants = track_formants(formant_candidates(x, sr)[:count])
    for k in range(formants.shape[1]):
        formants[:, k] = _median_of_five(formants[:, k])
    return Tracks(frames=count, level=level, low=low, hi=hi, voiced=voiced, f0=np.where(voiced, f0[:count], np.nan),
                  strength=strength[:count], formants=formants, peak_db=peak_db)


def refine_f0(x, sr, f0, voiced, win_s=0.030):
    """The pitch track made finer than the lag grid of pitch(), which steps 30 cents at 200 Hz.

    Each frame's pitch moves, within 70 cents, to where a comb over its harmonics up to 2.2 kHz
    reads most. Then every frame inside a voiced stretch takes the median of itself and its two
    neighbours.
    """
    width = int(win_s * sr)
    taper = np.hanning(width)
    nfft = 16384
    hop = int(HOP_S * sr)
    padded = np.concatenate([np.zeros(width // 2), x, np.zeros(width)])
    bin_hz = sr / nfft
    cents = np.arange(-70.0, 71.0, 2.0)
    out = f0.copy()
    for i in np.where(voiced & ~np.isnan(f0))[0]:
        spectrum = np.abs(np.fft.rfft(padded[i * hop:i * hop + width] * taper, nfft))
        harmonics = np.arange(1, max(2, int(2200.0 / f0[i])) + 1)
        tries = f0[i] * 2 ** (cents / 1200.0)
        bins = np.round(tries[:, None] * harmonics[None, :] / bin_hz).astype(int)
        out[i] = tries[int(np.argmax(np.sum(spectrum[bins], axis=1)))]
    for a, b in runs(voiced & ~np.isnan(out)):
        if b - a >= 3:
            stretch = out[a:b].copy()
            for i in range(1, b - a - 1):
                out[a + i] = np.median(stretch[i - 1:i + 2])
    return out


def front_end(x, sr, bridge=3):
    """analyze(), then three corrections to where the voice is taken to start and stop.

    A voicing dropout of up to `bridge` frames inside a loud voiced stretch is bridged, with the
    pitch drawn straight across it. A voiced stretch starts when the voice's low band arrives:
    leading frames still made of noise go back to the noise. And a soft first glottal frame just
    before a stretch is taken into it.
    """
    tracks = analyze(x, sr)
    voiced = tracks.voiced.copy()
    f0 = tracks.f0.copy()
    level = tracks.level
    low = tracks.low
    count = tracks.frames
    for a, b in runs(~voiced):
        inside = 0 < a and b < count
        if inside and b - a <= bridge and level[a:b].min() > min(level[a - 1], level[b]) - 8.0:
            voiced[a:b] = True
            f0[a:b] = np.interp(np.arange(a, b), [a - 1, b], [f0[a - 1], f0[b]])
    for a, b in runs(voiced):
        i = a
        while i < b - 2 and low[i] < np.max(low[i:min(b, i + 7)]) - 12.0 and level[i] - low[i] > 3.0:
            voiced[i] = False
            f0[i] = np.nan
            i += 1
        soft_start = (i == a and a > 0 and not voiced[a - 1] and tracks.strength[a - 1] > 0.7
                      and level[a - 1] - low[a - 1] < 3.5 and level[a - 1] > tracks.peak_db - 45.0)
        if soft_start:
            voiced[a - 1] = True
            f0[a - 1] = f0[a]
    tracks.voiced = voiced
    tracks.f0 = refine_f0(x, sr, np.where(voiced, f0, np.nan), voiced)
    return tracks


def classify(tracks, noise_floor_db=42.0):
    """Each frame as SILENT, VOICED or UNVOICED.

    An unvoiced frame counts as sound when it is within `noise_floor_db` of the clip's loudest
    frame, or within 30 dB of the clip's strongest frame from 2 kHz up.
    """
    count = tracks.frames
    voiced = tracks.voiced
    hi = tracks.hi
    classes = np.zeros(count, int)
    classes[voiced] = VOICED
    loud = (tracks.level > tracks.peak_db - noise_floor_db) | (hi > hi.max() - 30.0)
    classes[(~voiced) & loud] = UNVOICED
    # A lone unvoiced frame after a voiced stretch is that stretch's tail, not a consonant.
    for a, b in runs(classes == UNVOICED):
        alone_after_voice = b - a == 1 and a > 0 and classes[a - 1] == VOICED
        if alone_after_voice and not (b < count and classes[b] == VOICED):
            classes[a] = SILENT
    return classes


def periodicity(x, sr, f0, low_band=(80.0, 900.0), top_band=(2000.0, 8000.0)):
    """How periodic each frame is at its pitch, in two bands: (low, top), each from -1 to 1.

    low is the normalised autocorrelation of the low band's waveform, at the lag within 6 percent
    of the pitch period where it reads most. top is that of the top band's envelope at the same
    lag or two samples either side of it, and not at its own best lag, so noise reads near 0 and
    not the largest of many chance values. The envelope is taken less its running mean over one
    period, so the rise and fall of a burst is not taken for a period. The windows are short, so a
    short aspiration is not averaged with the vowel after it: 2.5 periods and at least 20 ms for
    the low band, 3 periods and at least 30 ms for the top.

    f0: Hz for every frame, its gaps filled by the caller.
    """
    low_wave = sosfiltfilt(butter(4, list(low_band), "band", fs=sr, output="sos"), x)
    top_wave = sosfiltfilt(butter(4, list(top_band), "band", fs=sr, output="sos"), x)
    envelope = sosfiltfilt(butter(2, 700.0, "low", fs=sr, output="sos"), np.abs(hilbert(top_wave)))
    count = len(f0)
    hop = int(HOP_S * sr)
    margin = int(0.06 * sr)
    low_wave = np.concatenate([np.zeros(margin), low_wave, np.zeros(margin)])
    envelope = np.concatenate([np.zeros(margin), envelope, np.zeros(margin)])
    low = np.zeros(count)
    top = np.zeros(count)

    def at_lag(segment, lag):
        """Normalised autocorrelation of a segment at one lag."""
        early = segment[:-lag]
        late = segment[lag:]
        return float(np.sum(early * late) / (np.sqrt(np.sum(early * early) * np.sum(late * late)) + 1e-20))

    for i in range(count):
        period = sr / f0[i]
        centre = i * hop + margin
        width = int(max(0.020 * sr, 2.5 * period))
        segment = low_wave[centre - width // 2:centre + width // 2]
        lags = list(range(int(period * 0.94), int(period * 1.06) + 2))
        scores = [at_lag(segment, lag) for lag in lags]
        best = int(np.argmax(scores))
        low[i] = scores[best]
        width = int(max(0.030 * sr, 3.0 * period))
        lag = lags[best]
        half = lag // 2
        segment = envelope[centre - width // 2 - half:centre + width // 2 + half + 1]
        running_mean = np.convolve(segment, np.ones(2 * half + 1) / (2 * half + 1), mode="same")
        segment = (segment - running_mean)[half:-half]
        top[i] = max(at_lag(segment, near) for near in (lag - 2, lag, lag + 2))
    return low, top


def harmonic_amps(x, sr, f0, voiced, harmonics, periods):
    """Amplitude of each harmonic of every voiced frame, dB, where a sine of amplitude 1 reads 0.

    A harmonic is the energy within half a harmonic spacing of it, in a window of `periods` pitch
    periods (16 to 40 ms), so a gliding pitch or a fast onset is not read low. Frames that are not
    voiced, and harmonics within 300 Hz of half the sample rate, stay at -120.
    """
    count = len(f0)
    hop = int(HOP_S * sr)
    nfft = 8192
    margin = int(0.025 * sr)
    bin_hz = sr / nfft
    padded = np.concatenate([np.zeros(margin), x, np.zeros(2 * margin)])
    amps = np.full((count, harmonics), -120.0)
    for i in np.where(voiced & ~np.isnan(f0))[0]:
        width = int(np.clip(periods / f0[i], 0.016, 0.040) * sr)
        taper = np.hanning(width)
        centre = i * hop + margin
        start = centre - width // 2
        power = np.abs(np.fft.rfft(padded[start:start + width] * taper, nfft)) ** 2
        running = np.concatenate([[0.0], np.cumsum(power)])
        highest = min(harmonics, int((sr / 2 - 300) / f0[i]))
        number = np.arange(1, highest + 1)
        below = np.round((number - 0.5) * f0[i] / bin_hz).astype(int)
        above = np.round((number + 0.5) * f0[i] / bin_hz).astype(int)
        energy = (running[above] - running[below]) * 4.0 / (nfft * np.sum(taper ** 2))
        amps[i, :highest] = 10 * np.log10(energy + 1e-12)
    return amps
