"""Shared pieces of the Phase 0 spike scripts (spike_zipper, spike_resonator, spike_mg1_rate).

Takes are recorded by the workstation's own recorder through MCP (measure or compare_gesture
with save_wav), so the app must be running and connected, with the synth's output on microAUDIO
input 1. Nothing here records on its own. numpy only.
"""
import json
import os
import struct
import sys
import time

import numpy as np

HERE = os.path.dirname(os.path.abspath(__file__))
if HERE not in sys.path:
    sys.path.insert(0, HERE)


def key_hz(key, footage="ft8", coarse=0.0):
    """Sounding frequency of a key: ft4 at the MIDI note, ft8 one octave down, ft16 two, ft2 one up."""
    shift = {"ft16": -24, "ft8": -12, "ft4": 0, "ft2": 12}[footage]
    return 440.0 * 2.0 ** ((key + shift + coarse - 69) / 12.0)


# WAV in and out ----------------------------------------------------------------------------------

def read_wav(path, channel=0):
    """Mono float samples and the sample rate of a PCM or IEEE float WAV, without ffmpeg."""
    with open(path, "rb") as f:
        data = f.read()
    if data[:4] != b"RIFF" or data[8:12] != b"WAVE":
        raise ValueError(f"{path}: not a RIFF WAVE file")
    pos, fmt, raw = 12, None, None
    while pos + 8 <= len(data):
        cid, size = data[pos:pos + 4], struct.unpack("<I", data[pos + 4:pos + 8])[0]
        body = data[pos + 8:pos + 8 + size]
        if cid == b"fmt ":
            tag, chans, sr = struct.unpack("<HHI", body[:8])
            bits = struct.unpack("<H", body[14:16])[0]
            if tag == 0xFFFE and len(body) >= 26:
                tag = struct.unpack("<H", body[24:26])[0]
            fmt = (tag, chans, sr, bits)
        elif cid == b"data":
            raw = body
        pos += 8 + size + (size & 1)
    if fmt is None or raw is None:
        raise ValueError(f"{path}: no fmt or data chunk")
    tag, chans, sr, bits = fmt
    if tag == 3 and bits == 32:
        x = np.frombuffer(raw, "<f4").astype(np.float64)
    elif tag == 3 and bits == 64:
        x = np.frombuffer(raw, "<f8")
    elif tag == 1 and bits == 16:
        x = np.frombuffer(raw, "<i2") / 32768.0
    elif tag == 1 and bits == 32:
        x = np.frombuffer(raw, "<i4") / 2147483648.0
    elif tag == 1 and bits == 24:
        b = np.frombuffer(raw, np.uint8).reshape(-1, 3).astype(np.int32)
        v = b[:, 0] | (b[:, 1] << 8) | (b[:, 2] << 16)
        x = np.where(v >= 1 << 23, v - (1 << 24), v) / float(1 << 23)
    else:
        raise ValueError(f"{path}: format tag {tag} with {bits} bits is not handled")
    x = x[: len(x) // chans * chans].reshape(-1, chans)
    if channel >= chans:
        raise ValueError(f"{path}: {chans} channels, channel {channel + 1} asked")
    return np.ascontiguousarray(x[:, channel]), sr


def write_wav(path, x, sr):
    """Mono 32-bit float WAV."""
    x = np.asarray(x, "<f4")
    fmt = struct.pack("<HHIIHH", 3, 1, sr, sr * 4, 4, 32)
    with open(path, "wb") as f:
        f.write(b"RIFF" + struct.pack("<I", 4 + 8 + len(fmt) + 8 + x.nbytes) + b"WAVE")
        f.write(b"fmt " + struct.pack("<I", len(fmt)) + fmt)
        f.write(b"data" + struct.pack("<I", x.nbytes) + x.tobytes())


def saw(hz, secs, sr=48000, amp=0.3):
    t = np.arange(int(secs * sr)) / sr
    return amp * (2.0 * ((hz * t) % 1.0) - 1.0)


# Spectral readers --------------------------------------------------------------------------------

def spectrum(seg, sr, pad=8):
    """Hann-windowed magnitude spectrum, zero-padded about `pad` times. Returns (freqs, mags)."""
    seg = np.asarray(seg, float)
    n = 1 << int(np.ceil(np.log2(max(len(seg) * pad, 2))))
    s = np.abs(np.fft.rfft(seg * np.hanning(len(seg)), n))
    return np.fft.rfftfreq(n, 1.0 / sr), s


def peak_between(f, s, lo, hi):
    """Highest bin in [lo, hi], refined by a parabola through log magnitudes. (Hz, magnitude) or None."""
    df = f[1] - f[0]
    a, b = max(int(np.floor(lo / df)), 1), min(int(np.ceil(hi / df)), len(s) - 2)
    if b < a:
        return None
    k = a + int(np.argmax(s[a:b + 1]))
    l, c, r = np.log(s[k - 1:k + 2] + 1e-20)
    den = l - 2 * c + r
    d = float(np.clip(0.5 * (l - r) / den, -0.5, 0.5)) if abs(den) > 1e-12 else 0.0
    return (k + d) * df, float(s[k])


def harmonic_f0(seg, sr, expected_hz, harmonics=10, search_semitones=1.0):
    """f0 from the first harmonics: the fundamental within `search_semitones` of expected, then each
    harmonic within 0.5% of k times it, averaged as f_k / k weighted by level. Hz or None."""
    if len(seg) < 512:
        return None
    f, s = spectrum(seg, sr)
    w = 2.0 ** (search_semitones / 12.0)
    p = peak_between(f, s, expected_hz / w, expected_hz * w)
    if p is None:
        return None
    f1, num, den = p[0], 0.0, 0.0
    for k in range(1, harmonics + 1):
        want = f1 * k
        if want > 0.45 * sr:
            break
        q = peak_between(f, s, want * 0.995, want * 1.005)
        if q:
            num += q[1] * q[0] / k
            den += q[1]
    return num / den if den > 0 else None


def centroid(seg, sr, lo=50.0, hi=12000.0):
    f, s = spectrum(seg, sr, pad=1)
    m = (f >= lo) & (f <= hi)
    return float((f[m] * s[m]).sum() / s[m].sum()) if s[m].sum() > 0 else float("nan")


def track(x, sr, t0, t1, hop, win, fn):
    """Apply fn(segment) to windows of `win` s centred every `hop` s from t0 to t1. Returns (times, values)."""
    times = np.arange(t0, t1, hop)
    n = int(win * sr)
    vals = []
    for t in times:
        a = int(t * sr) - n // 2
        seg = x[max(a, 0):max(a, 0) + n]
        v = fn(seg) if len(seg) == n else None
        vals.append(np.nan if v is None else v)
    return times, np.array(vals, float)


def loud_span(x, sr, under_db=20.0, frame_s=0.01):
    """First and last time the 10 ms level is within `under_db` of the loudest frame. (start_s, end_s)."""
    n = int(frame_s * sr)
    env = np.sqrt(np.array([np.mean(x[i:i + n] ** 2) for i in range(0, len(x) - n, n)]) + 1e-20)
    db = 20 * np.log10(env)
    on = np.where(db > db.max() - under_db)[0]
    return on[0] * frame_s, (on[-1] + 1) * frame_s


# MCP ---------------------------------------------------------------------------------------------

def recordings_dir():
    """Where the app saves a relative save_wav on macOS (the fallback when a tool fails after saving)."""
    return os.path.join(os.path.expanduser("~"), "Library", "Application Support", "ps3300", "recordings")


class Synth:
    """The running workstation over MCP. Every call that plays raises on a tool error."""

    def __init__(self):
        import mcp  # only here: --dry-run never opens a session
        self.mcp = mcp
        self.sid = mcp.session()

    def tool(self, name, args):
        r = self.mcp.call(self.sid, name, args)
        res = (r or {}).get("result")
        if res is None:
            raise RuntimeError(f"{name}: {r}")
        text = res["content"][0]["text"]
        if res.get("isError"):
            raise RuntimeError(f"{name}: {text}")
        try:
            return json.loads(text)
        except ValueError:
            return text

    def status(self):
        return self.tool("get_synth_status_and_patch", {})

    def apply(self, patch):
        return self.tool("apply_semantic_patch", {"patch": patch, "patch_name": "spike", "clear_cables": True})

    def record_note(self, key, hold_ms, name, gap_ms=400):
        """Hold one key with the live patch and save the take. Returns (wav path, tool result)."""
        r = self.tool("measure", {"notes": [{"midi": key, "hold_ms": hold_ms}], "gap_ms": gap_ms, "save_wav": name + ".wav"})
        return r["saved_wav"], r

    def record_trajectory(self, traj, name, out_dir, ref_hz, band_hz, tail_ms=500):
        """Play a trajectory through compare_gesture, which records it, and save the take. The
        reference it needs is a synthetic sawtooth at ref_hz; its comparison is not used. If the
        comparison fails after the take is saved, the saved file is used anyway."""
        ref = os.path.abspath(os.path.join(out_dir, name + "-ref.wav"))
        write_wav(ref, saw(ref_hz, 1.0), 48000)
        args = {"reference_wav": ref, "ref_start_s": 0.0, "ref_end_s": 1.0, "trajectory": traj,
                "pitch_band_hz": list(band_hz), "tail_ms": tail_ms, "save_wav": name + ".wav"}
        try:
            r = self.tool("compare_gesture", args)
            return r["saved_wav"], r
        except RuntimeError as e:
            fallback = os.path.join(recordings_dir(), name + ".wav")
            if os.path.isfile(fallback) and os.path.getmtime(fallback) > time.time() - 120:
                print(f"compare_gesture failed after saving the take; using it: {e}", file=sys.stderr)
                return fallback, {"error": str(e)}
            raise

    def panic(self):
        try:
            self.tool("stop_trajectory_and_panic", {})
        except Exception as e:  # best effort on the way out
            print(f"panic failed: {e}", file=sys.stderr)


def sweep(name, duration_ms, key, start, end, hold_from=0.1):
    """A trajectory that holds `key` on every panel from the start, sits at `start` until
    hold_from, then moves linearly to `end`. start and end are sparse patches."""
    return {
        "name": name,
        "duration_ms": duration_ms,
        "keyframes": [
            {"time_norm": 0.0, "easing": "linear", "patch_target": start},
            {"time_norm": hold_from, "easing": "linear", "patch_target": start},
            {"time_norm": 1.0, "easing": "linear", "patch_target": end},
        ],
        "audition_notes": [{"time_norm": 0.0, "notes": [key], "velocity": 100, "action": "hold"}],
        "release_notes_at_end": True,
    }


# A steady sound on LEFT alone, the spike scripts' base. Fields as in apply_semantic_patch.
BASE_PANEL = {
    "sg_waveform": "sawtooth", "scale": "ft8", "fine_cents": 0.0, "coarse_semitones": 0.0,
    "temperament_cents": [0.0] * 12, "sg_mod_on": False, "sg_mod_reverse": False, "cutoff_mod_on": False,
    "amp_mod_on": False, "reso_mg2_mod_on": False, "reso_intensity": 0.0, "cutoff": 0.6, "peak": 0.0,
    "expand": 0.0, "kbd_filter_balance": 0.0, "kbd_volume_balance": 0.0, "em_attack": 0.0, "em_decay": 1.0,
    "em_sustain": 1.0, "em_release": 0.1, "sg_mod_mg1": 0.0, "sg_mod_ext": 0.0, "cutoff_mod_mg1": 0.0,
    "cutoff_mod_ext": 0.0, "amp_mod": 0.0,
}
BASE_MIXER = {"ch1_on": True, "ch2_on": False, "ch3_on": False, "ch1_volume": 0.75}


def base_patch(**panel):
    p = dict(BASE_PANEL)
    p.update(panel)
    return {"all_panels": dict(BASE_PANEL), "panel_1": p, "mixer": dict(BASE_MIXER)}


def save_json(out_dir, name, doc):
    os.makedirs(out_dir, exist_ok=True)
    path = os.path.join(out_dir, f"{name}-{int(time.time())}.json")
    with open(path, "w") as f:
        json.dump(doc, f, indent=1, default=float)
    return path
