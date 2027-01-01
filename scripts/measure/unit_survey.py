"""Offline analysis of My synth surveys. Requires the original WAV and send log."""
import argparse
import hashlib
import json
from pathlib import Path

import numpy as np
from analyze import load

NAMES = ["LEFT", "CENTER", "RIGHT"]


def spectrum(x, sr):
    n = 1 << (len(x)*8-1).bit_length()
    return np.fft.rfftfreq(n, 1/sr), abs(np.fft.rfft(x*np.hanning(len(x)), n))


def pitch(x, sr, expected):
    f, a = spectrum(x, sr)
    region = np.flatnonzero((f > expected*.93) & (f < expected*1.07))
    k = region[a[region].argmax()]
    if k in (region[0], region[-1]) or a[k] < .025*a.max():
        raise ValueError(f"Uncertain fundamental near {expected:.1f} Hz")
    l, m, r = np.log(a[k-1:k+2]+1e-15)
    hz = f[k]+.5*(l-r)/(l-2*m+r)*f[1]
    h2 = np.max(a[np.abs(f-2*hz)<4])
    return hz, 20*np.log10((h2+1e-15)/a[k])


def envelope(x, sr, hz, hold_ms):
    # Relative to local steady RMS. Low notes need at least one cycle.
    size = max(int(sr*.008), round(sr/hz))
    idx = np.arange(0,len(x)-size+1,round(sr*.001))
    sums = np.r_[0., np.cumsum(x.astype(float)**2)]
    env = np.sqrt(np.maximum(0,(sums[idx+size]-sums[idx])/size))
    start = idx-round(.06*sr)
    ms = 1000*(start+size/2)/sr
    # Report window centres, but only count fully held windows toward
    # the peak and all four consecutive observations confirming decay.
    held = (start>=0)&(start+size<=hold_ms*sr/1000)
    steady = np.median(env[held&(ms>220)&(ms<390)])
    def first(mask):
        hits = np.flatnonzero(np.convolve(mask.astype(int),np.ones(4),'valid')==4)
        return ms[hits[0]] if hits.size else None
    lo = first((ms>=-15)&(env>=.1*steady))
    hi = first((ms>=-15)&(env>=.9*steady))
    off = first((ms>=hold_ms)&(env<.1*steady))
    peaks = np.flatnonzero(held)
    pk = peaks[np.argmax(env[peaks])]
    fall = first(held&(ms>=ms[pk])&(env<env[pk]*.1))
    return (round(float(20*np.log10(steady+1e-12)),2),
            None if lo is None or hi is None else round(float(hi-lo),1),
            None if off is None else round(float(off-hold_ms),1),
            None if fall is None else round(float(fall-ms[pk]),1))


def r2_intensity(rows, panel):
    """Recover the sent INT only when all three held R2 probes agree.

    measure() checks delivery, note pairs and timing. The old survey format
    has no intensity field. Never substitute a default on ambiguous logs.
    """
    cc = {}
    note = -1
    held = False
    intensity = None
    for row in rows:
        kind = row[4]
        if kind == 'note_on':
            note += 1
            held = True
            if 53 <= note <= 55:
                step = (58, 76, 94)[note-53]
                if (cc.get(51), cc.get(52), cc.get(53)) != (127, step, 127):
                    return None
                if note == 53:
                    intensity = cc.get(50)
                if not intensity or intensity != cc.get(50):
                    return None
        elif kind == 'note_off':
            held = False
            if note == 55:
                return intensity
        elif note < 49 or (note == 49 and held):
            # Ignore pre-roll (including mixer ramps on the global channel).
            # Require explicit panel settings after the reference note ends.
            continue
        elif kind == 'cc':
            try:
                channel, control, value = bytes.fromhex(row[5])
            except (TypeError, ValueError):
                return None
            if channel != 176+panel or not 50 <= control <= 53 or value > 127:
                return None
            if note >= 53 and (held or control != 52):
                return None
            cc[control] = value
        else:
            return None
    return None


def measure(path):
    log = json.loads(path.with_name(path.stem+'_sends.json').read_text())
    rows = log['messages']
    notes = [m for m in rows if m[4] in ('note_on','note_off')]
    if (len(notes)!=126 or log['demo'] or log['messages_lost']['entries'] or
            log['refused'] or any(r[7]!='accepted' for r in rows)):
        raise ValueError("Incomplete or simulated survey")
    panel = int(notes[0][5][:2],16)-144
    if panel not in range(3):
        raise ValueError("Invalid MIDI channel")
    ref = int(notes[98][5][3:5],16)
    if ref not in (48,72):
        raise ValueError("Unexpected octave")
    end = log['audio_rewind']['estimated_end_ms'][0]
    x,sr = load(path)
    if not len(x) or np.max(abs(x))>=1 or not np.isfinite(x).all():
        raise ValueError("Invalid recording")
    windows=[]
    for n,(on,off) in enumerate(zip(notes[::2],notes[1::2])):
        key = 48+n if n<49 else ref
        if (on[5]!=f"9{panel} {key:02X} 2C" or off[5]!=f"8{panel} {key:02X} 00"
                or abs(off[1]-on[1]-420)>20 or abs(on[1]-notes[0][1]-700*n)>20):
            raise ValueError(f"Wrong note or timing at {n}")
        start=len(x)-round((end-on[1])*sr/1000)
        if start<.06*sr or start+.61*sr>len(x):
            raise ValueError("Truncated capture")
        windows.append((x[start-round(.06*sr):start+round(.61*sr)],off[1]-on[1]))
    def steady(w):
        return w[round(.16*sr):round(.46*sr)]
    keys=[]
    for i,(w,hold_ms) in enumerate(windows[:49]):
        expected=440*2**((48+i+48-ref-69)/12)
        hz,h2=pitch(steady(w),sr,expected)
        level,rise,release,_=envelope(w,sr,hz,hold_ms)
        keys.append(dict(hz=round(float(hz),3),cents=round(float(1200*np.log2(hz/expected)),2),
                         h2=round(float(h2),2),level=level,attack=rise,release=release))
    hz=keys[ref-48]['hz']
    f,base=spectrum(steady(windows[49][0]),sr)
    bands=[]
    for i,(w,_) in enumerate(windows[50:59]):
        _,a=spectrum(steady(w),sr)
        slope,intercept=[(2.212,1.797),(2.192,1.812),(2.175,1.820)][i//3]
        centre=10**(intercept+slope*[.46,.60,.74][i%3])
        gains=[]
        for harmonic in np.arange(hz,5500,hz):
            if not .66*centre<harmonic<1.48*centre:
                continue
            mask=abs(f-harmonic)<hz*.28
            if base[mask].max()>base.max()*.004:
                gains.append((20*np.log10(a[mask].max()/base[mask].max()),harmonic))
        gain,peak=max(gains)
        bands.append([round(float(peak),1),round(float(gain),2)])
    return dict(panel=NAMES[panel],reference=ref,keys=keys,bands=bands,
                r2_intensity_cc=r2_intensity(rows,panel),
                decay=[envelope(w,sr,hz,hold_ms)[3] for w,hold_ms in windows[59:62]],
                file=path.name,sha256=hashlib.sha256(path.read_bytes()).hexdigest())


if __name__=='__main__':
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument('wav',nargs='+',type=Path)
    args=parser.parse_args()
    result=[measure(p) for p in args.wav]
    print(json.dumps(result,indent=2,allow_nan=False))
