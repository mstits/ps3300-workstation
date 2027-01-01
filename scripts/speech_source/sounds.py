"""The sounds a score may name, as plain numbers.

Where the numbers come from:

  PB   G. E. Peterson and H. L. Barney, "Control methods used in a study of the vowels", J. Acoust.
       Soc. Am. 24 (1952), 175 to 184: the mean F1, F2 and F3 of 33 men, for the ten steady vowels.
  K2   D. H. Klatt, "Software for a cascade/parallel formant synthesizer", J. Acoust. Soc. Am. 67
       (1980), 971 to 995, Table II: the two ends of the gliding vowels and the bandwidths of all.
  K3   the same paper, Table III: the formants and bandwidths of the consonants, which also serve
       as the places a vowel's formants start from after one, and where each noise has its energy.
  own  chosen for this program and checked on its spectrograms: every level in dB, every time in
       ms, the noise curves drawn through what K3 says of each sound, and the schwa, which stands
       at the resonances of an even tube 17.5 cm long (500, 1500, 2500 Hz).

A frequency is in Hz, a time in ms. A level is in dB against an ordinary "ah".
"""

# Steady vowels, PB: F1, F2, F3. The bandwidths after them are K2's for the same vowel, but for the
# second and third of "iy", own. K2 has 200 and 400 Hz there, which put its F2 and F3 31 and 38 dB
# under its F1 in a steady vowel at 100 Hz. With 110 and 180 Hz they stand 26 and 31 dB under.
VOWELS = {
    "iy": ((270, 2290, 3010), (45, 110, 180)),    # beat
    "ih": ((390, 1990, 2550), (50, 100, 140)),    # bit
    "eh": ((530, 1840, 2480), (60, 90, 200)),     # bet
    "ae": ((660, 1720, 2410), (70, 150, 320)),    # bat
    "aa": ((730, 1090, 2440), (130, 70, 160)),    # father
    "ao": ((570, 840, 2410), (90, 100, 80)),      # bought
    "uh": ((440, 1020, 2240), (80, 100, 80)),     # book
    "uw": ((300, 870, 2240), (65, 110, 140)),     # boot
    "ah": ((640, 1190, 2390), (80, 50, 140)),     # but
    "er": ((490, 1350, 1690), (100, 60, 110)),    # bird
}
SCHWA = {"ax": ((500, 1500, 2500), (80, 90, 150))}    # the, own

# Gliding vowels, K2: where each starts and where it goes, then the bandwidths at the start.
GLIDES = {
    "ey": ((480, 1720, 2520), (330, 2020, 2600), (70, 100, 200)),    # bait
    "ow": ((540, 1100, 2300), (450, 900, 2300), (80, 70, 70)),       # boat
    "ay": ((660, 1200, 2550), (400, 1880, 2500), (100, 70, 200)),    # bite
    "aw": ((640, 1230, 2550), (420, 940, 2350), (80, 70, 140)),      # bout
    "oy": ((550, 960, 2400), (360, 1820, 2450), (80, 50, 130)),      # boy
}

# Consonants made with an open voice, K3. level: dB the voice gives way. move: ms the formants take
# to leave the consonant for the vowel after it, and to reach it from the vowel before.
SMOOTH = {
    "w": dict(formants=(290, 610, 2150), widths=(50, 80, 60), level=-5.0, move=60),
    "y": dict(formants=(260, 2070, 3020), widths=(40, 250, 500), level=-5.0, move=55),
    "r": dict(formants=(310, 1060, 1380), widths=(70, 100, 120), level=-4.0, move=55),
    "l": dict(formants=(310, 1050, 2880), widths=(50, 100, 280), level=-5.0, move=35),
    "m": dict(formants=(480, 1270, 2130), widths=(40, 200, 200), level=-6.0, move=25, nasal=True),
    "n": dict(formants=(480, 1340, 2470), widths=(40, 300, 300), level=-6.0, move=25, nasal=True),
    # K3 has no "ng". Its second and third resonances are drawn together as for "g", own.
    "ng": dict(formants=(480, 1900, 2400), widths=(40, 300, 300), level=-6.0, move=35, nasal=True),
}
# The nose, K3: its resonance and the gap beside it while the mouth is shut. Their widths are own.
NOSE_POLE, NOSE_GAP, NOSE_WIDTH = 270.0, 450.0, 100.0

# Noise curves: (Hz, dB) points, joined by straight lines over the logarithm of frequency.
# K3 gives the level of each noise in the third to sixth resonance and in a flat bypass. "s" is in
# the sixth alone, "sh" in the third to sixth and strongest in the third, "f" and "p" in the bypass
# alone, "th" in the bypass and, 20 dB weaker, the sixth. "t" is in the third to sixth and grows
# upward from 30 to 63 dB, "k" in the same four and strongest in the third. K3 has no frequency for
# the fourth resonance and up. The places and slopes of the curves are own.
HISS = {
    "s": ((1500, -46), (2800, -30), (4000, -10), (4900, 0), (7500, 0), (9500, -8), (13000, -26)),
    "sh": ((1200, -42), (1900, -18), (2500, -1), (3300, 0), (4600, -3), (6000, -9), (9000, -20), (13000, -34)),
    "f": ((500, -16), (1100, -5), (2500, -4), (6000, 0), (9000, 0), (13000, -12)),
    "th": ((800, -22), (1400, -9), (3000, -7), (5500, 0), (9000, 0), (13000, -12)),
    "p": ((300, -14), (700, 0), (1800, -1), (3500, -8), (6000, -15), (12000, -28)),
    "t": ((1200, -30), (2200, -14), (3300, -3), (4200, 0), (6500, 0), (9000, -8), (13000, -24)),
}

# Hissing consonants. noise: its curve and level. voice: the level of the voice under it, None for
# none. locus: the formants a vowel beside it starts from, K3. rise, fall: ms.
FRICATIVES = {
    "f": dict(noise="f", level=-19.0, voice=None, locus=(340, 1100, 2080), widths=(200, 120, 150), rise=25, fall=20),
    "v": dict(noise="f", level=-24.0, voice=-9.0, locus=(220, 1100, 2080), widths=(60, 90, 120), rise=20, fall=20),
    "th": dict(noise="th", level=-20.0, voice=None, locus=(320, 1290, 2540), widths=(200, 90, 200), rise=25, fall=20),
    "dh": dict(noise="th", level=-24.0, voice=-9.0, locus=(270, 1290, 2540), widths=(60, 80, 170), rise=15, fall=15),
    "s": dict(noise="s", level=-10.0, voice=None, locus=(320, 1390, 2530), widths=(200, 80, 200), rise=30, fall=20),
    "z": dict(noise="s", level=-19.0, voice=-11.0, locus=(240, 1390, 2530), widths=(70, 60, 180), rise=25, fall=20),
    "sh": dict(noise="sh", level=-9.0, voice=None, locus=(300, 1840, 2750), widths=(200, 100, 300), rise=30, fall=20),
}

# Stops. burst: its curve ("k" is made from the vowel beside it), level and ms. breath: level and
# ms of the breath between the burst and the voice. bar: the level of the voice through the closed
# mouth, None for a silent gap. An aspirated stop's voice comes 50 to 70 ms after the burst. The
# formants and widths are K3's: the first three rows are "p", "t" and "k", the next "b", "d" and "g".
# That "b", "d" and "g" share the noise curves of "p", "t" and "k" is own: K3 has another for "d".
_LIPS = dict(locus=(400, 1100, 2150), widths=(300, 150, 220))
_TIP = dict(locus=(400, 1600, 2600), widths=(300, 120, 250))
_BACK = dict(locus=(300, 1990, 2850), widths=(250, 160, 330))
_LIPS_V = dict(locus=(200, 1100, 2150), widths=(60, 110, 130))
_TIP_V = dict(locus=(200, 1600, 2600), widths=(60, 100, 170))
_BACK_V = dict(locus=(200, 1990, 2850), widths=(60, 150, 280))
STOPS = {
    "p": dict(_LIPS, burst="p", level=-14.0, burst_ms=12, breath=-17.0, breath_ms=40, bar=None),
    "t": dict(_TIP, burst="t", level=-10.0, burst_ms=18, breath=-19.0, breath_ms=42, bar=None),
    "k": dict(_BACK, burst="k", level=-10.0, burst_ms=22, breath=-17.0, breath_ms=42, bar=None),
    "b": dict(_LIPS_V, burst="p", level=-18.0, burst_ms=8, breath=None, breath_ms=0, bar=-14.0),
    "d": dict(_TIP_V, burst="t", level=-16.0, burst_ms=12, breath=None, breath_ms=0, bar=-14.0),
    "g": dict(_BACK_V, burst="k", level=-14.0, burst_ms=16, breath=None, breath_ms=0, bar=-14.0),
}
# A stop at the end of a word or after "s": "t-" lets go with a short burst and no breath, "t_"
# only closes the mouth.
for _name in ("p", "t", "k", "b", "d", "g"):
    _stop = STOPS[_name]
    STOPS[_name + "-"] = dict(_stop, level=_stop["level"] - 2.0, breath=None, breath_ms=0)
    STOPS[_name + "_"] = dict(_stop, burst=None, burst_ms=0, breath=None, breath_ms=0)

# A stop that lets go into a hiss: the closure, then "sh" noise with a sudden start. K3's loci. The
# "sh" curve is own: K3 has these two strongest in the fourth resonance, and "sh" in the third.
AFFRICATES = {
    "ch": dict(noise="sh", level=-9.0, noise_ms=85, bar=None, locus=(350, 1800, 2820), widths=(200, 90, 300)),
    "jh": dict(noise="sh", level=-13.0, noise_ms=50, bar=-14.0, locus=(260, 1800, 2820), widths=(60, 80, 270)),
}

REST = "rest"
BREATH = "h"    # breath through the vowel that follows
BREATH_LEVEL = -16.0

# How much of the way from a consonant's locus to the vowel the formants have gone when the mouth
# opens, F1, F2, F3. Own: K3 gives the loci, and says the voice starts somewhere between.
SHARE = {"lips": (0.25, 0.55, 0.6), "tip": (0.25, 0.35, 0.4), "back": (0.25, 0.8, 0.5)}


def place(name):
    """Which part of the mouth makes this consonant: "lips", "tip" or "back"."""
    bare = name.rstrip("-_")
    if bare in ("p", "b", "f", "v"):
        return "lips"
    return "back" if bare in ("k", "g") else "tip"


NAMES = sorted({REST, BREATH, *VOWELS, *SCHWA, *GLIDES, *SMOOTH, *FRICATIVES, *STOPS, *AFFRICATES})
