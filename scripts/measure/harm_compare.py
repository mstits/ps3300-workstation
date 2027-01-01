# Superseded by the measure MCP tool with reference_wav. This script reads one averaged
# spectrum, which cannot judge a preset (compare time-resolved, note by note); kept for its history.
import sys, os, json, time, subprocess; sys.path.insert(0, os.path.dirname(os.path.abspath(__file__))); import mcp, analyze, numpy as np
def harm_profile(path, a, b, K=16):
    x, sr = analyze.load(path); s = x[int(a*sr):int(b*sr)]; n = 32768; S = np.zeros(n//2+1)
    for i in range(0, len(s)-n, n//4): S += np.abs(np.fft.rfft(s[i:i+n]*np.hanning(n)))**2
    f = np.fft.rfftfreq(n, 1/sr); m = (f > 400) & (f < 560); f0 = f[m][np.argmax(S[m])]
    h = []
    for k in range(1, K+1):
        w = (f > k*f0*0.985) & (f < k*f0*1.015); h.append(10*np.log10(S[w].max()+1e-20))
    h = np.array(h); return f0, h - h[0]
if __name__ == "__main__":
    out = sys.argv[1]
    if "--offline" not in sys.argv:
        sid = mcp.session(); mcp.call(sid, "load_preset", {"name": "Trance Lead"})
        if os.environ.get("PATCH"): mcp.call(sid, "apply_semantic_patch", {"patch": json.loads(os.environ["PATCH"]), "patch_name": "try"})
        rec = subprocess.Popen(["ffmpeg","-v","error","-f","avfoundation","-i",analyze.REC_INPUT,"-t","7","-y",out]); time.sleep(1.0)
        t0 = time.time(); step = 60/137/4
        for i in range(48):
            d = t0 + i*step - time.time(); d > 0 and time.sleep(d)
            mcp.call(sid, "audition_chord", {"midi_notes": [83], "hold_ms": 100, "velocity": 100})
        rec.wait()
    fc, hc = harm_profile(os.environ.get("REF", "reference.wav"), float(os.environ.get("REF_FROM", 24)), float(os.environ.get("REF_TO", 29))); fp, hp = harm_profile(out, 1.2, 6.0)
    print("harmonic      " + " ".join(f"{k:5d}" for k in range(1, 17)))
    print(f"record ({fc:.0f}Hz) " + " ".join(f"{v:+5.0f}" for v in hc))
    print(f"PS-3300 ({fp:.0f}Hz) " + " ".join(f"{v:+5.0f}" for v in hp))
    d = hp - hc; print("PS minus rec  " + " ".join(f"{v:+5.0f}" for v in d)); print("mean abs diff h2-h12: %.1f dB" % np.mean(abs(d[1:12])))
