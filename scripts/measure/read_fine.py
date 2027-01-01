"""Offline pitch and timing analysis of the two Sound Lab CENTER FINE trials.
Run with the app's recordings directory as argument. Requires NumPy, optionally Pillow
for --chart. Reads only the two synth WAVs and their send logs. No device access.
"""
import csv
import json
import sys
from pathlib import Path
import numpy as np

ROOT = Path(sys.argv[1])
SR = 192000
ORDERS = {
    "resolution": [532,529,530,531,532,533,534,535,532,535,534,533,532,531,530,529,532],
    "shuffled": [532,529,535,530,531,533,532,534,533,530,535,531,532,534,529,535,532,531,533,534,529,530,532],
}


def pitch(samples):
    # Resolve peak positions with a log-parabolic fit to the Hann spectrum.
    size = 2 ** 20
    spec = abs(np.fft.rfft(np.hanning(len(samples)) * samples, size))
    result = []
    for harmonic in range(1, 9):
        lo, hi = (int(f * harmonic * size / SR) for f in (524, 527))
        j = lo + np.argmax(spec[lo:hi])
        left, middle, right = np.log(spec[j - 1:j + 2])
        shift = .5 * (left - right) / (left - 2 * middle + right)
        result.append((j + shift) * SR / size / harmonic)
    return result


def trial(name, order, writer):
    stem = ROOT / ("sl-center-" + name)
    log = json.loads(stem.with_name(stem.name + "_sends.json").read_text())
    data = stem.with_suffix(".wav").read_bytes()
    assert data[60:64] == b'data' and data[44] == 3 and data[22] == 1
    assert int.from_bytes(data[24:28], 'little') == SR
    samples = np.frombuffer(data, offset=68, dtype='<f4')
    msgs = log["messages"]
    assert not log["messages_lost"]["entries"] and all(m[7] == "accepted" for m in msgs)
    on, = (m[1] for m in msgs if m[4] == 'note_on')
    off, = (m[1] for m in msgs if m[4] == 'note_off')
    length = len(order) * 1400
    # capture_last writes audio first, then collects the log. A default send_log
    # starts at playback, even when the WAV contains several seconds of pre-roll.
    # Check the log-derived position against the measured onset of this isolated
    # tone, then anchor the analysis to the audio. Never use the log start as WAV 0.
    ends = (log.get("audio_rewind") or {}).get("estimated_end_ms")
    end_ms = float(np.mean(ends)) if ends else log["window"]["to_ms"]
    predicted = len(samples) / SR + (on - end_ms) / 1000
    crossings = np.flatnonzero(np.abs(samples) > .01)
    if not len(crossings):
        raise ValueError(f"{name}: no isolated tone")
    # An earlier note can overlap the rewind. Keep only a complete, sustained
    # region bounded by quiet, with both its timing and duration corroborated.
    regions = np.split(crossings, np.flatnonzero(np.diff(crossings) > .1 * SR) + 1)
    matches = [r for r in regions if r[0] > 0 and r[-1] < len(samples) - 1
               and abs(r[0] / SR - predicted) <= .35
               and abs((r[-1] - r[0]) / SR - (off - on) / 1000) <= .35]
    if len(matches) != 1:
        raise ValueError(f"{name}: audio timing does not match one isolated region in the MIDI log")
    onset = matches[0][0] / SR
    start = onset - length * .01 / 1000
    h = []
    for i in range(len(order)):
        begin = round((start + i * 1.4 + .3) * SR)
        assert 0 <= begin and begin + round(.9 * SR) <= len(samples)
        h.append(pitch(samples[begin:begin + round(.9 * SR)]))
    codes = np.array(order)
    frequencies = np.array(h)
    reference = np.median(frequencies[codes == 532])
    y = np.median(1200 * np.log2(frequencies / reference), axis=1)
    for i, code in enumerate(order):
        writer.writerow([name, i, code, round(np.median(frequencies[i]), 6), round(y[i], 5)])
    stats = {"audio_onset_s": float(onset), "log_estimate_s": float(predicted), "reference_hz": float(reference), "duration_error_ms": round(off - on - length * .98, 3),
             "dumps": sum(m[4] == 'sysex_41h' for m in msgs)}
    for model, bins in [('linear', codes - 532), ('pairs0', (codes - 532) // 2),
                        ('pairs1', (codes - 531) // 2), ('flat', codes * 0)]:
        design = np.column_stack([np.ones(len(y)), np.arange(len(y)) - len(y) // 2, bins])
        coeff = np.linalg.lstsq(design, y, rcond=None)[0]
        stats[model] = dict(cents_per_bin=float(coeff[2]),
                            rms_cents=float(np.sqrt(np.mean((y - design @ coeff) ** 2))))
    return stats, codes, y


with open("fine.csv", "w") as f:
    w = csv.writer(f)
    w.writerow(['trial', 'plateau', 'planned_code', 'median_hz', 'relative_cents'])
    results = [trial(name, order, w) for name, order in ORDERS.items()]
Path("fine-models.json").write_text(json.dumps(dict(zip(ORDERS, [r[0] for r in results])), indent=2))

if "--chart" in sys.argv:
    from PIL import Image, ImageDraw, ImageFont
    im = Image.new("RGB", (1560, 960), "#121b20")
    g = ImageDraw.Draw(im)
    def label(x, y, txt, size=27, color="#eef4f5", bold=False):
        font = "Arial Bold" if bold else "Arial"
        face = ImageFont.truetype("/System/Library/Fonts/Supplemental/" + font + ".ttf", size)
        g.text((x, y), txt, font=face, fill=color)
    def X(c):
        return 210 + (c - 529) * 193
    def Y(p):
        return 520 - 321 * p
    label(88, 48, "PS-3300    /    CENTER    /    MIDI KEY 84", 25, "#77d7c8", True)
    label(88, 104, "Seven FINE settings inside one MIDI CC step", 51, bold=True)
    label(94, 195, "Cents relative to 532", 26)
    label(716, 195, "Up and down", 26, "#8fdacf", True)
    label(1080, 195, "Shuffled", 26, "#ffb265", True)
    for c in [-.75,-.5,-.25,0,.25,.5,.75]:
        g.line((161,Y(c),1442,Y(c)), "#40525a" if c == 0 else "#28373e", 2)
        label(66,Y(c)-15,f"{c:+.2f}",23)
    for i in range(529,536):
        label(X(i)-19,816,str(i),26)
    for (stats,codes,y),shift,color in zip(results,[-17,17],["#8fdacf","#ffb265"]):
        means = []
        for code in range(529,536):
            x = X(code)+shift
            for value in y[codes==code]:
                g.ellipse((x-7,Y(value)-7,x+7,Y(value)+7),outline=color,width=3)
            m = Y(np.mean(y[codes==code]))
            means.append((x,m))
            g.line((x-14,m,x+14,m),color,5)
        g.line(means,color,2)
    label(105,893,"Planned 10-bit code     /     Circles show individual readings. Lines connect means within each trial.",25,"#c3d1d6")
    im.resize((1170,720),Image.Resampling.LANCZOS).save('fine.png')
