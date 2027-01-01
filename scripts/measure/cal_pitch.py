import sys; import os; sys.path.insert(0, os.path.dirname(os.path.abspath(__file__))); import rig, analyze, numpy as np
rig.reset()
T0 = [0.0]*12
steps = [
 ("A3 8ft", None, 57), ("A3 16ft", {"scale": "ft16"}, 57), ("A3 4ft", {"scale": "ft4"}, 57), ("A3 2ft", {"scale": "ft2"}, 57),
 ("fine +50", {"scale": "ft8", "fine_cents": 50.0}, 57), ("fine -50", {"fine_cents": -50.0}, 57), ("fine +100", {"fine_cents": 100.0}, 57),
 ("coarse +7", {"fine_cents": 0.0, "coarse_semitones": 7.0}, 57), ("coarse -7", {"coarse_semitones": -7.0}, 57), ("coarse +3.5", {"coarse_semitones": 3.5}, 57),
 ("temp A +50", {"coarse_semitones": 0.0, "temperament_cents": [0,0,0,0,0,0,0,0,0,50,0,0]}, 57),
 ("temp A -100", {"temperament_cents": [0,0,0,0,0,0,0,0,0,-100,0,0]}, 57),
 ("C3 48", {"temperament_cents": T0}, 48), ("A4 69", None, 69), ("C7 96", None, 96),
]
segs, sr = rig.run([((({"panel_1": p}) if p else None), n, 1000) for _, p, n in steps], path="cal_pitch.wav")
x, sr = analyze.load("cal_pitch.wav")
env = analyze.frames(x, sr, 0.05); on = np.where(20*np.log10(env) > -70)[0]
starts = [on[0]] + [b for a, b in zip(on, on[1:]) if b - a > 4]
print(len(starts), "notes found")
ref = None
for (lab, _, n), st in zip(steps, starts):
    t = st*0.05 + 0.35; s = x[int(t*sr):int(t*sr)+16384]
    f = analyze.f0(s, sr, 25, 2500); ref = ref or f
    midi_hz = 440*2**((n-69)/12)
    print(f"{lab:12s} f0 {f:8.2f} Hz  {1200*np.log2(f/ref):+8.1f} c vs A3 8ft   {1200*np.log2(f/midi_hz):+8.1f} c vs MIDI pitch")
