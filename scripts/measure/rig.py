"""Measurement rig: set knobs over MCP, play notes, record microAUDIO input 1, segment by onsets."""
import json, subprocess, sys, time, numpy as np
sys.path.insert(0, __file__.rsplit("/", 1)[0])
import mcp, analyze
SID = mcp.session()
BASE = {
  "sg_waveform": "sawtooth", "scale": "ft8", "fine_cents": 0.0, "coarse_semitones": 0.0,
  "temperament_cents": [0.0]*12, "sg_mod_on": False, "cutoff_mod_on": False, "amp_mod_on": False,
  "reso_mg2_mod_on": False, "reso_intensity": 0.0, "cutoff": 1.0, "peak": 0.0, "expand": 0.0,
  "kbd_filter_balance": 0.0, "kbd_volume_balance": 0.0, "em_attack": 0.0, "em_decay": 1.0,
  "em_sustain": 1.0, "em_release": 0.0, "sg_mod_mg1": 0.0, "sg_mod_ext": 0.0, "cutoff_mod_mg1": 0.0,
  "cutoff_mod_ext": 0.0, "amp_mod": 0.0,
}
MIX = {"ch1_on": True, "ch2_on": False, "ch3_on": False, "ch1_volume": 0.8, "ch2_volume": 0.8, "ch3_volume": 0.8}
def apply(patch):
    r = mcp.call(SID, "apply_semantic_patch", {"patch": patch, "patch_name": "calibration", "clear_cables": True})
    txt = r["result"]["content"][0]["text"]
    if r["result"].get("isError"): raise RuntimeError(txt)
    return txt
def note(n, hold_ms, vel=100):
    mcp.call(SID, "audition_chord", {"midi_notes": n if isinstance(n, list) else [n], "hold_ms": hold_ms, "velocity": vel})
def reset():
    apply({"all_panels": BASE, "mixer": MIX})
def run(steps, gap=0.6, tail=1.0, path="cap.wav"):
    """steps: list of (patch_or_None, note(s), hold_ms). Returns list of audio segments, one per step."""
    total = sum(h/1000 + gap + 0.4 for _, _, h in steps) + tail + 1.5
    rec = subprocess.Popen(["ffmpeg","-v","error","-f","avfoundation","-i",analyze.REC_INPUT,"-t",f"{total:.1f}","-y",path])
    t0 = time.time(); time.sleep(1.5); times = []
    for patch, n, hold in steps:
        if patch: apply(patch)
        time.sleep(0.4)
        times.append(time.time() - t0)
        note(n, hold)
        time.sleep(hold/1000 + gap)
    rec.wait()
    import json; json.dump(times, open(path + ".times.json", "w"))
    x, sr = analyze.load(path)
    return segments(x, sr, len(steps)), sr
def segments(x, sr, expect, hop=0.01):
    n = int(sr*hop); env = np.array([np.sqrt(np.mean(x[i:i+n]**2)+1e-12) for i in range(0, len(x)-n, n)])
    db = 20*np.log10(env); floor = np.percentile(db, 5); on = db > floor + 20
    segs, i = [], 0
    while i < len(on):
        if on[i]:
            j = i
            while j < len(on) and (on[j] or on[j:j+40].any()): j += 1
            if j - i > 5: segs.append(x[i*n:j*n])
            i = j
        else: i += 1
    if len(segs) != expect: print(f"warning: {len(segs)} segments, expected {expect}", file=sys.stderr)
    return segs

def aligned_starts(path, x, sr):
    """Note start times in the recording: logged send times shifted so the first lines up with the first onset."""
    import json, harm
    times = json.load(open(path + ".times.json"))
    first = harm.onsets(x, sr, 0.005, 40)[0]
    return [t - times[0] + first for t in times]
