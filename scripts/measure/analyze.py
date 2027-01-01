"""analyze.py WAV [channel]: level envelope, pitch and spectral shape of a capture."""
import os, subprocess, sys, numpy as np
# The recorder's ffmpeg input, by device name. AVFoundation numbers devices in the order it finds
# them, so ":0" names whichever device is first: on 2026-12-13 an aggregate device took index 0
# mid-session and every ":0" take recorded digital silence. PS3300_REC_INPUT names another device.
REC_INPUT = ":" + os.environ.get("PS3300_REC_INPUT", "microAUDIO 722")
def load(path, ch=0, sr=48000):
    raw = subprocess.run(["ffmpeg","-v","error","-i",path,"-af",f"pan=mono|c0=c{ch}","-ar",str(sr),"-f","f32le","-"],capture_output=True).stdout
    x = np.frombuffer(raw, np.float32)
    if len(x) and not np.any(x):
        raise ValueError(f"{path} is digital silence: the recorder read the wrong input or none (REC_INPUT {REC_INPUT})")
    return x, sr
def frames(x, sr, hop=0.05):
    n = int(sr*hop)
    return np.array([np.sqrt(np.mean(x[i:i+n]**2)+1e-12) for i in range(0, len(x)-n, n)])
def spectrum(x, sr):
    w = x*np.hanning(len(x)); s = np.abs(np.fft.rfft(w)); f = np.fft.rfftfreq(len(x), 1/sr); return f, s
def f0(x, sr, lo=30, hi=2000):
    x = x - x.mean(); N = 1 << (2*len(x)-1).bit_length()
    X = np.fft.rfft(x, N); c = np.fft.irfft(X*np.conj(X))[:len(x)]; c = c / c[0]
    a, b = int(sr/hi), int(sr/lo); seg = c[a:b]; thr = 0.85*seg.max()
    k = next((i for i in range(1, len(seg)-1) if seg[i] >= thr and seg[i] >= seg[i-1] and seg[i] >= seg[i+1]), None)
    if k is None: return float('nan')
    y0, y1, y2 = seg[k-1], seg[k], seg[k+1]; d = 0.5*(y0-y2)/(y0-2*y1+y2) if (y0-2*y1+y2) else 0
    return sr/(a+k+d)
if __name__ == "__main__":
    x, sr = load(sys.argv[1], int(sys.argv[2]) if len(sys.argv) > 2 else 0)
    env = frames(x, sr); db = 20*np.log10(env)
    print("env dB per 50ms:", " ".join(f"{d:.0f}" for d in db[::2]))
    loud = np.argmax(env); seg = x[int(loud*0.05*sr):int(loud*0.05*sr)+8192]
    if len(seg) == 8192:
        f, s = spectrum(seg, sr); top = np.argsort(s)[-6:][::-1]
        print("f0 ~", round(f0(seg[:4096], sr), 1), "Hz; top bins:", [round(f[i]) for i in top])
        print("centroid", round(float((f*s).sum()/s.sum())), "Hz")
