"""Hardware take: load a preset on the synth through the running workstation (127.0.0.1:3300),
audition it and record the audio input, then print pitch and level figures.

    python3 -I scripts/measure/preset_take.py PRESET_NAME
    python3 -I scripts/measure/preset_take.py cluster

It plays notes on the synth and opens the audio input, so it runs only as a script with one
preset name: importing it does nothing. It was test_presets.py until 2026-12-10, when a test run
that picked files by the test_*.py pattern started it and opened two MCP sessions; no test
pattern matches it now.
"""
import os
import re
import subprocess
import sys
import time

GESTURE = "Cluster to Chord"
USAGE = f"usage: preset_take.py PRESET_NAME (a preset in the library, or 'cluster' for the gesture {GESTURE})"


def preset_name(argv):
    """The one preset name the command line gives, or None. A name never starts with '-', so a
    test runner's flags are not taken for one."""
    if len(argv) != 2 or not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9 _.'()-]*", argv[1]):
        return None
    return argv[1]


def main(which):
    sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
    import mcp, analyze, harm, numpy as np
    sid = mcp.session()

    def lib(action, name=None):
        tool = {"load": "load_preset", "play_factory_trajectory": "play_factory_gesture"}[action]
        a = {"name": name} if name else {}
        r = mcp.call(sid, tool, a)["result"]; return r["content"][0]["text"]

    path = f"preset_{which}.wav"
    if which == "cluster":
        rec = subprocess.Popen(["ffmpeg","-v","error","-f","avfoundation","-i",analyze.REC_INPUT,"-t","20","-y",path]); time.sleep(1.2)
        print(lib("play_factory_trajectory", GESTURE)[:200]); rec.wait()
        x, sr = analyze.load(path); t0 = harm.onsets(x, sr, 0.01, 40)[0]
        for k in np.arange(0, 17, 1.0):
            s = x[int((t0+k)*sr):int((t0+k)*sr)+65536]
            if len(s) < 65536: break
            f, S = analyze.spectrum(s, sr); lvl = 20*np.log10(np.sqrt(np.mean(s**2))+1e-9)
            low = 20*np.log10(S[(f>30)&(f<80)].max()/S.max()+1e-12)
            sm = S.copy(); pk = [f[i] for i in np.argsort(sm)[-200:] if f[i] < 1300]
            top = sorted(set(round(p/5)*5 for p in sorted(pk, key=lambda q: -sm[int(q/(f[1]))])[:8]))
            print(f"t={k:4.1f}s level {lvl:6.1f} dB  30-80Hz {low:+6.1f} dB rel peak  strongest partials {top}")
    else:
        print(lib("load", which)[:150])
        rec = subprocess.Popen(["ffmpeg","-v","error","-f","avfoundation","-i",analyze.REC_INPUT,"-t","8","-y",path]); time.sleep(1.2)
        mcp.call(sid, "audition_chord", {"midi_notes": [60], "hold_ms": 3000, "velocity": 100}); time.sleep(3.2)
        mcp.call(sid, "audition_chord", {"midi_notes": [60, 64, 67], "hold_ms": 2000, "velocity": 100}); rec.wait()
        x, sr = analyze.load(path); t0 = harm.onsets(x, sr, 0.01, 40)[0]
        hop = 0.01; n = int(sr*0.06)
        tr = np.array([analyze.f0(x[int((t0+0.8+k*hop)*sr):int((t0+0.8+k*hop)*sr)+n], sr, 60, 800) for k in range(200)])
        c = 1200*np.log2(tr/np.nanmedian(tr)); c = np.nan_to_num(c - np.nanmean(c))
        ff = np.fft.rfftfreq(len(c)*8, hop); SS = np.abs(np.fft.rfft(c*np.hanning(len(c)), len(c)*8)); m = ff > 0.5
        print(f"median f0 {np.nanmedian(tr):.1f} Hz, pitch wobble p-p {np.percentile(c,95)-np.percentile(c,5):.0f} c at {ff[m][np.argmax(SS[m])]:.1f} Hz")
        s = x[int((t0+1)*sr):int((t0+1)*sr)+65536]; f, S = analyze.spectrum(s, sr); print(f"level {20*np.log10(np.sqrt(np.mean(s**2))):.1f} dB centroid {float((f*S).sum()/S.sum()):.0f} Hz")
    mcp.close(sid)


if __name__ == "__main__":
    name = preset_name(sys.argv)
    if name is None:
        sys.exit(USAGE)
    main(name)
