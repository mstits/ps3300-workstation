"""Draw a recording's spectrogram, 0 to 8 kHz every 5 ms, with its score's sounds under it and the
formants the score asks for drawn over it.

    python3 -IB scripts/speech_source/look.py SCORE WAV PICTURE.png [--from S] [--to S] [--plain]

--plain leaves out the sounds and the formants, for a recording that someone is to listen to blind.
"""
import argparse
import sys
from pathlib import Path

import numpy as np

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
from speech_source import score, voice  # noqa: E402


def draw(score_path, wav_path, picture, first_s=None, last_s=None, plain=False):
    """Draw one recording into the file `picture`."""
    import matplotlib
    matplotlib.use("Agg")
    from matplotlib import pyplot

    written = score.read(score_path)
    samples = np.frombuffer(Path(wav_path).read_bytes()[44:], "<i2") / 32768.0
    width, hop = int(0.008 * voice.RATE), int(0.005 * voice.RATE)
    padded = np.concatenate([np.zeros(width // 2), samples, np.zeros(width)])
    frames = 1 + (len(samples) - 1) // hop
    cut = padded[np.arange(frames)[:, None] * hop + np.arange(width)[None, :]] * np.hanning(width)
    level = 20.0 * np.log10(np.abs(np.fft.rfft(cut, 2048)) + 1e-6)
    hz = np.fft.rfftfreq(2048, 1.0 / voice.RATE)
    # A lift of 6 dB an octave, as is usual, so that the upper formants show.
    level = level + 20.0 * np.log10(np.maximum(hz, 100.0) / 1000.0)
    shown = hz <= 8000.0
    first = 0.0 if first_s is None else first_s
    last = len(samples) / voice.RATE if last_s is None else last_s
    figure, (wave, axes, pitch) = pyplot.subplots(
        3, 1, sharex=True, figsize=(min(24.0, max(12.0, 7.0 * (last - first))), 8.5),
        gridspec_kw=dict(height_ratios=[1, 6, 1.2], hspace=0.05))
    wave.plot(np.arange(len(samples)) / voice.RATE, samples, color="black", linewidth=0.4)
    wave.set_ylabel("wave")
    axes.pcolormesh(np.arange(frames) * 0.005, hz[shown], level[:, shown].T, cmap="gray_r", shading="nearest",
                    vmin=level.max() - 60.0, vmax=level.max())
    axes.set_ylabel("Hz")
    axes.set_ylim(0, 8000)
    t = np.arange(0.0, written.ms)
    pitch.plot(t / 1000.0, voice.pitch_track(written, t), color="black", linewidth=1.0)
    pitch.set_ylabel("pitch, Hz")
    pitch.set_xlabel("s")
    if not plain:
        formants, _ = voice.formant_tracks(written, t)
        axes.plot(t / 1000.0, formants, color="tab:red", linewidth=0.7, alpha=0.7)
        for sound in written.sounds:
            axes.axvline(sound.start_ms / 1000.0, color="tab:blue", linewidth=0.5)
            middle = (sound.start_ms + sound.end_ms) / 2000.0
            if sound.name != "rest" and first <= middle <= last:
                axes.text(middle, 7600, sound.name, ha="center", color="tab:blue", fontsize=10)
    axes.set_xlim(first, last)
    figure.savefig(picture, dpi=85, bbox_inches="tight")
    pyplot.close(figure)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(prog="look.py", description=__doc__.split("\n\n")[0])
    parser.add_argument("score", type=Path)
    parser.add_argument("wav", type=Path)
    parser.add_argument("picture", type=Path)
    parser.add_argument("--from", dest="first", type=float)
    parser.add_argument("--to", dest="last", type=float)
    parser.add_argument("--plain", action="store_true")
    given = parser.parse_args()
    draw(given.score, given.wav, given.picture, given.first, given.last, given.plain)
