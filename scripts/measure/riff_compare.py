import sys, time, subprocess, json; import os; sys.path.insert(0, os.path.dirname(os.path.abspath(__file__))); import mcp, analyze, numpy as np
OFF = "--offline" in sys.argv
scale = sys.argv[1] if len(sys.argv) > 1 and not sys.argv[1].startswith("--") else "ft8"
path = f"riff_{scale}.wav"
# Bass key C3 (48) plus chords one octave up from the clip's G3-D5 range when at ft8.
up = 12 if scale == "ft8" else 0
V = {"G/C": [48, 55+up, 59+up, 62+up], "C": [48, 55+up, 60+up, 64+up], "F/C": [48, 53+up, 57+up, 60+up]}
seq = ["G/C", "G/C", "C", "F/C", "F/C", "C", "G/C", "C"] * 2
if not OFF:
    sid = mcp.session()
    mcp.call(sid, "load_preset", {"name": "Fading Poly Brass"})
    if "--as-loaded" not in sys.argv:  # otherwise test the factory preset untouched
        mcp.call(sid, "apply_semantic_patch", {"patch": {"all_panels": {"scale": scale}}, "patch_name": "riff test"})
    rec = subprocess.Popen(["ffmpeg","-v","error","-f","avfoundation","-i",analyze.REC_INPUT,"-t","12","-y",path]); time.sleep(1.5)
    for c in seq:
        mcp.call(sid, "audition_chord", {"midi_notes": V[c], "hold_ms": 380, "velocity": 100}); time.sleep(0.5)
    rec.wait()
def ltas(p, lo=None):
    x, sr = analyze.load(p); n = 8192; S = np.zeros(n//2+1); k = 0
    for i in range(0, len(x)-n, n//2):
        s = x[i:i+n]
        if 20*np.log10(np.sqrt(np.mean(s**2))+1e-9) < -45: continue
        S += np.abs(np.fft.rfft(s*np.hanning(n)))**2; k += 1
    f = np.fft.rfftfreq(n, 1/sr); return f, S/max(k, 1)
bands = [63, 125, 250, 500, 1000, 2000, 4000, 8000]
def band_db(f, S):
    out = []
    for b in bands:
        m = (f >= b/np.sqrt(2)) & (f < b*np.sqrt(2)); out.append(10*np.log10(S[m].sum()+1e-20))
    out = np.array(out); return out - out[3]  # normalise to the 500 Hz octave
fc, Sc = ltas(sys.argv[2] if len(sys.argv) > 2 and not sys.argv[2].startswith('--') else 'reference.wav'); fo, So = ltas(path)
c, o = band_db(fc, Sc), band_db(fo, So)
print("octave band (Hz)   " + " ".join(f"{b:>6d}" for b in bands))
print("reference (dB)     " + " ".join(f"{v:+6.1f}" for v in c))
print(f"PS-3300 {scale} (dB)  " + " ".join(f"{v:+6.1f}" for v in o))
print("PS minus clip      " + " ".join(f"{v:+6.1f}" for v in o - c))
print("centroids: clip", round(float((fc*Sc).sum()/Sc.sum())), "PS", round(float((fo*So).sum()/So.sum())))
