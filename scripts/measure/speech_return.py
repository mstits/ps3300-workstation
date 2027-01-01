"""Compare the motion of three speech bands in paired recordings. No device access.

Fit one delay on the first pair, then freeze it for all other pairs.
This measures the mono return. Each physical panel can contribute to every band.
"""
import argparse
import math
from pathlib import Path

import numpy as np
from scipy.signal import resample_poly

from speech_focus import read

RATE = 16000
STEP_MS = 5
HOP = RATE * STEP_MS // 1000
WINDOW = 4 * HOP
LIMIT = 100 // STEP_MS
EDGES = (100, 900, 3000, 7900)
PEAK_WIDTH = 6 * HOP  # 30 ms


def samples(path, target_rate, *, min_rate=RATE):
    rate, data = read(path)
    if rate < min_rate:
        raise ValueError(f"Need at least {min_rate / 1000:g} kHz audio in {path}")
    if np.abs(data).max() >= 1 or not 1 <= len(data) / rate <= 120:
        raise ValueError(f"Need 1 to 120 seconds of unclipped mono audio in {path}")
    return resample_poly(data, target_rate, rate)


def features(path, *, split_middle=False):
    data = samples(path, RATE)
    frames = np.lib.stride_tricks.sliding_window_view(data, WINDOW)[::HOP]
    spectrum = np.abs(np.fft.rfft(frames * np.hanning(WINDOW), axis=1))**2
    freqs = np.fft.rfftfreq(WINDOW, 1 / RATE)
    edges = (100, 900, 1500, 3000, 7900) if split_middle else EDGES
    power = np.stack([spectrum[:, (lo <= freqs) & (freqs < hi)].sum(axis=1)
                      for lo, hi in zip(edges, edges[1:])], axis=1)
    high = power.sum(axis=1).max()
    if high < 1e-12:
        raise ValueError(f"No measurable signal in {path}")
    if split_middle:
        # Gate on the sum before taking logs. The outer bands affect the
        # reference peak but must never select speech frames on their own.
        power = np.column_stack((power[:, 1] + power[:, 2], power[:, 1:3]))
    # One floor for all three bands. Preserve the balance within each take.
    return 10 * np.log10(np.maximum(power / high, 1e-6))


def weak_returns(x, y):
    """Find strong 100 to 3000 Hz reference stretches missing across 25 to 55 ms.

    Inputs are features() levels relative to each take's peak total power.
    Return frame counts and half-open ranges of reference window centres
    in ms. These are places to listen, not proof of missed MIDI or words.
    """
    if x.shape != y.shape or x.ndim != 2 or x.shape[1] != 3 or len(x) <= LIMIT:
        raise ValueError("Expected aligned three-band features")
    if not np.isfinite(x).all() or not np.isfinite(y).all():
        raise ValueError("Expected finite band levels")

    def lower_power(levels):
        return np.sum(10 ** (levels[:, :2] / 10), axis=1)

    strong = lower_power(x[:-LIMIT]) >= 10 ** (-12 / 10)
    reply = lower_power(y)
    weak = strong.copy()
    for ms in range(25, 56, STEP_MS):
        lag = ms // STEP_MS
        weak &= reply[lag:lag + len(strong)] < 10 ** (-25 / 10)
    edges = np.flatnonzero(np.diff(np.r_[0, weak, 0])).reshape(-1, 2)
    centre = WINDOW * 500 // RATE
    runs = [(centre + a * STEP_MS, centre + b * STEP_MS)
            for a, b in edges.tolist() if (b - a) * STEP_MS >= 50]
    return int(strong.sum()), int(weak.sum()), runs


def high_band(path):
    """Power centroid in a strong, dominant 2 to 10 kHz band, NaN otherwise.

    Match the extent of the live brightness reading. Use the same 20 ms
    windows and 5 ms steps on both recordings, with no pitch classifier.
    A bright vowel or a whistle can also pass this test.
    """
    rate = 24000
    data = samples(path, rate, min_rate=rate)
    hop = rate * STEP_MS // 1000
    width = 4 * hop
    frames = np.lib.stride_tricks.sliding_window_view(data, width)[::hop]
    power = np.abs(np.fft.rfft(frames * np.hanning(width), axis=1))**2
    hz = np.fft.rfftfreq(width, 1 / rate)
    band = (hz >= 2000) & (hz < 10000)
    total = power[:, (hz >= 50) & (hz < 10000)].sum(axis=1)
    high = power[:, band]
    energy = high.sum(axis=1)
    active = (energy > total.max() * .001) & (energy >= total * .5)
    result = np.full(len(frames), np.nan)
    result[active] = high[active] @ hz[band] / energy[active]
    return result


def bursts(bright):
    """Group consecutive bright frames, retaining each last frame's full width."""
    active = np.isfinite(bright)
    starts = np.flatnonzero(active & ~np.r_[False, active[:-1]])
    ends = np.flatnonzero(active & ~np.r_[active[1:], False])
    return [(int(i)*STEP_MS, int(j)*STEP_MS+20) for i, j in zip(starts, ends, strict=True)]


def burst_power(data, span, delay):
    """One-sided mean-square power per 50 Hz bin, using source times at 24 kHz."""
    start, end = span
    if not (0 <= start and start+20 <= end and (end-start) % STEP_MS == 0
            and delay >= 0 and (end+delay)*24 <= len(data)):
        raise ValueError("Incomplete balance window")
    clip = data[(start+delay)*24:(end+delay)*24]
    frames = np.lib.stride_tricks.sliding_window_view(clip, 480)[::STEP_MS*24]
    window = np.hanning(480)
    power = (abs(np.fft.rfft(frames * window, axis=1))**2).mean(axis=0)
    if not np.isfinite(power).all():
        raise ValueError("Nonfinite balance window")
    power[1:-1] *= 2
    return power / (480 * (window @ window))


def carrier_levels(data, span, delay):
    """Absolute dBFS near 5.3 and 7.3 kHz, inclusive ±200 Hz, floored at −120."""
    power = burst_power(data, span, delay)
    return tuple(10*math.log10(max(power[k-4:k+5].sum(), 1e-12)) for k in (106, 146))


def high_power(data):
    """Mean square from 3 to 7.9 kHz in 20 ms Hann windows at RATE."""
    frames = np.lib.stride_tricks.sliding_window_view(data, WINDOW)[::HOP]
    window = np.hanning(WINDOW)
    spectrum = np.abs(np.fft.rfft(frames * window, axis=1))**2
    hz = np.fft.rfftfreq(WINDOW, 1/RATE)
    return 2 * spectrum[:, (hz >= 3000) & (hz < 7900)].sum(axis=1) / (WINDOW * (window @ window))


def burst_levels(source, reply, bright, pitch, lag):
    """Absolute 3 to 7.9 kHz dBFS during bright starts and quiet voiced windows.

    Select solely on the source. Centre each 60 ms pitch window on the
    corresponding 20 ms spectrum, and omit the last 100 ms at every lag.
    """
    if not 0 <= lag <= LIMIT or len(reply) < len(source):
        raise ValueError("Incomplete aligned return")

    x = high_power(source)[:-LIMIT]
    y = high_power(reply)[lag:lag+len(x)]
    voiced = np.zeros(len(x), dtype=bool)
    voiced[4:] = np.isfinite(pitch[:len(x)-4])
    burst = np.isfinite(bright[:len(x)])
    voiced &= ~burst
    if voiced.sum() < 40 or burst.sum() < 10:
        raise ValueError("Insufficient bright or voiced frames")
    quiet = voiced & (x <= np.percentile(x[voiced], 25))
    masks = burst, quiet
    levels = [float(10*np.log10(max(np.median(y[m]), 1e-12))) for m in masks]
    return [int(m.sum()) for m in masks], levels


def high_score(x, y, lag):
    """Count missing windows against the return. Report bias on paired windows only."""
    if x.shape != y.shape or len(x) <= LIMIT or not 0 <= lag <= LIMIT:
        raise ValueError("Expected matching tracks and a delay from 0 to 100 ms")
    ref = x[:-LIMIT]
    delta = y[lag:lag+len(ref)] - ref
    heard = delta[np.isfinite(delta)]
    bias = float(np.median(heard)) if heard.size else None
    return int(np.isfinite(ref).sum()), heard.size, int((np.abs(heard) <= 500).sum()), bias


def pitches(path):
    """Keep the dominant periodicity of confident frames. Leave all others missing."""
    from analyze import f0

    rate = 8000
    data = samples(path, rate)
    frames = np.lib.stride_tricks.sliding_window_view(data, rate * 60 // 1000)[::rate * STEP_MS // 1000]
    rms = np.sqrt(np.mean(frames**2, axis=1))
    hz = np.full(len(frames), np.nan)
    for i in np.flatnonzero(rms > 0.05 * rms.max()):
        frame = frames[i] - frames[i].mean()
        power = frame @ frame
        if power < 1e-12:
            continue
        estimate = f0(frames[i], rate, 60, 350)
        if not np.isfinite(estimate):
            continue
        period = round(rate / estimate)
        if frame[:-period] @ frame[period:] > 0.5 * power:
            hz[i] = estimate
    return hz


def pitch_score(x, y, lag):
    # A missing return counts as a miss. Do not hide octave errors.
    if x.shape != y.shape or len(x) <= LIMIT or not 0 <= lag <= LIMIT:
        raise ValueError("Expected matching tracks and a delay from 0 to 100 ms")
    ref = x[:-LIMIT]
    chosen = np.isfinite(ref)
    if chosen.sum() < 100:
        raise ValueError("Less than half a second of pitched reference")
    cents = 1200 * np.log2(y[lag:lag+len(ref)][chosen] / ref[chosen])
    return len(cents), int(np.isfinite(cents).sum()), int((np.abs(cents) < 100).sum())


def pitch_delay(x, y):
    scores = [pitch_score(x, y, lag)[2] for lag in range(LIMIT + 1)]
    if min(scores) == max(scores):
        raise ValueError("Cannot fit a pitch delay from constant scores. Supply --delay-ms.")
    return int(np.argmax(scores))


def plan_score(voice, log, delay_ms):
    """Compare LEFT decisions in the speech probes (8 foot, zero COARSE) to the source."""
    if delay_ms not in range(0, 101, 10):
        raise ValueError("Supply a fixed --delay-ms in multiples of 10 for the control log")
    ticks = np.genfromtxt(log, delimiter="\t", names=True, ndmin=1)
    hz = pitches(voice)
    # 60 ms frames every 5 ms, one controller row per complete 10 ms.
    if len(ticks) != (len(hz)-1)//2 + 6 or not np.array_equal(ticks["k"], np.arange(1, len(ticks)+1)):
        raise ValueError("Need the complete control log of this take")
    left, fine = ticks["low1"], ticks["fine1"]
    if not np.all((ticks["n1"] == (left >= 0)) & (ticks["coarse1"] == 64)):
        raise ValueError("Need at most one LEFT note and centered COARSE")
    if not np.all((fine >= 0) & (fine <= 127) & ((left == -1) | ((left >= 48) & (left <= 96)))):
        raise ValueError("Invalid pitch control or key")
    # Frame zero is centered at 30 ms. Row zero is the 10 ms tick.
    ref = 69 + 12 * np.log2(hz[::2][:-10] / 440)
    count = int(np.isfinite(ref).sum())
    if count < 50:
        raise ValueError("Less than half a second of pitched reference")
    offset = 2 + delay_ms // 10
    midi = left - 12 + (fine - 64) / np.where(fine >= 64, 63, 64)
    matches = np.abs(midi[offset:offset+len(ref)] - ref) < 1
    cuts = np.r_[0, np.flatnonzero(np.diff(left)) + 1, len(left)]
    runs = np.diff(cuts)[left[cuts[:-1]] >= 0]
    return count, int(matches.sum()), int(ticks["starts"].sum()), len(runs), int((runs < 5).sum())


def pair(voice, synth, extract=features):
    x, y = extract(voice), extract(synth)
    n = min(len(x), len(y))
    if abs(len(x) - len(y)) > 1:
        raise ValueError("Use aligned recordings covering the same interval")
    return x[:n], y[:n]


def correlation(x, y):
    a, b = x - x.mean(), y - y.mean()
    denom = math.sqrt(float(a @ a) * float(b @ b))
    return None if denom <= 1e-8 else float(a @ b) / denom


def _peak_power(x):
    frames = np.lib.stride_tricks.sliding_window_view(x, PEAK_WIDTH)[::2 * HOP]
    return np.abs(np.fft.rfft(frames * np.hanning(PEAK_WIDTH), axis=1))**2


def _motion_bands(power):
    """Locate overlapping windows with one strong, fast-moving upper tone.

    At 16 kHz, 30 ms Hann windows give 33 1/3 Hz bins. Compare each
    peak with the peak four hops later. Two different tones trading
    strength can also pass this test. This is a listening cue.
    """
    floor = power.sum(axis=1).max() * 1e-5
    for start, stop in ((33, 75), (75, 200)):
        band = power[:, start:stop]
        total = band.sum(axis=1)
        active = total > max(floor, np.percentile(total, 99) * 10**(-22/10))
        peak = band.argmax(axis=1)
        # Pad with zero so a peak at the band edge is counted only once.
        padded = np.pad(band, ((0, 0), (1, 1)))
        near = np.take_along_axis(padded, peak[:, None] + np.arange(3), axis=1).sum(axis=1)
        tonal = active & (near > .55 * total)
        continuous = np.lib.stride_tricks.sliding_window_view(active, 5).all(axis=1)
        fast = continuous & tonal[4:] & tonal[:-4] & (np.abs(peak[4:] - peak[:-4]) >= 6)
        yield active, tonal, fast, peak


def tonal_motion(x):
    return [(int(active.sum()), int(tonal.sum()), int(fast.sum()))
            for active, tonal, fast, _ in _motion_bands(_peak_power(x))]


def _aligned_power(voice, synth, delay_ms):
    """Compare the same reference interval at every delay.

    Keep the source interval fixed across delays. Align samples before
    framing so a 5 ms offset survives the 10 ms analysis hop.
    """
    if delay_ms not in range(0, 101, STEP_MS):
        raise ValueError("Expected a delay of 0 to 100 ms in 5 ms steps")
    n = min(len(voice), len(synth)) - LIMIT * HOP
    if n < RATE // 2 or abs(len(voice) - len(synth)) > HOP:
        raise ValueError("Use aligned recordings covering the same interval")
    start = int(delay_ms) * RATE // 1000
    return _peak_power(voice[:n]), _peak_power(synth[start:start+n])


def _aligned_bands(voice, synth, delay_ms):
    x, y = _aligned_power(voice, synth, delay_ms)
    return zip(_motion_bands(x), _motion_bands(y))


def peak_match(voice, synth, delay_ms):
    """Count tonal source frames, tonal replies to them and replies within 100 Hz."""
    counts = []
    for a, b in _aligned_bands(voice, synth, delay_ms):
        _, source, _, x = a
        _, returned, _, y = b
        both = source & returned
        same = both & (np.abs(x - y) <= 3)
        counts.append((int(source.sum()), int(both.sum()), int(same.sum())))
    return counts


def _harmonic_frames(tonal, x, source_hz):
    # The 30 ms peak frame starts every 10 ms. The 60 ms pitch frame
    # starts every 5 ms. Match the two centre times, skipping the lead.
    index = np.arange(len(x))*2 - 3
    if index[-1] >= len(source_hz):
        raise ValueError("Pitch track ends before the last reference window")
    frames = np.flatnonzero(tonal & (index >= 0))
    pitch = source_hz[index[frames]]
    keep = frames[np.isfinite(pitch) & (pitch > 0)]
    hz = source_hz[index[keep]]
    ratio = (x[keep] + 33) * RATE / PEAK_WIDTH / hz
    order = np.rint(ratio)
    resolved = (hz > 200) & (np.abs(ratio - order) <= .2)
    return keep, index[keep], hz, ratio, order, resolved


def harmonic_match(voice, synth, source_hz, delay_ms):
    """Match odd and even source partials in the 1100 to 2500 Hz band.

    The median peak/pitch ratio uses every pitched tonal source frame.
    Parity needs better separation. Keep peaks within one fifth of a
    harmonic spacing, with pitch above twice the 100 Hz match tolerance.
    The summed reply cannot identify which panel produced the sound.
    """
    if len(synth) < len(voice) or source_hz.ndim != 1:
        raise ValueError("Expected a complete recording of the synth and one reference pitch track")
    (_, tonal, _, x), (_, returned, _, y) = next(_aligned_bands(voice, synth[:len(voice)], delay_ms))
    keep, _, hz, ratio, order, resolved = _harmonic_frames(tonal, x, source_hz)
    reply_order = np.rint((y[keep] + 33) * RATE / PEAK_WIDTH / hz)
    same = returned[keep] & (np.abs(x[keep] - y[keep]) <= 3) & (reply_order == order)
    median = float(np.median(ratio)) if len(ratio) else None
    rows = []
    for parity in (1, 0):
        use = resolved & (order % 2 == parity)
        rows.append((int(use.sum()), int((use & same).sum())))
    return median, *rows


def _partial_power(power, frames, hz):
    bins = np.rint(hz[:, None] * [1, 5, 6] * PEAK_WIDTH / RATE).astype(int)
    return power[frames[:, None, None], bins[:, :, None] + [-1, 0, 1]].sum(axis=2)


def _partial_frames(voice, synth, source_hz, return_hz, delay_ms):
    """Return source eligibility, retained frame indices and paired partial powers."""
    if len(synth) < len(voice) or source_hz.ndim != 1 or return_hz.ndim != 1:
        raise ValueError("Expected a complete recording of the synth and two pitch tracks")
    a, b = _aligned_power(voice, synth[:len(voice)], delay_ms)
    _, tonal, _, peak = next(_motion_bands(a))
    frames, index, hz, _, order, resolved = _harmonic_frames(tonal, peak, source_hz)
    fifth = resolved & (order == 5)
    # At the largest delays a final 60 ms pitch frame may extend beyond
    # the recording. Count that reply as missing without shrinking the source.
    if len(return_hz) < (len(voice) - 2 * PEAK_WIDTH) // HOP + 1:
        raise ValueError("Incomplete return pitch track")
    delayed = index + delay_ms // STEP_MS
    use = fifth & (delayed < len(return_hz))
    frames, hz, reply = frames[use], hz[use], return_hz[delayed[use]]
    semitone = 2 ** (100 / 1200)
    close = (reply > hz / semitone) & (reply < hz * semitone)
    x = _partial_power(a, frames[close], hz[close])
    y = _partial_power(b, frames[close], reply[close])
    valid = (x[:, 0] > 0) & (y[:, 0] > 0)
    return int(fifth.sum()), frames[close][valid], x[valid], y[valid]


def _partial_db(power):
    with np.errstate(divide="ignore"):
        return 10 * np.log10(power[:, 1:] / power[:, :1])


def partial_levels(voice, synth, source_hz, return_hz, delay_ms):
    """Compare fifth and sixth relative to first on paired source-fifth windows."""
    n, frames, x, y = _partial_frames(voice, synth, source_hz, return_hz, delay_ms)

    def summary(power):
        if not len(power):
            return None, None, 0
        f5, f6 = np.median(_partial_db(power), axis=0)
        return float(f5), float(f6), int((power[:, 1] > power[:, 2]).sum())

    return n, len(frames), summary(x), summary(y)


def paired_partials(voice, baseline, candidate, source_hz, baseline_hz, candidate_hz, delay_ms):
    """Measure changes on common frames, counting misses against all eligible frames.

    Each take reports retained windows, both partials within 6 dB, and median
    absolute errors for fifth and sixth. Deltas are candidate minus baseline
    per frame, then median across frames, for levels and absolute errors.
    """
    n, a, ref_a, base = _partial_frames(voice, baseline, source_hz, baseline_hz, delay_ms)
    _, b, ref_b, trial = _partial_frames(voice, candidate, source_hz, candidate_hz, delay_ms)
    common, i, j = np.intersect1d(a, b, assume_unique=True, return_indices=True)
    base, trial = _partial_db(base), _partial_db(trial)
    err_a = np.abs(base - _partial_db(ref_a))
    err_b = np.abs(trial - _partial_db(ref_b))

    def medians(values):
        return tuple(map(float, np.median(values, axis=0))) if len(values) else (None, None)

    def summary(errors, indices):
        hits = np.all(errors <= 6, axis=1)
        return len(errors), int(hits.sum()), *medians(errors[indices])

    return (n, len(common), summary(err_a, i), summary(err_b, j),
            medians(trial[j] - base[i]), medians(err_b[j] - err_a[i]))


def motion_match(voice, synth, delay_ms):
    """Compare rapid windows at the same time and both peak frequencies."""
    counts = []
    for a, b in _aligned_bands(voice, synth, delay_ms):
        _, _, source, x = a
        _, _, returned, y = b
        together = source & returned
        near = np.abs(x - y) <= 3  # 100 Hz at each end
        rising_x = x[4:] > x[:-4]
        rising_y = y[4:] > y[:-4]
        same = together & near[:-4] & near[4:] & (rising_x == rising_y)
        counts.append((int(source.sum()), int(returned.sum()), int(together.sum()), int(same.sum())))
    return counts


def aligned(x, y, lag):
    if x.shape != y.shape or len(x) <= LIMIT or not 0 <= lag <= LIMIT:
        raise ValueError("Expected matching tracks and a delay from 0 to 100 ms")
    # Same reference frames at every lag. Do not reward simultaneous silence.
    a = x[:-LIMIT]
    active = a.max(axis=1) > -30
    if active.sum() < 100:
        raise ValueError("Less than half a second of active reference")
    return a[active], y[lag:lag + len(a)][active]


def levels(a, b):
    return [correlation(x, y) for x, y in zip(a.T, b.T)]


def delay(x, y):
    scores = []
    for lag in range(LIMIT + 1):
        corr = levels(*aligned(x, y, lag))
        if None in corr:
            raise ValueError("Cannot estimate delay from a constant band")
        scores.append(sum(corr) / len(corr))
    return int(np.argmax(scores))


def score(x, y, lag):
    a, b = aligned(x, y, lag)
    return len(a), levels(a, b), levels(np.diff(a, axis=1), np.diff(b, axis=1))


def quartile_span(selector, values):
    low, high = np.percentile(selector, (25, 75))
    if high <= low:
        return None
    return float(np.median(values[selector >= high]) - np.median(values[selector <= low]))


def vowel_contrast(source, reply, lag):
    """Separate an inverted or late response from a lack of contrast."""
    a, b = aligned(source, reply[:len(source)], lag)
    x, y = a[:, 2] - a[:, 1], b[:, 2] - b[:, 1]
    return len(x), quartile_span(x, x), quartile_span(x, y), quartile_span(y, y), correlation(x, y)


def contrast(x, y, lag):
    """Contrast between source-selected quartiles of adjacent band ratios in dB."""
    if x.ndim != 2 or x.shape[1] != 3 or not (np.isfinite(x).all() and np.isfinite(y).all()):
        raise ValueError("Expected three finite band levels per frame")
    source, reply = aligned(x, y, lag)
    rows = []
    for a, b in zip(np.diff(source, axis=1).T, np.diff(reply, axis=1).T):
        src = quartile_span(a, a)
        rows.append((src, quartile_span(a, b), correlation(a, b) if src is not None else None))
    return len(source), rows


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("files", type=Path, nargs="+", help="Reference return [reference return ...]")
    parser.add_argument("--delay-ms", type=int, choices=range(0, 101, STEP_MS))
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--pitch", action="store_true", help="Count frames within one semitone of the reference")
    mode.add_argument("--motion", action="store_true", help="Count rapid narrow tones. With --delay-ms, match their timing and frequency.")
    mode.add_argument("--peaks", action="store_true", help="Compare sustained and moving tonal peaks at a fixed --delay-ms")
    mode.add_argument("--harmonics", action="store_true", help="Separate odd and even 1100 to 2500 Hz peak matches at a fixed --delay-ms")
    mode.add_argument("--partial-levels", action="store_true", help="Measure fifth and sixth relative to first at a fixed --delay-ms")
    mode.add_argument("--paired-partials", action="store_true",
                      help="Compare fifth and sixth on common windows. Supply --delay-ms and source baseline candidate WAVs.")
    mode.add_argument("--brightness", action="store_true", help="Compare strong high-band centroids at a fixed --delay-ms")
    mode.add_argument("--weak-returns", action="store_true", help="Locate weak 100 to 3000 Hz responses across delays of 25 to 55 ms")
    mode.add_argument("--contrast", action="store_true", help="Compare adjacent band ratios in source-selected windows at a fixed --delay-ms")
    mode.add_argument("--vowel-contrast", action="store_true",
                      help="Compare 1500 to 3000 Hz with 900 to 1500 Hz in strong source mid-band frames at a fixed --delay-ms")
    mode.add_argument("--burst-levels", action="store_true",
                      help="Measure return power from 3 to 7.9 kHz for bright and quiet voiced source windows")
    mode.add_argument("--carrier-bands", action="store_true",
                      help="Compare absolute levels near 5.3 and 7.3 kHz per source burst at a fixed --delay-ms")
    mode.add_argument("--plan", action="store_true", help="Compare reference WAV and custom speech TSV pairs with --delay-ms")
    args = parser.parse_args()
    if args.paired_partials:
        if args.delay_ms is None or len(args.files) != 3:
            parser.error("--paired-partials requires --delay-ms and source baseline candidate WAVs")
        n, common, base, trial, change, error_change = paired_partials(
            *(samples(path, RATE) for path in args.files), *(pitches(path) for path in args.files), args.delay_ms)

        def db(values, width):
            return "  ".join(f"{'n/a':>{width}}" if v is None else f"{v:{width}.2f}" for v in values)

        print("setting    delay_ms  eligible  retained  common  both_within_6dB  common_abs_err5_dB  common_abs_err6_dB")
        for label, (kept, hits, *errors) in (("baseline", base), ("candidate", trial)):
            print(f"{label:9}  {args.delay_ms:8}  {n:8}  {kept:8}  {common:6}  {hits:15}  {db(errors, 18)}")
        print("common_median_delta  level5_dB  level6_dB  abs_err5_dB  abs_err6_dB")
        print(f"candidate-baseline   {db(change, 9)}  {db(error_change, 11)}")
        return
    if len(args.files) % 2:
        parser.error("Expected pairs of reference and instrument files")
    if args.carrier_bands:
        if args.delay_ms is None:
            parser.error("--carrier-bands requires --delay-ms")
        print("pair  delay_ms  start_ms  end_ms  source_5300_dbfs  source_7300_dbfs  return_5300_dbfs  return_7300_dbfs")
        for i, (source, reply) in enumerate(zip(args.files[::2], args.files[1::2]), 1):
            x, y = (samples(path, 24000, min_rate=24000) for path in (source, reply))
            if len(y) < len(x):
                parser.error("Incomplete aligned return")
            spans = bursts(high_band(source)[:-LIMIT])
            if not spans:
                parser.error("No bright source windows")
            for span in spans:
                values = carrier_levels(x, span, 0) + carrier_levels(y, span, args.delay_ms)
                levels = "  ".join(f"{v:16.2f}" for v in values)
                print(f"{i:4}  {args.delay_ms:8}  {span[0]:8}  {span[1]:6}  {levels}")
        return
    if args.burst_levels:
        if args.delay_ms is None:
            parser.error("--burst-levels requires --delay-ms")
        print("pair  delay_ms  bright  quiet  bright_dbfs  quiet_dbfs")
        for i, (source, reply) in enumerate(zip(args.files[::2], args.files[1::2]), 1):
            counts, levels = burst_levels(samples(source, RATE), samples(reply, RATE),
                                          high_band(source), pitches(source), args.delay_ms // STEP_MS)
            print(f"{i:4}  {args.delay_ms:8}  {counts[0]:6}  {counts[1]:5}  {levels[0]:11.2f}  {levels[1]:10.2f}")
        return
    if args.vowel_contrast:
        if args.delay_ms is None:
            parser.error("--vowel-contrast requires --delay-ms")
        print("pair  delay_ms  active  source_db  aligned_db  own_db  correlation")
        for i, paths in enumerate(zip(args.files[::2], args.files[1::2]), 1):
            source, reply = (features(path, split_middle=True) for path in paths)
            active, *row = vowel_contrast(source, reply, args.delay_ms // STEP_MS)
            values = "  ".join("      n/a" if v is None else f"{v:9.3f}" for v in row)
            print(f"{i:4}  {args.delay_ms:8}  {active:6}  {values}")
        return
    if args.contrast:
        if args.delay_ms is None:
            parser.error("--contrast requires --delay-ms")
        print("pair  delay_ms  active  ratio      source_db  return_db  correlation")
        for i, paths in enumerate(zip(args.files[::2], args.files[1::2]), 1):
            n, rows = contrast(*pair(*paths), args.delay_ms // STEP_MS)
            for name, row in zip(("mid/low", "high/mid"), rows):
                values = "  ".join("      n/a" if v is None else f"{v:9.3f}" for v in row)
                print(f"{i:4}  {args.delay_ms:8}  {n:6}  {name:9}  {values}")
        return
    if args.weak_returns:
        if args.delay_ms is not None:
            parser.error("--weak-returns checks all delays from 25 to 55 ms in 5 ms steps. Omit --delay-ms.")
        print("pair   strong   weak   reference_ms [start,end) for runs of at least 50 ms")
        for i, paths in enumerate(zip(args.files[::2], args.files[1::2]), 1):
            strong, weak, runs = weak_returns(*pair(*paths))
            times = " ".join(f"[{a},{b})" for a, b in runs) or "none"
            print(f"{i:4} {strong:8} {weak:6}   {times}")
        return
    if args.brightness:
        if args.delay_ms is None:
            parser.error("--brightness requires --delay-ms")
        print("pair  delay_ms   source   both   within_500_hz   paired_bias_hz")
        for i, paths in enumerate(zip(args.files[::2], args.files[1::2]), 1):
            n, both, same, bias = high_score(*pair(*paths, extract=high_band), args.delay_ms // STEP_MS)
            label = "n/a" if bias is None else f"{bias:+.0f}"
            print(f"{i:4}  {args.delay_ms:8} {n:8} {both:6} {same:15} {label:>16}")
        return
    if args.partial_levels:
        if args.delay_ms is None:
            parser.error("--partial-levels requires --delay-ms")
        print("pair  delay_ms  eligible  retained  signal   fifth_db  sixth_db  fifth>sixth")
        for i, (a, b) in enumerate(zip(args.files[::2], args.files[1::2]), 1):
            n, kept, source, reply = partial_levels(
                samples(a, RATE), samples(b, RATE), pitches(a), pitches(b), args.delay_ms)
            for label, (fifth, sixth, count) in (("source", source), ("return", reply)):
                values = "  ".join("     n/a" if v is None else f"{v:8.1f}" for v in (fifth, sixth))
                print(f"{i:4}  {args.delay_ms:8}  {n:8}  {kept:8}  {label}  {values}  {count:11}")
        return
    if args.harmonics:
        if args.delay_ms is None:
            parser.error("--harmonics requires --delay-ms")
        print("pair  delay_ms  median_peak/f0   odd_ref  odd_hit  even_ref  even_hit")
        for i, (a, b) in enumerate(zip(args.files[::2], args.files[1::2]), 1):
            mid, (odd, odd_hit), (even, even_hit) = harmonic_match(
                samples(a, RATE), samples(b, RATE), pitches(a), args.delay_ms)
            ratio = "n/a" if mid is None else f"{mid:.2f}"
            print(f"{i:4}  {args.delay_ms:8}  {ratio:>14}  {odd:8} {odd_hit:8}  {even:8} {even_hit:9}")
        return
    if args.peaks:
        if args.delay_ms is None:
            parser.error("--peaks requires --delay-ms")
        print("pair  delay_ms  band_hz     source  both_tonal  within_100_hz")
        for i, (a, b) in enumerate(zip(args.files[::2], args.files[1::2]), 1):
            bands = peak_match(samples(a, RATE), samples(b, RATE), args.delay_ms)
            for label, (src, both, same) in zip(("1100-2500", "2500-6667"), bands):
                print(f"{i:4}  {args.delay_ms:8}  {label} {src:7} {both:11} {same:14}")
        return
    if args.motion:
        if args.delay_ms is not None:
            print("pair  delay_ms  band_hz     source  return  together  match")
            for i, (a, b) in enumerate(zip(args.files[::2], args.files[1::2]), 1):
                bands = motion_match(samples(a, RATE), samples(b, RATE), args.delay_ms)
                for label, (src, ret, both, same) in zip(("1100-2500", "2500-6667"), bands):
                    print(f"{i:4}  {args.delay_ms:8}  {label} {src:7} {ret:7} {both:9} {same:6}")
            return
        print("pair  signal    band_hz      active  tonal  fast")
        for i, path in enumerate(args.files):
            role = "return" if i % 2 else "source"
            for label, counts in zip(("1100-2500", "2500-6667"), tonal_motion(samples(path, RATE))):
                active, tonal, fast = counts
                print(f"{i//2+1:4}  {role}    {label}  {active:6} {tonal:6} {fast:5}")
        return
    if args.plan:
        print("pair  delay_ms     ref   match  starts    LEFT   <50ms")
        for i, paths in enumerate(zip(args.files[::2], args.files[1::2]), 1):
            n, matches, starts, notes, short = plan_score(*paths, args.delay_ms)
            print(f"{i:4}  {args.delay_ms:8}  {n:6}  {matches:6}  {starts:6}  {notes:6}  {short:6}")
        return
    lag = None if args.delay_ms is None else args.delay_ms // STEP_MS
    print("pair  role   delay_ms     ref  return   match" if args.pitch else
          "pair  role   delay_ms  frames    low    mid   high   mid-low  high-mid")
    for i, paths in enumerate(zip(args.files[::2], args.files[1::2]), 1):
        x, y = pair(*paths, extract=pitches if args.pitch else features)
        role = "fit" if lag is None else "fixed"
        if args.pitch:
            if lag is None:
                lag = pitch_delay(x, y)
            n, returned, matched = pitch_score(x, y, lag)
            print(f"{i:4}  {role:5}  {STEP_MS*lag:8}  {n:6}  {returned:6}  {matched:6}")
            continue
        if lag is None:
            lag = delay(x, y)
        n, volume, balance = score(x, y, lag)
        cols = "  ".join("    n/a" if v is None else f"{v:7.3f}" for v in volume + balance)
        print(f"{i:4}  {role:5}  {STEP_MS*lag:8}  {n:6}  {cols}")


if __name__ == "__main__":
    main()
