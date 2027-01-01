# Measured response of the PS-3300 FS

This is the lab notebook: what one PS-3300 FS did when it was measured, with the method and the
date of each run. Current values, each linked back to its run here, are in
[docs/hardware.md](../docs/hardware.md).

- Runs are in date order, oldest first. A correction carries its date.
- Paths under `recordings/` are takes the app saved in `<data dir>/ps3300/recordings/`. They are
  not kept in the repo. [Getting started](../docs/getting-started.md) gives the data folder for
  each OS.
- Terms such as take, pot law, 41h dump and 10-bit value are defined in the
  [glossary](../docs/glossary.md). Two appear only here: an exit criterion is the bar a check had
  to meet to pass, and R1 is the edit buffer as a probe run first read it.
- Runs used the version of the app as it was on their date. Those versions are not in this repository.
- "Preset 09" is the factory preset with that number in [Presets](../docs/presets.md).

Recorded on 2026-12-08 from this unit: PS-3300 FS over USB, single-channel MIDI mode (the factory
setting), mono output into input 1 of a Korg microAUDIO 722 at 48 kHz. Each knob was set through
the workstation's MCP server while one or more notes played, and the audio was analysed with
`scripts/measure/`. Values are what the synth did, not what the manual or the original spec
assumed.

## How to re-run

With the workstation running and connected (it serves MCP on 127.0.0.1:3300) and the synth's
output patched into microAUDIO input 1, from any working directory:

```bash
python3 "$WORKSTATION/scripts/measure/cal_pitch.py"
```

Each `cal_*.py` records `<name>.wav` in the current directory, prints its table, and puts the
patch back to a neutral calibration state. `--offline` re-analyses an existing recording.
Needs `ffmpeg` and `numpy`.

## MIDI mode

| Form sent | Synth in single-channel mode |
| :--- | :--- |
| Plain CCs on channels 1 to 3 (multi-channel form) | ignored |
| NRPN on the Global channel | applied |
| SysEx edit-buffer dump | applied in both modes |

The workstation now detects the mode at connect (`crates/ps3300-midi/src/mode_probe.rs`).

## Pitch (`cal_pitch.py`, A3 = MIDI 57 unless noted)

| Setting | Measured | Note |
| :--- | :--- | :--- |
| 4' | 216.6 Hz for A3 | at the MIDI note, about 27 cents flat on this unit |
| 8' | 108.3 Hz | one octave below the MIDI note |
| 16' / 2' | -1200 / +2400 cents from 8' | 2' was written as +1200 here; it sounds an octave over 4' (corrected 2026-12-13, see "The top pitch") |
| FINE +50 / -50 / +100 | +50.6 / -50.4 / +99.4 cents | accurate |
| COARSE +7 / -7 / +3.5 | +697 / -707 / +353 cents | accurate, continuous |
| TEMPERAMENT A +50 / -100 | +52 / -86 cents | short at the negative end |
| TEMPERAMENT, small moves (rotating JI check, 2026-12-09) | pots moved -18.86 to +15.25 cents read a gain of 0.96 to 1.06, mean 0.994 over 7 pots | close to one to one; the -100 reading alone (gain 0.86) does not hold for small offsets |

## Filter (`cal_filter.py`, `cal_sine.py`, `cal_exp.py`)

-6 dB point of a sawtooth A3 at 16' (54 Hz), KBD FILTER BALANCE 0:

| CUTOFF | 0.0 | 0.1 | 0.2 | 0.3 | 0.4 | 0.5 | 0.6 | 0.7 | 0.8+ |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| Hz | 54 | 163 | 488 | 1083 | 2058 | 3737 | 5578 | 8612 | open |

- On C4 at 4' (`cal_c4cut.py`): 0.3 = 1.3 kHz, 0.4 = 2.3k, 0.5 = 4.1k, 0.6 = 6.4k. PEAK up to
  0.5 adds under 1 dB, so resonance is subtle on this filter.
- The cutoff tracks the key by about 85% at balance 0 (two octaves up moved it 1.7 octaves).
- KBD FILTER BALANCE positive darkens low keys and brightens high ones; negative is the reverse.
- EXPAND closes the filter below CUTOFF as the envelope falls. Below about 0.5 it is inaudible.
  At CUTOFF 0.2 it mutes the note (0.5: -75 dB, 0.75: -90 dB). At CUTOFF 0.85 and EXPAND 0.75
  a C4 opens to a 1.9 kHz centroid at the attack and settles to 1.1 kHz at sustain 0.4.
- Sine: triangle at 4', CUTOFF 0.13, balance -0.5 keeps the 3rd harmonic 33 to 50 dB under the
  fundamental from C3 to C7, with an 11 dB level spread. A raw triangle has it at -19 dB.

## Envelope (`cal_reso_env.py`, `cal_sus.py`)

| Knob | 0.2 | 0.4 | 0.6 | 0.66 | 0.8 |
| :--- | :--- | :--- | :--- | :--- | :--- |
| ATTACK, 10 to 90% rise | 10 ms | 35 ms | 250 ms | about 1 s | 1.26 s |
| DECAY, to -20 dB (sustain 0) | about 150 ms | about 150 ms | about 500 ms | | about 2.5 s |

Long decays with SUSTAIN 0 (`cal_decay.py`, C4 at 4', 0.5 s frames): 0.7 reaches -20 dB in
about 1 s, 0.8 in about 2.5 s, 0.9 in about 5.5 s; 1.0 is still only -25 dB after 9 s.
RELEASE 0.0 to 0.2 falls 40 dB in 20 to 40 ms; 0.3 takes about 50 ms (`cal_rel.py`).
Longer releases (2026-12-08, C4 at 8' and 4', PWM, time from note-off to -40 dB read from the raw
level curve): 0.5 about 150 ms, 0.6 about 250, 0.64 about 350, 0.66 about 430, 0.68 about 500,
0.7 about 650, 0.8 about 1.85 s; 0.9 is still only -13 dB after 2 s.

SUSTAIN: 0.9 = 0 dB, 0.8 = -0.8, 0.7 = -2.3, 0.6 = -4.0, 0.5 = -5.9, 0.3 = -13.2 dB.

## Resonators (`cal_reso_env.py`, `cal_more.py`)

Peak frequency with all three bands at the same setting and INT 1.0:

| RESONATOR | 0.4 | 0.6 | 0.8 | 1.0 |
| :--- | :--- | :--- | :--- | :--- |
| Hz | 434 | 1192 | 3577 | 9756 |

Fit: f = 10^(1.74 + 2.25 x) Hz. INT boost at the band: 0.5 = +2 dB, 0.6 = +2.5, 0.75 = +8.8,
0.9 = +13.4, 1.0 = +14 to +16 dB.

## Modulation (`cal_mg.py`, `cal_sine.py`)

| MG1 FREQUENCY | 0.1 | 0.2 | 0.3 | 0.45 | 0.6 |
| :--- | :--- | :--- | :--- | :--- | :--- |
| Hz | 0.34 | 0.55 | 1.6 | 7.1 | 32.5 |

Corrected 2026-12-09: 0.6 read 11.4 Hz here before. FM sidebands on a 4.2 kHz carrier put it at
32.5 Hz; the old pitch-track reading was aliased. The range above 0.6 is in "(e) MG1 rate above
0.6" below.

| MG2 FREQUENCY | 0.0 | 0.03 | 0.06 | 0.1 | 0.3 | 0.5 | 0.7 |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| Hz | 0.12 | 0.78 | 1.41 | 2.1 | 5.8 | 9.8 | 13.5 |

SG MG1 INTENSITY (pitch depth, triangle, peak to peak): 0.01 = 6 cents, 0.03 = 261,
0.06 = 626, 0.12 = 1168, 0.25 = about 2400. MIDI step 3 (0.024) gave about 40 cents across
three panels and step 4 (0.031) about 106.

## Polysynth brass against a recording (2026-12-08)

`python3 scripts/measure/riff_compare.py ft8 <reference.wav> --as-loaded` loads the factory brass, plays
chords over a bass key (C3, with the chords an octave up), records it and compares octave bands with a
reference, normalised to the 500 Hz octave. Against a phone recording of an analog polysynth playing
a chord part:

| Octave (Hz)    | 63   | 125  | 250  | 500 | 1k   | 2k   | 4k   | 8k   |
| :------------- | :--- | :--- | :--- | :-- | :--- | :--- | :--- | :--- |
| PS minus clip  | +4.1 | +4.7 | +7.4 | 0   | +3.4 | -0.6 | -1.8 | +0.7 |

That test holds a C2 under every chord, which the recording does not, so it overstates the low end.
Playing the recording's own chords and bass line instead (an octave up for 8', bass notes below C2
folded up an octave by the audition range):

| Octave (Hz)    | 63   | 125  | 250  | 500 | 1k   | 2k   | 4k   | 8k   |
| :------------- | :--- | :--- | :--- | :-- | :--- | :--- | :--- | :--- |
| PS minus clip  | -5.5 | -2.8 | -0.6 | 0   | +0.8 | -2.7 | -3.5 | +1.1 |

Two takes agreed within 0.5 dB in every band (a third, discarded, had someone playing the keys
during it). Spectral centroid 771 to 803 Hz against the clip's 720 Hz. From 125 Hz to 8 kHz the
brass is within 3.5 dB of the recording, about 3 dB dark at 2 to 4 kHz. The 63 Hz difference follows
the folded bass notes and the phone recording.

Closing the 2 to 4 kHz gap, same part, one change at a time:

| Change                                      | 2k   | 4k   | 8k   | Centroid |
| :------------------------------------------ | :--- | :--- | :--- | :------- |
| CUTOFF 0.66                                 | -2.3 | -3.4 | +1.7 | 809 Hz   |
| CUTOFF 0.70                                 | -2.8 | -3.8 | +1.5 | 842 Hz   |
| Resonator 0.55, bands 2.2 / 3 / 4 kHz       | -2.4 | -6.3 | +1.6 | 743 Hz   |
| Resonator 0.65, bands 2.2 / 3 / 4 kHz (two takes) | -0.2 | -1.8 | +2.0 | 908 to 933 Hz |
| Resonator 0.70, bands 2.2 / 3 / 4 kHz       | +1.6 | +0.6 | +2.8 | 1025 Hz  |

CUTOFF past 0.62 only moves the top octave. The preset takes resonator intensity 0.65 with
RESO 1 / 2 / 3 at 0.71 / 0.77 / 0.83; with it the brass is within 2.3 dB of the recording
from 125 Hz to 8 kHz.

## Trance Lead (2026-12-08)

Cutoff, -6 dB point on the B5 key (sawtooth at 8', sounding B4), measured with `harm.py`:

| CUTOFF | 0.18 | 0.21 | 0.24 | 0.27 | 0.30 | 0.35 | 0.40 | 0.45 | 0.50 |
| :----- | :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| Hz     | 1945 | 2431 | 2918 | 3404 | 3890 | 4863 | 6321 | 7294 | 8753 |

Rectangle duty, from the 2nd and 3rd harmonics at C3: REC 1 about 50%, REC 2 about 26%,
PULSE 10 to 15%.

The recipe version (saw at 8', REC 1 at 2' with COARSE +7, CUTOFF 0.21, PEAK 0.45; the shipped
preset has the square at 0.35, see below): at equal level the square sits
12 to 14 dB under the saw's fundamental at 2.96 kHz (two takes, the second loaded from the factory
file); a held note falls 6 dB in 1 s and 14 dB in 2.5 s; the note is at the noise floor (-57 dB)
40 ms after key-off.

Checked with a MIDI transcription of the record (lead track: E minor triads E4 G4 B4 in a 16th
pattern at 137 BPM, mostly one- and two-16th notes). Bars 3 to 6 played an octave up (keys E5 G5
B5, sounding E4 G4 B4, the register the cutoff was set for), loaded from the factory file: 40
stabs; the 16th rests fall to the floor, and back-to-back 16ths still dip at least 4.5 dB, so
every stab stays separate. No change to the preset.

### Against the record (2026-12-08)

Reference: a screen recording of the music video, 24 to 29 s, where the single-note B4 riff plays
in 16ths with no kick. `python3 scripts/measure/harm_compare.py <out.wav>` (REF, REF_FROM, REF_TO set the reference) averages the spectrum over that window and reads
harmonics 1 to 16 of B4, against the PS-3300 playing 48 16ths on the B5 key. Harmonic levels in
dB relative to the fundamental, PS minus record:

| Patch                                              | h2  | h3 | h4  | h5 | h6  | h7  | h9  | h11 | Mean abs h2-h12 |
| :------------------------------------------------- | :-- | :- | :-- | :- | :-- | :-- | :-- | :-- | :-------------- |
| Recipe: saw + REC 1 at +31, CUTOFF 0.21            | +11 | +2 | +3  | -1 | +15 | -10 | -15 | -20 | 10.2            |
| REC 1 alone, CUTOFF 0.21                           | -5  | -1 | -5  | -7 | -3  | -15 | -15 | -20 | 11.3            |
| REC 1 alone, CUTOFF 0.35                           | -12 | +4 | -10 | +5 | +2  | +5  | -2  | -10 | 5.4             |
| REC 1 + saw 0.45, CUTOFF 0.40                      | +3  | +4 | -1  | +7 | +4  | +10 | +6  | +1  | 4.2             |
| REC 1 + saw 0.45, CUTOFF 0.40, PEAK 0.15           | +2  | +4 | -1  | +7 | +3  | +8  | +3  | -1  | 3.5 to 3.8      |

The record has almost no 2nd harmonic and a flat top near -30 dB out to the 16th: a square
through distortion. The recipe's +31 layer lands on the 6th harmonic, 15 dB too loud. The
remaining +7 at h5 and h7 is the clean square's odd series, which distortion would compress.

### Through distortion (2026-12-08)

The record's lead is a tone pushed through distortion (Quadrafuzz, per Sound on Sound), and the
recipe includes 68% drive, so comparing dry patches with it is the wrong test. Each take below
went through a software soft clipper, y = tanh(g x + 0.1 g x^2), at the stated drive g, and was
compared the same way (harmonics 2 to 12, dB from the record):

| Patch                                              | Drive | Mean abs | Max  |
| :------------------------------------------------- | :---- | :------- | :--- |
| REC 1 + saw 0.45, CUTOFF 0.40, PEAK 0.15           | 0 dB  | 3.7      | 8.8  |
| REC 1 + saw 0.45, CUTOFF 0.40, PEAK 0.15           | 24 dB | 5.7      | 10.0 |
| Recipe, square at 0.68                             | 18 dB | 4.1      | 12.8 |
| Recipe, square at 0.35 (preset)                    | 12 dB | 2.5      | 5.0  |
| Recipe, square at 0.35 (preset)                    | 18 dB | 1.9      | 5.3  |
| Recipe, square at 0.35 (preset)                    | 24 dB | 2.8      | 5.4  |
| Same, loaded from the factory file                 | 18 dB | 2.6      | 6.0  |

Distortion fixes the recipe's 2nd and 3rd harmonics exactly (-18 and -13 dB, as on the record) and
makes the square-plus-saw version worse. The preset is the recipe with the square at 0.35. The
soft clipper is not the Quadrafuzz, and this is a 5 s average spectrum. By ear the fuzzed preset
is still far from the record: a matched average spectrum does not mean a matched sound.

### Note shape (2026-12-08)

The averaged spectrum cannot see how a note moves. Measured on the record's exposed riff
(24 to 29 s): the audio is effectively mono (L/R correlation 1.00), each harmonic is a narrow
peak (no detuned unison or chorus), and each 16th is a pluck. Folded on the 16th grid at 137
BPM, level in dB every 10 ms from 10 ms before the onset:

| Source                                       | -10 | 0 | 10 | 20 | 30 | 40 | 50 | 60 | 70  | 80  | 90  | RMS vs record |
| :------------------------------------------- | :-- | :- | :- | :- | :- | :- | :- | :- | :-- | :-- | :-- | :------------ |
| Record                                       | -3  | 0 | -1 | -1 | -3 | -4 | -8 | -10 | -10 | -10 | -9 | n/a |
| DECAY 0.9, SUSTAIN 0 (recipe), dry           | -14 | 0 | 0  | 0  | 0  | 0  | 0  | -1 | -1  | -1  | -1  | n/a |
| DECAY 0.2, SUSTAIN 0.3, 18 dB fuzz           | -4  | 0 | 0  | -1 | -1 | -1 | -2 | -2 | -3  | -3  | -3  | 4.8 |
| DECAY 0.2, SUSTAIN 0.15, 18 dB fuzz          | -10 | 0 | 0  | -1 | -1 | -2 | -4 | -6 | -8  | -9  | -10 | 2.9 |
| DECAY 0.15, SUSTAIN 0.15, 18 dB fuzz (preset) | -10 | 0 | 0 | -1 | -2 | -3 | -4 | -7 | -8  | -9  | -10 | 2.8 |

The record's upper harmonics keep their level relative to the fundamental from early (0 to 25 ms)
to late (50 to 100 ms) in the note, so the pluck is the amp, not a filter sweep. The fuzz
flattens dynamics, so the dry pluck has to be deeper than the record's: SUSTAIN 0 dies away (note
shape 14.7 dB off), 0.3 is too shallow. The -10 dB just before each onset is the PS re-triggering
its envelope from zero; the record's notes run into each other.

### Grit (2026-12-08)

Broadband on the record's riff: above 6 kHz its harmonics stand only 3.8 to 4.9 dB over the noise
between them, and that noise pulses with each note. The PS through fuzz has 25 to 34 dB of clean
space there. Harmonic level over the floor between harmonics, by harmonic group:

| Source                              | h1-6 | h7-12 | h13-18 | h19-24 | h25-32 |
| :---------------------------------- | :--- | :---- | :----- | :----- | :----- |
| Record                              | 18.4 | 7.5   | 3.8    | 4.9    | 3.8    |
| Preset + fuzz                       | 43.4 | 37.7  | 33.8   | 29.1   | 24.5   |
| + MG1 white noise on pitch, 0.035   | 43.4 | 36.8  | 31.8   | 26.9   | 22.2   |
| + MG1 white noise on amp, 0.6       | 41.8 | 35.3  | 31.0   | 25.9   | 20.7   |
| 8-bit, 11025 Hz crush, then fuzz    | 40.0 | 26.1  | 16.5   | 11.9   | 9.4    |
| 8-bit, 8000 Hz crush, then fuzz     | 38.1 | 21.5  | 5.5    | 3.1    | 11.9   |

MG1 noise is modulation-rate and adds almost nothing. An 8-bit, 8 kHz crush (sample-and-hold,
no anti-alias filter) before the fuzz matches the record from 6 to 12 kHz, consistent with its
maker's account of an 8-bit sample. The h1-6 floor on the record also holds the bass synth and
pads, so that group is not a clean target.

Listening check (2026-12-08): of preset + fuzz, + 8-bit 8 kHz crush + fuzz, and + 6-bit 11 kHz
crush + fuzz, one listener picked the 8-bit 8 kHz chain as closest to the record.

## Rave Swoop Lead (2026-12-08)

Reference: a recording of a rave lead with a swoop, from another polysynth (mono, 61 s). Its first
note glides from about 6.5 semitones above D2 down onto it, most of the way in 0.5 s and settled by 0.9 s
(pitch track below), then wanders within +/-50 cents. On held notes
near C#2 there is no octave below (-39 dB); the 2nd, 4th and 8th harmonics stand out (-6 to -11,
-5 to -11, -13 to -18 dB): octaves stacked over the note. Level swing in 200 Hz to 3 kHz is 7.5 to
8.7 dB, with motion peaks near 3 and 8 Hz.

PS-3300 on the C#4 key (16' sounds C#2), PWM 0.8, MG1 chorus on; harmonics 2 to 16, mean absolute
difference from the recording:

| Panels (scale, volume)                                  | CUTOFF | Mean abs | Centroid / f0 |
| :------------------------------------------------------ | :----- | :------- | :------------ |
| 16' 0.68, 8' 0.68, 4' 0.55                               | 0.6    | 6.3 dB   | 4.3           |
| 16' 0.75, 8' 0.5, 4' 0.4                                 | 0.6    | 3.6 dB   | 3.3           |
| 16' 0.75, 8' 0.5, 2' 0.45                                | 0.72   | 2.9 dB   | 4.6           |
| Same, MG2 0.15 / 0.36 / 0.42 (preset)                    | 0.72   | 3.9 dB   | 4.5           |
| Recording                                               |        |          | 5.8           |

The preset trades 1 dB of harmonic fit for motion that matches (peaks 3.2, 6.4, 7.3 Hz against the
recording's 2.9, 3.3, 8.4); where the slow PWM sits in the window moves the harmonic number by about
that much. MG1 at 0.012 on each panel doubles the pitch wobble, 12 to 24 cents p5 to p95. The swoop
needs the five GEG cords and is measured once they are patched.

### Virtual swoop (2026-12-08)

Harmonic-sum pitch track, semitones from D2, 0.1 s steps from onset. Synth: preset 07 loaded and
D4 played over MCP only, `note_swoop` {6.5, 1100 ms, ease_out_quad} driving COARSE over NRPN.
The recording's track is shifted 0.1 s to line up the onsets.

| t (s) | 0.0 | 0.1 | 0.2 | 0.3 | 0.4 | 0.5 | 0.6 | 0.7 | 0.8 |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Recording | +6.3 | +4.0 | +3.5 | +2.4 | +1.7 | +1.4 | +0.3 | +0.4 | +0.1 |
| PS-3300 | +5.7 | +4.5 | +3.6 | +2.7 | +2.0 | +1.4 | +0.6 | +0.4 | +0.0 |

The first try, +5 semitones with exponential_out over 0.9 s, was done by 0.3 s: too fast. COARSE
steps of about 0.11 semitone are not audible as steps at this rate.

## Pulse arpeggio, an earlier preset 08 (2026-12-08)

Preset 08 is now an original sequence, Brightening Pulse Sequence. These readings are of the
arpeggio that held the number before it: sixteenths at 80 BPM, two pulses an octave apart with no
resonance, the filter envelope deepening across the piece and an octave-down layer near the end.

Played by one MCP call, analysed against the 187.5 ms grid, means over cycles 1, 3, 5
to 15 (dB):

| Cycle | 1 | 3 | 5 | 7 | 9 | 11 | 13 | 15 |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Above 1 kHz, note head | -22 | -25 | -25 | -21 | -18 | -18 | -15 | -13 |
| Above 1 kHz, 120 ms in | -22 | -25 | -29 | -32 | -34 | -34 | -25 | -18 |
| Level 150 ms in vs peak | -8 | -9 | -10 | -12 | -13 | -14 | -10 | -10 |
| 60 to 128 Hz (16' layer) | -45 | -45 | -44 | -42 | -44 | -44 | -29 | -11 |

Timing within 5 ms of the grid (sd 2.9 ms); loop notes correct in every cycle. With cutoff
0.35 at EXPAND 0.5 the note head darkened to -35 dB mid-run, so cutoff now rises to 0.45 and 0.62.

## Slow triangle brass, preset 09 (2026-12-08)

Reference: Syntorial's documented remake of the End Titles CS-80 brass (pulse 50% at 60%, pulse
+1 octave -6 cents at 40%, triangle LFO on pulse width at 80%, amp envelope 250 ms / 1900 ms /
40% / 750 ms, low-pass 75% with 15% resonance, filter envelope 15% with 650 ms attack). Not
compared against the record itself yet.

Preset 09, C4 played over MCP, raw level curve (dB re peak):

| | Recipe | PS-3300 |
| :--- | :--- | :--- |
| Attack to peak | 250 ms | about 300 ms |
| Level by 2 s into the note | -8 dB (40%) | -8 dB by about 2.2 s |
| Release to -40 dB | 750 ms | about 650 to 700 ms (RELEASE 0.72) |
| Level motion from PWM | 1/8 note LFO | 3.9 Hz |

RELEASE 0.6, the first guess from the old 0 to 0.3 law, cut off in about 250 ms; the longer
release law is in the Envelope section.

Second draft (same day), after a listener heard the PWM version as nothing like a CS-80: two
sawtooth layers at 8' 14 cents apart and a triangle sub at 16', per Reverb.com and
Synthtopia. C4 at 1.5 s into the note, harmonics re h1: h2 -6, h3 -10, h4 -12, h5 -14, h6 -15,
h8 -18, h10 -21 dB (a full 1/k sawtooth); the sub sits 12 dB under h1.

Third draft (same day), fitted to a screen recording of a CS-80 playing the End Titles
line (22 s; held G#5, F5, F#5, B4, A4 over a C# drone). Lead analysis (`lead.py`, not kept in
the repo: peak track 420 to 1000 Hz, harmonics re h1, vibrato from the detrended pitch) on the recording and on preset 09
playing keys 80, 77, 78, 71:

| Mean over G#5, F5, F#5, B4 | h2 | h3 | h4 | h5 | h6 | h7 | h8 |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| CS-80 recording | -17 | -25 | -34 | -43 | -47 | -57 | -57 |
| PS-3300, preset 09 | -13 | -28 | -35 | -44 | -53 | -54 | -64 |

Mean absolute difference 3.5 dB. Per note it is 6 to 10 dB, mostly at h6 and h8, where the
recording carries reverb and the drone. Vibrato: recording 4 to 5 Hz at +/-7 to 14 cents, preset
+/-4 to 15 cents at MG1 0.4 (4.4 Hz on two panels; three detuned panels beat near 2.5 Hz and
confuse the rate estimate). Sawtooth at any cutoff left h2 and h3 about 8 dB too loud; a triangle
fundamental layer under saws added only 3 dB to h1. Notes in the recording swell in over 0.6 to
1.2 s.

Fourth draft, after a listener heard v3 as lacking depth. Measured below the fundamental too: the
recording carries an octave below every lead note at -16, -14, -16, -22 dB (G#5, F5, F#5, B4); v3
had none (-55). RIGHT moved to a triangle at 8', mixer 0.3: octave below -17 dB on all four
notes. The recording is mono (L/R correlation 1.00), partial widths and level swing already
matched. Mixer CH3 for the octave layer at F5: 0.25 = -22 dB, 0.35 = -13, 0.45 = -7.

Octave-below fix (2026-12-08, multi-channel mode, `compare_to_reference` against the CS-80 clip).
At CH3 0.3 the octave below read -20.9 / -19.1 / -20.6 / -21.3 dB (G#5, F5, F#5, B4) against the
recording's -14.1 / -13.1 / -14.4 / -20.1: 6 to 7 dB short on the top three notes, not -17 as
written above. CH3 sweep, octave below on F5: 0.30 -19.1, 0.35 -16.0, 0.37 -14.2 and -14.9 (two
runs), 0.38 -14.1, 0.40 -11.7, 0.45 -9.5 dB. The 0.35 and 0.45 points sit about 3 dB under the
earlier line above, so treat one take as +/-1.5 dB at best. Preset 09 now uses 0.37: within 2 dB
on G#5, F5 and F#5, and 4.5 to 7.4 dB over on B4 (three runs including an independent check). Mean
harmonic error stayed 4.6 to 5.0 dB (4.7 at 0.3). One CH3 level cannot fit both B4 (-20 on the
recording) and the upper notes (-13 to -14). The mixer volume law had no point below 0.35 and
predicted 0.40 to 0.45 for +6 dB; 0.40 already overshoots by 1.4 to 2.8 dB.


## Multi-channel mode measurements (2026-12-08)

Taken after switching the synth to multi-channel MIDI (power on holding PANEL, PROG 11, PROG 16).

| Measurement | Result |
| :--- | :--- |
| Mixer channel volume, dB re 0.55 | 0.35: -8.9, 0.45: -3.4, 0.65: +2.1, 0.75: +3.3, 0.85: +4.0, 0.95: +4.5 |


MG1 pitch depth, each panel alone at 4', fine 0, MG1 triangle at 0.4 (4.4 Hz), F5 and B4:

| CC step (`sg_mod_mg1` x 127) | LEFT | CENTER | RIGHT |
| :--- | ---: | ---: | ---: |
| 1 | +/-4 c | +/-0 c | +/-1 c |
| 2 | +/-28 c | +/-3 c | +/-12 c |
| 3 | over 50 c | +/-21 c | over 50 c |

Second reading, 2026-12-18, copied from that run's report: Bass Split patch,
sg_mod_on, MG1 triangle at 0.4, one panel at a time at C3. LEFT CC 1 read 20 cents peak to peak
and CENTER CC 2 13 cents, both at 4.5 Hz; the tracker read 3 cents at rest. That is about +/-10
and +/-6.5 against the +/-4 and +/-3 above, 2.5 times as deep. Not reconciled: the key, the
footage and the patch differ from the first reading. `curves::SG_MG1_DEPTH` keeps the table.

Each panel's depth pot has its own dead zone near zero, so one value cannot give the same
vibrato on all three. The MIDI mode is not the cause: both modes send the same CC value. The
earlier "+/-8 to 10 cents at step 1" was read from all three panels together, where the
+/-5-cent detune beats at 2 to 9 Hz and the tracker took the beating for vibrato. Preset 09 now
uses steps 1 / 3 / 2 (LEFT / CENTER / RIGHT): 4.4 Hz, 61 to 74 cents peak to peak on F5 and
F#5 against the CS-80 clip's 65 to 74.

A 3-band resonator on preset 09 (intensity 0.65 or 0.75, bands 1.2 / 2.6 / 3.5 kHz)
brought h2 within 2 dB of the CS-80 clip but notched h5 to h8; mean error over h2 to h8 went from
5.1 dB (no resonator) to 6.4 to 6.9 dB, so the lead keeps the plain triangle.

Harmonic search width (2026-12-08, offline). `compare_to_reference` reads each harmonic as the
strongest point within about +/-9 Hz of k times f0 (+/-3 bins of a 16384-point FFT); the old
`lead.py` read +/-2.2 Hz. A clean synth partial reads the same at either width (within 0.3 dB, with
or without vibrato). The CS-80 reference's partials from h4 up are smeared over +/-30 to 40 Hz by
detune, chorus and reverb, so their reading rises with the width: h5 to h8 come out 2 to 4 dB
higher at +/-9 Hz than at +/-2.2 Hz and 1 to 3 dB higher again at +/-20 Hz. Treat h5 to h8
differences under about 4 dB against a smeared reference as inside the method's spread.

## Tuning calibration (2026-12-09)

`calibrate_tuning` on all three panels, keys 60 to 71 (C4 to B4), one panel at a time in
multi-channel mode, on a neutral patch: sawtooth, no MG1 on pitch, FINE 0, TEMPERAMENT all 0,
cutoff 0.6, mixer 0.7 on all channels. Input: microAUDIO 722 input 1 at +12 dB gain. Raw results:
`reference/calibration/2026-12-09-before.json` and `-after.json`.

| Panel | Mean error | Range across the 12 keys | Proposed FINE |
| :--- | :---: | :---: | :---: |
| LEFT | -12 cents | -6 to -21 | +12 |
| CENTER | -10 cents | -1 to -17 | +10 |
| RIGHT | -11 cents | -3 to -20 | +11 |

- A second pass a few minutes later reproduced every key within 3 cents, so the drift is stable
  over minutes.
- Applied as one undo step: FINE took +9.5, +9.5 and +11.1 cents (7-bit pot steps), and the
  TEMPERAMENT pots took each key's remainder.
- Re-measured after applying, all 36 keys sat within 1 cent of equal temperament, except RIGHT C#
  at -2 cents.
- The correction lives in the live patch only. Loading a preset overwrites FINE and TEMPERAMENT, so
  presets 10 to 24 keep tuning set on this unit before calibration.
- Input noise with nothing playing, read from the 250 ms pre-roll: -71 dBFS (median 10 ms RMS).
  A single panel on this patch reads -22 to -25 dBFS, 46 to 49 dB above that noise. Preset 09's
  RIGHT panel (the quiet octave-below layer, mixer 0.37) reads -39 dBFS alone, 32 dB above it,
  and the 35 dB preflight refused it.

## Phase 0 hardware spikes (2026-12-09)

Unit: Korg PS-3300 FS, firmware bytes 3 0 1 0 (Device Inquiry reply), multi-channel mode.
Input: microAUDIO 722 input 1 at 192 kHz. Raw JSON and WAVs: `ps3300 --spike` writes to `--out`,
the Python spikes to `<data dir>/ps3300/recordings` ([where files go](../docs/getting-started.md#where-files-go)). Commands are in the spike
module and script headers.

**(a) Program round trip (edit buffer only, no slot write).** The edit buffer held the Init
Program. Read (11h, reply 41h) as R1, sent R1 back unchanged as 41h, read again: R2 equals R1 in
all 640 unpacked bytes. No byte is volatile. Then sent `encode_program(decode_program(R1))`
and read again: R3 differs from R1 in 111 bytes.
- 18 per panel in the text fields at 160 and 176 (the name is replaced by spaces).
- 2 per panel and 1 in the mixer in unmapped bytes (zeroed).
- 16 per panel and 1 in the mixer in mapped 10-bit fields: the low bits are lost to 7-bit
  rounding (for example 4 became 0, 133 became 130).

So the synth keeps whatever it is sent, and our encoder is what destroys data. A GUI WRITE before
2026-12-09 wrote this R3 image into a user slot. The WRITE now saves the slot first (see
[Control and safety](../docs/control-and-safety.md)).

**(b) Zipper on slow 7-bit sweeps** (`spike_zipper.py`, 8 s sweeps on a held A4 sawtooth). Every
sweep reads as a staircase of CC steps in the analysis. Whether it is audible was not judged by
ear; the speakers were off.

| Sweep | CC steps crossed | Step in the track | Expected per CC | Reader |
| :--- | :---: | :---: | :---: | :--- |
| Resonator 1 (INT 0.6) | 89 | 9.9 cents of centroid | 70.6 cents of band | centroid |
| Cutoff | 57 | 45 cents of centroid | 90 cents of cutoff | centroid |
| Temperament pot | 127 | 1.48 cents of pitch | 1.57 | pitch |

The temperament step (1.5 cents) is below the size usually heard on a slow glide. The cutoff
step (about 90 cents of cutoff, 45 of centroid) is the one most likely to be heard as zipper on a
resonant patch.

**(c) Higher resolution.**
- CC 38 (Data Entry LSB) after CC 35 (COARSE) on channel 1, multi-channel mode: one MSB step moved
  pitch 12.9 cents. Stepping the LSB alone moved it at most 1.5 cents, with no trend in the LSB.
  A 10-bit response would move it about 11 cents. Not honoured in this form. The single-channel
  NRPN form is untested, because switching modes needs a power cycle by hand.
- Streaming the same 41h current dump under a held A4 (-25 dBFS) at 1, 5, 10 and 20 sends per
  second: no clicks (high-pass 4 kHz, 12 dB over the steady level) and no level dips (6 dB) at
  any rate. Achieved rates were within 1% of the target. A 41h dump carries the 10-bit fields,
  so dump streaming is a candidate path to 10-bit control. It is not yet shown that changing
  values in a streamed dump move the sound smoothly.

**(d) Resonator bands** (`spike_resonator.py`, intensity fixed, each band alone, a low
sawtooth at 32.7 Hz, knob 0.3 to 1.0). All three bands follow nearly the same law. They sit 40
to 230 cents above the all-bands law above (f = 10^(1.74 + 2.25 x)), most at the low end: about
170 to 230 cents at 0.3 to 0.5 and 40 to 110 cents at 0.9 to 1.0.

| Band | Fit | Peak at 0.5 | Boost | Q (3 dB, 0.3 to 0.9) |
| :--- | :--- | :---: | :---: | :---: |
| Resonator 1 | f = 10^(1.797 + 2.212 x) | 809 Hz | 10.2 to 13.7 dB | 3.7 to 4.4 |
| Resonator 2 | f = 10^(1.812 + 2.192 x) | 821 Hz | 10.2 to 13.7 dB | 3.8 to 4.6 |
| Resonator 3 | f = 10^(1.820 + 2.175 x) | 818 Hz | 10.3 to 13.8 dB | 3.8 to 4.7 |

Q is about 4 across the range and does not narrow with frequency. The boost falls to about
10 dB at knob 0.9. Q at 1.0 could not be read (the band sits near 10 kHz).

**(e) MG1 rate above 0.6** (MG1 on pitch, small depth, a 4.2 kHz carrier; rate read from the
spacing of symmetric FM sideband pairs):

| MG1 FREQUENCY | 0.60 | 0.65 | 0.70 | 0.75 | 0.80 | 0.85 | 0.90 | 0.95 | 1.00 |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| Hz | 32.5 | 57 | 92.8 | 147.5 | 261.5 | 425 | 687 | 1201 | 1922 |

From 0.3 up, log10(rate) rises about 4.3 per unit of knob, and the top matches the manual's
2 kHz. MG1 reaches audio rate from about 0.72. A steady 6 Hz pair at -29 dB (matching MG2's
5.8 Hz at 0.3) sits on every take. `spike_mg1_rate.py` reads 0.60 to 0.90 correctly, leaving
0.85 and 0.90 marked untrusted. At 0.95 and 1.00 it still returns the 6 Hz line, because its
pair search misses lines 1.2 to 1.9 kHz out whose two sides sit 0.5 Hz apart around the
carrier. Those two values were read by hand from the pair spectrum.

**(f) Latency, MIDI note-on to audio onset**, same clock, 20 notes, key 81: mean 8.2 ms, 7.8 to
8.9 ms, SD 0.27 ms. It includes the audio input's own delay, so it is an upper bound on the
synth's response.

**Not run, need a person:**
- EXT jack response to a sine sweep and to level: needs cords from a microAUDIO output to an
  EXT jack.

**Keyboard over USB (2026-12-09, the operator playing).** Yes: the FS sends the notes played on its
own keyboard over USB. 25 note-ons and 25 matching note-offs arrived on channel 1 (keys 67 to 76
among them), every one at velocity 64, so the keyboard sends no velocity. They arrive on the
PS-3300 KBD/KNOB port the app already reads. In multi-channel mode they came on channel 1 only.

## Phase 1 hardware checks (2026-12-09)

**Harmonic series on LEFT, partials 1 to 16 (exit criterion: within 3 cents).** LEFT alone, a
sawtooth at CUTOFF 0.6, root key 48. Partial n plays on key 48 + round(12 log2 n), keys 48 to 96,
and its target is 1200 log2(n) minus the key's equal-tempered distance from 48. Takes were read at
4' (C3 to C7), because at 16' the root sounds at 32.7 Hz, where the analysis rounds to 0.1 Hz
(about 5 cents). The 16' and 4' readings of the same tuning agreed within 1 cent per key.

| Run | Method | Within 3 cents | Worst |
| :--- | :--- | :---: | :---: |
| 1 | calibrate_tuning to equal temperament, then play_spectrum adds the series and the correction | 0 of 16 | -16.3 (partial 11) |
| 2 | calibrate_tuning with the series as target_cents, second pass over run 1 | 15 of 16 | -17.3 (partial 11) |
| 3 | after the fix below: one calibrate_tuning pass with the series as target_cents | 16 of 16 | -1.00 |

- Run 1 left every pitch class 3 to 11 cents flat of its target, mean about -7.6. A fresh
  calibrate_tuning against the series read the same errors, so the miss was in the panel, not the
  reading. Not explained: drift between the takes and the open-loop layering in play_spectrum are
  both possible. Run 3 tunes with the measurement in the loop and does not depend on it.
- Partial 11 (F#, target -48.68) sounded -66 cents from equal temperament in runs 1 and 2. The
  analysis calls anything past 60 cents from the expected pitch a wrong note, so calibrate_tuning
  dropped F# and never corrected it. calibrate_tuning now expects each key at its target, so the
  window is centred on the target; in run 3 F# read +0.68 from its target.
- LEFT at pots 0 read C +10, G -9, F -13 cents at 12:35 UTC; the calibration on the morning of
  2026-12-09 had LEFT 10 to 12 cents flat on average. Tuning moves by this much within a day.

**Audio hub soak (exit criterion: 60 min with zero dropped callbacks).** App started 12:42:56 UTC,
read at 13:44:09 UTC: microAUDIO 722 input 1 at 192 kHz, 705,284,608 samples written (3673 s, 61.2
min), 1,377,509 callbacks, 0 dropped callbacks, 0 dropped frames, 0 overruns, 0 reader overruns, 0
stream errors. The hour included the overtone takes, the slot sweep and the GUI running. Passed.

**Program slot reads (read_program_slot, 1Dh, all 256 labels, 12:47 to 12:55 UTC).** 31 answered:
A-02 to A-16 and B-01 to B-16, with names such as "3 OSC Scream" (A-02), "KBD Layer" (B-01) and
"Airy Pad" (B-16). A-01 and every slot from C-01 to P-16 got status 29h (DataError) and no dump.
The request sends bank and program as two bytes, 0 to 15 each. The slots that answer are exactly
linear numbers 1 to 31 (bank * 16 + program), so either the FS holds 32 programs and refuses
number 0, or the request addresses them differently from the display. Unresolved: it needs the
synth's display for A-01 and C-01, or the MIDI implementation. The name is read as a 32-byte field
(`NAME_LEN` in sysex.rs). In six programs its second 16 bytes hold short codes after space padding
(for example "Bass Split      LE`@1`"); what those bytes mean, and whether the display shows them, is
unknown.

## Morning hardware checks (2026-12-10)

Run from about 04:20 UTC, in the synth's first ten minutes after power-on, so before the 45 minutes
the operator allows for it to warm up. Neither check below reads absolute pitch.

**SMF export round trip (exit criterion: the exported file plays the gesture back as the original
does).** For each factory trajectory preset: the original played twice through `compare_gesture`,
`export_gesture` from the preset's starting patch, the file played through `play_midi_file` with
`channel_routing` and kept with `capture_last`, and the original played once more against the
file's take. Takes were scored with the same analysis as `compare_gesture`.

| Preset | Pair | Pitch RMS | Within half a semitone | Level RMS | Voicing mismatch |
| :--- | :--- | :---: | :---: | :---: | :---: |
| 52, creeping partials (29.5 s) | original against file, by the tool | 0.01 st | 100% | 1.1 dB | 0.1% |
| 52 | two plays of the original against the reference take | 0.40 to 0.45 st | 99.1 to 99.2% | 15.5 to 15.6 dB | 12.4 to 12.6% |
| 59 Berlin filter ostinato (9 s) | original against original | 0.33 st | 99.3% | 7.4 dB | 12.2% |
| 59 Berlin | file against original (three pairs) | 0.88 to 0.90 st | 98.2 to 98.8% | 8.8 to 11.6 dB | 14.9 to 20.2% |

- Preset 52 passes: the file's take and the original agree more closely than two plays of the
  original against the first reference take.
- Berlin passes on pitch and is looser in time. Note onsets (a gate 15 dB under the 99th
  percentile of a 20 ms envelope) of the file's take sit 8 ms earlier than the original's at the
  median, relative to the first note, with a 95th percentile of 25 ms against 13 ms between two
  plays of the original. Both the export and the trajectory player put a note on the first 10 ms
  tick at or after its time (the file has 509.9, 629.7, 750.0, 879.7 ms where the trajectory asks
  500, 625, 750, 875), so the plan matches; the extra spread comes from playback and is not
  explained yet.
  Offline follow-up the same day (FakeSynth, no synth): the plan did not match the trajectory's
  own playback. The worker's ticks fall at a phase after the start, so the trajectory plays each
  note on the first tick at or after its own time (500.004 ms for the first, 0.055556 of 9000);
  the file held the simulated tick instead (510), and its playback quantized again. The export
  now writes notes at their own times; the synth has not played the new file.
- Against a reference made by `play_factory_trajectory` with no load first, every Berlin take
  (the original's repeats included) scored about 23% within half a semitone. That reference, not
  the file, was the outlier, so the table leaves it out.

**10-bit cutoff through edit-buffer dumps (`spike_fine_sweep.py`, rate 10 per second).** LEFT
alone, sawtooth, key 69 at 8', PEAK 0.9, CUTOFF swept from CC 38 to CC 51 over 8.1 s, once by CC
and once with `resolution: "fine"` (83 dumps planned). The spectral centroid track spanned 964 and
974 cents.

| Take | Step at the CC rate (1.6 Hz) | Step at the dump rate (10 Hz) |
| :--- | :---: | :---: |
| cc | 70.6 cents, visible (noise 3.3) | 11.2 cents, not visible |
| fine | 3.4 cents, not visible (noise 3.8) | 10.3 cents, visible (noise 1.7) |

Verdict "finer": the fine take's step at the CC rate is 0.05 of the cc take's. The synth follows a
10-bit CUTOFF in a streamed 41h dump. FINE's low bits are measured under the beat lock below, and
the temperament pots' in the reruns after it (JI chords).

The checks below ran after a 45 to 52 minute warm-up, from 05:05 UTC.

**Rotating JI buffer recheck (exit criterion: every JI pair under 0.5 Hz).** Same
setup and progression as 2026-12-09 (sawtooth at 4', cutoff 0.5, mixer 0.79, 8 chords on keys 55
to 69), calibrate_tuning applied twice (residuals LEFT -0.8 to +1.0, CENTER -0.4 to +0.8, RIGHT
+0.1 to +1.4 cents).

| Run | Pairs under 0.5 Hz | Median | Worst |
| :--- | :---: | :---: | :---: |
| Equal temperament | 0 of 24 | | |
| adaptive_ji, 2026-12-09 runs 1 and 2 | 8 and 9 of 24 | 0.84, 0.91 Hz | 5.9, 6.7 Hz |
| adaptive_ji, 2026-12-10 runs 1 and 2 | 14 and 15 of 24 | 0.47, 0.46 Hz | 1.63, 1.74 Hz |

- Still failing. All 6 pairs containing A69 failed: A69 sounded 1.0 to 1.7 cents flat against
  its chord on every panel. Measured alone at the JI pots, moves of 8 to 17 cents sounded with
  gains of 0.82 to 1.13 (RIGHT A 0.82, RIGHT B 0.85, LEFT B 1.12, CENTER C 1.13) against the one
  law all 36 pots share, the main remaining error in 7 of 10 failing pairs.
- The 7-bit grid sets a floor: with this calibration G major in first inversion cannot get under
  0.557 Hz from rounding on any panel. Weighting pairs by beat in Hz instead of cents, and choosing
  the panel by grid fit, would lower F major 2nd inversion from 0.549 to 0.261 Hz (RIGHT).
- B59-D62 and B59-E64 read 0.00 to 0.04 Hz where rounding predicts 0.70 Hz: the oscillators
  appear to pull into lock there.
- Pitch moved about 1 cent on every panel in 10 minutes.

**Beat-lock servo (exit criterion: 120 BPM within 1 BPM for 15 min).** LEFT and CENTER on C3
(130.8 Hz, 4'), unison, CENTER's FINE trimmed at 10 bits, a reading every 4.34 s, 17 min hold.

- Locked in 9.3 s, first reading within 1 BPM at 22.5 s. Settled 15 min: mean 120.065 BPM, sd
  0.443, 205 of 208 readings within 1 BPM. Three readings at 361 to 370 s (118.84, 121.14, 118.80)
  fell outside: a two-step move after one noisy reading set FINE swinging between 19.961 and
  20.352 cents. Longest unbroken run within 1 BPM: 642 s. Failed, narrowly.
- Three 20 s captures read independently agree with the servo within 0.14 BPM.
- FINE's low bits work: 10-bit steps inside one 7-bit CC step moved the beat 0.0145 to 0.0148 Hz,
  0.188 to 0.194 cents, against 0.1955 predicted. One CC step at this partial is 7.25 BPM.

**MG1 audio-rate FM (explore_modulation).** LEFT, triangle at 4', key 57, filter open.

- Harmonic 1/2 at index 0.50 and 0.99, inharmonic 0.278 at index 1.01, and a 2-key chord: the
  tool's sideband readings agreed with an independent FFT within 0.05 dB and 0.04 Hz on the
  open-filter takes. MG1 ran at 108.66 Hz asked 110 (CC 91), 117.98 asked 117, 62.43 asked 63.
- Order-1 levels imply an index 0.84 to 0.92 times the one reported. The mean pitch rose 58.7 cents
  at implied index 0.46, about 2.4 times an exponential bend's prediction.
- The reader failed on 2 of 9 takes: with the filter nearly closed it took a folded symmetric pair
  for the carrier (217.42 Hz at -75 dBFS against the real 228.61 Hz at -40.5) and trusted it, and
  in the chord one key paired with the other key's carrier.
- The triangle is not odd-harmonic here: h2 -13.4, h3 -32.8, h4 -23.7, h5 -30.2 dB.

**Session record and replay (the showcase mechanism, not the three voiced showcase pieces).**
Factory trajectories 52, 57 G-funk and 59 Berlin recorded with record_session and
replayed with calibrate_first.

- Preset 52 replayed at 0.03 st pitch RMS, 100% within half a semitone, 1.1 dB, on defaults.
- G-funk (99.0%, restore_start_patch false) and Berlin (98.8%, restore_start_patch false and a
  calibration patch without a long release) passed only off the defaults. Their failing replays
  scored 4.5 to 23.4%: a 25 Hz thump after the
  start patch (-43 dBFS, 50 ms), a calibration release tail (-40 dBFS) at the start of the take, or
  a preset-apply click 11 dB louder than in the original passed the onset gate, so the score aligned the wrong spans.
- A release of 0.74 under calibrate_tuning biased LEFT to -20.7 and CENTER to -13.2 cents mean,
  against -13.7 and -6.3 with release 0.2 minutes later; the biased result was saved to the
  profile until replaced.

**Closed-loop search (exit criterion: a win beyond noise on 3 of 4 tasks).** Coordinate descent,
56 takes per task (the governor's 60 takes per 10 min caps one search near 60).

| Task | Noise | Start | Best | Confirmed |
| :--- | :---: | :---: | :---: | :---: |
| 48, alpha scale solo | 0.016 dB | 0.549 | 0.145 | yes (0.1, 0.1) |
| synthpop breathing width | 0.143 dB | 9.217 | 1.388 | yes (1.4, 1.4) |
| bright horn section | 0.453 dB | 1.752 | none accepted | no |
| 34, ladder funk bass | 3.263 dB | 6.243 | none accepted | no |

- Failed, 2 of 4. The two failures are detuned multi-panel patches scored on two 1 s notes,
  where take-to-take noise matched the damage the moved knobs did. The scored harmonic set also
  changed between takes (7 to 11 on the funk bass).

## Reruns after the morning's fixes (2026-12-10)

Later the same day, hours after power-on (calibrate_tuning reported 450 minutes for the JI run).
Each check reran the morning's setup on the fixed tree. Three pass and two do not:

| Check | Result |
| :--- | :--- |
| MG1 FM sideband reader | passes: 9 of 9 takes agree with an independent read |
| Session replay on defaults | passes: 99.3% or better on all 3 sessions |
| Closed-loop search | passes: 4 of 4 screened tasks won beyond noise |
| Rotating JI buffer | fails: 17 of 24 pairs under 0.5 Hz per run |
| Beat-lock servo | fails narrowly: 207 of 209 readings within 1 BPM, longest run 461 s |

**MG1 audio-rate FM, after the morning's fixes.** The morning's 9 takes in the same order on
LEFT, key 57, triangle into a triangle MG1, the first three through cutoff 0.228 and the rest
through 0.85. LEFT went to 0.95 in the mixer: at 0.6 the preflight refused the first take 34 dB
over the input's noise, under its 35 dB bar.

- 9 of 9 takes and all 10 keys read the same kind (harmonic or inharmonic) as an independent FFT,
  and the tool trusted every one. Carrier within 0.037 Hz, line spacing within 0.13 Hz. Sideband
  levels within 0.08 dB, except one take at 0.81 dB.
- That includes the 2 takes the reader failed in the morning. The three takes through the nearly
  closed filter read the real carrier, 69.6 to 72.0 dB over the floor, not a folded pair, and in
  the chord each key keeps its own carrier and comb (key 57 at 223.50 Hz, key 62 at 299.84 Hz).
- Order-1 levels on the open-filter takes imply an index 0.75 to 0.95 times the one reported.
  Through the closed filter the ratio is 1.48 to 1.81: the filter's slope tilts the sidebands, so
  those takes say nothing about the index.

**Session replay on defaults.** Each of 52, 59 Berlin and 57 G-funk replayed with
`calibrate_first` and every other option at its default, right after a 4-note sawtooth chord with a
1.85 s release, so sound was still ringing when the replay started (-3.7 to -6.1 dBFS read after
note-off).

| Session | Within half a semitone | Pitch RMS | Level RMS | Voicing mismatch |
| :--- | :---: | :---: | :---: | :---: |
| 52, creeping partials | 100% | 0.07 st | 1.1 dB | 0.1% |
| 59 Berlin | 99.3% | 0.78 st | 8.2 dB | 14.1% |
| 57 G-funk | 100% | 0.05 st | 1.5 dB | 0.4% |

- Passes. The morning's G-funk and Berlin passes needed options off their defaults; these did not.
  The take started quiet every time (-73.7 to -74.5 dBFS against floors of -76.7 to -79.2, after a
  435 to 586 ms wait).
- Berlin's level and voicing sit close to two plays of its original (7.4 dB, 12.2% above). The
  take found none of its reference's two note steps, so step timing was not scored for it. G-funk's
  two steps landed 11.3 and 12.4 ms late.

**Closed-loop search, with a fairness precheck.** Before searching, each candidate task played its
offline-fitted patch 3 times (the noise) and its start patch twice. A task was kept only if the
start scored worse than the fit by more than 3 noise widths (width: twice the sd of the fitted
takes, at least 0.1 dB). Kept: trance 15.4 widths, alpha scale 3.8, synthpop PWM 79.3, robot vowel 56.4.
Dropped: bright horn 0.14 widths, and slowed haze, whose fit scored 4.6 dB worse than its start.

| Task | Noise | Start | Best | Remeasured twice | Takes |
| :--- | :---: | :---: | :---: | :---: | :---: |
| 48, alpha scale solo | 0.1 dB | 0.522 | 0.113 | 0.121, 0.114 | 56 |
| synthpop breathing width | 0.1 dB | 9.206 | 1.419 | 1.421, 1.443 | 53 |
| robot vowel monotone | 0.1 dB | 8.673 | 3.710 | 3.729, 3.714 | 51 |
| trance sixteenth gate pad | 0.1 dB | 9.050 | 7.304 | 7.286, 7.286 | 39 |

- Passes, 4 of 4: every search stopped converged, and both remeasures of every best patch beat the
  start by more than the noise. The noise sat at its 0.1 dB floor on every task (pooled sd 0.003
  to 0.042 dB).
- The precheck is what changed. The morning's two failures were tasks where take noise matched the
  gap the search had to close; this run's precheck drops such a task before it spends 56 takes.
  So 4 of 4 is on tasks screened to be winnable, not on the morning's four.

**Rotating JI buffer (exit criterion: every JI pair under 0.5 Hz).** The 2026-12-09 progression,
`pot_resolution: "fine"` (each retune one 41h dump with the 12 pots at 10 bits), after
calibrate_tuning with `pot_gains`, twice.

| Run | Pairs under 0.5 Hz | Median | Worst |
| :--- | :---: | :---: | :---: |
| Equal temperament | 1 of 24 | 9.75 Hz | 25.66 Hz |
| adaptive_ji, run 1 | 17 of 24 | 0.42 Hz | 1.58 Hz |
| adaptive_ji, run 2 | 17 of 24 | 0.40 Hz | 1.77 Hz |

- Still failing, but up from 14 and 15 of 24 in the morning. 11 of the 14 failures across both runs
  are on LEFT pairs holding D62, F65 or A69 (D minor root fails all three pairs in both runs, worst
  1.58 and 1.77 Hz). The other three are E64-G67 in C major in both runs, and one RIGHT pair,
  C60-Eb63, in run 1 only (0.68 Hz, 0.34 in run 2).
- LEFT D and F carry an error that neither rounding nor the pot's gain explains: read alone, D
  sounded 2.52 cents and F 1.97 cents off the gained model.
- The pots' low bits act. Per-note residuals after removing each chord's mean were 0.233 cents RMS
  if the pots took all 10 bits, against 0.370 if they truncated to 7 and 0.336 if they rounded to 7.
  Four pairs that 7-bit truncation puts at 0.51 to 1.38 Hz read 0.01 to 0.31 Hz.
- Per-pot gains, from a 14.29 cent move on each pot: LEFT 0.979 to 1.105, CENTER 0.979 to 1.077,
  RIGHT 0.986 to 1.070. D is the highest on every panel.

**Beat-lock servo (exit criterion: 120 BPM within 1 BPM for 15 min).** Same setup as the morning:
LEFT and CENTER on C3 at 4', CENTER's FINE trimmed at 10 bits, a reading every 4.34 s, held
1020 s.

- Locked at 9.3 s, settled at 26.9 s. First 900 s settled: 207 of 209 readings within 1 BPM, mean
  119.991 BPM, sd 0.322. Outside: 118.965 at 243.1 s and 121.032 at 713.0 s. Longest unbroken run
  461 s, from 247.4 s. Fails narrowly: more readings within than the morning's 205 of 208, but a
  shorter longest run than its 642 s.
- 31 polls of the job at 30 to 60 s gaps all read within 1 BPM (119.43 to 120.53). Three captures
  read independently agree with the servo within 0.12 BPM.
- Both misses came from the servo leaving the right grid point. The 207 readings at FINE 22.505
  cents averaged 120.007 BPM, sd 0.278. One 10-bit step either side read 119.55 BPM (22.309, 20
  readings) and 120.67 (22.701, 3 readings), close enough that a noisy reading moved FINE there and
  a reading or two later at the neighbour crossed 1 BPM: 8 one-step moves after settling, each
  undone within 52 s. The servo now
  leaves a settled point only when a line fit over the last 48 offsets puts the target more than
  2.5 standard errors past the half-step deadband. Replaying this run's 236 readings through it
  (`beat_lock_2026-12-10.txt` under ps3300-core's test fixtures) holds 22.505 with 0 moves and no
  reading outside 1 BPM. The synth has not run the new servo.

## Afternoon reruns (2026-12-10, late)

**Beat lock under the evidence rule.** Same setup, held 1020 s, 236 readings. Locked at 9.2 s,
settled at 26.9 s. Longest unbroken run within 1 BPM 840.4 s, from 91.7 s: fails the 900 s
criterion. 227 of 231 settled readings within 1 BPM (mean 119.953, sd 0.423); outside: 121.08 at
87.3 s, 121.018 at 936.4 s, 121.215 at 949.3 s, 118.902 at 1014.1 s. FINE settled on 23.483,
moved to 23.288 after the reading at 87.3 s (192 readings there, mean 119.82 BPM, sd 0.311), left it
for 23.483 at 875.9 s (38 readings there over the hold, mean 120.598) and came back at 979.5 s.
The rule's noise estimate ignored that successive readings at one FINE correlate: lag-1
autocorrelation 0.60 here and 0.66 in the morning (lag 5: 0.24 and 0.31), so 48 readings said
about as much as 13 independent ones and the rule saw evidence where there was none. The servo now
gives its line a standard error under that correlation; replayed through it this log
(`beat_lock_2026-12-10_afternoon.txt`) reaches 23.288 and never leaves it, longest run 918 s, and
the morning's holds 22.505, longest run 992 s. The synth has not run it.

**D and F in the morning's JI failures** (files not kept in the repo). LEFT's D read 12.6 and 11.3 cents
off in the morning's pot-gain takes and 4.2 in its verify, against the afternoon's pattern and the
measured pot response; F read 4.0 to 4.8 off in all three. The pots are not the cause:
- Sweeps of D, E and F through 21 CC steps (-15.6 to +15.9 cents) fit straight lines with slopes
  1.006, 1.018 and 1.025, each pot within 0.58 to 0.68 cents of its line, up-down hysteresis at
  most 0.2 cents, one setting read again within 0.2 to 0.4. A CC step sounds 0.8 to 1.1 or 1.75 to
  2.0 cents, alternating, not a steady 1.56.
- Moved 60 cents and back, the keys returned within 0.2 cents and stayed there for 216 s: no creep.
- F's line crosses 0 at -10.76 cents against D's -2.81 and E's -2.50: F's key sits about 8 cents
  flat of its neighbours on this panel, a key offset a calibration takes up, not a law.
So D's residual moved 8.4 cents within the morning run with the pot response ruled out: the key drifts, and a gain read from one
take at each point takes that drift for the pot (calibrate_tuning now reads the first point twice).

**Loose-ends spot checks** (files not kept in the repo).
- calibrate_tuning with RIGHT at em_release 0.80 lengthened the gap to 1950 ms (RIGHT's release
  takes about 1912 ms to -40 dB). Its quiet wait before the take: at true silence the loudest
  10 ms window sat 4.1 and 4.0 dB over the floor (-77.3 and -77.7 dBFS), and one run waited its
  full 6 s at 6.5 dB over a -78.0 floor, quiet=false. The rule now bars the median window at
  6 dB and the loudest at 15.
- A drone held while a CUTOFF edit landed on its panel kept running; a FINE edit on the same panel
  stopped it and the edit's result named it under stopped_drone.
- A search_patch running when play_factory_gesture started had ended (state done, 7.0 s in, the
  seed's best on one take) when get_job read it 3.6 ms after the gesture's call returned.
- After an adaptive_ji playback with pot_resolution fine, LEFT read 1.66 cents lower (sd 0.04
  over 12 keys) after a 41h dump than after the same values resent by CC, with FINE reading CC 68.
  A dump was built on the edit buffer as read at connect, which carried low bits a CC resend at the
  same reading had replaced; that is fixed. It can account for at most half a CC step, 0.8 cents,
  and the offset is the same on every key, so FINE carries it. The rest may be the synth reading a
  FINE CC on its own scale rather than ours (`cc_to_10bit`: CC 68 to 544). Settled in the evening:
  it was the map (see "The FINE ladder" under Evening runs). The
  measurement: with pots and the rest fixed, hold one key on LEFT and alternate FINE by CC at v and
  by 41h dump at `cc_to_10bit(v) + k` for k from -16 to +16, for v of 40, 64, 68 and 100, three
  readings each; the k where the dump matches the CC, per v, is the synth's map.

## Evening runs (2026-12-10)

**Pot gains belong to the positions, not the pots** (files not kept in the repo). The three JI reruns read 108 pot gains, each between where the pot stood
and a point 30 cents toward the centre. Grouped by the two positions each was read between, the
gains spread 0.012 RMS inside a group against 0.027 over all 108, and the group means ran 0.959 to
1.048 (the 0.0 to 14.29 group: 44 gains, sd 0.0086). The law's 7-bit steps run about 0.9, 1.9 and
1.9 cents in turn on every pot swept, so a gain read from a pot's own start was the shared law's
slope there. Applied to the runs' JI intervals, each run's per-pot straight line left 0.561, 0.638
and 0.679 cents RMS (12, 17 and 19 pairs residual over 0.5 Hz); a flat gain of 1.0 left 0.593 (12).
The per-pot line was the wrong shape: the structure is in the law all 36 pots share. The
workstation now reads the law through one function with a measured table when one ships, and
reads `pot_gains` between two fixed points for every pot (see [Measuring](../docs/tools/measuring.md)).

**The pot law is a staircase, and each pot has its own** (10-bit sweeps by 41h dump of LEFT D,
CENTER A and RIGHT F#; files and analysis scripts not kept in the repo). The pitch holds flat for 4.8 to 5 ten-bit values, then moves one level of about
0.9555 cents, with no slope between levels and no hysteresis. LEFT D and RIGHT F# change level at
identical values (445, 450 to 480, 484, 489 to 509); CENTER A changes 1 to 3 values off them. The
7-bit pattern of 0.9, 1.9 and 1.9 cents above matches this staircase read every 8 values: one
level, then two, then two. Every one of the day's 108 gain moves was a whole
number of levels, 14 to 17, which is the whole gain spread, 0.937 to 1.077; the same span of CC
values gave 16 and 14 levels on two LEFT pots and 15 and 15 on CENTER, so the level count differs
by pot. On the 48 played interval pairs the move error was 0.68 cents RMS through a per-pot
straight line, 0.44 through one staircase shared by all pots, and 0.16 with each pot's level count
known. So the table is levels per pot (format `ps3300-pot-law/2`), measured by dump and read only
at dump values: under one, the tools that set pots by CC are refused. Loose end: a sweep of every
pot of each panel (12 keys held, 394 to 630) has not been taken; the builder needs reads of at
least 8 cycles of the lowest two keys' gap (0.51 s at 4'), or neighbouring keys leak into each
other's peak by tenths of a cent.

**Thirty-Six Strings, second run** (files not kept in the repo).
- Movement I: the 7-limit chord held 14.06 s after the last glide step (132.94 to 145.80 s). G, E
  and Bb read within 0.73 cents of just over both halves of the hold.
- Movement II: all 60 chords read. Median worst pair beat 0.42 Hz, maximum 2.78 Hz, three chords
  over 2.41 Hz; median of each chord's largest interval error 0.82 cents, maximum 1.5, none over
  one 7-bit step (1.58). Every chord beat faster than predicted, median 25.9 times: the prediction
  leaves out each key's error after the correction and the reading error, and is a floor. The 20
  chords with a pot past the law's last reading (-18.86) erred more, median 1.10 cents against
  0.74. The three over 2.41 Hz were the G7 voicing on CENTER (keys 55, 62, 65, 71, 83), 2.47, 2.63
  and 2.78 Hz, from F4 against B5: 20/7 over G at 3.43 kHz, a pair the runner's tolerance row
  never named because it read pairs against the bass only. The row now reads every pair.
- Movement III: `hold_beating_drone` started at 571.0 s and settled 26.94 s later, at 597.9 s:
  70 readings from there, all within 1 BPM (`fraction_within_1_bpm_settled` 1.0), longest run
  297.4 s. Read from the recording at 8', 147 locked readings averaged 59.86 BPM (sd 0.31, 59.15 to
  60.80), every one within 1 BPM, with the melody and without. The melody entered at 600 s, 2 s
  after the lock, so the locked pair was hardly heard alone; it now enters at 660 s.

**The FINE ladder: the synth's CC map** (files not kept in the repo). Settles the afternoon's 1.66-cent loose end. LEFT
and CENTER sawtooth 4', cutoff 0.504, LEFT holding key 69. LEFT read by CC: v=40 -48.8, v=64
-10.9, v=68 -4.8, v=100 46.0 cents (sd per pass 0.07 to 0.11).
- The sweep asked for (FINE by 41h dump at the old map's value plus k, k from -16 to +16 in steps
  of 2, three passes, measure_notes after each) only reached the 7-bit grid: a fine trajectory
  rounded every keyframe to it. It gave flat steps 7 to 9 values wide (inside a step -0.006 to
  +0.008 cents a 10-bit step), 1.45 to 1.66 cents step to step. The dump at the old map's value
  sounded below CC v by 0.274 (v=40, n=12, sd 0.063), 0.737 (64, n=15, sd 0.081), 0.693 (68,
  n=12, sd 0.071) and 0.380 cents (100, n=15, sd 0.074).
- Glides reach the values between: LEFT held key 69 while FINE glided by dump from grid v-2 to
  v+2 over 10 s, then the same key at CC v, recorded. k is how far above the old map's value the
  CC sounds. From a line fit, three takes each: v=40 1.90, 1.46, 1.84 (mean 1.73); v=64 4.11,
  4.24, 3.75 (4.03); v=68 4.20, 4.59, 4.08 (4.29); v=100 2.44, 2.14, 2.45 (2.34). From the two end
  steps: 0.97, 3.51, 4.16 and 2.60. Glide slope 0.187 to 0.207 cents a 10-bit step, residual
  0.157 to 0.170 cents RMS.
- TEMPERAMENT pot A at CC 64, three glides: k 5.66, 4.97, 5.22 from a line fit (5.66, 5.39, 5.23
  from the end steps), so CC 64 sounds near 517; slope 0.200 to 0.205 along the glide, residual
  0.28 to 0.30.
- The old map put a bipolar CC below 64 at 8v and from 64 up at 512 + round((v - 64) x 511/63)
  (40 on 320, 64 on 512, 68 on 544, 100 on 804). The
  measured k puts the synth at about 321.7, 516.0, 548.3 and 806.3. A full-scale map fits: bit
  replication (v<<3)|(v>>4) predicts k 2, 4, 4, 2 and round(v x 1023/127) 2.2, 3.5, 3.7, 1.5; the
  two agree at every CC measured and differ by one value at 24 others (10 to 15, 28 to 31, 46,
  47, 80, 81, 96 to 99, 112 to 117), so the data cannot choose. The workstation then used
  round(v x 1023/127) for every 10-bit field (`codec::cc_to_ten_bit`), the map its unit fields
  already used, with 0 cents on 516 (CC 64) and each CC step split evenly over its 8 or 9 values.
  The night's glides at CC 12 and 114 chose bit replication, which it uses since (Night runs
  (2026-12-10), the CC map).
  At CC 68, FINE accounts for about 0.7 cents and a pot about 1.0, which together make the 1.66;
  the stale-bits fix did not.
- Pot A near 517 to 518 is one to two values above the map's 516, and the pot law's own fit gave
  515: within one staircase level, not resolved. COARSE, the balances and the other pots were not
  measured; they use the same map.

## Night runs (2026-12-10)

**The 4' beat lock could not pass** (files not kept in the repo). LEFT and CENTER both on key 48, sawtooth 4', cutoff 64/127, equal pots, a
unison whose coincident partial sat at 130.8 Hz; `hold_beating_drone` at 120 BPM, one throb a
beat, 10-bit FINE, 17 minutes. Settled 35.7 s in. Over the first 900 settled seconds 202 of 209
readings were within 1 BPM (0.9665), the longest run 206.8 s, against the 900 s the criterion
needs. The pair's offset had moved about 0.6 cents since the afternoon, which put 120 BPM almost
exactly halfway between two FINE points: 23.875 cents read 119.49 BPM (n 67, sd 0.306) and 24.07
read 120.47 (n 154, sd 0.265), a step of 0.98 BPM (the plan said 0.90). With each neighbour about
0.5 BPM off and readings of sd 0.26 to 0.31, about 4% of readings cross 1 BPM at either point,
whatever the servo does. The servo did its part: both moves after settling went to the better
point, no reprobes, and three 20 s captures read within 0.075 BPM of it. At C3 the design could
not pass when the target falls between points; the plan now says so (`hold_check`, below).

**The 8' beat lock passed** (files not kept in the repo). The same keys at 8', the coincident partial at 65.4 Hz; the plan put a 10-bit
FINE step at 0.457 BPM. The second attempt settled 22.5 s in; all 209 settled readings of the
first 15 minutes were within 1 BPM of 120 (mean 120.018, 119.448 to 120.785), and 232 of 232 to
the end of the 1020 s hold. Longest run within 1 BPM 995.7 s. FINE moved three times after
settling, one point each, and the step measured across those moves was 0.402 and 0.466 BPM a
point (10 readings either side). At one FINE point the readings' sd was 0.130 (50.489 cents, n
136) and 0.151 (50.294, n 95), 0.12 to 0.15 BPM; the servo ended reading 0.051 cents of noise and
a lag-1 correlation of 0.573. Three 20 s captures read within 0.055 BPM of the servo. The first
attempt was cancelled 145 s in by the runner's own early-noise check, which took the raw sd over
the first 120 s, settling included (0.294 BPM); at one FINE point the same readings had sd 0.142,
so the hold was fine. The governor charged the full 1020 s, and the rerun waited about 55
minutes for the hour's budget.

So a hold within 1 BPM wants a FINE step under about 0.5 BPM: hold at 8' or on a coincident
partial near 65 Hz. `hold_beating_drone`'s plan carries `hold_check`: half a step against 1 BPM
less 2.5 expected reading sds, the sd taken from the servo's noise prior (0.059 cents: 0.27 BPM at
C3, 0.14 at C2), and a warning when half a step is the larger (C3: 0.45 against 0.33).

**The pot tables** (files not kept in the repo). Each panel held its 12 keys from key 60 at 4' while its 12
pots stepped together by 41h dump through 10-bit 394 to 630, 0.75 s a step at 20 dumps a second,
the other panels silent, as four takes up, then 541 down to 482, then 482 up to 541 again. Every
step was read (237 of 237 up, 60 of 60 down per panel), at a settle of 0.15 s and the builder's
0.514 s read. Peaks -11.5 to -13.4 dBFS.
- Levels: 49 or 50 per pot, none pooled for failing to rise. Mean level 0.9452 cents on LEFT (sd
  0.046), 0.9470 on CENTER (sd 0.050), 0.9478 on RIGHT (sd 0.058); single steps 0.50 to 1.24.
  This is `reference/calibration/pot_law.json`, which now ships.
- Where the levels change: identical up, down and up again on all 12 pots of every panel. Five
  sets of change positions cover all 36 pots; the panels' own staircases match change for change
  (48 of 48 for each pair). The same pot on two panels matches exactly at 351 to 452 of about 584
  changes.
- Level cents did not repeat within 0.2: down against up, 284, 265 and 332 of 720 values were over
  (rms 0.370, 0.331 and 0.344). Each key drifts on its own over minutes, up to about 1 cent, worst
  on E and F (LEFT F at 10-bit 512 read -11.05, -11.34 and -12.41 cents over about 4 minutes). With
  a per-pot offset and a linear trend taken out, per level rms 0.046, 0.040 and 0.060, none over 0.2
  on LEFT and CENTER and 2 of 134 on RIGHT (worst 0.343). So the table carries the levels' spacing,
  and each key's offset over it must be calibrated right before a take.
- The table's cents are read from audio at 10-bit values sent by dump, so the CC map does not
  enter them; the sweep lies between CC 48 (387) and CC 79 (636), where both maps below agree, and
  a rebuild from the readings with the bit-replication builder was byte-identical.

**The CC map is bit replication** (files not kept in the repo). Rounding and bit replication differ by one value at 24 CCs; two of them,
12 and 114, differ in opposite directions (bit replication 96 and 919, rounding 97 and 918), so a
constant bias of the method cannot make one look like the other. LEFT and CENTER sawtooth 4',
cutoff 0.504, both holding key 69, CENTER at FINE 0 as a drift reference. In each take LEFT FINE
glided by 41h dump at 20 a second from CC v-2's 10-bit value to CC v+2's over 10 s, then held CC v
for 4 s; six takes, alternating. From a line fit (residual 0.078 to 0.094 cents RMS): CC 12 lands
at 96.15, 96.19 and 96.41 (mean 96.25, sd 0.14), CC 114 at 919.61, 919.82 and 919.70 (mean
919.71, sd 0.11), 823.46 apart, against 823 for bit replication and 821 for rounding. Rounding
would need method offsets of -0.75 and +1.71 at the two CCs, 2.46 values apart, where the FINE
ladder's four CCs had offsets spread over 0.61. The end-step method alone (95.35 and 920.62)
leans the same way but carries a bias of up to 1.6 values. The workstation now maps a CC v to
`(v << 3) | (v >> 4)` (`codec::cc_to_ten_bit`); CC 64 stays on 516.

### Table-mode JI (2026-12-10)

(Files not kept in the repo.) The rotating JI progression of the earlier runs (the same MIDI
file, byte for byte) on `play_midi_file` adaptive_ji, ji_limit 5, pot_resolution
fine, under the shipped pot law table. Each run was `calibrate_tuning` with apply true, then the
playback in the same session; 8' used the same notes at SCALE 8'. A post-play calibration (apply
false) was taken for the decomposition.

**Neither footage passed** (24 of 24 pairs under 0.5 Hz):
- 4', A1: 23 of 24 under 0.5 Hz (median 0.110, worst 0.565, D62-F65 in D minor on LEFT); A2: 18
  of 24 (median 0.206, worst 0.965), 22 under 0.7. A2's two over 0.7 were F65-A69 on RIGHT, 0.766
  in F major and 0.965 in D minor.
- 8', B1: 24 of 24 (median 0.112, worst 0.308); B2: 23 of 24 (median 0.080, worst 0.751, E64-G67
  in C major on LEFT).
- Against the earlier runs under the curve (15 and 14 of 24 at 4', worst 1.636 and 1.676 Hz) the table is
  clearly better.

**The calibration offset dominated the failures.** Each failing pair split into rounding (the
chosen level against the target), cal_err (the next calibration's offset less this run's) and the
rest: A1 D62-F65 0.217 / 0.556 / 0.214 Hz; in A2 five of six pairs had cal_err 0.34 to 0.71 Hz
against rounding at most 0.161; B2 E64-G67 0.096 / 0.387 / 0.270 Hz.
- Two calibrations seconds apart at the same 36 pot values agreed to 0.131 cents RMS after each
  panel's mean, worst 0.43.
- Over the 96 played notes the offset error grew with how far the pot sat from where the
  calibration read it: 0.157 cents RMS within 5 cents (27 notes), 0.351 at 15 cents or more (24
  notes), a pooled slope of +0.082 cents per 10 cents sent (correlation 0.475), positive on 11 of
  14 pots. That is about 1%, as the table's mean level (0.945 to 0.948 cents) sits about 1% under
  the 0.9555 the pot-gain moves gave; one possible cause, untested, is key drift during the up
  sweep.
- Run 2 at each footage calibrated with the pots where run 1's playback left them: mean distance
  15.7 cents in A2 against 7.8 in A1, and A2 read 6 keys and B2 5 keys with the pot past the
  table's top end.

**Level middles and the table's ends.** Every in-table retune pot sat on its level's middle (331 of
331, checked by rebuilding the codec map outside the repo, since the plan gave cents only). 53
retune values went past 10-bit 630, up to 667 (+29.8 cents sent), planned through the curve's
extrapolation; 7 of them on sounding notes, residual 0.293 cents RMS against 0.217 inside. LEFT F
went to 658 for D minor in A1, B1 and B2, and A1's failing pair used it. Calibration pots: 277 of
288 at middles, 11 past the end (A2 and B2).

**Method B** (matrix pencil) cannot separate beats under about 0.5 Hz in its 2 s window; where it
resolved, it agreed with A within 0.03 Hz on the failing pairs but two.

What changed: calibrate_tuning now reads every pot at the middle of the level nearest 0 cents (or
of the level holding each `table_read_at` value, such as a plan's `calibrate_at`) and reports
`read_at`; adaptive_ji keeps a chord's own pots inside the table by moving the silent panel's FINE
in 10-bit steps, passes over a panel that cannot fit, and refuses when none can; the plan lists
pots at 10 bits (`ten_bit`, `off_level_middle`) and calibration ages, and says to recalibrate right
before each take.

### Wide pot tables (2026-12-10)

Re-measured to fix the two faults above: level spacing about 1% short, and plans past 630. The
readings are in `reference/calibration/pot_law_readings/`; the other files are not kept in the
repo. Patch as the narrow sweep (saw 4', cutoff 0.5, mixer 0.35, peaks -11.2
to -13.2 dBFS).

**Design.** 10-bit 330 to 700 in six chunks, each played once rising and once falling, in the
order U0 D5 U1 D4 U2 D3 U3 D2 U4 D1 U5 D0, so a chunk's two passes are minutes apart. Each take
(55.3 s) returns to the anchor 516 before and after each third of its chunk. A plain step holds
0.70 s and is read from 0.155 s for 0.515 s. Pilots showed pitch still settling after a big jump
(0.30 cents off at 0.4 s, 0.07 at 1.4 s), so anchors and the first value after a jump hold 2.0 s
and are read from 1.35 s; first-value readings are dropped, and the remaining settling is fitted
per panel and removed from the anchors (0.097, 0.102, 0.134 cents per 186 values of jump). Each
reading is taken against its own key's line through the anchors. A take whose inner anchor missed
the line through its neighbours by more than 0.25 cents was retaken: LEFT's first five (E jumped
up to 1.8 cents) and CENTER's D1.

**Anchors** against the line through their neighbours, takes in use: rms 0.060, 0.061, 0.076
cents (L, C, R), max 0.23.

**Mean level** (target 0.9555 from the 108 pot-gain moves): LEFT 0.9517 (-0.4%), CENTER 0.9522,
RIGHT 0.9539; narrow sweep 0.9452, 0.9470, 0.9478. Per pot 0.9451 to 0.9584, against 0.9243 to
0.9605 before; E and F, the low ones before (0.924 to 0.943), now read 0.946 to 0.958. Without
the settling correction the means are 0.9498 to 0.9513.

**Transitions:** all 1714 level changes inside 394 to 630 fall on the narrow sweep's values.

**Repeatability**, rising less falling per level: rms 0.060, 0.066, 0.082 cents; max 0.22, 0.34,
0.37; over 0.15: 11 of 918, 21 of 922, 61 of 918. A fixed offset per take instead of a drift line
leaves 0.112 to 0.126. What is left is drift that is not straight between anchors 17 s apart; a
quadratic model predicted held-out anchors worse.

**Against the 96 played notes** of the table-mode JI run: per-note error rms 0.249 to 0.142
cents; error against pot distance from the calibration point +0.082 to -0.006 cents per 10 cents;
notes 15 cents or more away 0.351 to 0.140; notes inside the table 82 to 96 (the plans used 437 to
667). Per run, A1 0.221 to 0.091, A2 0.272 to 0.185, B1 0.251 to 0.139, B2 0.252 to 0.137.

This table ships as `reference/calibration/pot_law.json` (76 to 78 levels a pot, 330 to 700,
`pot_law_table.py --check` passes). The narrow sweep is kept as a test fixture,
`crates/ps3300-core/tests/fixtures/pot_law_narrow_2026-12-10.json`.

### Table-mode JI on the wide table (2026-12-10)

(Files not kept in the repo.) The table-mode JI run above,
repeated under the wide table.

**Procedure.** The same patch and MIDI file as the narrow-table run, `play_midi_file` adaptive_ji, ji_limit 5,
pot_resolution fine; A1 and A2 at 4', B1 and B2 at 8'. Each run took a dry run for the plan's
`calibrate_at`, then `calibrate_tuning` with apply true and `table_read_at` set to it, and played
at once (under 0.1 s later). A second `calibrate_tuning` (apply false) at the same read point,
31.3 s after the play started, gave the decomposition. Peaks -6.9, -6.8, -5.7 and -5.9 dBFS. The
governor ended at 8 takes and 516 s of sound; no PANIC, no window takeover, the connection
connected throughout. Every plan had 0 fine shifts, 0 retune pots past the table, 0 compromises,
no pot off its level's middle and every sounding note inside the table; the 10-bit values sent ran
from 437 to 664.

**8' passes; 4' is one pair short** (method A, 24 pairs per run, under 0.5 Hz):

| Run | Under 0.5 Hz | Median | Worst | Narrow table |
| :--- | :---: | :---: | :---: | :---: |
| A1, 4' | 23 of 24 | 0.127 | 0.507, B59-D62 in G major 1st inversion, RIGHT | 23, worst 0.565 |
| A2, 4' | 24 of 24 | 0.112 | 0.450, F65-A69 in D minor, CENTER | 18, worst 0.965 |
| B1, 8' | 24 of 24 | 0.105 | 0.238, F65-A69 in D minor, CENTER | 24, worst 0.308 |
| B2, 8' | 24 of 24 | 0.096 | 0.264, B59-G67 in E minor, CENTER | 23, worst 0.751 |

Method B (matrix pencil) resolved 17, 18, 7 and 4 pairs; A1's failing pair read 0.487 Hz by B.

**The failing pair.** A1 B59-D62 on RIGHT, 6/5 near 1481 Hz: the interval was +0.589 cents off,
which splits into the plan's level rounding +0.338 cents (0.289 Hz, the plan's predicted worst for
the chord), the calibration offset moving +0.200 cents between the pre-play and post-play reads
(0.171 Hz) and a residual of +0.051 cents (0.044 Hz). Largest terms per run, rounding /
calibration move / residual: A1 0.345 / 0.171 / 0.291 Hz, A2 0.315 / 0.227 / 0.319, B1 0.192 /
0.114 / 0.142, B2 0.125 / 0.135 / 0.131. At 4' the rounding floor alone reaches 0.29 to 0.35 Hz,
which leaves about 0.15 Hz for calibration drift; the failure is that sum crossing 0.5 Hz. Chord
pots sat up to 20 to 34 cents from where their offsets were read, and residuals stayed within 0.39
cents.

**Offsets moved in 0.1-cent steps.** Every pre-play to post-play offset change in the four runs
was a whole number of tenths of a cent: `NoteAnalysis::cents_off` was rounded to 0.1 cent for
display, and calibrate_tuning built `table_offset_cents` from it, so each key read carried up to
0.05 cents of rounding (0.085 Hz on a pair at 1470 Hz). Since then the calibration and the drift
log read `cents_off_exact`, and the display keeps the rounding.

**Against the narrow-table run** (Table-mode JI, above): 23, 24, 24 and 24 of 24 against 23, 18,
24 and 23; A2's worst fell from 0.965 to 0.450 Hz and B2's from 0.751 to 0.264. The plans no
longer go past the table (the narrow-table run sent 53 retune values past 630, up to 667).

**Thirty-Six Strings, movement II dry run** under the wide table (`play_midi_file` dry_run, 150 to
570 s, adaptive_ji, ji_limit 7): 60 chords placed, 0 refused, 47 retunes, 0 compromises, 0 fine
shifts, 0 pots past the table. 7/4 (target -31.17 cents) sent at -30.86 cents, 10-bit 356, on
RIGHT (Ab over Bb), against the table's floor of 330 (-35.94 cents). Pots across the plan ran from
10-bit 356 to 645, -30.86 to +25.4 cents; the highest predicted worst beat on a placement was 0.937
Hz. Nothing played; the calibration was 6091 s old, and a real take calibrates right before.

### Table-mode JI at 4' on unrounded offsets (2026-12-10)

(Files not kept in the repo.) The wide-table run's 4' half, repeated on a build where
calibrate_tuning builds `table_offset_cents` from `cents_off_exact`, not the 0.1-cent display value.

**Procedure.** As in "Table-mode JI on the wide table": patch "JI wide p10 ft4", every panel at 4',
the same MIDI file, `play_midi_file` adaptive_ji, ji_limit 5, pot_resolution fine. Each run took a
dry run for `calibrate_at`, then `calibrate_tuning` (apply true, `table_read_at` set to it), and
played 0.0 s after; a second `calibrate_tuning` (apply false) at the same read point, 31.3 s after
the play started, gave the decomposition. Peaks -7.1, -6.9 and -6.6 dBFS. The governor ended at
387 s of sound and 7 takes in the 10-minute window; no PANIC, no window takeover, the connection
connected throughout. Every play plan had 8 retunes, 0 fine shifts, 0 retune pots past the table
and 0 compromises. The Init patch went back after with no difference from the starting status.

**4' passes: 72 of 72** (method A, 24 pairs per run, under 0.5 Hz):

| Run | Under 0.5 Hz | Median | Worst | Predicted worst |
| :--- | :---: | :---: | :---: | :---: |
| C1 | 24 of 24 | 0.136 | 0.440, B59-D62 in G major 1st inversion, LEFT | 0.353 |
| C2 | 24 of 24 | 0.146 | 0.404, C60-E64 in C major 2nd inversion, LEFT | 0.416 |
| C3 | 24 of 24 | 0.111 | 0.494, F65-A69 in F major 2nd inversion, RIGHT | 0.299 |

Against the wide-table 4' runs on rounded offsets: A1 23 of 24 (worst 0.507), A2 24 of 24 (worst
0.450). Method B resolved 12, 20 and 15 pairs; each of its readings over 0.5 Hz (up to 1.944) is
on a pair method A read under 0.2 Hz.

**The offsets no longer move in 0.1-cent steps.** Pre-play to post-play offset changes that landed
on the 0.1-cent grid (within 0.002 cents): C1 1 of 36 keys, C2 4 of 36, C3 0 of 36, against 36 of
36 in A1 and A2. Sample C1 changes: 0.1604, 0.02, 0.0852, -0.0377, 0.0674, 0.196 cents.

**The margin at 4' is thin.** The tightest pair, C3 F65-A69 on RIGHT at 0.494 Hz (B 0.504), was
+0.496 cents off: level rounding +0.24 (0.242 Hz), calibration drift between the two reads +0.297
(0.299 Hz), residual -0.041 (0.041 Hz). With the offsets continuous, the drift between reads is
still the largest single term in that pair, and it left 6 mHz. Worst pairs of the other runs:
C1 -0.521 = -0.412 rounding, -0.128 drift, +0.019 residual; C2 -0.534 = -0.029, -0.206, -0.299.
Largest single-key drift per run: 0.247, 0.36 and 0.182 cents.

**The read point was not where the pots played.** The dry run's `calibrate_at` came from a plan
made with the calibration before calibrate_tuning replaced it, and the play plan placed chords on
other panels (C1 dry run: CENTER, CENTER, CENTER, LEFT, LEFT, CENTER, LEFT, CENTER; play: CENTER,
RIGHT, LEFT, LEFT, LEFT, CENTER, LEFT, CENTER). A panel with no retune in the dry plan read at 0
cents: in C1 RIGHT then played A minor with pots at +10.52, -8.01 and -4.69 cents. The largest
distance from a key's read point to a pot that sounded was 27.54, 21.07 and 28.66 cents (A1 and
A2: 20.01 and 28.66). Since then `calibrate_at` takes each pot's median over every
distinct tuning the plan sends, through that panel's own calibration, whichever panel the plan
put it on, so a dry run and the play after a new calibration give read points within the offsets'
move plus a cent (server.rs, `calibrate_at`, checked by a planning test; not yet run on hardware).

### Table-mode JI at 4' with the read point held across the calibration (2026-12-10)

(Files not kept in the repo.) The C runs repeated on a build where `calibrate_at` counts
every tuning on every panel, with the C runs' scripts unchanged but for their paths. Peaks -7.5 and
-7.2 dBFS; the governor ended at 6 takes and 258 s of sound. The patch and pots went back to the
snapshot taken before the runs with no difference.

**4' passes again: 48 of 48** (method A, 24 pairs per run, under 0.5 Hz):

| Run | Under 0.5 Hz | Median | Worst |
| :--- | :---: | :---: | :---: |
| D1 | 24 of 24 | 0.094 | 0.462, B59-G67 in E minor 2nd inversion, CENTER |
| D2 | 24 of 24 | 0.149 | 0.344, B59-G67 in E minor 2nd inversion, CENTER |

The worst pair split into rounding +0.155, calibration +0.236 and residual +0.013 cents in D1
(0.177, 0.269 and 0.015 Hz), and +0.19, +0.204 and -0.10 cents in D2.

**The read point no longer follows the placements.** The play plan's `calibrate_at` was within
1.79 cents of the dry run's in both runs, against 25.22, 21.37 and 29.44 cents in C1 to C3,
though the placements still differed (D1 dry run: RIGHT, CENTER, CENTER, LEFT, CENTER, LEFT, LEFT,
RIGHT; play: CENTER, CENTER, RIGHT, LEFT, LEFT, CENTER, CENTER, CENTER).

**The median distance did not fall.** From a key's read point to the pot that sounded, in table
cents: D1 max 20.94, median 11.03; D2 max 19.97, median 10.54; against C1 27.54 and 9.06, C2 21.07
and 11.41, C3 28.66 and 12.30. The cause is the tunings counted, not the placements: each pot's
median took all 8 distinct tunings, including those whose chord never sounds that key. Reading
each panel's pots at the median of the pots that sounded there gives a median distance of 0.0 in
all five runs, and a maximum of 17.85 (D1), 13.47 (D2), 18.45, 18.45 and 0.0 (C1 to C3). Since
then `calibrate_at` takes each key's median over only the tunings whose chord
sounds that key, still through each panel's own calibration whichever panel the chord went to,
and over every tuning for a key no chord sounds (server.rs, `calibrate_at`, checked by a planning
test; not yet run on hardware).

### Table-mode JI at 4' with the read point at the sounding tunings (2026-12-10)

On the build with that change. Same scripts, patch, MIDI file and analysis as
the D runs (files not kept in the repo). Peaks -7.3 and -6.6 dBFS; governor at the end 6 takes, 258 s.

| Run | Under 0.5 Hz | Median | Worst | Worst pair |
| :--- | :--- | :--- | :--- | :--- |
| E1 | 23 of 24 | 0.056 Hz | 0.552 Hz | E minor 2nd inv, RIGHT, B59-G67 |
| E2 | 24 of 24 | 0.127 Hz | 0.308 Hz | G major 1st inv, LEFT, D62-G67 |

**The read point now sits at the sounding pots.** Median read-to-sounding distance, table cents:
E1 0.95, E2 1.00, against D1 11.03 and D2 10.54 (oracle 0.0). The maximum barely moved (E1 18.05,
E2 18.10, against 20.94 and 19.97): 7 of 24 notes per run sit more than 5 cents off, keys that other
chords sound at a different tuning (F and A in D minor root about 18 cents, D in G major 1st
inversion 16.3), where one median per pot cannot sit near all of them. The dry-run against play
calibrate_at gap was 1.00 and 0.99 cents.

**The failure is level rounding, not calibration.** E1's B59-G67: interval error -0.486 cents =
rounding -0.341 (0.389 Hz) + calibration -0.057 (0.065 Hz) + residual -0.088 (0.100 Hz). The plan
itself predicted 0.389 Hz for that chord. E2's worst: -0.445 = rounding -0.551 (0.377 Hz) +
calibration +0.226 (0.155 Hz) + residual -0.120 (0.082 Hz). With the calibration term now small,
what is left at 4' is the pot's own step of about 0.95 cents: a chord whose best level set already
beats near 0.4 Hz has about 0.1 Hz left for everything else. Inside one panel FINE cannot help,
since it moves every pot of the panel alike and leaves the intervals where the levels put them.

### Exit criteria at the end of the night (2026-12-10)

| Criterion | Status |
| :--- | :--- |
| Every JI pair under 0.5 Hz | met at 8' (B1, B2: 24 of 24). At 4', 6 of the 7 runs since the offsets went unrounded passed (C1 to C3, D1, D2, E2: 144 of 144); E1 had 23 of 24 (0.552 Hz). The 4' floor is the pot step: the plan's own rounding reaches 0.29 to 0.39 Hz on some chords, which leaves about 0.1 Hz for calibration drift and noise. 8' halves every beat and passes with margin |
| 120 BPM within 1 BPM for 15 minutes | met at 8': 209 of 209 settled readings, longest run 995.7 s ("The 8' beat lock passed", Night runs) |
| The three voiced showcase pieces | not run: they need a singer |
| Talkbox, voice in to synth response under 40 ms | measured 2026-12-11 with an SM7dB on microAUDIO input 2, voice and synth on one clock, per "ah" onset. Factory talkbox (level smoothing 25 ms, formants 20 ms): 46 to 50 ms median, not met. Smoothing cut to 5 and 8 ms (a policy file when measured; the factory default since 2026-12-11): 29 ms median to the synth's first 10 dB (11 of 15 under 40), 39 ms to half its rise (8 of 15). Met on the first reading, marginal on the second. App pipeline 4 to 11 ms. A "ta" A/B scored 112 and 49 ms because the onset fires on the unvoiced "t"; not counted |

Thirty-Six Strings, the workstation's own showcase, has played start to end with a manifest: its
second run ("Thirty-Six Strings, second run" under Evening runs) recorded 904.0 s as session
`thirty_six_strings_second` and its runner exited 0. The other checks of "Morning hardware checks"
passed in the reruns (MG1 FM reader, session replay on defaults, closed-loop search).

### Voice mode on hardware (2026-12-11)

A singer at an SM7dB on microAUDIO 722 input 2, the synth on input 1, both at 192 kHz, Voice mode
from the window. Each take's mic and synth WAVs were saved with two capture_last calls, synth
first.

| Take | Build | What was read |
| :--- | :--- | :--- |
| v1 | switched design | vowels sung on C3: synth -34 to -44 dBFS while singing; its mid minus low band balance followed the voice's at r = 0.64 |
| v2 | switched design | 6 of 6 "s" switched RIGHT to hiss: centroid 5.6 kHz, flatness 0.24 to 0.27; lag first read as 140 to 230 ms |
| A | consonant level | hiss at -20 dBFS on "s", tone on "ah"; lag first read as 175 to 190 ms on and 130 to 180 ms off |

A volume step probe on the hiss cluster held on RIGHT (`apply_semantic_patch` on ch3_volume):
0 to 0.5 reached half level 10 to 11 ms after the call (90% at 16 to 17 ms), 0.5 to 0 reached
half in 21 ms (90% at 38 to 39 ms).

**The extra lag was the capture, not the app.** capture_last takes the newest seconds of one
input at its own call. Take A's synth WAV was written at 22:50:11.761 UTC and its mic WAV at
22:50:11.910, from MCP sessions opened at 22:50:11.718 and 22:50:11.868: the mic file ends about
149 ms after the synth file, so every synth event reads about 149 ms late against the voice.
Take v2's pair was written 117 ms apart (22:02:45.332 and 22:02:45.449), the same way.

Re-read here on take A's five "s" cycles (17.5 to 30 s), as the dB midpoint between floor and
plateau of each file's 3 to 10 kHz band (1024-point frames at 1 ms hops, 5 ms median): the synth
reached half its rise 174 to 186 ms after the voice and fell 151 to 182 ms after it as saved;
with 149 ms taken out, 25 to 37 ms on and 2 to 33 ms off. Take v2 with 117 ms taken out (wider
floor and plateau windows, for its slower switch): 19 to 75 ms on, 86 to 127 ms off, where the
switched design had a 60 ms hold and 20 ms of smoothing.

The app path, replayed: fast_A_mic.wav (not kept in the repo) through `LiveVoice`, `voice_inputs` and the runner at
10 ms ticks sent RIGHT's first volume CC 4 to 21 ms after the voice's half level and reached
half open 14 to 40 ms after it. The same 12.5 s fed in real time to a synthetic hub input,
through `start_window_policy` and the worker to a fake synth, put the first CC on the wire at
18.577 s against the replay's 18.56 s tick. Stage by stage at 192 kHz: the reader takes the
newest 40 ms (7680 samples) each tick and its spectrum the newest 4096 (21.3 ms, centred 10.7 ms
back); reading costs 0.12 ms median and 1.27 ms at p95 per tick (release build); the consonant
level is read from that one spectrum with no gate and no slower smoother; the rule smooths 5 ms
in dB, with hysteresis 2 steps and a 100 Hz rate (every tick); the hub took 512 frames (2.7 ms)
per callback; nothing is decimated. None of these holds an "s" back by 150 ms.

The fix is in the method: capture_last `input: "both"` saves the synth and the mic cut to end
at one moment by the hub's callback clock. A test at 192 kHz pins the consonant path: RIGHT's
first CC within 25 ms of a synthetic "s" onset's half level, the pipeline included (6.0 to 13.5
ms when written). The talkbox's figures (29 ms median to the synth's first 10 dB) came from
record_session stems, not capture_last pairs, so they stand; how closely record_session's stems
start together was not checked here.

**Confirmed on hardware with one paired capture** (capture_last `input: "both"`,
take paired_A: "sss" against "ah" on a held C3, seven cycles, timed at 5 ms from the dB midpoint
of the 3 to 10 kHz band). RIGHT's hiss reached half its rise 0 to 60 ms after the voice's own (median
40 ms) and half its fall -5 to +30 ms after (median 5 ms). It rose 52 to 63 dB. The synth's 3 to 10
kHz band read -40 dB during the voice's "s" frames and -90 dB during its "ah" frames, so no hiss
leaked onto the vowel. The vowel panels' 100 to 1500 Hz band read the same (-57 dB) in both, which
was first taken to mean the vowel panels do not duck on an "s"; they do (next paragraph). The onset median sits at the 40 ms budget, against the replay's
14 to 40 ms to half open; the spread past it (45 to 60 ms on 3 of 7) is unexplained.

**Why paired_A showed no dip: the band read RIGHT's hiss, not the tone** (re-read 2026-12-11).
paired_A_mic.wav (not kept in the repo) replayed through `LiveVoice`, `voice_inputs` and the runner at 10 ms
ticks (21 to 36 s): on all 535 ticks the reader called unvoiced, LEFT and CENTER were sent CC 0
(their bands read -66.0 and -58.6 dBFS at the median, under the -48 and -45 map floors), and over
the 433 "ah" ticks they sat at 70 and 67 CC median. The synth file on the same ticks (40 ms Hann
frames ending at each tick): the tone is C2, its harmonic comb fitted at 65.35 Hz. In 100 ms frames
wholly inside one class, the fundamental's bin read -47.0 dB on "ah" and -87.5 on "s", 40.5 dB
down, and the harmonics stood 6.1 dB over the bins between them on "ah" and -0.4 on "s", no comb at
all. What filled 100 to 1500 Hz on "s" (-48.0 dB there, -39.8 on "ah"; -49.2 and -41.5 at the
median in the 40 ms frames) was RIGHT's hiss: noise with no comb, 16 dB under its own 3 to 10 kHz
band (-32.3). So the vowel panels did dip on a held "s", at least 40 dB at the fundamental, and
the mixer at CC 0 is not the floor that hid it. A band that reaches into the hiss's spectrum
cannot show a dip under the hiss; read the tone at its fundamental and its comb.

The real gap was elsewhere. In the same replay of paired_B ("sh" against "s"), CENTER stayed open on
591 of the 1312 ticks RIGHT was open, 590 of them with the voice's centroid under 5 kHz, an "sh":
the voice's 900 to 3000 Hz band read -31.0 dBFS at the 95th percentile of the fricative ticks
(median -48.9), over CENTER's -45 floor, and the synth's
fundamental read -49.8 dB on "sh" against -86.8 on "s". paired_C2 (words) kept CENTER open on 96 of
416. Voice mode now ducks LEFT and CENTER by the consonant level, whole at -56 dBFS and 0 at -52,
with a 5 ms attack and a 25 ms release (`policy::VOICE_DUCK_DBFS`): replayed, 6 and 47 ticks open
with RIGHT open, all with RIGHT at 1 to 14 CC of its 64; every opening had LEFT and CENTER at 2 CC or under
within two ticks; they were back within 2 CC of their unducked volumes 0 to 20 ms after RIGHT
closed. Not yet heard on hardware.

**"sh" against "s"** (take paired_B, same build and capture, centroid of 1 to 12 kHz in 20 ms frames,
frames with over 80% of the voice's power above 2 kHz). Fifteen fricatives, alternating: on all 8
"sh" the voice's centroid read 3.2 to 4.1 kHz and the synth's 2.2 to 2.7 kHz; on all 7 "s" the voice
read 6.6 to 8.2 kHz and the synth 5.7 to 5.8 kHz. So the synth's hiss follows the voice's
brightness and splits the two cleanly, 15 of 15. RIGHT's 2 to 10 kHz level read -32 to -34 dB on
"sh" and -35 to -36 dB on "s", steady within 4 dB across the change. Every "s" sat at the top of the
resonator map (the voice reads past its 6.5 kHz top), so the "s" end has no range left to follow.

**Words** (take paired_C2, "sister, shoe, kiss, sea" three times at speaking pace).
Every one of the 15 fricatives opened RIGHT, both "s" of "sister" included, with the hiss 22 to 62
dB over its closed level; the onsets read 30 to 65 ms after the voice's half level (median 40). In
words the voice's "s" centroid read 4.4 to 5.9 kHz, lower than a held "s", and the synth's hiss
followed it to 3.0 to 4.6 kHz; "shoe" read 3.3 to 3.4 kHz in the voice and 2.2 to 2.4 kHz in the
synth, so "sh" still sits below every "s". The "k" of "kiss" opened RIGHT for 60 to 65 ms in 2 of 3
rounds; no "t" opened it on its own. The run ended on the Stage switch with its reason, put back
21 fields and kept none; the synth sent no mixer change. An earlier take C, on the build of paired_A, had left
ch2_on and ch3_on false and ch1_volume at 0 after three runs; that did not recur here, and its
cause is not established (the log now names any mixer change the synth sends).

**The duck on hardware** (take paired_D, "ah, sss, ah, shhh, ah", then "sister,
shoe" twice; the tone read at its 70 Hz fundamental in 100 ms frames, never a broad band). The
fundamental read -54, -61 and -55 dB on the three "ah" and -98.5 on "sss" and -102.7 on "shhh", a
drop of about 40 dB on both, so the "sh" leak is closed. The "i" of "sister" kept its 70 Hz tone
(-58 dB). On both fricatives a 140 Hz peak about 13 dB over its neighbours remained, with no
fundamental under it, so it is read as part of RIGHT's hiss and not the vowel panels. The voice's
"ah" read -35 to -50 dBFS in its 100 to 1500 Hz band and fell through the session's held vowels,
and with LEFT's map floor at -48 the tone faded within about 0.4 s of each "ah" onset while the
voice still sounded; the idle mic read -56.7 dBFS against -43.1 earlier the same day, so this take
ran quieter than the takes the maps were set from.

### Voice mode: the hiss against the vowels (2026-12-17)

A person at a MacBook's own microphone, Voice from the window at +6 dB, the synth on microAUDIO 722
input 1 at 44.1 kHz, program A-01 (a plain sawtooth at 8') with F4 held. 21 ms frames at a 10 ms
hop, classed by the mic: a vowel has over -50 dBFS from 250 to 900 Hz and 10 dB less above 4 kHz,
a hiss over -50 dBFS above 4 kHz and 3 dB less in the low band.

In the live take the vowels read -40.8 dBFS in LEFT's band and -55.3 in CENTER's at their median,
so CENTER's map, -51 to -37 at that sensitivity, was mostly shut. The last 24 s of the mic were then
replayed through `replay_voice` with the key held, before and after CENTER's map moved from -45 to
-31 down to -57 to -39 and the hiss ceiling from 0.5 to 0.3:

| Synth output, median dBFS | Before | After |
| :--- | :--- | :--- |
| On a vowel (589 frames) | -39.2 | -38.4 |
| On a vowel, 900 to 3000 Hz only | -59.4 | -54.2 |
| On an "s" or "sh" (306 frames) | -24.1 | -37.9 |

The mic and synth recordings of the live take's hisses showed no common signal, so the hiss was
not feeding back through the room. One voice, one patch and one key.

### Sing mode: an "s" borrows RIGHT (2026-12-17)

Which of RIGHT's settings hiss, twelve keys held 1.2 s at ch3_volume 0.3, synth on microAUDIO 722
input 1 at 44.1 kHz, frames within 4 dB of the loudest. MG1 pink noise at 1.0, SG MOD MG1 0.25,
PEAK 0.1 in all four:

| RIGHT | Level, dBFS | Centroid, 1 to 12 kHz | Flatness, 0.5 to 12 kHz |
| :--- | :--- | :--- | :--- |
| Sawtooth 4', keys 84 to 95, RESONANCE INT 1.0, resonators on "s" (Voice) | -39.2 | 5812 Hz | 0.43 |
| PWM 8', keys 85 to 96, INT 0.85, on "s" (Sing) | -40.9 | 5352 Hz | 0.50 |
| Sawtooth 8', keys 85 to 96, INT 0.85, on "s" | -42.2 | 5521 Hz | 0.53 |
| PWM 8', keys 85 to 96, INT 0.85, on "sh" | -35.3 | 2202 Hz | 0.05 |

The same noise into the pitch of one held third (key 76, cutoff 0.6) put no breath on it: from 0.03
to 0.25 of MG1 depth the bands above 1 kHz moved by 0.8 dB at most and the flatness from 0.01 to 0.02.

Corpus take paired_A ("ah" then "sss", seven times) through `replay_voice`, the mic and synth files
lined up at their end, 10 ms frames at 5 ms:

| | Sing | Voice, no key held |
| :--- | :--- | :--- |
| Level on the "s", dBFS | -39.1 to -39.4 | -37.0 to -37.6 |
| Centroid, 1 to 12 kHz | 5210 to 5332 Hz | 5110 to 5650 Hz |
| Hiss within 6 dB of its level after the voice's "s" starts | 40 to 75 ms | 45 to 75 ms |
| Chord on the "ah" before it, dBFS | -31.5 to -33.7 | |

Both lags grow through the take, so the two files' clocks drift and neither figure is a live
latency. Sing's hiss stopped with no ring of its twelve keys: 100 ms after the "s" the synth read
-81 dBFS or lower. The 3.2 s "sss" of sing2 read -39.5 dBFS and 5265 Hz.

Two live takes from a MacBook's own microphone, not kept in the repo, replayed offline through the
live reader at +6 dB: of the ticks the reader calls unvoiced, 122 of 125 and 126 of 130 had the
hiss on; of the ticks with a pitch and under 0.3 of the power above 2 kHz, 53 of 3373 and 26 of
3427 did. Not yet sung into live.

### Sing mode: register and timbre on VocalSet (2026-12-17, offline)

Which singing styles the live reader can tell apart. VocalSet's 20 trained singers (9 women, 11
men), read in place from a local sample folder, each clip through `LiveVoice` at 10 ms ticks
with no gate; a tick counts within 15 dB of its clip's 95th percentile level. Belting, breathy and
fry were sung on arpeggios and scales, against the same exercises sung standard (slow, loud and
soft) and straight; inhaled on long tones, against long tones loud, soft and straight. "Within
singers" compares each singer's median clip with their own reference clips, so a mic or level
difference between singers drops out. AUC is over clip medians unless it says ticks.

Breath: the 5 to 10 kHz band less the 2 to 5 kHz band, dB (`voice_air_db`).

| Breathy against | Women: median, AUC, singers higher | Men: median, AUC, singers higher |
| :--- | :--- | :--- |
| itself | -8.4 | -10.4 |
| standard | -18.3, 0.87, 9 of 9 | -22.7, 0.87, 11 of 11 |
| loud | -19.1, 0.90, 9 of 9 | -24.3, 0.91, 11 of 11 |
| soft | -17.4, 0.84, 9 of 9 | -21.7, 0.84, 11 of 11 |
| straight | -17.8, 0.85, 9 of 9 | -20.4, 0.84, 11 of 11 |

Per tick, voiced ticks only, smoothed 150 ms, breathy read 9.0 to 13.9 dB over standard, loud,
soft, straight and belted singing (AUC 0.80 to 0.88), and 0.75 to 0.93 vowel by vowel. The vowel
moves it nearly as much: /u/ read 4.2 to 13.0 dB over /e/ in the same style. Inhaled and fry read partway
(ticks against standard: inhaled women 0.73, men 0.70; fry 0.74 and 0.65).

Belt: the share of the power above 2 kHz, in dB. Within singers it read +11.5 and +7.8 dB over
soft singing (women, men; AUC 0.90, 0.83; every singer), +8.5 and +7.3 over straight (0.82,
0.77; every singer) and +15.6 and +15.0 over breathy (0.95, 0.96), but only +3.6 and +1.0 over
loud standard singing (0.68, 0.58; 8 of 9 and 8 of 11 singers). The 2 to 5 kHz band's own level,
which Sing's `edge` rule reads, read +2.4 and +2.2 dB over loud singing (0.54, 0.57). Belt reads
as loud singing.

Fry: the share of ticks whose pitch clarity (the tracker's NSDF peak) falls under 0.9. Women's fry
read 0.24 against 0.06 or less in every other style (AUC 0.73 against belt to 0.92 against
breathy). Men's read 0.35, but their loud standard singing read 0.23 and belting 0.19 (AUC 0.58,
0.60), so it does not hold for men. In the median fry clip the pitch also read absent on 2.9%
(women) and 3.9% (men) of the ticks.

Seven live Sing takes of one voice of 2026-12-17 (mic not recorded), voiced ticks over -54 dBFS,
the breath smoothed 150 ms: median -5.6 dB, 10th to 90th percentile -12.3 to -0.4. The reading
did not follow the level (correlation 0.09; medians -7.0 to -3.9 dB in 6 dB steps from -54 to
-18 dBFS) and read -2.9 dB with F2 under 1200 Hz against -6.4 over 1800. This voice's 2 to 5 kHz
band sits a median 26.7 dB under its level, against 12.3 (men) and 18.7 (women) in VocalSet's
standard singing, so a map has to be set on the mic in use. Three files of that day named as live
(`sing_hiss_a`, `sing_hiss_2`, `sing_shortlong`) are replays of the synthetic corpus (paired_A,
sing2, sing1b read the same within 0.1 dB) and are left out. The corpus's voiced ticks read
medians of -4.8 to -8.1 dB, at its -58 dB noise floor.

### Sing mode: chest, head and placement on VocalSet (2026-12-17, offline)

Whether the live reader can tell chest voice from head voice or falsetto, or forward placement
from covered. Not mapped onto Sing: what separates the registers in VocalSet reads a different
voice on the live takes, as below.

VocalSet's 20 singers, 3094 clips (every style but trill, trillo, inhaled, lip trill and spoken),
read in place through `LiveVoice` at 10 ms ticks with the gate at -54 dBFS. Of 2,318,204 voiced
ticks, the 1,934,028 within 15 dB of their clip's 95th percentile level count. Per tick, from the
reader's 40 ms window: H1 and H2, the levels of the first and second harmonic at the tracked
pitch (a Hann-weighted DFT at that frequency); the H1 share, H1 less the voice's level, which a
sine reads at +3.0 dB; the tilt, 50 to 1000 Hz less 2 to 5 kHz; and the singer's formant, 2.5 to
3.5 kHz less 50 Hz to 10 kHz.

VocalSet labels no register. Belting is chest carried high and the countertenor m9 sings in
falsetto, so those stand in. Pitch and vowel move H1-H2 more than a style does: within one singer
and vowel on loud scales and arpeggios, the 10th to 90th percentile of its note-by-note medians
spans 17.4 dB. Correcting H1 and H2 for the reader's F1 and F2 left 12.4 dB and lost the belt
contrast below (tick AUC 0.53). So styles are compared at the same singer, vowel and note.

Same singer, vowel and note, against loud standard singing: the median over singers of each
singer's median difference, dB, and the singers who read higher.

| Style | Women: H1-H2 | Women: H1 share | Men: H1-H2 | Men: H1 share | Level, women / men |
| :--- | :--- | :--- | :--- | :--- | :--- |
| Belt | -5.0, 0 of 9 | -3.5, 0 of 9 | -0.0, 5 of 11 | -2.0, 1 of 11 | +1.0 / +1.9 |
| Soft | +0.8, 7 of 9 | +0.7, 9 of 9 | +5.0, 11 of 11 | +7.1, 11 of 11 | -6.0 / -8.4 |
| Breathy | +2.0, 7 of 9 | +1.3, 8 of 9 | +9.2, 11 of 11 | +10.5, 11 of 11 | -12.9 / -10.1 |
| Straight | +0.3, 5 of 9 | +0.6, 8 of 9 | +0.9, 9 of 11 | +1.6, 9 of 11 | -3.7 / -2.8 |
| Fry | -1.3, 4 of 9 | +0.0, 4 of 9 | +1.8, 7 of 11 | +2.1, 7 of 11 | -12.3 / -8.8 |

- Women's belt reads 5.0 dB lower H1-H2 than their loud singing at about the same level, in every
  woman. Men's does not, as it would not if their standard singing is chest already.
- Per tick, belt against loud singing within each woman (AUC, median and range): H1 share 0.75
  (0.68 to 0.91), tilt 0.74 (0.48 to 0.88), H1-H2 0.68 (0.58 to 0.80). Men's H1 share 0.63
  (0.49 to 0.88). Breath against plain singing, which Sing maps, read 0.80 to 0.88.
- The countertenor m9 against each other man, same vowel, style and note: H1-H2 +4.4 dB (+2.4 to
  +7.3, 10 of 10 higher), H1 share +4.7 (10 of 10). Between singers, and m9 also read 5.1 dB
  softer (1 of 10 louder) and 8.4 dB breathier (10 of 10).
- Soft and breathy singing read the same way as head voice, so on these readings a light voice,
  a soft one and a breathy one are one direction.
- Across the pitch, men's loud cells from keys 55 to 60 to keys 66 to 70: H1 share up 16.5 (m3),
  14.9 (m10), 9.7 (m4), 9.5 (m2) and 8.2 dB (m1), and 2.2 to 4.3 for m5, m6, m7 and m11; m8 sang
  none at 66 or over. m3's top reads +2.5, near a sine. Whether the large risers went to falsetto
  VocalSet does not say. Women from keys 60 to 63 to 70 to 75: -0.7 to +7.0, where H1 also nears
  F1 as the pitch rises.
- Forward against covered placement: VocalSet labels none, and nothing here measures it.

The live takes of one singer, a man, of 2026-12-17 (14 named live or stage, mic not recorded;
`sing_cmaj_live` and `sing_shortlong2` read nearly the same) read the chest notes as VocalSet's
falsetto. On keys 44 to 51 H1-H2 read +5 to +14 dB, where VocalSet's men's loud cells read
medians of -0.2 to -4.5. The singer's H1 share read a median of -2.1 to +1.7 dB by take, against -6.7 for
VocalSet's men's standard singing, +0.5 for m9 and +1.2 for the women. The 2 to 5 kHz band sat a
median 26.4 dB under the whole, against 13.1 (men) and 18.7 (women) in VocalSet's standard
singing. A register map set on VocalSet would hold this plain singing in head voice. The take
medians sit 1.3 to 5.1 dB under a sine's +3.0, so the H1 share has little room left above this
chest voice for a map learned from the singer's own run, and none of these takes is labelled falsetto to
check one against.

#### Labelled falsetto and mixed voice: GTSinger English

GTSinger's English set, read in place: three singers (EN-Alto-1, EN-Alto-2, EN-Tenor-1), each
song's phrases sung plain (control), in mixed voice and in falsetto, with the same phrase index
in each group. 2795 clips at 48 kHz (the mixed-and-falsetto and pharyngeal sets, speech left
out), read through `LiveVoice` the same way as above: 2,069,000 voiced ticks, 1,928,182 kept.
The clips carry no note or word labels, so a falsetto clip is taken as falsetto throughout.

The same phrase is not sung at the same pitch: the falsetto clips sit higher than the control
clips (median key 67.8 against 63.4, 66.7 against 62.1, 63.1 against 58.0, by singer), while
the mixed-voice clips match the control (63.2, 62.0, 58.3). So beside each cue as read, a
key-relative cue is read: the cue less this singer's median on control clips of other songs at
the same key, the baseline a run could learn from plain singing. A cue relative to the singer's
own overall mean is the cue as read less a constant, which gives the same AUC within a singer.

Per singer, Alto-1 / Alto-2 / Tenor-1. Tick AUC is over every kept tick; phrase AUC is over clip
medians of the phrases sung in both groups (181, 245 and 271 for falsetto).

| Cue | Falsetto over control, tick | Falsetto over control, phrase | Mixed over control, tick | Falsetto over mixed, tick |
| :--- | :--- | :--- | :--- | :--- |
| H1-H2 | 0.67 / 0.59 / 0.87 | 0.84 / 0.67 / 1.00 | 0.64 / 0.65 / 0.88 | 0.53 / 0.44 / 0.53 |
| H1 share | 0.73 / 0.68 / 0.89 | 0.93 / 0.83 / 1.00 | 0.65 / 0.69 / 0.89 | 0.58 / 0.48 / 0.55 |
| H1 share, key-relative | 0.73 / 0.78 / 0.77 | 0.93 / 0.95 / 0.93 | 0.65 / 0.68 / 0.88 | 0.60 / 0.65 / 0.41 |
| Key-relative, level and breath taken out | 0.72 / 0.76 / 0.73 | 0.90 / 0.93 / 0.89 | 0.64 / 0.68 / 0.89 | 0.59 / 0.62 / 0.29 |
| Level | 0.44 / 0.49 / 0.60 | 0.40 / 0.48 / 0.68 | 0.47 / 0.52 / 0.66 | 0.47 / 0.46 / 0.44 |
| Breath (`voice_air_db`) | 0.64 / 0.75 / 0.87 | 0.72 / 0.92 / 0.99 | 0.59 / 0.66 / 0.64 | 0.55 / 0.60 / 0.78 |

"Level and breath taken out" is the residual of a straight-line fit of the cue on the level and
the breath, within each singer and set.

- Phrase by phrase, falsetto read a higher H1 share than control by a median 3.8, 2.5 and 6.1
  dB, and mixed voice by 2.8, 2.7 and 5.9. Falsetto against mixed: +0.9, -0.2 and +0.2.
- Smoothed one-pole, the key-relative H1 share, falsetto over control per tick: 0.77 / 0.79 /
  0.78 at 150 ms, 0.76 / 0.73 / 0.69 at 500 ms, 0.69 / 0.58 / 0.53 at 1.5 s.
- No cue clears AUC 0.8 per tick on all three singers, as read or relative to the singer's own
  baseline. Per phrase the key-relative H1 share does (0.93 to 0.95), but a phrase is known only
  once it is sung. The cue tells mixed voice and falsetto alike from plain singing and does not
  tell them apart; only the tenor's breath does (0.78).
- Pharyngeal against control, the one placement label: H1 share lower by 1.1, 3.0 and 2.8 dB
  per phrase (tick AUC of pharyngeal over control 0.43, 0.32, 0.28), breath lower by 0.8, 5.6
  and 2.4.

### Sing, Voice and Talkbox: head voice and fry (2026-12-18, offline)

What `voice_head` and `voice_fry` and their switches do on recorded singers. GTSinger's English
set (EN-Alto-1, EN-Alto-2, EN-Tenor-1; each phrase sung plain, in mixed voice and in falsetto,
the folder labels taken for the whole clip) and VocalSet's 20 singers (fry, belt, breathy and
straight, and the standard exercises slow and fast, loud and soft), read in place. 4,772 clips,
each singer's clips in one run in shuffled order (seed 7), with half a second of silence after
each clip.

New readings, per pitched tick of the live reader's 40 ms window: the first harmonic's share (its
peak over the power from 50 Hz to 8 kHz), the crest factor (peak over RMS) and the subharmonics
(power at 1.5, 2.5 and 3.5 times the pitch over the power at harmonics 2 to 4). Per singer, as
AUC per tick:

| Reading | Falsetto over plain, GTSinger, at matched keys | Fry over plain, VocalSet |
| :--- | :--- | :--- |
| First harmonic's share | 0.77 / 0.77 / 0.94 | median 0.40 |
| Crest factor | 0.32 / 0.21 / 0.08 | |
| Cepstral peak | 0.15 / 0.13 / 0.16 | median 0.19 |
| Share above 2 kHz | 0.24 / 0.26 / 0.07 | |
| Subharmonics | | median 0.84 (0.51 to 0.95) |

Under 0.5 reads lower in the first class. Each reading is then taken against the line it follows
in the pitch over the run so far (a running least-squares fit, a 4-semitone-squared ridge on the
key's variance), in its own standard deviations, held to plus or minus 6. Logistic weights on
those: `voice_head` on the cepstral peak, first harmonic, crest and share above 2 kHz, fitted on
GTSinger falsetto against plain; `voice_fry` on the subharmonics, level and first harmonic, fitted
on VocalSet fry against the other styles. Fitted on all but one singer and read causally on that
one: falsetto over plain 0.83 / 0.84 / 0.92; fry over the rest a median of 0.83 (0.38 to 0.97,
m5 lowest). An earlier pass, with the line fitted over each singer's whole run rather than as it
goes and H1-H2 as a fifth reading, held out the same way: mixed voice over plain 0.67 / 0.73 /
0.89, falsetto over mixed 0.71 / 0.66 / 0.65. Belt against loud singing (slow and fast forte), as read, medians over the 20
singers: the first harmonic's share 0.29 (lower in belt), the crest factor 0.63, the share above 2
kHz 0.62. Belt reads as a firmer chest, below loud singing on `voice_head`.

Replayed through Sing's `Runner` with the shipped weights and thresholds (head on at 0.5, off at
0, 300 ms; fry on at 2.5, off at 1.5, 150 ms; 100 ms hold), over 1,554,264 GTSinger and 1,780,753
VocalSet ticks with a pitch over the voice gate. Talkbox and voice mode read the same to the tick.
A take is called when the switch is on for most of its ticks.

| Switch | Singers | Class | Ticks on | Takes called |
| :--- | :--- | :--- | :--- | :--- |
| Head | GTSinger, per singer | Falsetto | 0.64 / 0.67 / 0.70 | 0.75 / 0.82 / 0.83 |
| | | Mixed | 0.32 / 0.45 / 0.58 | 0.26 / 0.46 / 0.59 |
| | | Plain | 0.10 / 0.13 / 0.03 | 0.01 / 0.07 / 0.00 |
| Head | VocalSet, women / men | Straight | 0.60 / 0.42 | |
| | | Slow, loud | 0.18 / 0.17 | |
| | | Slow, soft | 0.60 / 0.63 | |
| | | Belt | 0.10 / 0.10 | |
| | | Breathy | 0.90 / 0.92 | |
| | | Fry | 0.42 / 0.65 | |
| Fry | VocalSet, median over 20 | Fry | 0.18 (0.01 to 0.98) | 0.15 |
| | | Plain | 0.017 (at most 0.050) | 0.000 (at most 0.042) |
| | | Breathy | 0.014 (at most 0.32) | |
| | | Belt | 0.009 | |
| Fry | GTSinger, per singer | Plain | 0.067 / 0.091 / 0.145 | 0.00 / 0.00 / 0.048 |

The head weights were fitted on these GTSinger singers and the fry weights on these VocalSet
singers, so those rows are in-sample; the held-out AUCs above are the check. The fry row on
GTSinger and the head rows on VocalSet are singers the weights never met. With the fry switch on
at 1.5 and off at 1.0 instead, it was on for a median 0.38 of VocalSet's fry and 0.165 / 0.182 /
0.301 of GTSinger's plain singing.

Not checked: any of it on the SM7dB, and either switch's sound on the synth.

### Head voice and fry, each take its own run (2026-12-18)

On the synth the switches above did nothing useful: a GTSinger tenor's falsetto phrase replayed
alone through Sing turned LEFT to triangle on 15% of the samples and the same phrase sung plain
on 16%; VocalSet m1's fry arpeggio turned the growl on 2%. The figures above came from each
singer's takes run back to back, so every take met plenty of the singer's plain singing first. A
take on the synth starts its own run, and read against itself alone a take in one register reads
as its own usual.

The same 619 takes (GTSinger: 25 plain, 25 falsetto and 10 mixed per singer; VocalSet: 8 fry, 3
straight, 3 slow soft, 2 fast loud, 3 belt and 3 breathy per singer, where held), each replayed
as its own fresh run through the live reader and Sing's `Runner`, through the code before and
after the change. Share of the ticks within 15 dB of the take's loud level with a pitch:

| Singers | Sung | Head before | Head after | Fry before | Fry after |
| :--- | :--- | :--- | :--- | :--- | :--- |
| GTSinger, per singer | Falsetto | 0.23 / 0.17 / 0.18 | 0.42 / 0.55 / 0.55 | 0.11 / 0.11 / 0.10 | 0.05 / 0.04 / 0.02 |
| | Mixed | 0.27 / 0.21 / 0.20 | 0.31 / 0.57 / 0.39 | 0.06 / 0.06 / 0.09 | 0.05 / 0.02 / 0.02 |
| | Plain | 0.42 / 0.32 / 0.31 | 0.16 / 0.27 / 0.11 | 0.07 / 0.07 / 0.03 | 0.04 / 0.05 / 0.03 |
| VocalSet, pooled | Fry | 0.23 | 0.33 | 0.011 | 0.168 |
| | Straight | 0.29 | 0.19 | 0.011 | 0.001 |
| | Slow, soft | 0.29 | 0.12 | 0.002 | 0.005 |
| | Fast, loud | 0.24 | 0.10 | 0.002 | 0.009 |
| | Belt | 0.27 | 0.04 | 0.004 | 0.002 |
| | Breathy | 0.26 | 0.59 | 0.013 | 0.001 |

The fry switch was on for more than a quarter of the take on 28% of VocalSet's fry takes after,
none before.

What changed:

- Each reading's line starts from 1,000 ticks (10 s) of plain singing: the mean, variance and
  covariance with the pitch of VocalSet's straight, soft, loud, fast and slow and GTSinger's
  control takes, 23 singers weighted alike, 1,472,210 pitched ticks. The singer's own ticks add
  to it, so after a long run the line is theirs.
- `voice_head` reads the cepstral peak and the crest factor only, weights -0.91 and -0.43, fitted
  on readings taken this way, each GTSinger singer left out of the fit and of the starting line
  and read: AUC per tick 0.72 / 0.73 / 0.82. The first harmonic's share and the share above 2 kHz
  were dropped as a mic's tilt moves them, and the level as its gain does. Switch on at 1.0, off at
  0.5.
- `voice_fry` is the semitones the pitch reads under the singer's floor: the higher of G2 (MIDI
  43) and the 10th percentile of the run's pitched ticks once it has 300. On VocalSet, 39% of the
  men's fry ticks and 23% of the women's read more than 3 semitones under the 5th percentile of
  the singer's plain singing, against none of their straight, soft or breathy and 5% of the men's
  belt. Switch on at 2, off at 1, 150 ms.
- The spectral fry score was refitted on the subharmonics, cepstral peak and crest and replayed
  the same way: on its own it was on for 18% of GTSinger's plain lyrics and 28% of its falsetto,
  more than its 17% of VocalSet's fry, as note changes and consonants raise the subharmonics. A
  longer smoothing made it worse, and adding it to the floor added false triggers faster than fry.
  It was left out.

Not checked: the SM7dB, and either switch's sound on the synth.

### Head voice and fry: the quiet between phrases (2026-12-18)

On the synth, one singer's C major take (SM7dB, 2026-12-17) replayed through Sing turned the growl on for
69% of the samples in the gaps between the phrases, more than 15 dB under the loud level, and 18%
within it. The figures above scored only the ticks within 15 dB, so they never saw it. The reader
finds a pitch near C2 (MIDI 35.9 to 38.6) in the gaps at -36 to -54 dBFS, 10 to 15 dB under the
singing at -28; at most of the growl's onsets the run sounded no note, and none near C2, so it
is not the run's own notes reaching the mic.

Change: `voice_head` and `voice_fry` read only a pitched reading within 10 dB of the run's loud
level (the 90th percentile of its pitched levels, held at least 12 dB over the voice gate), and a
quieter tick reads `voice_fry` 0. On the 619 takes, each its own run, share of ticks with the
growl on, before and after:

| Singers | Ticks | Before | After |
| :--- | :--- | :--- | :--- |
| GTSinger, 9 singer and style groups | Within 15 dB of loud | 0.020 to 0.052 | 0.010 to 0.018 |
| | Quieter | 0.027 to 0.279 | 0.003 to 0.022 |
| VocalSet fry | Within 15 dB | 0.168 | 0.135 |
| | Quieter | 0.202 | 0.037 |

The head switch while singing: GTSinger plain 0.11 to 0.27 before, 0.15 to 0.31 after; falsetto
0.42 to 0.55 before, 0.52 to 0.62 after.

### Head voice: the mic's own voice, and the quiet after a note (2026-12-18)

Live through an SM7dB on the microAUDIO 722, the head switch came on for most of the first 10 s
of each run while one singer sang in a normal voice. That singer's three plain takes, read through `LiveVoice`,
against two studio singers' plain takes and one's falsetto, medians over the ticks within 10 dB
of each take's loud level:

| Take | Cepstral peak | Crest factor | `voice_head` against the studio prior |
| :--- | :--- | :--- | :--- |
| Live singer, held note | 2.65 dB | 5.96 dB | +1.47 |
| Live singer, normal, creak, owl, normal | 1.91 | 4.47 | +2.37 |
| Live singer, C major take | 1.53 | 7.66 | +1.53 |
| GTSinger tenor, plain | 4.95 | 8.53 | -0.65 |
| VocalSet m1, straight | 3.82 | 9.55 | -0.24 |
| GTSinger tenor, falsetto | 3.02 | 6.47 | +1.19 |

The live singer's plain voice read further into head voice than the tenor's falsetto: the readings measure the
chain as well as the folds. The same takes showed a second cause: on the held note, the head switch
stayed on for 97% of the take's last 23 s, after the note (median level -67 dBFS), because a quiet
tick gave the switch no reading, and a switch with none keeps its state.

Changes: a quiet tick reads `voice_head` 0, as it already read `voice_fry` 0; and each live run
keeps the readings it counted as the mic input's `VoiceProfile`, which the next run on that input
starts from (cepstral mean and variance normalization). Replays start from the prior.

On the 619 takes, each its own run from the prior, share of ticks within 15 dB of loud with the head
switch on, before against after this change: GTSinger plain 0.15 to 0.31 against 0.02 to 0.11,
falsetto 0.52 to 0.62 against 0.25 to 0.52, mixed 0.32 to 0.57 against 0.19 to 0.36; VocalSet
straight 0.19 against 0.15, breathy 0.58 against 0.47, belt 0.04 against 0.02. In the quieter ticks
it fell from 0.10 to 0.68 to 0.02 to 0.36 on GTSinger. Fry did not change.

Profiles, on 23 singers, each starting from a profile built from their own plain takes (GTSinger's
first 10 control takes, VocalSet's first 2 straight), the rest replayed, against the same takes
from the prior: falsetto 0.40 against 0.49, GTSinger plain 0.058 against 0.072, VocalSet fry's
growl 0.13 against 0.21, breathy 0.47 against 0.46. Built from every reading, not only those read
as plain: a profile of plain readings only put plain voice at 0.083 and breathy at 0.53.

The live singer's normal, creak, owl, normal take, from the prior against from a profile built on the two other
takes (sections read from pitch and level, not from a log of what was sung): the normal voice in the
first 12.5 s 0.45 against 0.19; the creak 0.27 against 0.00, its growl 0.24 against 0.17; the owl
0.48 against 0.32; the last normal 0.04 against 0.01. Before either change the same first 12 s read
0.98 offline, and live on the synth the triangle was on for 26%, 100%, 100% and 61% of each 2.5 s
from 2.5 to 12.5 s.

### Head voice and fry: loud sound with no pitch (2026-12-18)

21 live takes of one singer and the 619 labelled takes, each its own Sing run offline from the
studio prior, every tick logged. On one take (`sing_short_live`) 79% of the growl's time in the gaps
was on ticks within 10 dB of loud with no pitch, which gave the switch no reading to let go on. A
hold of 50 ms, then 0, against no limit, share of ticks on. Gaps are the ticks with no pitch or more
than 15 dB under loud; five of the 21 takes held no usable voice and are left out:

| Takes | Switch | Singing, no limit | Singing, 50 ms | Gaps, no limit | Gaps, 50 ms |
| :--- | :--- | :--- | :--- | :--- | :--- |
| Live singer, 16 takes | Head | 0.140 | 0.130 | 0.080 | 0.033 |
| | Fry | 0.033 | 0.024 | 0.086 | 0.040 |
| GTSinger falsetto | Head | 0.364 | 0.368 | 0.169 | 0.170 |
| GTSinger plain | Head | 0.041 | 0.038 | 0.026 | 0.025 |
| VocalSet fry | Fry | 0.162 | 0.159 | 0.076 | 0.063 |

Holds of 0.1, 0.2 and 0.4 s left more of the live singer's gaps with the growl on: 0.045, 0.062 and 0.077.

The same replay read Sing's other states. The hiss was on for 0.000 of the singing in every VocalSet
group, all sung on single vowels. The chord's longest stretch more than 25 dB under the live singer's loud level was
0.3 s, its tail after a note.

### Talkbox and Voice mode: your own level (2026-12-18)

Every 10 ms tick of both modes logged offline, each take its own run, window sensitivity (+6 dB),
keys C4, E4 and G4 held: 21 live takes of one singer (17 with a usable voice), 180 spoken and 270
sung GTSinger clips, 551 VocalSet clips. Before: level, bands and consonants on fixed dBFS maps.
After: the same readings against the singer's loud level and over the room's noise, and the
Talkbox's LEFT and CENTER ducked under the consonant level. Voiced, fricative and silent ticks come
from a separate reading of the audio (pitch, share of power above 2 kHz, level under loud), not from
phone labels, which were not on disk. "Far" is over 150 ms from any voice. Shares of ticks, each
take weighing the same; a volume counts as open over CC 5:

| Reading | Live | GTSinger spoken | GTSinger sung | VocalSet |
| :--- | :--- | :--- | :--- | :--- |
| Talkbox, any volume open, far | 0.41, now 0.07 | 0.33, 0.04 | 0.39, 0.04 | 0.07, 0.06 |
| The same, in the take's first 3 s | 0.54, 0.16 | 0.35, 0.05 | 0.35, 0.10 | 0.05, 0.04 |
| Talkbox LEFT at its top, first 3 s of voice | 0.46, 0.07 | 0.89, 0.14 | 0.95, 0.22 | 0.50, 0.23 |
| Talkbox LEFT under CC 10, after 3 s of voice | 0.07, 0.10 | 0.02, 0.10 | 0.00, 0.04 | 0.03, 0.05 |
| Voice mode, any volume open, far | 0.11, 0.04 | 0.15, 0.02 | 0.31, 0.03 | 0.07, 0.06 |
| Voice mode LEFT under CC 10, after 3 s of voice | 0.23, 0.25 | 0.11, 0.23 | 0.02, 0.07 | 0.06, 0.07 |
| Takes 12 dB hotter: Talkbox open, far | 0.84, 0.17 | 0.89, 0.10 | 0.89, 0.09 | 0.24, 0.12 |

The hiss and the tone under it (spoken clips are GTSinger's 180):

| Reading | Spoken | Live sung, 10 | Live Talkbox, 5 | Live Voice, 2 |
| :--- | :--- | :--- | :--- | :--- |
| Talkbox LEFT, mean CC on fricatives | 72, now 2.2 | 47, 3.7 | 61, 2.5 | 84, 7.8 |
| Talkbox hiss on, fricatives | 0.95, 0.89 | 0.78, 0.76 | 0.94, 0.93 | 0.92, 0.92 |
| Talkbox hiss on, silence | 0.055, 0.027 | 0.007, 0.006 | 0.008, 0.006 | 0.010, 0.009 |
| Voice mode RIGHT open, fricatives | 0.80, 0.73 | 0.61, 0.65 | 0.82, 0.80 | 0.81, 0.81 |
| Voice mode RIGHT open, vowels | 0.013, 0.012 | 0.007, 0.011 | 0.002, 0.002 | 0.008, 0.008 |

VocalSet's 20 spoken clips, recorded quieter, went from 0.82 to 0.95 on the Talkbox's hiss and from
0.56 to 0.79 on Voice mode's RIGHT. Most CCs in one tick: 26 in Talkbox and 16 in Voice mode, before
and after.

A volume parked at CC 1, inside its 2-step hysteresis, on 3 to 8% of the live takes' silent ticks; now
on none.

**Tried and left out.**

- *The singer's level with no noise floor.* It left the Talkbox open on 0.62 of the far ticks of nine
  takes on a laptop's own mic, against 0.13 with it, in a model of the rule outside the app.
- *The noise floor as the lowest level of the last 8 s* (minimum statistics), in the same model. It
  left 0.28 of those ticks open with the ceiling 8 dB over it and 0.16 with 11 dB, and shut LEFT on
  5% of the sung ticks of VocalSet's slow soft scales against 2%.
- *Formant tracking with continuity*: the best path over each frame's LPC candidates (dynamic
  programming, six sets of weights), and a 2 to 8 frame wait before a jump over 0.2 octave.
  Formants inside the textbook range for the vowel on VocalSet's 100 straight vowels, mean of five,
  F1 and F2; jumps of F2 and the share of frames over 20% from a smoothed reference of the raw
  reading on 39 spoken clips:

| Reader | F1 in range | F2 in range | F2 jumps | F2 over 20% off |
| :--- | :--- | :--- | :--- | :--- |
| Frame by frame, as shipped | 0.891 | 0.701 | 0.241 | 0.155 |
| Best path, first weights | 0.854 | 0.607 | 0.053 | 0.390 |
| Best path, a lone candidate may be skipped | 0.871 | 0.641 | 0.052 | 0.376 |
| Median of 5 frames | 0.892 | 0.704 | 0.200 | 0.159 |
| Wait for 2 frames | 0.892 | 0.703 | 0.216 | 0.168 |
| Wait for 5 frames | 0.894 | 0.709 | 0.089 | 0.285 |

  The best path is smoother because it settles on a wrong resonance and stays there. The waits gain
  under 1% of vowels and follow speech late.

### Head voice and fry: spectral tilt and H1-A1 (2026-12-18, offline)

`voice_head` now reads the cepstral peak, the spectral tilt (slope of the harmonics' levels against
their octaves, to 4.9 kHz) and H1-A1 (the first harmonic over the harmonic nearest F1, Hanson 1997).
`voice_fry` is now the semitones under C3, 8 at most. 5,817 takes, each its own Sing run, every tick
logged from the Rust reader and `Runner` and scored, gaps included. Three folds: each leaves out one
GTSinger singer and a third of VocalSet's, and those singers are scored with a starting line built
without them. The weights and thresholds were chosen on the first 640 takes with these same folds, so
only the other 5,177 are takes no choice was made on. The code before started from a line that
included the singers scored, which favours it.

Share of ticks on, before and after. Singing is a pitched tick within 15 dB of the take's loud level;
a gap is any other.

| The 640 takes | Head, singing | Head, gaps | Fry, singing | Fry, gaps |
| :--- | :--- | :--- | :--- | :--- |
| GTSinger falsetto | 0.368, 0.451 | 0.170, 0.381 | 0.017, 0.001 | 0.011, 0.004 |
| GTSinger plain | 0.038, 0.024 | 0.025, 0.017 | 0.016, 0.000 | 0.008, 0.000 |
| GTSinger mixed | 0.209, 0.058 | 0.079, 0.065 | 0.012, 0.000 | 0.003, 0.000 |
| VocalSet breathy | 0.464, 0.288 | 0.108, 0.201 | 0.000, 0.000 | 0.001, 0.000 |
| VocalSet straight | 0.146, 0.123 | 0.069, 0.091 | 0.001, 0.000 | 0.000, 0.000 |
| VocalSet slow, soft | 0.082, 0.113 | 0.031, 0.051 | 0.002, 0.006 | 0.000, 0.005 |
| VocalSet fast, loud | 0.056, 0.053 | 0.007, 0.055 | 0.002, 0.000 | 0.002, 0.000 |
| VocalSet belt | 0.019, 0.010 | 0.000, 0.006 | 0.000, 0.000 | 0.001, 0.000 |
| VocalSet fry | 0.216, 0.262 | 0.055, 0.185 | 0.159, 0.240 | 0.063, 0.104 |
| Live singer, 16 takes | 0.130, 0.083 | 0.033, 0.030 | 0.024, 0.000 | 0.040, 0.000 |

| The other 5,177 takes | Head, singing | Fry, singing |
| :--- | :--- | :--- |
| GTSinger falsetto | 0.379, 0.476 | 0.016, 0.000 |
| GTSinger plain | 0.065, 0.014 | 0.016, 0.000 |
| GTSinger mixed | 0.183, 0.045 | 0.016, 0.000 |
| GTSinger breathy | 0.512, 0.431 | 0.017, 0.000 |
| VocalSet breathy | 0.412, 0.311 | 0.001, 0.000 |
| VocalSet straight | 0.123, 0.118 | 0.002, 0.000 |
| VocalSet slow, soft | 0.105, 0.148 | 0.002, 0.004 |
| VocalSet pianissimo | 0.189, 0.260 | 0.000, 0.000 |
| VocalSet fry | 0.154, 0.189 | 0.145, 0.198 |

By singer on the 640, falsetto after: 0.32, 0.50 and 0.54; plain 0.000, 0.073 and 0.002. The gaps after
falsetto rise because the switch is smoothed over 500 ms and its last reading holds for 200 ms.

Fry is read by pitch alone. The pulse prominence of creaky voice detection (Ishi et al., 2008), fitted
with the pitch, caught 0.275 of VocalSet's fry, and the same fit with the prominence held at one value
0.269. Of the singing ticks of VocalSet's fry, 0.193 read at G2 or lower and 0.686 at C3 or higher. A
passage of the live take `live_sm7c_mic` looks like creak by its pitch and level (not checked
by ear) and reads MIDI 47 to 57: the rule before had the growl on for part of it, this one for none.

Tried for head voice and left out, as AUC of falsetto over plain at matched keys for the three GTSinger
singers: H1-H2 corrected for the formants 0.47, 0.44, 0.46; the harmonics-to-noise ratio over the whole
band 0.48, 0.55, 0.66. The tilt reads 0.22, 0.27, 0.18 (lower in falsetto).

One read takes 0.068 ms at 48 kHz and 0.167 ms at 192 kHz, against 0.070 and 0.170 before (medians of
three runs of `analysis_speed`).

Not checked: the synth, the live singer's falsetto, and a run that starts from a kept voice profile through the
Rust. A Python model of the switch, started from each voice's own other takes, read GTSinger falsetto
0.67 and plain 0.055, and the live singer's takes 0.034.

### Registers: pulses, a known voice and mixed voice (2026-12-18, offline)

5,817 takes through the Rust reader and Sing's `Runner`, each its own run, every tick logged. Singing
is a pitched tick within 15 dB of the take's loud level. "First run" starts from the recorded
singers, who include the ones scored here. "Known" starts from a `VoiceProfile` summed over up to 12
of the singer's other plain takes; a recorded singer's takes used for a profile are not scored.

| Takes | Head, first run | Head, known | Fry | LEFT's cutoff CC, first run |
| :--- | :--- | :--- | :--- | :--- |
| GTSinger falsetto | 0.452 | 0.608 | 0.000 | 55.2 |
| GTSinger mixed | 0.027 | 0.146 | 0.000 | 63.1 |
| GTSinger plain | 0.008 | 0.041 | 0.000 | 65.5 |
| GTSinger breathy | 0.407 | 0.608 | 0.000 | 55.5 |
| VocalSet breathy | 0.305 | 0.437 | 0.000 | 61.6 |
| VocalSet straight | 0.112 | 0.151 | 0.000 | 69.7 |
| VocalSet slow, soft | 0.129 | 0.172 | 0.003 | 66.2 |
| VocalSet slow, loud | 0.033 | 0.037 | 0.002 to 0.004 | 70.6 |
| VocalSet pianissimo | 0.207 | 0.304 | 0.000 | 66.9 |
| VocalSet belt | 0.007 | 0.011 | 0.000 | 71.4 |
| VocalSet fry | 0.163 | 0.225 | 0.195 | 64.3 |
| Stage mic takes | 0.078 | 0.037 | 0.072 | 64.2 |

By singer, falsetto with the voice known: 0.704, 0.482 and 0.656; plain 0.088, 0.033 and 0.017.

Mixed voice. With `HEAD_DARK_DB` at 0 the four GTSinger styles stood at one cutoff, CC 68.4 to 68.6.
At 8 dB they read 65.5 plain, 63.1 mixed, 55.2 falsetto and 55.5 breathy. Plain singing loses 3 CC,
since `voice_head` strays over 0 on a plain note too.

Fry. Pulses are peaks of the 4 ms level, 100 to 1500 Hz, over the newest 100 ms: a median fall of 3 dB,
a median correlation of 0.5 between neighbours, and gaps within 35% of their median (after Ishi et
al., 2008). With any low pitch counted beside them the growl was on for 0.284 of the fry takes'
singing and 0.236 of the stage mic takes', none of which is labelled fry. With pulses 9 ms apart
asked of a low pitch too, 0.195 and 0.072. The takes with 0.2 s or more of growl went from 66 to 61 of
196. The ticks lost were partly fry: their pulses matched (median 0.98) but the reading came and
went. Letting a pulse keep the low pitch counting for 0.5 s won back 5 points of fry in a Python model
and took the stage mic takes from 0.013 to 0.093, so it was left out.

An earlier fit called the pulse measure no help. It was graded on whole files labelled fry, which
hold long clean passages, and it missed what the pulses do best: say when a low reading is not fry.

One read takes 0.134 to 0.140 ms at 48 kHz and 0.215 to 0.223 ms at 192 kHz over three runs of
`analysis_speed`, against 0.068 and 0.167 before, in a 10 ms tick.

On the synth, one take of each through `replay_voice` on a bright patch, 9 s:

| Take | LEFT's cutoff CC, median | Growl on | Triangle on | 34 to 48 Hz wobble of the synth's level |
| :--- | :--- | :--- | :--- | :--- |
| VocalSet fry | 65 | 0.78 | 0 | 0.117 |
| GTSinger tenor, plain | 66 | 0 | 0 | 0.021 |
| The same singer, mixed | 60 | 0 | 0 | 0.024 |
| The same singer, falsetto | 48 | 0 | 0.57 | 0.023 |

The wobble is the median over 0.5 s windows of the strongest line of the level there, as a share of
the level. The fry take is the one the growl was on longest for offline.

### Presets matched to recordings (2026-12-18)

Eight sounds were cut from recordings of other makers' polysynths, sought with `search_patch` and
measured with `measure` against the same cut. Four came close enough to keep, as presets 68 to 71.

| Preset | Key | Harmonic error, dB, each take |
| :--- | :--- | :--- |
| 68 Slow Beating Drone | 56 | 1.6, 1.6, 1.6 |
| 69 Breathing Width Bass | 54 | 2.5, 2.4, 2.8, 2.6 |
| 70 Night Stab Pad | 50 | 1.0, 1.0, 1.0 |
| 71 Short Round Bass | 62 | 2.5, 2.2, 2.2 |

The last take of each, and the last two of 69, are the preset file itself loaded with this unit's
correction. The drone's harmonics 1, 3, 4 and 5 beat at 0.57, 1.71, 2.28 and 2.85 Hz against 0.59,
1.79, 2.42 and 3.0. Left out: a plucked bass at 4.6 dB, a hollow bass at 3.4, and two near-sine pads
no cutoff brought within 7 dB.

### Sing: as sung against corrected (2026-12-18)

VocalSet's `m6_long_straight_e`, 3.5 s of it from 5.0 s, resampled to sit 40 cents under C4 and
replayed through Sing (C major, Quick) on a bright patch, twice each way. The pitch is the strongest
partial within 0.8 semitone of C4 over a second of the held note, the same reading on the mic and the synth:

| Sing pitch | Voice, cents from C4 | Synth's root, cents from C4 |
| :--- | :--- | :--- |
| As sung | -39, -40 | -42, -40 |
| Corrected | -40, -39 | -1, 0 |

FINE rested at 0, +3 and -3 cents on LEFT, CENTER and RIGHT when corrected, the chorus alone. The
vibrato carried through is checked in a test and not on the synth.

### Talkbox: the synth on speakers against headphones (2026-12-17)

One person holding "ah", "ee" and "oo" over a held chord, Talkbox from the window at +6 dB, a
MacBook's own microphone, the synth on microAUDIO 722 input 1 at 44.1 kHz. The sound is Fading
Poly Brass with SUSTAIN at 1.0. The mic files were read again through `LiveVoice` at a 10 ms hop.
A frame counts over -40 dBFS, and as "ee" or "ah" by its levels from 150 to 450, 500 to 1000 and
2000 to 2700 Hz.

| Reading | Speakers | Headphones |
| :--- | :--- | :--- |
| "ee" F2, median | 1334 Hz (271 frames) | 2304 Hz (251 frames) |
| "ee" F2 between 2000 and 2700 Hz | 27% | 99% |
| "ah" F1 and F2, medians | 639 and 1158 Hz | 691 and 1141 Hz |
| F2 moves over 20% in 10 ms | 24% | 9% |
| Coherence of mic and synth, 1100 to 1500 Hz | 0.114 | 0.010 |

Shifted 1.3 to 4.1 s against each other, the two files' coherence in that band read 0.003 to 0.007.
On speakers, the chord played alone reached the mic about 20 dB under the synth's own level near
1300 Hz. On the "ee" the synth stood at -36 dBFS there and the mic read -55, so the false F2 was the
synth.

On headphones the synth's sound followed. Read 50 ms after the voice, "ah" held 9 to 12 dB more of
its power from 400 to 800 Hz than "ee", and 17 dB less from 1700 to 2100 Hz. One voice, one sound
and one room.

### Echo cancelling on the recorded takes (2026-12-17, offline)

The two takes above and a Sing take on speakers, run through `EchoCanceller` (44.1 kHz) and read
again by `LiveVoice`. "ee" is scored on the same 294 frames of the speaker take for every row.
"Voiced kept" is the share of its sung frames still read as voiced.

| Echo followed | Kept from block to block | "ee" F2 from 2000 to 2700 Hz | Voiced kept |
| :--- | :--- | :--- | :--- |
| off | | 24% | 100% |
| 150 ms (Auto and Desk speakers) | 0.9995 (Normal) | 75% | 97% |
| 250 ms (Big room) | 0.9995 | 75% | 97% |
| 150 ms | 0.9999 (Slow) | 72% | 96% |
| 150 ms | 0.999 (Fast) | 74% | 97% |
| 100 ms | 0.99 | 47% | 97% |
| 100 ms | 0.99999 | 45% | 93% |

Half the synth taken out (100 ms, 0.9999) read 29%. The synth reached the mic 35.6 ms after the
interface. On the held vowels it stood 13 to 4 dB under the rest of the mic on speakers and 31 to
21 dB under it on headphones, so Auto ran through the first and let go of the second.

Under Auto the headphone take kept 99.5% of its sung frames voiced, 99.5% of those within 50 cents
of the pitch before. The Sing take kept 95.9%, 98.9% of those within 50 cents. One voice and one
room.

### Echo cancelling played live on speakers (2026-12-17)

The same voice, room and sound, Talkbox from the window, echo cancelling on Auto. The job reported
100% taken out when the take was saved, with the synth 13.2 dB under the rest of the mic. The figures
come from the saved mic file, as recorded and run again through `EchoCanceller` on Auto.

| Reading | As recorded | Cleaned |
| :--- | :--- | :--- |
| "ee" F2 from 2000 to 2700 Hz, 580 frames | 90% | 94% |
| "oo" F2, median over 1.9 s | 2446 Hz | 937 Hz |
| "oo" frames with no F2 reading | 18% | 34% |
| First "ah", frames with no F2 reading | 50% | 12% |
| Coherence of mic and synth, 1100 to 1500 Hz | 0.286 | 0.028 |
| "ee" level, 1100 to 1500 Hz | | 12 dB lower |

An earlier take with the synth about 10 dB quieter on its line read "ee" right 98% of the time with
or without it, and Auto stayed off through the vowels.

### Sing mode: each detector against the notes sung (2026-12-18, offline)

No hardware. 4734 recordings (VocalSet's 20 singers, GTSinger English's 3, and 21 live takes of
one singer) replayed through `LiveVoice` and Sing, Steady at the window's +6 dB, each a run of its own,
every 10 ms tick read. The pitch is an offline YIN with a Viterbi path, 25 ms window. VocalSet's
notes are its written scores lined up with that pitch; GTSinger's and the live singer's come from an
offline note model, since GTSinger's score labels are not on this machine and the live takes have
none, so those rows measure agreement with a tracker and not with a score. Settings were chosen on
the odd-numbered VocalSet singers and EN-Alto-1; the rows below are the others.

| Reading | Result |
| :--- | :--- |
| Note start from silence, after the voice | 20 ms median, 40 ms at the 90th percentile; 0.2% of 1273 VocalSet runs missed |
| Note stop, after the voice | 150 ms median, the release by design; 190 to 200 at the 90th |
| Length of a run, read less true | 10 to 20 ms median |
| Move to a new note in a line | 80 ms median on VocalSet scales, 70 on GTSinger |
| Pitch an octave off | 0.6% of VocalSet's ticks, most of them men's loud notes near F4 and G4 |
| Vibrato, peak to peak | reads 168 cents where the reference has 216 (arpeggios), 171 where 205 (scales): the 300 ms window can miss a cycle's ends, and the reader smooths |
| The chord's own vibrato on straight notes of 0.8 s or more | on 100% of 27 long tones, 89% of 90 arpeggio notes, 92% of 13 scale notes |
| The same on notes sung with vibrato | on 0 to 2% |
| LEFT's volume against the voice's level, correlation | 0.84 on messa di voce, 0.89 on GTSinger |
| Tempo within 10% of the notes' own, slow scales and arpeggios | 49% before the steadier notes, 62% after |

Breathy against straight, each take its own run, RIGHT's RESONANCE INT reads the same (90 and 89),
since the breath is read against the run's own usual. A fixed starting point like the one head voice
has was not added: the breath reading (5 to 10 kHz less 2 to 5) sat at medians of -10 to +2 dB on the
live singer's takes, where VocalSet's straight singing sits near -19 and its breathy singing near -9, so a
start taken from VocalSet would read that plain voice as breathy.

The changes these led to, with what was tried and left out, are in
[Voice and Stage](../docs/tools/voice-and-stage.md#notes-between-two-keys).

### Sing mode: the live pitch on four SM7dB takes (2026-12-11, offline)

No hardware: the mic recordings of takes v1 (sung vowels), paired_A ("ah" between "sss"), paired_C2
(speech) and paired_D (three "ah", then words), 192 kHz, replayed through `LiveVoice` tick by tick
at 10 ms, the gate at -54 dBFS (-48 at the window's +6 dB). The reference is an offline YIN at 24
kHz (50 ms window, a 7-tick median); a voiced onset is where a 25 ms YIN window first finds the
signal periodic. 32 voiced runs in all.

| Take | Runs | First pitch, ms (median / p90 / max) | Within 50 cents for 3 ticks, ms (median / max) | Error, cents (median / p95) | Octave errors | Held vowel, sd vs reference, cents |
|---|---|---|---|---|---|---|
| v1 | 11 | 3 / 8 / 15 | 35 / 63 | 4.9 / 51.6 | 2 of 326 ticks | 4.2 |
| paired_A | 7 | 3 / 3 / 23 | 53 / 93 | 3.6 / 31.0 | 0 of 433 | 3.7 (max 6.3) |
| paired_C2 | 8 | 5 / 10 / 10 | 50 / 55 | 4.4 / 21.7 | 0 of 258 | 4.1 |
| paired_D | 6 | -2 / 8 / 8 | 55 / 58 | 5.7 / 25.1 | 0 of 361 | 6.7 (max 9.1) |

- Tick to tick the live pitch moved 12 to 28 cents at its 99th percentile, by take.
- Inside voiced runs it dropped out for one tick twice in 1378 ticks.
- The v1 octave errors sit in one run of 5 ticks an octave low, 14.25 to 14.29 s; the reference
  read most of it low too, so the count is short of the run.
- Under the gate no pitch is reported.
- In paired_D's "sss" 43 of 299 ticks read a pitch, MIDI 84 to 85, every one with 0.66 to 0.99 of
  the power above 2 kHz. paired_A's "sss" read none of 563, paired_C2's 7 of 457.
- paired_D's room noise between phrases, -55 to -43 dBFS, read a pitch pegged at the 65 Hz band
  floor (MIDI 35.89 to 36.05) on 47 ticks.

What Sing takes from these: an onset of 20 ms, so the pitch must hold within half a semitone for
three ticks (10 ms started 4 notes where the reference heard no voice, 20 ms one, 30 ms none but 6
fewer notes in all); a move at 70 cents for 40 ms, past the held-vowel spread and a vibrato of
+/-30 cents; a 100 ms wait for a leap of an octave or more, past the 50 ms octave run; a release
of 40 ms, past the one-tick dropouts; no note on a reading with half its power above 2 kHz or a
pitch within a quarter tone of the band floor. The voice to note-on path is the largest 90th
percentile first pitch, 8 ms, plus the 20 ms onset.

Replayed through Sing at +6 dB with those figures, as (start, the chord roots it moved through,
off): paired_D's three "ah" played C4 to A#3 (10.94 to 11.21 s), A3 G#3 G3 G#3 G3 (11.27 to 12.06),
B3 down to G3 (13.60 to 14.58) and A#3 A3 G#3 (16.36 to 17.15): the voice glides down on each.
v1 started 14 notes and moved 11 times, every start inside a voiced run; paired_A 7 notes, one per
"ah", none on the "sss"; paired_C2's speech 21. One start in paired_D, 60 ms at 19.39 s, fell
where the reference found no voice. Not yet heard on the synth.

## Archaeology full run (2026-12-12)

`--spike archaeology`, run archaeology-1797108252465, a stored program selected
(after power-on the edit buffer follows the panel and a 41h dump does not stick). Chord keys 61,
71 and 72; measured tuning LEFT -10.7, CENTER -9.3, RIGHT -13.9 cents. 739 items in 109.2 min,
no stop, no re-anchor, R1 read back equal at the end. 94 items moved a reading, 7 held on the
confirm pass. Summary, preflight and the items below: `reference/archaeology/2026-12-12/`.
The `wav/` names in those item reports are relative to the original run.
The recordings were not retained with the reports. The names document
which files the measurements used.

| Item | Values | What moved (both passes) |
|---|---|---|
| Byte 65 of each panel block (EM ATTACK high byte, spare bits) | 0x05 / 0x81 / 0xFD | 0x05 nothing; 0x81 and 0xFD: LEFT and CENTER -60 dB, RIGHT -22 dB in the 0.25 to 0.75 s window |
| LEFT block byte 24 (unmapped) | 1, 64, 127, 255 | LEFT -2.0 dB at every nonzero value; the same byte on CENTER and RIGHT moved nothing |
| CC 120, CC 123 on channel 1 | 0, 64, 127 | LEFT silent, CENTER and RIGHT unchanged |
| CC 64 on channel 1 | 127 | release longer |

- The 10-bit high byte uses bits 0 and 1. Bit 2 (0x05) is ignored; bit 7 (0x81, 0xFD) is not.
  What bit 7 does is read by the attack-gate take below.

### Attack bit 7: silent at strike, released on clear (2026-12-13)

`--spike archaeology-limits --only limits/attack-gate`, run archaeology-1797138053114, a stored
program selected. LEFT block offset 65 (image offset 513, R1 value 0x01) with bit 7 set and
cleared by 41h dump. Levels are LEFT's fundamental, 137.4 Hz.

| What | LEFT, dB from its open level |
|---|---|
| Bit set, then cleared, twice, under a chord already sounding | -0.1 to +0.2 at every switch; CENTER and RIGHT within 0.1 |
| Chord struck with the bit set, 0.2 to 4 s | -69 (max -92 dBFS, no rise) |
| Bit cleared with those keys still held, 0.3 to 0.95 s later | +0.2 |

- The bit acts on a key's start, not on a key already sounding. A key struck with it set waits
  silent until the bit is cleared, then comes in at full level. This is how an attack time far
  past the panel's range would behave: an envelope still in its attack hears the attack setting,
  one in sustain does not.
- Use: a panel's keys can be struck ahead and brought in later, by dump, at a chosen moment,
  each panel apart. How fast the entry is after the clear is not timed yet (read from 0.3 s).
- The earlier take of the same day (archaeology-1797137509463) stopped at the base check: after a
  power cycle the synth was on Init Program and did not keep a dump.

### Armed entry: timing and the audition_chord option (2026-12-13)

`--only limits/armed-entry`, run archaeology-1797139593565: five cycles of LEFT armed by dump,
the chord struck 0.3 s later, LEFT cleared 0.8 s after the strike. Times are 40 ms window centres
at 5 ms steps, where a step in level reads 6 dB under its final value.

| | Comes in | Rise, within 20 dB to within 1 dB | While armed |
|---|---|---|---|
| LEFT after its clearing dump leaves | 80 ms, all five within one 5 ms step | 60 ms | 68 to 82 dB under open |
| CENTER after its strike (its own attack, the reference) | 45 to 55 ms | 25 to 30 ms | |

`audition_chord` now takes `armed: [{panel, entry_ms}]`: one dump arms the listed panels, the
notes go out 300 ms later on every panel, and each panel's clearing dump goes 80 ms before its
entry. Through the app on the unit's stored program, C4 held 4 s, LEFT armed for 1.0 s and RIGHT
for 2.0 s, read per panel from 0.25 s spectra (`recordings/armed_sep*.wav`):

- COARSE +1 on LEFT and +2 on RIGHT to read them apart: LEFT came in at 1.0 s, RIGHT at 2.0 s.
- SCALE 16' set over MIDI on one panel, COARSE +1 on the other, swapped between two runs: the
  COARSE panel came in on time both times; the 16' panel sounded at the strike both times. The
  wire on the fake synth is the same either way (the SCALE CC, then the arming dump), and the
  probe's own LEFT sat at 16' in its stored program and held, so it is the change over MIDI, not
  the footage. Cause not known.
- Correction, later the same day: the SCALE change is not the trigger. With library preset 04,
  the formant choir, loaded (LEFT and CENTER moved from 8' to 4', RIGHT left at 8'), each
  panel was armed alone for 2.0 s on C4 (`recordings/choir_arm1..3.wav`). CENTER, footage
  changed, waited and came in at 2.0 s (its 523 Hz band 2.7 dB up after the entry, and a step
  at +2.0 s in the 0.1 s frames). LEFT, footage changed, and RIGHT, footage unchanged, sounded
  from the strike with no step. So a hold can be ignored on a panel whatever its footage; what
  decides it is still open. Next test: compare the edit buffer the synth echoes after the arming
  dump against the dump sent, byte 513 / 321 / 129, to see whether the synth kept bit 7.
- The echo test (`--only limits/hold-echo`, new) stopped before arming anything, twice in a
  row, with the choir loaded by the app and the app then closed: the probe read the edit buffer
  (R1), sent R1 straight back as a 41h dump, and the edit buffer read back 25 ms later differed
  from R1 in about 90 bytes across all three panels and the resonator area, the same bytes and
  values both times (`reference/archaeology/2026-12-13/hold-echo-base-not-kept-1.json`, `-2`).
  On each panel's EM ATTACK field R1 said 459 and the read-back 677, which is the choir's 0.66;
  the closing restore of the first run read back equal. So in this state the buffer the synth
  reports and the image it keeps are not the same thing, and a dump built from the reported
  buffer is not a reliable way to set one bit. That is the lead for the ignored hold; not yet
  explained.
- Played on the unit the same day with no patch change: C3 E3 G3 C4 with CENTER at 1.5 s and
  RIGHT at 3.0 s (`staggered_entrance.wav`), and C4 with CENTER at 2.0 s and RIGHT at 4.0 s,
  read apart by COARSE +1 / +2 (`staggered_slow_sep.wav`): every entry within one 0.1 s frame.
  Neither take is kept in the repo.
- The 87 effects that did not confirm are mostly attack_ms at 1.5 to 2.7 times threshold, inside
  the attack reading's scatter of 5 to 23 ms.
- Pitch bend, channel and poly aftertouch, velocity and notes out of range moved nothing, as in
  the messages check of the same day (archaeology-1797106008382).
- Image offset 4, the byte after the "MXER" tag (value 2), set to 0 makes the synth read the image
  another way (31 knob bytes at 0 or 1023) and comes back as 2. Offsets 4 and 5 are left out of
  the byte sweep.

Limits:

- 41h dumps at 20, 40, 60 and 100 a second, same dump and alternating CUTOFF (612 and 628): no
  clicks, no dips, read-back equal at every rate.
- All 36 lowest-octave keys sounded together, 2.95 dB over the sum of the solo levels.
- CC flood on LEFT CUTOFF: rates top out at half the asked rate above 100 a second, from the MIDI
  worker's 10 ms tick, not the synth. The run's summary read "final value not kept" at every rate;
  CUTOFF's bytes were kept, and the one difference was LEFT block byte 4 (offset 452) going from 0
  to 1, at 100 a second too. Setting that byte directly moved nothing. The flood is now judged on
  CUTOFF's own bytes and lists other changed bytes apart.

## Temperament pot settle and adaptive retuning at tempo (2026-12-13)

Probe 1. Release binary built 2026-12-13 11:37, synth warmed by
the operator's word (not timed), tuning calibration from 2026-12-10 (2.8 days old). Scripts, schedules
and plans: `scripts/measure/probes/` (`p1a_*`, `p1b*`). Takes: `recordings/probes/2026-12-13-p1*.wav` in the app
data directory. Pitch is the fundamental's band (part A: 150 cents either side; part B: half the
gap to the nearest chord note) as an analytic signal, its frequency averaged over 5 ms bins.

Part A, one pot. `play_trajectory` at resolution cc held key 60, then key 84, on CENTER at 4' and
stepped CENTER's C pot 0, +30, 0, -30, 0, +30, 0 knob cents, one step every 2 s, each step in one
10 ms tick (`p1a_spec.json`).

| What | 12 steps |
|---|---|
| First movement to within 2 cents of the new pitch | median 20 ms, 95th percentile 62 ms, max 65 ms |
| 10 to 90% of the step | 5 to 10 ms on key 84; 20 ms on key 60 (60 ms once), where the narrower band smears any step over about 20 ms |
| Overshoot | 0.37 to 1.91 cents |
| Sounding step for +30 knob cents | +29.39 to +29.41 (4 steps); back to 0: -29.26 to -29.40 (4) |
| Sounding step for -30 knob cents | -30.37 to -30.41 (2); back to 0: +30.24 to +30.27 (2) |
| Pitch noise in a held window | 0.17 to 0.23 cents SD (0.59 in the one window ending 0.25 s before a release) |

- No hysteresis: each step back to 0 undoes the step out to within 0.2 cents.
- Command to first movement is not resolved better than about 40 ms. Timed against the first
  note's audio onset, movement began 42 ms before to 38 ms after the commanded tick, and the
  second note came 30 ms late against the trajectory's clock: the trajectory clock and the audio
  clock wander by tens of milliseconds over 28 s.

Part B, `play_midi_file` with `tuning: adaptive_ji` (pot_resolution fine, settle_ms 30), patch
all panels 4' and RELEASE 0. C, Am, F, G in 5-limit, twice at each of 60, 90, 120 and 160 BPM,
chords 90% of a beat (`p1b_progression.mid`). Bend is a note's pitch 15 to 75 ms after onset
minus its pitch 150 to 297.5 ms after onset, the same windows at every tempo.

| Tempo | Chords with a note bending over 2 cents | Largest bend, cents | Median bend, cents |
|---|---|---|---|
| 60 BPM | 0 of 8 | 1.64 | 0.34 |
| 90 BPM | 0 of 8 | 1.03 | 0.44 |
| 120 BPM | 0 of 8 | 1.28 | 0.25 |
| 160 BPM | 5 of 8 | 3.25 | 1.08 |

- At 160 BPM, 16 chords each (`p1b160.mid`): settle_ms 30 gave 3 of 16 over 2 cents (max 3.17).
  settle_ms 60 gave 2 of the 10 retuned chords and 1 of the 6 that landed on a panel already tuned
  for them, 2.77 cents with no pot moved. The deviation at 160 BPM is not pot settle. Am's root, A3,
  starts 1.3 to 2.8 cents sharp in most takes at every tempo; whether that is the attack or the
  tracker's narrow band at 220 Hz is not known.
- Held intervals against their 5-limit targets, on the 2.8-day-old calibration: the C major third
  on RIGHT 6.5 to 8.6 cents flat in every take, most fifths 1 to 4 cents flat, the rest within
  4 cents. Purity needs `calibrate_tuning` right before the take, as the playback's own
  `calibration_note` says. Not rerun here.
- A first reading gave 2 of 8 over 2 cents at 120 BPM. Its held window ran to 40 ms before each
  release, so it grew with the beat and averaged different spans at each tempo. With one window
  at every tempo the same take reads 0 of 8.
- With settle_ms 30 the plan reused a panel 7.5 ms after its last note-off at 160 BPM (Am then F
  on LEFT, G then C on RIGHT) and gave CENTER no chord. RELEASE 0 had ended the tail; a longer
  RELEASE would ring while its pots move, as the plan's own note says.
- Verdict: pass. A retuned pot settles within about 65 ms of moving, and the 30 ms lead gives no
  onset bend over 2 cents through 120 BPM. What deviates at 160 BPM deviates as much with no pot
  moved.

## Voice to synth latency through the talkbox policy (2026-12-13)

Probe 4. A microphone on microAUDIO 722 input 2 (the synth on
input 1, so both tracks share the interface's clock), opened in the hub by `capture_voice` with
`input_device`. Every take is one `capture_last` with `input: "both"`. Scripts:
`scripts/measure/probes/p4_*.py`. Takes: `recordings/probes/2026-12-13-p4-*.wav`. A delay here
runs from a sound at the mic to the synth's answer arriving back in the hub, which equals voice
in the air to synth out of its jack: each side carries one pass through the interface's input.

Sung take. The factory talkbox rules unchanged, plus a C chord (keys 48, 55, 60) held on LEFT by
the policy so only singing was needed: 60 s of a singer on "ee" and "ah", mic peak -10 dBFS.
The take holds about 170 short notes, not five steady vowels, so the delay is read as the lag
that best lines up each synth curve with the mic's over 3 s windows (`p4_analyze.py`,
`p4_envelope.py`).

| Path | Delay | Spread |
|---|---|---|
| Voice level to synth volume (`level` rule) | 31 ms | middle half of 32 windows 30 to 33 ms, r 0.6 to 0.8 |
| Spectral shape (formants to resonators) | 46 ms over the whole take | 30 of 33 windows 36 to 54 ms, r 0.13 to 0.37 |

- The shape match is weak per window but real: with the synth track shifted 7, 13 or 19 s against
  the mic, the same method scatters from 0 to 200 ms at r 0.01 to 0.17.
- The mic heard the synth 0.9 dB above the room at the chord's partials (median of 38), so the
  mic's curves are the voice. Synth RMS was -43.5 dBFS median while sounding.
- Two readings failed and are not used: a crossing method that needs steady vowel plateaus found
  50 "changes" in five sung pairs, and an order-12 LPC found formants in only 12 to 14% of the
  synth's frames, since the held chord gives it few partials to fit.

Step take. A synthetic voice (`p4_stimulus.py`: 120 Hz, "ee" F1 270 F2 2290 F3 3010 and "ah"
F1 730 F2 1090 F3 2440, switched at once every 0.6 s, 40 switches, steady level) played from the
Mac's speakers into the mic. The policy kept the talkbox's three formant rules, dropped the level
rule, set the gate to -60 dBFS (the speakers reach the mic at -43 to -50 dBFS) and held the
mixer at 0.43. Each switch's time in the mic track comes from cross-correlating the stimulus
file with the mic (`p4_steps.py`); the 40 switches are averaged into one step, flipped so each
rises.

| Track | 10% | 50% | 90% |
|---|---|---|---|
| Mic | -9 ms | -1 ms (95% interval -2.6 to 1.3) | 103 ms |
| Synth, the 1.7 to 2.8 kHz over 0.45 to 1.1 kHz band ratio | 36 ms | 54 ms (95% interval 44 to 70, bootstrap over switches) | 242 ms |

- Read one switch at a time, 24 of 40 steps were large enough to time: median 42 ms, middle half
  17 to 67 ms. Too scattered to stand alone; the averaged step is the number.
- The 90% point at 242 ms is not explained. The rules smooth over 8 ms and send at most 50 CCs a
  second; the tracker reading a quiet voice in a room and the resonators' own slew are the
  candidates, not separated here.
- A first step run with the mixer at 0.787 is not used. Its synth sounded at -25.7 dBFS RMS median,
  18 dB over the sung take, the mic heard it about as loudly as the speakers, and after the
  stimulus ended the policy read the chord's own 65.4 Hz root as a voice. Its averaged step does
  not rise at all.
- The policy's own estimate (`run_policy`'s latency block) is 31.6 ms for the level path and
  40 ms for a formant path. The level path measured 31 ms, so a CC's response is close to the
  8.2 ms note-on figure it stands in for. The formant path measured 46 to 54 ms, 6 to 14 ms over
  the estimate, which leaves out the mic's own input delay and the resonators' response.
- Pipeline, mic sample to CC sent, from the job reports: median 8.4 ms, p95 13.9, max 23.7 over
  17,388 CCs (sung take); median 11.3 ms (step take).
- Verdict, against the probe's bands (under 50 ms pass, 50 to 120 partial): the level path
  passes at 31 ms; the vowel path sits on the line, 46 ms by the sung take and 54 ms (44 to 70)
  by the step. A vowel starts to answer in 36 ms and is fully there in about a quarter second.

## Room response from a sine ladder at two mic positions (2026-12-13)

Probe 5 (`scripts/measure/probes/p5_*.py`). LEFT alone at 8', triangle through the filter with CUTOFF
0.06, KBD FILTER BALANCE -0.5, PEAK, EXPAND and RESONANCE INT 0, mixer 0.787: h2 28 to 34 dB under
h1 on keys 48 to 95. The written sine recipe (CUTOFF 0.13) is for 4'; at 8' it left h2 only 12 to
24 dB down. Keys 48 to 95 (65 to 981 Hz at 8'), one a second, held 0.9 s, from `p5_ladder.py`
through `play_midi_file` on panel 1. The mic (microAUDIO 722 input 2) stayed where probe 4 had it.
Each run is one `capture_last` with `input: "both"`, with a 10 s quiet-room capture before it.
The synth plays into the room through studio monitors. Runs 1 and 2 were a minute apart at spot A,
run 3 about ten minutes later at spot A again (it was meant for spot B, but the mic had not been
moved; its takes are saved as `run3-spot-b` and copied to `run3`), and run 4 at spot B, the mic
moved about a metre. Analysis: `p5_room.py` for one spot, `p5_positions.py` for two. Takes:
`recordings/probes/2026-12-13-p5-{noise,run1,run2,noise-a2,run3,noise-b,run4-spot-b}_*.wav`.

For each key the script reads one frequency, the fundamental as the synth track measures it, in
both tracks over 0.30 to 0.85 s after the onset. The reading is the mic's level minus the synth's,
so the synth's own level across the keyboard (-32 to -42 dBFS) cancels, and what is left is the
speaker, the room and the mic at this spot. A key counts when the mic reads it at least 10 dB over
the same frequency in the quiet room; 42 of 48 did. Keys 48, 49, 54, 55 and 66 fall on the room's
own noise (it rises below 60 Hz, and the quiet capture also reads high at 92, 97 and 184 Hz), and
key 86 on a dip only 8 dB over it.

| Band | Keys counted | Run 2 against run 1, median and largest difference | Over 2 dB | Within one note, first half against second |
|---|---|---|---|---|
| Under 400 Hz | 27 | 0.6 dB, 2.4 dB | 2 (keys 68, 76) | median 0.8 dB; keys 48 to 50 up to 16 dB, on the rumble |
| 400 Hz and up | 15 | 2.4 dB, 7.2 dB | 8 | median 0.2 dB, at most 1.4 |

- The runs played the same pitches to within 0.5 cents, so pitch did not move a key on or off a
  dip. Above 400 Hz each run is steady within itself and the two still differ: the room's
  response there changed in the minute between them. With wavelengths under a metre, a person
  shifting in the room is enough; nothing was recorded that says what moved.
- The level at the mic runs from -31 dB (key 78, 368 Hz) to -13 dB (key 84, 520 Hz) re the synth
  input, swinging 10 dB or more between neighbouring semitones above about 200 Hz.
- Peaks over both neighbours, mean of the two runs, in the band that repeats:

| Key | Sounds at | Over the neighbours' mean | Over the higher neighbour | Run 1, run 2 |
|---|---|---|---|---|
| 77 | 347 Hz | +12.5 dB | +12.1 dB | -18.4, -18.3 |
| 79 | 390 Hz | +8.4 dB | +7.4 dB | -21.4, -22.5 |
| 70 | 232 Hz | +7.1 dB | +6.0 dB | -14.8, -15.7 |
| 60 | 130 Hz | +7.0 dB | +5.0 dB | -13.8, -13.7 |

- Run 3, ten minutes later at the same spot, still matched runs 1 and 2: curve shape r 0.99 under
  200 Hz, 0.96 from 200 to 400 Hz and 0.60 above (0.81 between runs 1 and 2), level within
  0.1 dB, delay within 0.1 ms.

### Second mic position

One position cannot say whether a peak belongs to the room or to that spot. In a small room,
single resonances stand apart only at low frequencies, roughly under 150 to 200 Hz (the room was
not measured); above that a peak at one point is reflections adding there, and it moves when the
mic does. The test, fixed before spot B was measured (`p5_positions.py`, spot A as the mean of
runs 1 to 3): a peak of 6 dB or more over its neighbours' mean at both spots belongs to the room
or the speaker; one under 3 dB at the other spot belongs to the spot; between is unclear. Checked
on runs at one spot first (runs 1 and 2 against run 3): it kept all seven peaks.

- Where spot B sits: the synth reaches the mic 12.80 ms after the synth input, against 13.72 to
  13.85 ms at spot A (the delay that best lines up each key's phase under 400 Hz), so B is about
  34 cm nearer the monitors. The 13 ms that is not air is the monitors' and the interface's own,
  not measured apart.
- Spot B carried a steady rumble, 25 dB over spot A below 60 Hz and 11 dB over it from 60 to
  200 Hz, likely the mic's mount or a draft. Keys 48 to 59 and 64 fall under the noise floor
  there: 35 keys count at B, 33 at both spots.

| Curve shape, r with each band's mean removed | Same spot, run 1 against run 2 | Spot A against spot B |
|---|---|---|
| Under 200 Hz | 0.99 | 0.67 (6 keys) |
| 200 to 400 Hz | 0.96 | 0.25 |
| 400 Hz and up | 0.82 | -0.07 |

| Key | Sounds at | Over neighbours, spot A | Spot B | By the test |
|---|---|---|---|---|
| 77 | 347 Hz | +11.9 dB | +11.6 dB | room or speaker |
| 84 | 520 Hz | +10.2 dB | +8.7 dB | room or speaker |
| 79 | 390 Hz | +9.7 dB | +5.3 dB | unclear |
| 81 | 437 Hz | +9.1 dB | +3.9 dB | unclear |
| 94 | 926 Hz | +4.3 dB | +9.0 dB | unclear |
| 70 | 232 Hz | +6.8 dB | -7.0 dB | spot |
| 92 | 825 Hz | +9.2 dB | -5.2 dB | spot |
| 60 | 130 Hz | +6.7 dB | about +4 dB, key 59 under the noise floor | not counted |

- The monitors did not move, so a peak that holds at both spots can still be the monitors' own.

### Close-up at the woofer

Run 5 with the mic a few centimetres from one monitor's woofer, where the direct sound outweighs
the room's reflections (`p5_nearfield.py`, takes `noise-near` and `run5-near`). Its T is the
speaker's response plus the mic's, and each far spot's T minus it is the room's own part there.
The test, fixed before the run: a peak that held at both far spots and stands 6 dB or more over
its neighbours close up is the speaker's; under 3 dB close up, the room's; between, unclear.

- The close-up reading is smoother than the far ones (key to key step median 1.7 dB against 3.7),
  its phase lines up better (coherence 0.70 against 0.54 to 0.59), and it is 15 to 16 dB louder.
- Delay 4.23 ms, against 13.78 at spot A and 12.80 at B: the far spots sit about 3.3 and 2.9 m
  from the woofer. How much of the 4.23 ms is the monitors' own processing and how much is air
  was not measured, so the close-up distance is the operator's placement, not a reading.

| Peak | Close up, over neighbours | Verdict | Room only, spot A | Room only, spot B |
|---|---|---|---|---|
| 347 Hz (key 77) | -1.1 dB (keys 76 to 78 within 1.4 dB) | room | +13.1 dB | +12.7 dB |
| 520 Hz (key 84) | +9.3 dB | speaker | | |

- The speaker's own peaks of 6 dB or more: 520 Hz (+9.3) and 926 Hz (+7.4).
- Room only, peaks of 6 dB or more at both spots: 347 Hz (+13.1, +12.7) and 390 Hz (+10.5,
  +6.2). At spot B the 347 Hz rise spans 328 to 347 Hz (only 2 dB over 328 Hz), with a deep dip
  at 368 Hz; at A it is one key, 12 dB over both neighbours. Checked by hand from the per-key T
  of runs 1 to 5: +13.1 and +12.7 again.
- 347 and 390 Hz are above the range where a small room's single resonances stand apart. Both
  far spots had the mic resting at a similar height, so a reflection off the desk or floor that
  depends on height alone would hold at both too; these are the room as heard at that height,
  not shown to be room-wide.
- Not done: the probe's listening check, a drone on a peak key against one a semitone off.
- Verdict: pass on the reshaped test. Precise at one spot (three runs over ten minutes agree to
  0.6 dB under 400 Hz); a metre's move rearranges the curve above 200 Hz; with the speaker's own
  response divided out, two room features hold at both spots (347 and 390 Hz), one peak was the
  speaker (520 Hz) and two were the spot (232 and 825 Hz). The 130 Hz peak could not be read at
  spot B.

## Reach probes: clusters as noise, a whistle, MG1 FM and the top pitch (2026-12-13)

Takes from the microAUDIO 722, input 1, at 44.1 kHz (ffmpeg, confirmed writing before the
first note), with that day's release build running headless. Each patch was read back
before its take. Takes are in `recordings/probes/2026-12-13-*` (outside the repo). Spectral
flatness is per octave band, 2048-sample Hann frames, the median over frames within 20 dB of the
loudest; the same code read the reference recordings.

### A 49-key cluster reads as noise below 2 kHz

All keys 48 to 96 on three sawtooth panels at 4', each panel's COARSE 0, +0.33 and +0.67 with
FINE a few cents apart, cutoff 0.9, mixer 0.15 on each channel. Peak -24.3 dBFS.

| Octave band from | 125 | 250 | 500 | 1k | 2k | 4k | 8k Hz |
|---|---|---|---|---|---|---|---|
| Cluster, open | 0.70 | 0.63 | 0.61 | 0.54 | 0.37 | 0.19 | 0.14 |
| Cluster at 4', 8' and 16', FINE +33, -27, +37, cutoff 0.75 | 0.70 | 0.64 | 0.61 | 0.50 | 0.34 | 0.17 | 0.17 |
| Cluster, resonators INT 0.8 | 0.66 | 0.35 | 0.43 | 0.29 | 0.41 | 0.08 | 0.17 |
| Heavy rain recording (reference) | 0.66 | 0.58 | 0.55 | 0.51 | 0.55 | 0.56 | 0.48 |

- Below 2 kHz the open cluster is within 0.06 of the rain in every band. Above 2 kHz it is
  0.18 to 0.37 less flat: the sawtooth partials thin out and the bands hold separate lines.
- Nothing tried filled the top (these at cutoff 1.0, mixer 0.12 a channel). Up a fifth with
  resonators: 0.14, 0.10, 0.11 above 2 kHz. PWM: 0.31, 0.18, 0.21. MG1 white noise into SG
  frequency at depth 0.15 or 0.4: 0.32 to 0.34, 0.23 to 0.24, 0.22. MG1 triangle at audio rate
  (0.97): 0.30, 0.22, 0.21.
- At mixer 0.5 on all three channels the level guard stopped every cluster chord, each 307 to
  318 ms over the -3 dBFS ceiling: input peaks -1.2, -0.0 and -2.6 dBFS (app log, three
  `Level guard stopped audition_chord` lines). At mixer 0.15 the open cluster peaked at
  -24.3 dBFS, 21 dB under the ceiling.

### A whistle from one key and the resonators

Key 96 at 4' with COARSE +1 (h1 2212 Hz), sawtooth, all three resonators at one setting, INT 1.0,
mixer 0.3.

- Resonators at 0.848 (aimed at h2): the strongest partial is h2 at 4423 Hz, with h1 2.6 dB
  under it and h3 21.6 dB under. Peak -37.4 dBFS.
- Resonators at 0.926 (aimed at h3): h1 stays the strongest; h2 is 6.3 dB under and h3 7.2 dB
  under. The resonators lift a band, they do not replace the fundamental.

### MG1 at audio rate makes FM sidebands

Key 84 (C6), triangle, FINE +35, MG1 triangle at 0.983 into SG frequency, no resonators, mixer
0.3. Partials from 0.8 to 2.3 s, 300 Hz to 6 kHz, the five strongest, in dB under the strongest.

| MG1 depth | Strongest (Hz) | Other partials |
|---|---|---|
| 0.03 | 1075 | 524 (-27), 629 (-33), 2149 (-14), 4297 (-34) |
| 0.08 | 1095 | 524 (-27), 603 (-24), 2190 (-14), 2793 (-28) |
| 0.15 | 1139 | 553 (-19), 1048 (-35), 2277 (-15), 2830 (-22) |
| 0.3 | 1273 | 406 (-12), 868 (-20), 2547 (-18), 2953 (-16) |
| 0.5 | 1538 | 524 (-26), 1397 (-15), 3077 (-24), 3217 (-12) |

- Sidebands grow with depth, to -12 dB at 0.5. No cable is needed for FM: MG1 reaches audio rate
  from about 0.72 ("(e) MG1 rate above 0.6", above).
- The strongest partial rises with depth, 1075 to 1538 Hz: deeper modulation also raises the
  mean pitch, so a patch tuned at one depth is out of tune at another.
- A partial at 524 Hz, an octave under the key, holds at -26 to -27 dB at three of the five
  depths. Its source was not checked.

### The top pitch

Sawtooth, cutoff 1.0, no resonators, mixer 0.3, LEFT alone. Fundamental from the strongest
partial of a 1.8 s spectrum, checked against a 5 ms pitch tracker where it reaches.

| Footage, key | COARSE | FINE, C TEMPERAMENT | Fundamental | Peak |
|---|---|---|---|---|
| 4', 96 | +7 | 0, 0 | 3119 Hz | -42.8 dBFS |
| 4', 96 | +7 | +100, +50.8 (read back) | 3396 Hz | -43.7 dBFS |
| 2', 84 | 0 | 0, 0 | 2088 Hz | -41.2 dBFS |
| 2', 96 | +7 | 0, 0 | 6230 Hz | -54.3 dBFS |
| 2', 96 | +7 | +100, +50.8 | 6789 Hz | -55.2 dBFS |

- The top is 6789 Hz: key 96 at 2' with COARSE +7, FINE +100 and C TEMPERAMENT +50. It sounds
  about 12 dB under the same settings at 4'.
- 2' sounds an octave over 4': key 96 at COARSE +7 reads 6230 Hz at 2' against 3119 Hz at 4'
  (+1197.8 cents), and 6789 against 3396 Hz with FINE and TEMPERAMENT (+1199.2). With 4' an
  octave over 8' (the pitch table), 2' is +2400 cents from 8'. The footage row at the top of this
  file read "+1200 cents from 8'" for 2'; corrected there.
- At 4', COARSE +7 on C7 sounds 9 cents under equal temperament (3119 Hz against 3136).
- A pitch tracker that stops at 5 kHz reads the 2' top an octave low (3117 and 3394 Hz): read a
  high take with a band that reaches its fundamental.

### Edit buffer and slot replies to back-to-back requests

CoreMIDI direct, no app running, two runs each.

- Two edit-buffer requests (11h) sent 2 ms or more apart get two replies in order (2.5 and
  5.0 ms after the first at a 2 ms gap). Sent in the same instant, they get one reply.
- Request, program change, request, 10 ms or more apart: the first reply is the old program, the
  second the new one (2.5 and 27.5 ms at a 10 ms gap). With no gap there is one reply.
- A slot dump request (1Dh) for A-01 answers 27h (NoData) after 417.5 and 436.5 ms. The slot
  reads of 2026-12-09 above read 29h (DataError) for A-01. A stored slot (A-02, A-03) answers 4Dh, 742 bytes,
  in 2.4 to 2.9 ms. The app waits 2 s for a slot reply (`backup.rs` REPLY_TIMEOUT), which covers
  the slow answer.

### MG1 on LEFT's pitch: sweep speed, FM depth per step, and AM against FM

LEFT alone at 4', triangle, mixer 0.3 (0.7 for the two sine-recipe takes), takes recorded by
compare_gesture (32-bit float, saved under the app's recordings folder) and read at a 5 ms hop.

- Sweep speed, MG1 triangle into SG frequency on key 93: three settings in one take read
  periods of 100, 55 and 55 ms, 2.68, 2.43 and 3.23 semitones peak to peak, and 90th-percentile
  slopes of 63.5, 112.1 and 146.6 semitones a second.
- COARSE keyframes on the 10 ms grid: a scheduled fall of 2.78 semitones in 30 ms (92.6 a
  second) read 94.4 a second at its 90th percentile. The oscillator follows COARSE that fast.
- FM depth at MG1 0.73228 (CC 93; the sidebands read 128.6 Hz apart, against 125.2 Hz on the
  rate curve), key 86 (D6) with the carrier near 1175 Hz: first sidebands at -20.0, -12.9, -9.0 and
  -6.1 dB under the carrier for sg_mod_mg1 CC 2, 3, 4 and 5, even on both sides. The carrier
  rose from 1172 to 1185 Hz over those four steps.
- AM from MG1 (amp_mod_on) with FM at CC 3: the sidebands tilt, and sg_mod_reverse flips the
  tilt, so the AM and FM paths are in phase at 128 Hz. Upper over lower: -11.2 / -15.3 dB at
  amp_mod 0.2 and -7.6 / -27.9 dB at 0.5 with reverse off; -15.4 / -11.0 and -28.6 / -7.5 with
  it on. Solved for the first harmonics (m1 + beta1 = 2 x 10^(stronger/20),
  |m1 - beta1| = 2 x 10^(weaker/20)): beta1 0.45 to 0.46 both times, m1 0.10 at amp_mod 0.2 and
  0.38 at 0.5.
- Level: a near-sine (triangle at cutoff 0.13, balance -0.5) at mixer 0.3 peaked at -69 and
  -60 dBFS on keys around 93 to 96 and was refused by the 35 dB preflight; at mixer 0.7 it
  passed (-49 and -43 dBFS).

## Learning a voice's level in the background (2026-12-18, offline)

44 takes read by the live reader, each looped to 30 s or more with 0.5 s of silence between
passes, and replayed through Sing and Talkbox at the default sensitivity. One take is an empty
room and is scored apart. The loud level (90th percentile of the pitched ticks) of the other 43
runs from -8.8 to -43 dBFS. "Fixed" holds the input trim at 0, "first run" learns from nothing,
and "next run" starts from the profile the first one left. Sounding is a chord held (Sing) or a
panel's volume at CC 40 or more (Talkbox), over the ticks where the reader finds a pitch at the
take's own level.

| Mode | Gain | Run | Sounding, mean | Worst tenth | In silence |
| :--- | ---: | :--- | ---: | ---: | ---: |
| Sing | 0 dB | fixed | 97% | 95% | 0.0% |
| | | first | 97% | 95% | 0.1% |
| | | next | 97% | 95% | 0.1% |
| | -20 dB | fixed | 72% | 7% | 0.0% |
| | | first | 90% | 68% | 0.0% |
| | | next | 96% | 92% | 0.0% |
| Talkbox | 0 dB | fixed | 86% | 68% | 0.6% |
| | | first | 86% | 68% | 0.6% |
| | | next | 85% | 63% | 0.6% |
| | -20 dB | fixed | 68% | 5% | 0.6% |
| | | first | 78% | 52% | 0.6% |
| | | next | 85% | 60% | 0.6% |

The empty room never started a chord, at either gain. Trims learned at -20 dB: 0 to 24 dB. A first version could also turn a
loud singer down by 12 dB; on the takes unlooped it cost Talkbox 2 points at 0 dB (86% against
88%) and gained nothing, so the trim only lifts.

On the synth, `replay_voice` played 40 s of one Stage take through Sing, made 25 dB quieter (peak
-33.6 dBFS). Nothing sounded over the first seconds of voice, at -47 to -62 dBFS a second; then
the trim reached 18 dB and the synth played to the end of the take, mostly at -31 to -44 dBFS a
second. The patch came back as it was.

## Words through the synth (2026-12-19)

Two 30 s recorded takes with words, one spoken and one sung, played through Stage's Vocoder on the
synth with `replay_voice` and recorded with `record_session` at 192 kHz. Words right is one minus the
word errors a speech recognizer (Whisper base) makes against its own reading of the plain voice, so
its mistakes on the plain voice are not counted.

| What is heard | Spoken | Sung |
| :--- | ---: | ---: |
| Voice, Talkbox, Sing | 0% | not read |
| The synth alone, while Vocoder runs | 0% | not read |
| Vocoder, first build | 92% | 78% |
| Vocoder as it is now | 82% | 89% |

The two builds differ in the cap on a first loud word and in the panels' 6 cent split. Each take was
played once a build, so ten points either way is the spread to expect and no build is the better one.

| As it is now | Spoken | Sung |
| :--- | ---: | ---: |
| Highest peak | -3.8 dBFS | -6.8 dBFS |
| Level while the voice sounds, median | -26 dBFS | -25 dBFS |
| Level in the pauses, median | -68 dBFS | -73 dBFS |
| Behind the microphone's track | 13.7 ms | 11.4 ms |

The first build peaked at full scale for 10 ms on the spoken take: its first word came 34 dB over the
murmur before it, and the level follower was still at the murmur. With a silent microphone the output
is digital silence. The delay is the lag of the strongest match over 5 kHz between the two tracks. It
leaves out the audio interface and the computer's output.

The tables above are the 24-band build. What follows is the 48-band one, on the same two takes.

**Bands and delay.** ESTOI (Jensen and Taal, 2016) is a clarity score where 1 is the plain voice, read
here at the best shift between the two tracks. On the synth:

| Build | Spoken | Sung |
| :--- | ---: | ---: |
| 24 bands, 8 ms in the vocoder | 0.662 | 0.626 |
| 48 bands, 4 ms | 0.691 | 0.648 |

The band count was picked offline from 24, 40, 48 and 64, where 64 gained little over 48. The short
delay comes from the window pair of Mauler and Martin (2007): a long window to read the voice, a
short one to put the sound back.

**Vocoder characters.** The two takes through each, on the synth, speakers silent:

| Character | Words, spoken | Words, sung | ESTOI, spoken | ESTOI, sung | Highest peak, dBFS |
| :--- | ---: | ---: | ---: | ---: | ---: |
| Clear | 82% | 78% | 0.691 | 0.648 | -5.4 |
| Giant | 74% | 68% | 0.403 | 0.355 | -6.9 |
| Small, two takes of each | 82%, 87% | 89%, 89% | 0.581, 0.577 | 0.504, 0.493 | -5.7 |
| Small, all panels an octave up (before) | 66% | 57% | 0.433 | 0.383 | -4.6 |
| Whisper | 89% | 78% | 0.525 | 0.468 | -6.3 |
| Machine | 94% | 78% | 0.614 | 0.544 | -5.5 |
| Choir | 84% | 89% | 0.685 | 0.645 | -5.7 |
| Storm | 84% | 78% | 0.585 | 0.493 | -6.6 |

ESTOI marks Giant and Small down for moving the vowels, which is what they are for. The words swing
between runs: earlier builds' takes of the same characters read up to 27 points away from these
(Small before, sung, 84%), and the sung take has few words. An octave up the synth has half the
harmonics for the words to sit on. Small now keeps LEFT at 8', its volume at CC 50 against 80 on the
other two. At CC 64 and 80 it read 82% to 92% spoken and 73% to 89% sung, no better for more of the
lower octave. Its mouth was 1.25 at first; offline on one spoken take the recognizer got 69% at 1.25
and 79% at 1.12, which is what it has now. The vocoder's track ran 6 to 12 ms behind the microphone's.

**The Words and Size dials between the characters.** Worked out offline: the vocoder run again over
Clear's two takes from the synth, so the synth's sound is one it made and only the mouth changes.

| Dial | Words, spoken | Words, sung | ESTOI, spoken | ESTOI, sung |
| :--- | ---: | ---: | ---: | ---: |
| Words 100 | 92% | 78% | 0.688 | 0.641 |
| Words 70 | 87% | 73% | 0.524 | 0.544 |
| Words 40 | 20% | 63% | 0.406 | 0.480 |
| Words 0 | 0% | 57% | 0.331 | 0.423 |
| Size -50, the mouth alone | 92% | 78% | 0.627 | 0.566 |
| Size 50, the mouth alone | 82% | 78% | 0.655 | 0.598 |

At Size -50 and 50 the synth also changes octave, which is not in these figures.

**The dials part way, on the synth.** One take of each, speakers silent, every other dial at Clear's:

| Voice | Words, spoken | Words, sung | ESTOI, spoken | ESTOI, sung | Highest peak, dBFS |
| :--- | ---: | ---: | ---: | ---: | ---: |
| Machine 50 | 82% | 94% | 0.629 | 0.557 | -6.2 |
| Strange 30 | 84% | 94% | 0.648 | 0.540 | -6.4 |
| Breath 30 | 84% | 100% | 0.588 | 0.548 | -5.8 |
| Breath 60 | 82% | | 0.509 | | -6.5 |
| Words 70 | 82% | | 0.535 | | -4.3 |
| Choir 40 | 97% | | 0.679 | | -4.0 |
| Size -100 with Machine 60 | 87% | 84% | 0.382 | 0.363 | -5.0 |

**A dial moved as it plays.** Size and Machine dragged together from 0 to -100 and 100 in 3 s, held,
and dragged back, 52 moves in one spoken take. The synth went an octave under and came back. Against
the same take on Clear, the sound above 6 kHz rose at most 2.2 dB on the synth and 2.8 dB on
Vocoder's track while the dials moved, and 4.2 and 3.8 dB while they stood still, so no click was
found. The patch and the undo list were as before at the end. The recognizer read 76% of the words.

**From the voice to the laptop's speakers.** A spoken take replayed, with the room recorded by the
SM7dB on the 722. The lag is the strongest match between tracks:

| | 24-band build | 48-band build |
| :--- | ---: | ---: |
| Vocoder's track behind the microphone's | 10.5 ms | 8.1 ms |
| The room behind Vocoder's track | 70.0 ms | 45.3 ms |
| Sum | 80.5 ms | 53.4 ms |

The second column's take had keys played on the synth during part of it. The output now asks for a
buffer of 128 frames. The way through the 722 is in the room's lag and not in the replayed voice's.

**Speakers into the microphone.** At 69% volume the microphone read -64.8 dBFS while the speakers said
the words and -70.0 in the quiet room. That is about 10 dB under one singer's quietest takes and 30 to
45 under the strong ones. The words were at -26.0 dBFS in the vocoder's track and -73.8 dBFS at the
microphone in the second take, 48 dB down.

Stage's echo canceller can take the words out, and it costs a singer more than it gives. The synth
sings the voice's note, so the canceller reads the voice as its own words. ESTOI, offline, with the
words fed back 45 ms late; the canceller is told that nothing can come back sooner than 35 ms, the
kindest of the three limits tried:

| Words at the microphone, against the vocoder's track | Spoken, left in | Spoken, taken out | Sung, left in | Sung, taken out |
| :--- | ---: | ---: | ---: | ---: |
| None | 0.685 | 0.673 | 0.652 | 0.585 |
| -20 dB | 0.676 | 0.673 | 0.618 | 0.555 |
| -8 dB | 0.658 | 0.669 | 0.465 | 0.477 |
| 0 dB | 0.587 | 0.658 | 0.357 | 0.419 |

On the synth, with no limit and speakers silent, the sung take read 0.477 with the canceller and 0.648
without it. Cancelling wins only with the words some 40 dB louder at the microphone than the laptop
made them, so Vocoder takes the microphone as it is, whatever Echo cancelling says.

## Sound like a recording (2026-12-19)

Vocoder's `sounds_like` brings the speaker's average tone to a recording's. A tone here is the mean level
in 48 bands on the ERB scale over the moments within 22 dB of the loud ones, its own mean taken off. "Off"
is the rms difference of two tones in dB, with the median difference taken off first.

**A tone belongs to a person.** 23 people from VocalSet and GTSinger, half of each one's takes against
the other half: the nearest tone was the same person's all 23 times, 1.3 dB off against 7.7 for the others.

**How much recording it takes.** Stretches of voice from seven people's recordings, against all of that
person's, which held 12 to 27 s of voice. Five seconds read 0.9 to 6.8 dB off, ten 0.4 to 3.8 and fifteen
0.4 to 2.6. A high singing voice is the slowest to settle.

**Offline,** one spoken take over the synth's own sound as recorded:

| Recording | Off, plain | Off, with its tone | Peak, dBFS |
| :--- | ---: | ---: | ---: |
| Plain | | | -5.2 |
| Alto, spoken | 5.2 | 1.8 | -7.4 |
| Tenor, spoken | 6.9 | 3.2 | -6.9 |
| Second alto, spoken | 3.8 | 2.5 | -7.4 |
| Man, sung | 8.3 | 3.3 | -6.6 |
| Woman, sung | 9.7 | 6.9 | -6.8 |

With no recording the output is the same bit for bit as the build before. Over 240 pairs of 16 people the
highest peak was -3.0 dBFS.

**On the synth,** the same take through `replay_voice`, one take each:

| Recording | Off, plain | Off, with its tone | Peak, dBFS | ESTOI | Words right |
| :--- | ---: | ---: | ---: | ---: | ---: |
| Plain | | | -5.0 | 0.643 | 97% |
| Alto, spoken | 5.1 | 1.7 | -7.8 | 0.620 | 89% |
| Tenor, spoken | 6.9 | 3.2 | -5.0 | 0.674 | 79% |
| Second woman, sung | 10.1 | 6.3 | -6.6 | 0.680 | 84% |

The words may lose a little. Whisper read 8 to 18 points fewer on the synth and 13 to 18 fewer offline,
much of it one word said twice, and ESTOI over four speakers offline moved by 0.008 at most on average.

**The throat.** Moving a voice's bands up or down before the gains brings single moments closer where the
two throats differ. The ratio is read from the two averages between 250 and 5500 Hz, smoothed over five
bands, with 3 dB charged for an octave. Over 128 pairs of 16 people that won 1.33 of the 2.07 a perfect
choice would have won, and lost ground in 9%. In the engine, over 240 pairs:

| Speaker to recording | Moved up | Left alone | Moved down |
| :--- | ---: | ---: | ---: |
| Man to woman, 64 | 59% | 34% | 2% |
| Woman to man, 64 | 6% | 31% | 58% |
| Same, 112 | 21% | 54% | 19% |

The closeness of single moments, the 1.33 and the 2.07, is the distance to the nearest of the other
voice's moments by their cepstra, in dB. Between four speakers a limit of 12 dB a band closed as much as no
limit did, and 6 dB less.

## The synth hearing itself, and the swarm (2026-12-19)

Both read from the synth's output on the 722.

**Swarm.** `run_swarm` on keys 48, 55, 60, 64 and 67, sawtooth on all three panels at 8', four legs
of 20 s, seed 7, landing E at -13.7 cents and G at +1.96. Read at the fourth harmonic over the last 7 s.
In the first run the pots moved by CC and left out the pot law and the tuning correction, with the
default 3 cents of movement left at the end. In the second they were planned and streamed at 10 bits,
with none left, so part of the first run's spread is that movement.

| Key | Landing | First run, components | Second run, components |
| :--- | ---: | ---: | ---: |
| 48 | 0 | 3.2 to 7.8 | 1.7 to 4.0 |
| 55 | 1.96 | -7.8 to 9.1 | 3.3 to 6.0 |
| 60 | 0 | 2.1 to 7.8 | 1.7 to 4.0 |
| 64 | -13.7 | -13.7 to 1.7 | -12.0 to -9.7 |
| 67 | 1.96 | -7.9 to 9.8 | 3.6 to 6.0 |

Every note of the second run sits 1.3 to 4.1 cents over its landing, and the 7 s before read the same
within 0.2 cents. With all 147 keys held it peaked at -5.1 dBFS and the level guard did not act.

**Hearing itself.** One key held on CENTER, sawtooth at 8', key 60 sounding MIDI 48. The pitch heard
sets COARSE, and two resonators and the cutoff follow the sound.

| Rule on COARSE | What the pitch did |
| :--- | :--- |
| Follows, smoothed over 250 ms | Came to rest within 3 s and stayed: 43 on key 48, 48 on key 60 |
| Answers the other way, 14 semitones for 9 heard, 3 times a second | Leaps between MIDI 41, 43 and 55 for all 25 s |
| A stepped motion, 0.8 to 7 a second by the pitch heard, pulled back to the middle | Wanders from MIDI 41 to 53 for all 25 s and does not settle |

## Match: the voice's spectrum (2026-12-18)

How closely and how fast the synth can take a moving voice's spectrum, and what Stage's Match mode
does with it (`crates/ps3300-core/src/voice_match.rs`). Scripts were not kept in the repo.

**Speed.** LEFT alone, a sawtooth at 8' on C3, a new random setting every 250 ms, 416 settings over
two takes. Harmonics that moved over 6 dB, in a 30 ms window, so a faster response reads as the
window does:

| Step | Half way to 90% of the way, median |
|---|---|
| A resonator, up or down | 5 to 10 ms |
| The cutoff opening | 10 ms |
| The cutoff closing | 20 ms |

**The model.** At RESONANCE INT 1.0 a panel is a sawtooth through three band-passes subtracted from a
dry path (0.17), then a two-pole low-pass. 28 numbers fitted to the 195 changed settings of one
take, 110 harmonics each, floored at -28 dB: 1.3 dB rms. On the other take's 195: 1.4 dB rms, median
error 0.6 dB. The same model with the band-passes added in phase fits at 2.0 dB.

**CH VOLUME down to silence.** C4 on LEFT, dB against CC 100, read once falling and once rising, 0.1 dB
apart at most from CC 12 up:

| CC | 12 | 16 | 20 | 24 | 28 | 32 | 36 | 40 | 44 | 50 | 56 | 64 | 70 | 80 | 90 |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| dB | -43.9 | -38.9 | -34.1 | -29.7 | -25.7 | -22.2 | -19.0 | -16.2 | -13.7 | -10.6 | -8.0 | -5.3 | -3.8 | -2.0 | -0.8 |

**The score.** The voice and the synth read the same way: a 40 ms Hann window, the power averaged over
one harmonic's spacing at 28 points from 200 Hz to 7 kHz, floored 35 dB under the peak, level
removed, then the rms difference. Voices: one singer's takes, GTSinger and VocalSet, voiced frames only.

| What | Median, dB | 90th percentile, dB |
|---|---|---|
| In the model, 22 takes: the talkbox | 6.4 | 8.8 |
| In the model: the best settings found with no time limit | 2.3 | |
| In the model: Match as it runs | 2.8 | 4.4 |
| On the synth, solved settings played on C3, 26 s: the talkbox's | 6.8 | 9.6 |
| On the synth, the same: Match's | 3.6 | 5.3 |
| On the synth, live through `replay_voice`, C3 held: Talkbox on the patch that was up | 7.8 | 11.2 |
| On the synth, the same takes: Match | 4.6 | 6.5 |
| On the synth, the same takes: Match on C3, G3 and E4 | 5.4 | 7.2 |

The "live" rows are Match as it ships. The "played" ones were taken with the hold and the jump below
at 0.3 and 1; live at those, Match read 4.3 dB on C3 and 5.8 on the chord.

Live, the score is best with the synth read 50 ms after the voice. The talkbox there played a decaying
patch and sounded on 0.32 of the voiced ticks, so the "played" rows are the fair comparison.

**Settings.** A move costs 2 dB per unit and a solved vowel takes over when 2 dB nearer. Against 0.3
and 1 dB over the 22 takes, the resonators moved 0.58 CCs a tick for 1.17 and jumped over 10 CCs
together on 0.014 of ticks for 0.029, for 0.15 dB of error. The vowel table was thinned from 990
solved frames to 96, which cost about 0.2 dB. It holds settings, not recordings. That table was
replaced on 2026-12-31 ([below](#matchs-vowel-table-made-from-vocalset-alone-2026-12-31)); the figures in
this section were read with it.

**A shorter window (2026-12-23).** Match's own reader now takes the envelope through a 22 ms rise and
a 5 ms fall, read twice half a period apart (`EnvelopeWindow::Lopsided`). Every figure above was
taken with Match reading through the 40 ms Hann window, and the score is still read through that
Hann. In the model, over 20 takes, the best delay goes from 27.5 to 17.5 ms and the error there from
3.15 to 3.07 dB. The rows on the synth have not been repeated.

### Match with no key held: the note sung (2026-12-18)

With no key held the panels play the note sung, in unison, and FINE bends them up to 100 cents.

**Offline.** 42 recorded takes through the live reader and Match, no key held. "On pitch" is the note
and its bend within 50 cents of a pitch the voice sang in the last 50 ms. Every setting had a note
on for 98.1% of the pitched ticks, and none opened a volume more than 0.25 s from any pitch.

| Moves once the voice is | for | vibrato window | On pitch | Worst take | Notes a second |
|---|---|---|---|---|---|
| 70 cents away (Sing's Steady, no ornaments) | 80 ms | 200 ms | 94.7% | 76% | 2.5 |
| 70 | 40 ms | 200 ms | 96.1% | 82% | 2.9 |
| 70 | 40 ms | none | 98.2% | 83% | 4.3 |
| 60 | 20 ms | none | 98.9% | 88% | 6.7 |
| **100 (as it ships)** | 40 ms | none | 98.3% | 83% | 3.3 |

**On the synth.** Four singers, 11 s each, through `replay_voice`; pitch of the mic and the synth read
by the same autocorrelation, 46 ms window. With the synth read 50 ms after the voice, 94.1% of frames
stood within 50 cents, 7.6 at the median, and 96.6% with octave misreads set aside. At 0, 30, 70 and
100 ms: 80.0%, 93.0%, 86.1% and 70.4%. Keys taking over from the voice were tested in software, not
on the synth.

### Robot and Chirp (2026-12-18)

Both played on the synth through `replay_voice`, no key held: one mix of a spoken take (at most 16 s)
and three singers (8 s each), each scaled to a -6 dBFS peak. The patch went back after every run.

**Robot against Match, the same mix.** Pitch by autocorrelation, 46 ms window. "Mouth" compares the
cepstral envelopes of voice and synth under 1.8 ms, 250 Hz to 5 kHz, which a shared pitch does not
help: the rms difference in shape, and how well the synth follows its movement (correlation).

| | Pitch still (under 10 cents in 50 ms) | Moving 10 to 100 cents | Mouth, difference | Mouth, followed | Peak |
|---|---|---|---|---|---|
| Match | 26% of frames | 59% | 5.8 dB | 0.53 | -17.0 dBFS |
| Robot, two runs | 71%, 71% | 9%, 10% | 7.0, 7.3 dB | 0.49, 0.49 | -15.2, -16.5 dBFS |

- The beat set for 70 Hz reads 68 Hz in the level above 800 Hz, 0.047 and 0.057 of it against 0.012 at
  the strongest line near there in Match. With AMP MOD off it is gone (0.012).
- Quarter-octave bands gave 0.82 for Match and 0.49 for Robot. The low bands hold single harmonics, so that
  reading pays Match for playing the voice's own pitch. It is not used.

**Chirp's range and sweeps, under a voice.** The strongest peak from 250 Hz to 6 kHz in 23 ms windows
every 5 ms. "One tone" is the share of the power within 90 Hz of that peak.

| | Pitch at 10 / 50 / 90% | Sweep at 50 / 90%, semitones a second | One tone | Peak |
|---|---|---|---|---|
| Scream from -9 dB, mouth over 12 ms | 1214 / 2153 / 2881 Hz | 67 / 196 | 0.81 | -23.8 dBFS |
| **Chirp as it ships**, from -4 dB, over 30 ms | 1196 / 2109 / 2827 Hz | 33 / 190 | 0.90 | -24.6 dBFS |

Nobody has judged either mode by ear yet.

### Weird (2026-12-18)

**How fast the synth follows a knob.** CH-1 VOLUME on LEFT, a saw at 4' on one held note, swung as a
sine between 0.2 and 0.7 at 100 ticks a second, 4 s a run. The swing is the envelope's component at
that rate over its mean, read from the synth input. "Loaded" adds 26 knobs gliding on CENTER and RIGHT,
both switched off.

| Swings a second | 2 | 8 | 16 | 25 | 40 |
|---|---|---|---|---|---|
| Alone | 0.96 | 0.91 | 0.83 | 0.62 | 0.34 |
| Loaded | 0.97 | 0.96 | 0.85 | 0.60 | 0.33 |

So a knob swinging 16 times a second is heard nearly whole and one at 40 about a third, and 26 more moving
knobs do not slow it. Weird's fastest rate is 30 a second.

**Three knobs, the same way (2026-12-22).** LEFT alone, key 72 held at 4', each knob
swung as a sine at 100 ticks a second through `replay_voice` on a quiet take, 4 s read from 0.5 s
after the note starts. Each figure is the swing's component at that rate over the same knob's at 1 a
second, corrected for the analysis window. Volume: sawtooth, 0.2 to 0.7, the level's swing (5 ms RMS).
Cutoff: sawtooth, 0.35 to 0.75, the swing of the spectrum's centre in octaves (8 ms frames, 100 Hz to
15 kHz). COARSE: triangle, 3 semitones either side, the pitch's swing. No run had a late tick.

| Swings a second | 2 | 8 | 16 | 25 | 40 |
|---|---|---|---|---|---|
| CH-1 VOLUME | 0.99 | 0.92 | 0.82 | 0.73 | 0.39 |
| Cutoff | 1.00 | 0.92 | 0.73 | 0.59 | 0.36 |
| COARSE | 0.99 | 0.96 | 0.89 | 0.76 | 0.47 |

COARSE at 1 a second read 2.96 semitones of the 3 sent. So all three knobs are heard nearly whole at 8
swings a second and a third to a half at 40; the cutoff falls off soonest. One run a cell, so no
spread is known. Takes, scripts and figures are in `recordings/strike/`.

**A swoop from one key (2026-12-22).** Chirp's keys fired one swoop each on that
build. One key held from the start of a
`replay_voice` run on a quiet take, one panel sounding at a time. The pitch is the spectrum's peak
in 15 ms frames every 5 ms, from the note's first loud frame, against where it settles. Each run
counted one key press.

| Panel, key | Shape heard | Semitones from rest | Within 0.3 semitones after | Fastest, over 20 ms |
|---|---|---|---|---|
| LEFT, 60 | falls back | starts 4.8 over | 145 ms | 72 semitones a second |
| LEFT, 67 | up and back | 6.4 over at 130 ms | 260 ms | 103 |
| LEFT, 72 | up and back | 6.6 over at 115 ms | 240 ms | 103 |
| LEFT, 79 | rises back | starts 5.7 under | 105 ms | 85 |
| CENTER, 72 | falls back | starts 5.1 over | 185 ms | 58 |

The swoop is heard from the note's first frame: key 60 on LEFT is sent 4.9 semitones over at the
press and reads 4.1 to 4.8 in the first 20 ms. One run each, so no spread is known. A key pressed
by hand while the mode runs is not measured.

A first reading of these takes, since withdrawn, said the first 75 ms of each swoop was lost. It
came from a pitch tracker (the phase of the band from 0.45 to 2.2 times the note) whose first
70 ms read the band's edges; the level in 5 ms frames shows the note at full level within 10 ms.

**Weird on the synth**, through `replay_voice`, the mix of the table above, 43 s, no key held: 32,882
CCs sent, 765 a second, no late tick, 6.1 ms median from the mic's newest sample to the send. "Change" is
the mean difference between spectra 20 ms apart, in 48 bands from 60 Hz to 16 kHz each against the
whole, while it sounds.

| | Change at 50 / 90%, dB | Peak |
|---|---|---|
| MG1 into the pitch up to 0.4 on every panel (first version) | 3.2 / 4.2 | -11.4 dBFS |
| **Weird as it ships**, up to 0.03 on LEFT and CENTER, 0.12 on RIGHT | 3.5 / 5.1 | -13.5 dBFS |
| Match | 2.5 / 5.5 | -17.0 dBFS |

The first version's spectrogram was one wash of noise. In the one that ships the pitch steps and the
sweeps show through, and the loud notes break up. Nobody has judged it by ear. Held keys with no voice are
tested in software only.

## The learned character with timbre, on one held key (2026-12-22)

A character plays level, brightness, buzz and phrase order as well as pitch, with one key held and
no notes sent, which is how Chirp's keys work. The takes here and in the sections after it were made
with an earlier character, learned from recordings that are not published. It is no longer in the
program. The Chirp that ships is written by `scripts/chirp_score.py` and came from no recording.
What those takes say about the synth still holds and stays here. What they said about the earlier
character is left out.

**Reader.** Every 10 ms on a 23 ms Hann window: pitch is the strongest peak from 200 Hz to 6 kHz,
moved to a half or a third when a peak there holds 0.3 of its amplitude and that lower pitch's
next harmonic shows. Brightness is octaves from the pitch to the spectral centre (100 Hz to
12 kHz). Buzz is the share of power not within 4% (at least 65 Hz) of a harmonic. A frame sounds
when it is within 26 dB of the loudest. Syllables split at rests and at pitch steps over
2.5 semitones. (Later the same day brightness and buzz were made to count only what lies from the
pitch up: [the change](#brightness-and-buzz-read-from-the-pitch-up-2026-12-22). Every figure in
the sections before that one is by the rule given here.)

**Knob maps (one 38 s take, `probe.wav`, LEFT, keys 60 and 84 at 4').** Key 84 read 1053 Hz,
key 60 264 Hz.

| Wave form | Key | Brightness at CUTOFF 0.35 / 0.5 / 0.65 / 0.8 |
|---|---|---|
| Triangle | either | 0.07 to 0.11 at any cutoff |
| Sawtooth | 84 | 0.45 / 0.74 / 0.85 / 0.87 |
| Sawtooth | 60 | 0.6 / 0.99 / 1.19 / 1.31 |
| Pulse | 84 | 1.10 / 1.58 / 1.65 / 1.65 |
| Pulse | 60 | 1.29 / 1.74 / 1.94 / 2.04 |

MG1 at knob 0.8 into pitch, key 84: depth 0.1 gives buzz 0.47 to 0.55 and lifts the pitch
0.8 semitone; depth 0.25 gives 0.67 and about 2.5 semitones. On key 60 the same depths give
buzz 0.0 to 0.07, so the buzz map holds near key 84 only.

A take read against what was sent scored 0.043 and 0.035 with notes, 0.041 and 0.037 on a held
key (distance between histograms, 0 the same and 1 disjoint), so the synth plays what the engine
asks. Through the app a held key sent 2202 to 2230 CCs in 1150 ticks with 0 to 2 late, and the
patch read back the same after.

**Brightness and buzz by key and octave (`probe2.wav`, `probe2.py`, same day).** One 53 s take on
LEFT: keys 72, 84 and 96, each at SCALE 16', 8', 4' and 2', with a sawtooth and a pulse at four
cutoffs and a triangle under MG1 (knob 0.8) at three depths, 0.4 s a cell, read 35% to 90% into
each. Key 72 at 16' sounds under the reader's 200 Hz floor and is left out.

Sawtooth brightness at CUTOFF 0.35 / 0.5 / 0.65 / 0.8 (pulse reads about 0.4 to 1.0 higher and is
in `ps3300_core::character`):

| Sounding (st from 1 kHz) | Key 72 | Key 84 | Key 96 |
|---|---|---|---|
| -23.1 | 0.88 / 1.16 / 1.3 / 1.38 | 1.08 / 1.27 / 1.34 / 1.34 | |
| -11.3 | 0.55 / 0.86 / 1.04 / 1.13 | 0.81 / 1.03 / 1.12 / 1.12 | 0.95 / 1.1 / 1.11 / 1.1 |
| 0.8 | 0.15 / 0.54 / 0.75 / 0.86 | 0.47 / 0.76 / 0.86 / 0.87 | 0.65 / 0.84 / 0.86 / 0.85 |
| 12.8 | | 0.13 / 0.44 / 0.56 / 0.57 | 0.33 / 0.54 / 0.56 / 0.56 |
| 24.8 | | | 0.06 / 0.21 / 0.23 / 0.22 |

The filter follows the key and not SCALE: at one sounding pitch a higher key is brighter, and on
one key a higher octave is duller.

Buzz of the triangle at depth 0.1 / 0.25 / 0.5, the same on every key that reached the pitch:

| Sounding (st) | Buzz |
|---|---|
| -23.1 | 0.0 / 0.02 / 0.63 |
| -11.3 | 0.14 / 0.25 / 0.31 |
| 0.8 | 0.46 / 0.67 / 0.23 |
| 12.8 | 0.63 / 0.77 / 0.72 |
| 24.8 | 0.80 / 0.75 / 0.73 |

Depth 0.1 lifted the read pitch 0.7 to 0.8 semitone at four of the five pitches (-1.5 at 12.8).
At 0.25 and 0.5 the reader's pitch jumped by 4 to 26 semitones at most pitches, so those buzz
figures are of a sound with no steady pitch, and the engine uses them only where they still rise
with depth. The voice's brightness maps (`SAWTOOTH`, `PULSE` in `ps3300_core::character`) are these
tables; they replace the two-pitch map above. The buzz table was read from 100 Hz up. The voice used
it until each wave form got rows read from the pitch up ("Buzz by wave form" below).

**The held key steered calm (2026-12-22).** Two 12 s takes of the earlier character
on the synth, through `replay_voice` on a silent file with key 84 held, Sloppy off. With the keys
steering, a held key asked for energy 0.25 on that build, and the take sounded 0.63 of the time.
With nothing steering it sounded 0.83. Each is one take, so the two are two performances and not two
averages. The engine's counts over 60 seeds, with nothing sent to the synth, read 0.659 and 0.767,
so the steer accounts for about half of the takes' gap.

From the next build a held key asks for 0.5, where the draw leans on nothing (`CHARACTER_HELD` in
`ps3300_core::policy`, `ENERGY_AS_LEARNED` and `near` in `ps3300_core::character`). On the synth, on
that build, a held key sounded on 0.76 to 0.79 of the frames and nothing steering on 0.72 to 0.74,
three takes each. One take is one performance: compare it with what the engine sends on the same
seed, or average several performances (the performance is picked by Sloppy's seed and the count of
presses, so another seed or a later press plays another one).

**A second character, from one bird recording (same day, same build).** `learn_character` on
`recordings/grammar/birds/bird-song.wav` gave 29 syllables in 7 classes. Key 84 held, 12 s takes,
the same reader.

| | Sounding | Syllables (median length) | Pitch Hz, 10th / median / 90th | Brightness, median | Buzz, median |
|---|---|---|---|---|---|
| The recording, 4.6 s | 0.35 | 29 (50 ms) | 2068 / 2525 / 2865 | 0.00 | 0.12 |
| Sloppy off, nothing steering (`chk_bird_84_improv_151650`) | 0.38 | 55 (70 ms) | 2086 / 2514 / 2777 | 0.06 | 0.14 |
| Sloppy 41%, nothing steering (`chk_bird_84_improv_151917`) | 0.37 | 58 (60 ms) | 2080 / 2508 / 2789 | 0.06 | 0.12 |
| Sloppy off, a held key at energy 0.25 (`chk_bird_84_improv_151903`) | 0.16 | 36 (50 ms) | 2004 / 2197 / 2686 | 0.07 | 0.43 |
| Sloppy 41%, a held key at energy 0.25 (`chk_bird_84_improv_151610`) | 0.16 | 35 (50 ms) | 2021 / 2194 / 2657 | 0.07 | 0.41 |

With nothing steering the synth reads within 0.03 of the recording's share sounding, 17 Hz of its
median pitch and 0.02 of its buzz, with Sloppy on or off. The calm steer took the share sounding
to 0.16 and the buzz to 0.41 and 0.43. The buzz went the wrong way: a calm steer leans to the
less buzzy syllables. It is not explained. Peaks were -33.7 to -35.8 dBFS, so with a sixth of the frames sounding the
reader may be taking its buzz from noise. Three more bird recordings
were read and left out: `bird-call.wav` and `bird-chirping.wav` have pitch medians of 3993 and
4321 Hz, above the 3136 Hz that SCALE and COARSE reach on key 84 (19.8 semitones over 1 kHz; a
higher key transposes the whole performance and does not widen it), and `bird-songs.wav` is
several birds over ambience, which the reader takes as sounding all the time. `learn_character`
does not yet say when a recording sits outside that reach.

## A home key for each character (2026-12-22)

Nothing here was played on the synth for this. The figures are worked out from the voice's knob
tables (`ps3300_core::character`) and each character's own syllables.

SCALE and COARSE give a pitch from -30.2 to 19.8 semitones from 1 kHz on key 84: four octaves of
SCALE and 7 semitones of COARSE either way, 50 semitones. The held key moves that reach with it,
and the performance too, so on any key the same part of a character falls outside. A buzzing frame
asks COARSE for less than its pitch, to take back what the modulation adds.

A character loads with a home key: of the keyboard's keys, 48 to 96, the one with the lowest
mean miss, and of several that miss the same, the one nearest 84. It sounds as written or recorded
there and every other key transposes it from there. A frame is missed when the pitch the knobs give
is not the pitch asked.

| Character | Syllables | Pitch it holds, semitones from 1 kHz | Home key | On key 84: mean miss / frames over 2 off / furthest | On its home key |
|---|---|---|---|---|---|
| Chirp, built in | 154 | -19.4 to 25.2 | 90 | 0.149 / 2.8% / 5.4 | 0 / 0% / 0 |
| A bird, learned from one recording | 29 | 11.1 to 26.7 | 91 | 0.048 / 0.6% / 6.1 | 0 / 0% / 0 |

Takes on the synth show the top of the reach. Three takes of an earlier character on key 84, which
asked for whistles up to 31 semitones, have 0.4% to 0.5% of their frames more than half a semitone
over 19.8, and the 99th percentile of each is 19.5: the synth held the top where the knobs end. A
take on key 96 has 30.8% of its frames over 19.8 and reaches 31.0 (the reader's own top, 6 kHz), so
the oscillator does go there on a higher key.

## Brightness and buzz read from the pitch up (2026-12-22)

Nothing here was played on the synth. The reader (`ps3300_audio::syllables`) counted brightness and
buzz over everything from 100 Hz to 12 kHz, so power under the tone pulled a frame's centre down
and stood in its buzz. The character's voice can play neither. Both now count only the bins at or
over the pitch less 4% of it, or less 65 Hz where 4% is less. Pitch, level, rests and the cut into
syllables are read as before. A 1 kHz tone over a 300 Hz line at 0.9 of it read brightness -0.545
and buzz 0.450, and now reads within 0.05 and 0.02 of zero.

What the rule costs: modulation also puts real lines under the pitch, and those are no longer
counted. A character learned before this change keeps its old readings until it is learned again.
A take and a recording have to be read by one rule to be compared.

## The modulation capped by the pitch (2026-12-22)

Nothing here was played on the synth. The voice makes buzz with MG1 at 265 Hz into the pitch. That
puts lines 265 Hz apart on both sides of the tone, and once they stand as tall as the tone the
reader takes one of them for the pitch: in `probe2.wav` the pitch read jumped by 4 to 26 semitones
at most of the deeper cells. How tall they stand goes with the index, which for MG1's triangle is
4.682e-4 x half the swing in cents x the pitch / MG1's rate. In a model fitted to the two probe
takes, the lowest index at which a deepest kept step still held its pitch was 1.15.

`depth_for` now stops at the deepest step at or under that index, on the CC that is sent:

| Pitch, Hz | under 650 | 659 | 1000 | 1500 | 2000 | 3000 | 4000 |
|---|---|---|---|---|---|---|---|
| SG MODULATION at most, CC | 13 | 25 | 16 | 10 | 7 | 5 | 4 |

Under 650 Hz the index does not say where the pitch goes. In the model it went between CC 15 and 20
from 470 to 630 Hz, and one step, 13, stands for everything below. Lower down that is cautious: the
model held CC 20 at 440 Hz and the probe CC 32 at 260 Hz. Where a pitch asked lies over the reach
of the knobs, the depth is what the pitch that does sound can take.

Over the 3712 frames of the earlier character the model puts the share whose pitch is kept at 0.97,
where it was 0.73 without the cap. The cap lowers 23 of the bird's 161 frames. Less modulation adds
less to the pitch, so COARSE has less to take back out, and a buzzing frame at the bottom of the
range no longer runs off the end of the knobs.

## The wave form that leaves the fewest frames out (2026-12-22)

Worked out from the voice's knob tables, not played. A wave form reaches a span of brightness that
depends on the key and the pitch: 0.07 to 0.11 for a triangle, and between the ends of its CUTOFF
row for a sawtooth or a pulse. The voice used to take a syllable's wave form from its median
brightness. It now counts, for each of the three, the frames over 0.1 outside that span at the
pitch they sound at, and takes the lowest. Where the old choice is as good as any it stays. A
triangle counts with the brightness its modulation adds: 0.05 octaves at 523 Hz and 0.11 at 1 kHz
with CC 13.

| Frames missed by over 0.1, each on its own home key | By the median | Fewest out |
|---|---|---|
| Chirp, of 1274 | 544 | 473 |
| Bird, of 161 | 108 | 107 |

The tables are thin at the top: over 12.8 semitones nothing was read on key 84, so its last row
stands there, while key 96 has a row at 24.8, and it is darker.

## The wave form's own level taken out (2026-12-22)

At one setting of the mixer the three wave forms are not equally loud. Read from the cells of
`probe2.wav`, each against the triangle of its own key and SCALE with the modulation at depth 0.1:

| dB over the triangle, 48 cells each | Median | Lowest | Highest |
|---|---|---|---|
| Sawtooth | +3.52 | +1.19 | +4.21 |
| Pulse | +0.23 | -7.86 | +1.42 |

The pulse loses most high up with CUTOFF low (-7.86 at 24.8 semitones on key 96, CUTOFF 0.35). The
triangle itself stays within 1.84 dB over the keys and pitches read, and is the level the others
are brought to. The voice now takes the difference, by key, pitch and CUTOFF, off the level before
the mixer law, so an asked level reads within 0.5 dB of itself on all three wave forms by these
tables. That holds from the law's floor to the knob's top, 0.70. A dull pulse high up can ask for
more than that and comes out short. Sawtooth syllables are about 3.5 dB quieter than they were.
It has not been played with the voice yet.

## The next syllable weighed by how it joins the last (2026-12-22)

These are the engine's own counts, with nothing sent to the synth. An improvisation drew each
syllable evenly from its kind, whatever pitch the last one ended on, and so it leapt about a good
deal. It now weighs each candidate by e^(-jump / 9 semitones), and by 3 times as much
when it begins within a semitone of where the syllable before last ended. One that would run into
the last, with no rest and a jump of 2.5 semitones or less, weighs the mean of the others, so
syllables melt into one about as often as an even draw has them do. Which kind follows which is
still the learned order.

Read from 60 performances of 30 s, seeds 0 to 59, as the mean of the seeds, for the character
learned from one bird recording, 29 syllables:

| | Drawn evenly | Weighed |
|---|---|---|
| Median jump, semitones | 4.45 | 4.33 |
| Joins that go back | 0.126 | 0.243 |
| Joins that run in, as learned | 0.368 | 0.372 |
| Joins that run in, Sloppy at its most | 0.368 | 0.371 |
| Joins that run in, energy 0 | 0.331 | 0.336 |
| Joins that run in, energy 1 | 0.121 | 0.122 |

A join that goes back is counted round a syllable of 1 or 2 frames. Sloppy at its most is a stray of
0.4: it moves a syllable after it was weighed, so the span that weighs the mean grows by 4 semitones
times the stray.

A kind of over 128 syllables is weighed a part at a time. The part was taken from the count of
syllables, and two kinds of 300 that took turns showed 300 of their 600 for ever. It now comes from
the state of the draws, and all 600 come up.

A recital keeps the character's own order and is not weighed. The lift does not enter the weights, so it
never changes which syllable comes. The stray does only through that span.

## Buzz by wave form (2026-12-22)

Worked out from recordings already made and a model of the tone, with nothing new played. The voice
had one table of buzz, read off a triangle and from 100 Hz up, and used it for all three wave forms.
A character's own buzz is read from the pitch up. So the table and the character were on two scales,
and a sawtooth and a pulse buzz more than a triangle at one depth, because MG1 puts lines round every
overtone. In a 56.5 s take on key 88, the earlier character playing its phrases in order, triangles
asked for 0.21 read 0.13 and pulses asked for 0.39 read 0.61. So each wave form has rows of its
own (`TRIANGLE_BUZZ`, `SAWTOOTH_BUZZ`, `PULSE_BUZZ`), as buzz against the modulation index.

The steps under CC 13 were never probed, and no probe has a pulse under MG1. They come from the model
fitted to the probe takes, read by the same reader. Where a probe cell kept its pitch the model is
within 0.03 of it. The check that owes the model nothing is that take: 866 frames with modulation
could be lined up with what was sent. The table's buzz against the buzz read, off by, on the mean:

| | Old table | New rows |
|---|---|---|
| Triangle | 0.111 | 0.060 |
| Sawtooth | 0.074 | 0.059 |
| Pulse | 0.169 | 0.071 |
| All 866 | 0.125 | 0.064 |

Modulation also brightens a triangle, 0.08 to 0.20 on key 84 at 1 kHz with CC 13, and the choice of
wave form now counts it (`TRIANGLE_LIFT`).

The model that made the rows cannot confirm them. A new take on the synth has to, first with a pulse
at CC 3 to 13. Of the bird's 161 frames 25 ask for more buzz than the cap leaves.

## How fast the synth follows a message (2026-12-22)

Three kinds of reading: what the link is, how soon and how sharply ten controls answer one
message, and whether messages are lost at the rate the app sends today. All of it went through
the running app (a trajectory by `play_trajectory`, the take by `capture_last` at 192 kHz), so
the app's 10 ms tick and its 35 messages a tick are part of every figure.

**The link.** macOS lists the synth as a USB 1.1 device at full speed, 12 Mb/s (vendor 0x0944,
product 0x0151), on the class driver. CoreMIDI shows two ports, MIDI IN and MIDI OUT on the
first and KBD/KNOB and SOUND on the second, every endpoint MIDI 1.0. There is no MIDI 2.0
endpoint. The device inquiry answers `F0 7E 00 06 02 42 6E 01 01 00 03 00 01 00 F7`, firmware
3.0.1.0.

**Step response.** LEFT alone holds key 84 at 4' sawtooth, the filter open, the envelope flat.
Each control steps between two values eight times, 250 ms apart, four each way, each step two
keyframes at one time so that it leaves as one message (take `steps_173554`). The reader takes
the level in a band or the pitch of the fundamental from analytic signals and times each step's
10%, 50% and 90% points. "After the plan" is the step's half point against its planned time, with
the take's first note-on as the clock. A note leaves at its own time and a CC on the next 10 ms
tick, so that column holds this take's wait for the tick, the same for every row: only the
differences between rows are the synth's. The reader's own floor is 1.6 ms of rise on pitch and
about 1 ms on level.

| Control | Sent as | Step heard | After the plan, ms | 10 to 90%, ms |
|---|---|---|---|---|
| FINE | CC 34, 64 and 102 | 58.5 cents | 0.4 to 4.6 (median 2.7) | 1.6 to 1.8 |
| COARSE | CC 35, 64 and 82 | 194.5 cents | 2.8 to 7.3 (median 5.5) | 1.6 to 1.8 |
| TEMPERAMENT pot C | 41h dump | 57.7 cents | 16.4 to 19.3 (median 17.7) | 1.7 to 1.8 |
| SCALE, 4' to 2' | CC 90, 127 to 85 | 59 dB out of the 4' band | 3.4 to 4.0 | 1.1 to 1.2 |
| Mixer channel volume | CC 22, 64 and 32 | 16.8 dB | 3.3 to 8.8 (median 5.7) | 4.9 to 5.4 |
| CUTOFF opening, 0.3 to 0.8 | CC 39, 38 to 102 | 9.5 dB over 3 kHz | 3.3 to 4.3 | 2.2 to 2.9 |
| CUTOFF closing, 0.8 to 0.3 | CC 39, 102 to 38 | 9.5 dB over 3 kHz | 14.5 to 17.4 | 20.3 to 21.9 |
| Resonator 1 down, 0.7 to 0.3 | CC 51, 89 to 38 | 5.4 dB at 1.7 to 2.7 kHz | 3.9 to 4.5 | 1.9 to 2.0 |
| Resonator 1 up, 0.3 to 0.7 | CC 51, 38 to 89 | 5.4 dB at 1.7 to 2.7 kHz | 10.5 to 14.0 | 5.3 to 6.1 |
| WAVE FORM, triangle to sawtooth | CC 88, 25 to 0 | 13.0 dB over 3 kHz | 0.3 to 3.5 | 0.5 to 1.3 |
| WAVE FORM, sawtooth to triangle | CC 88, 0 to 25 | 13.0 dB over 3 kHz | 14.5 to 17.2 | 10.7 to 11.5 |
| MG1 pitch depth off, 0.1 to 0 | CC 36, 13 to 0, MG1 at 261.5 Hz | 53.8 dB of wobble | 2.9 to 14.4 | 2.6 to 4.7 |
| EM SUSTAIN on a held note | CC 47, 127 and 64, DECAY 0 | none seen | | |

The latency's standard deviation over the eight steps is 1.41 ms for FINE, 1.27 for COARSE, 0.97
for the pot and 1.43 for the mixer.

- Pitch is not smoothed. FINE, COARSE, the pot and SCALE land at the reader's floor, so each
  pitch message is a hard step.
- The mixer smooths over about 5 ms, the same both ways.
- The filter and the resonator read like a smoothed voltage seen through a fixed band: at once
  when the audible part of the move comes at its start (the filter opening, the resonator
  leaving the band), 10 to 17 ms late when it comes at its end. A large move takes roughly 15
  to 35 ms to finish. This is not a slew law; that needs a reader that tracks the cutoff or the
  resonant peak itself.
- A dump is heard 12 to 15 ms later than a pitch CC in the same take, and more steadily. Under
  this unit's pot law table a pot always leaves by dump.
- A held note did not follow EM SUSTAIN: in two takes with DECAY at 0, sixteen steps, one step
  in each showed 0.1 dB. Set before the note, 0.5 is 5.9 dB down
  ([Envelope](#envelope-cal_reso_envpy-cal_suspy)). Whether the next note takes the new value
  was not tried.
- WAVE FORM is one-sided: to sawtooth at once, to triangle 15 ms late over 11 ms. Not explained.
- Not read cleanly: SCALE from 2' back to 4' and MG1 depth coming on, both rises of over 50 dB
  from the reader's floor.
- Two note-ons planned 26.1000 s apart came 26.1013, 26.0998 and 26.0992 s apart in three takes.

**Against a note-on.** Two earlier takes (`steps_173012`, `steps_173334`) asked each step as a
10 ms ramp. A tick inside the ramp sent two messages, so their rise times read long (COARSE
12.6 ms in the second) and they are not in the table. They do give the wait away: the ramp is
linear, so the in-between value says when the first message left, and its jump says when it was
heard. On the note-on's clock, per step:

| | First take: heard after its send, ms | Second take |
|---|---|---|
| COARSE, a CC | -2.9 (-4.1 to -0.5) | -3.6 (-5.5 to -0.2) |
| FINE, a CC | -7.2 (-8.1 to -3.1) | -3.2 (-6.5 to -2.1) |
| TEMPERAMENT pot, a dump | +8.5 (7.1 to 10.3) | +9.8 (9.2 to 12.5) |

A pitch CC is heard 3 to 7 ms sooner than a note-on sent at the same instant would be, and a
dump 8.5 to 9.8 ms later. Note-on to audio measured 8.2 ms on 2026-12-09
([hardware spikes](#phase-0-hardware-spikes-2026-12-09)), the audio input's delay included, so
a CC is acted on within a few milliseconds of leaving the computer. It also puts the wait in
the table's take at about 8 ms: taking that off, SCALE and the filter's opening are heard about
4 ms sooner than a note-on, the mixer's half point about 2 ms sooner, the dump about 10 ms later.
FINE and COARSE differ from each other by 0.4 to 4.3 ms from take to take, which is not explained.

In those two takes two pot dumps asked 10 ms apart were acknowledged 47.9 to 63.8 ms apart
(16 pairs): a pot that follows the live patch gets a dump at most every 50 ms
(`POT_FOLLOW_EVERY`), which is the app's limit and not the synth's.

**Message rate.** LEFT holds key 84 and its FINE toggles 0 and +60 cents every 20 ms, one CC a
toggle, so every message shows in the pitch. CENTER and RIGHT are off in the mixer and carry the
load (take `rate_173815`).

| | FINE messages | Pitch flips heard | Gap between flips, ms: median (5th to 95th) | Flip against its plan, sd ms | Over 10 ms off |
|---|---|---|---|---|---|
| FINE alone | 100 | 100 | 19.89 (16.41 to 23.91) | 1.53 | 0 |
| FINE while 23 controls of CENTER each move one CC step a tick | 254 | 255 | 20.18 (16.77 to 22.92) | 1.45 | 0 |

The load is 2,300 CCs a second as planned; the app has no count of what it sent. Straight after
it 23 controls of CENTER, 23 of RIGHT and 19 pots jumped at least 40% of their range, 46 CCs and
a dump over two ticks, and the edit buffer read back from the synth had 65 of 65 on target. So
the synth follows the app's present budget with no message lost and no added delay. Where the
synth itself gives out was not found: that needs a sender not held to 35 messages a tick. While
CENTER's 7 pots glided, the log shows a dump acknowledged only at each turn of the glide, 8 in
5 s, where one every 50 ms was expected; not explained, and the pots read back on target.

**Ticks.** 24 minutes after the app started, with the machine busy compiling, 30.0% of 142,906
ticks were under 1 ms late, 32.2% 1 to 2 ms, 37.7% 2 to 5 ms, 138 over 5 ms, the worst 19.4 ms,
18 skipped.

## A control change every millisecond (2026-12-22)

`play_midi_file` with `channel_routing` sends each control change in a file at its own
millisecond, not on the 10 ms tick, inside 35 CCs per 10 ms. That made 1 ms control testable with
no new build. Each figure is from one take. This section answers three things
[the one above](#how-fast-the-synth-follows-a-message-2026-12-22) left open: SUSTAIN at the next
note, the pots' dumps during a glide, and what the filter, resonator and mixer smooth.

**FINE toggled between CC 64 and 102** (take `rate1k_181519`). LEFT held key 84 at 2' sawtooth,
2089.2 Hz, read once a cycle, 0.48 ms:

| Asked every | Sent | Flips heard | Depth, cents | Between flips, ms: median (5th to 95th) |
|---|---|---|---|---|
| 20 ms | 24 | 24 | 59.3 | 19.92 (17.26 to 23.05) |
| 10 ms | 50 | 50 | 59.3 | 10.03 (6.68 to 13.89) |
| 5 ms | 100 | 100 | 59.2 | 5.11 (1.43 to 7.41) |
| 3 ms | 166 | 134 | 59.3 | 3.25 (1.86 to 9.07) |
| 2 ms | 250 | 184 | 59.2 | 1.91 (0.99 to 6.20) |
| 1 ms | 500 | 342 | 59.0 | 0.95 (0.47 to 4.64) |

- The pitch follows a CC inside 1 ms at full depth. Moves closer than 5 ms are sometimes not
  heard, and where they are lost is not known: the app, CoreMIDI, the USB link or the synth. The
  same file through the same worker into a fake synth, with every message logged, sent 166 of 166,
  248 to 250 of 250 and 494 to 500 of 500 in two runs. But the app that played the synth counted
  4,347 deadline wakes in the take, and those logged runs 4,717 and 4,807. Two toggles served by
  one wake cancel and send nothing, so the app may have lost many of them itself. A log of what
  the app sends decides it.
- FINE walked one CC step a millisecond keeps its curve: each step lands within sd 0.85 to 1.17 ms
  of its time, and the biggest jump between two cycles was 4.3 steps.
- Alternating CC 64 and 65 in 1 ms slots gives a mean pitch between the two: 0.227, 0.498 and
  0.894 of the step with a quarter, half and three quarters of the slots on 65. The oscillator's
  drift puts about 0.1 of a step of doubt on each.

**The filter, a resonator and the mixer** (take `filt1k_181933`). LEFT, key 84, 4' sawtooth:

- Resonator 1 is a one-pole smoother of 6.3 ms (bootstrap 6.0 to 6.9), half power at 25 Hz. The
  jump one way and the slow return above are that one pole seen through a curved reading.
- CUTOFF smooths over about 4 ms, half power near 39 Hz. Its single steps do not fit one pole, so
  the shape is not settled. Toggled every 40, 20, 10, 5 and 3 ms its swing is 100, 85, 62, 45 and
  39% of the slowest.
- The mixer volume is a delay with no pole, each move within 0.3 to 0.7 ms of its time, where the
  step response above read a rise of about 5 ms. The two are not reconciled.
- Mixer flips heard: 14 of 14 at 40 ms, 30 of 30 at 20 ms, 34 of 60 at 10 ms, 116 of 120 at 5 ms
  and 114 of 200 at 3 ms. The loss at 10 ms was one stretch and is not explained.

**SUSTAIN and the pots** (take `probe2_180054`):

- EM SUSTAIN acts on the next note: 0.5, 1.0 and 0.5 set before three notes read -6.0, 0.0 and
  -6.0 dB. A held note's level is moved with the mixer volume.
- A pot gliding 120 cents in 1.27 s moves in jumps 49.7 to 50.2 ms apart, 8.5 to 11.1 cents behind
  its plan at the most, and the same with 23 controls of CENTER moving at once. The log shows 107
  dumps acknowledged for about 108 sent, so the missing acknowledgements above stay unexplained.

## How well a recording keeps a character's order (2026-12-22)

A distance between histograms could not tell a performance drawn from a learned
order from random movement. This one reads the order itself. It
is `learn_character` with `fit` (`ps3300_core::learned::fit`). Nothing was played for it: it reads
takes of the synth already made, under the order of the
[earlier character](#the-learned-character-with-timbre-on-one-held-key-2026-12-22).

**Measure.** A recording is read and cut into syllables as `learn_character` reads its `files`,
and each syllable is classed by length, shape and register, phrase by phrase. Under a character's
order a syllable takes minus log2 of the chance of its class after the two classes before it, in
bits. The figure is the mean over the syllables, and lower is a likelier order; a guess among the
48 class codes is 5.6 bits. The contexts are the ones a performance is drawn from: the two classes
before when that pair was seen 3 times or more, the one before on the same terms, and none. A
class that never followed a context still has a chance (Witten-Bell smoothing): a context seen n
times with t different followers gives a class its count plus t times its chance under the next
shorter context, over n + t. The empty context has none shorter, and there that chance is 1 in 49
for each of the 48 codes and the phrase end. Where a phrase ends is taken as given: a class's
chance is divided by 1 less the phrase end's. The known share is the share of syllables whose
class the character holds.

**Two baselines.** Each is 1000 shuffles on seed 0 (SplitMix64, Fisher-Yates), made inside each
recording and read the same way. The gap is the shuffles' mean less the recorded order's bits,
given in bits and in the shuffles' standard deviations (SD), with how many of the 1000 read as few
bits as the recorded order ("as low").

- Syllables shuffled: each recording's classes are moved among its own syllables, with the phrase
  lengths kept.
- Sounds shuffled: a sound is a run of syllables with no rest between them, which the reader cut
  apart at pitch steps. Whole sounds are moved among the recording's places for a sound. The
  number of sounds in each phrase and the order of the syllables inside each sound are kept.

The second is there because nearly every syllable is a piece of a longer sound. The pieces of a sweep
follow one another in an order the character's order predicts, whatever made the sweep, and a shuffle
of syllables takes that away. A shuffle of sounds leaves it in, so a gap to it is an order between
sounds.

A character's own sources read lower than new recordings do, because their order was counted into it.
Score recordings it was not learned from.

**Takes of the synth against the earlier character.** Nine takes of 12.5 s each, and three of that
character as the app replayed them, 12.0 s each.

| Take | Made from | Syllables | Sounds | Bits | Syllables shuffled, mean (SD) | Gap, bits | Gap, SD | As low | Sounds shuffled, mean (SD) | Gap, bits | Gap, SD | As low |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| `held_seed1` | Learned order, one held key, seed 1 | 238 | 5 | 4.079 | 4.356 (0.079) | 0.276 | 3.49 | 1 | 4.062 (0.010) | -0.017 | -1.81 | 964 |
| `held_seed2` | Learned order, one held key, seed 2 | 310 | 8 | 3.789 | 3.971 (0.066) | 0.181 | 2.74 | 1 | 3.805 (0.015) | 0.016 | 1.03 | 155 |
| `g2_seed1` | Learned order, notes sent, seed 1 | 237 | 5 | 4.071 | 4.345 (0.076) | 0.274 | 3.60 | 0 | 4.055 (0.011) | -0.017 | -1.48 | 926 |
| `g2_seed2` | Learned order, notes sent, seed 2 | 304 | 7 | 3.420 | 3.806 (0.067) | 0.386 | 5.74 | 0 | 3.412 (0.009) | -0.008 | -0.93 | 816 |
| `g2_random1` | Random movement, notes sent | 114 | 11 | 4.384 | 4.896 (0.118) | 0.512 | 4.34 | 0 | 4.401 (0.052) | 0.017 | 0.33 | 350 |
| `random_1` | Random movement of the pitch alone | 92 | 7 | 3.914 | 3.864 (0.129) | -0.050 | -0.39 | 664 | 3.836 (0.047) | -0.078 | -1.66 | 964 |
| `random_2` | Random movement of the pitch alone | 115 | 9 | 3.146 | 3.063 (0.091) | -0.083 | -0.91 | 818 | 3.120 (0.047) | -0.025 | -0.53 | 705 |
| `model_1` | An earlier model of the pitch alone | 142 | 5 | 4.298 | 4.798 (0.105) | 0.500 | 4.74 | 0 | 4.304 (0.021) | 0.006 | 0.29 | 452 |
| `model_2` | An earlier model of the pitch alone | 144 | 14 | 4.321 | 4.709 (0.110) | 0.388 | 3.53 | 1 | 4.334 (0.043) | 0.013 | 0.31 | 374 |
| The take on key 84 | The character through the app | 256 | 17 | 2.831 | 3.254 (0.066) | 0.423 | 6.44 | 0 | 2.903 (0.024) | 0.071 | 2.96 | 1 |
| The take on key 72 | The character through the app | 272 | 16 | 2.689 | 2.906 (0.057) | 0.217 | 3.79 | 0 | 2.708 (0.020) | 0.019 | 0.95 | 181 |
| The take on key 96 | The character through the app | 289 | 23 | 2.886 | 3.206 (0.061) | 0.320 | 5.22 | 0 | 2.951 (0.024) | 0.065 | 2.65 | 6 |

The known share is 0.987 to 1 on every take. Scored together, each take shuffled inside itself:

| Takes scored together | Syllables | Sounds | Bits | Syllables shuffled: gap, bits | Gap, SD | As low | Sounds shuffled: gap, bits | Gap, SD | As low |
|---|---|---|---|---|---|---|---|---|---|
| Learned order, one held key (2) | 548 | 13 | 3.915 | 0.222 | 4.38 | 0 | 0.001 | 0.08 | 486 |
| Learned order, notes sent (2) | 541 | 12 | 3.705 | 0.340 | 6.65 | 0 | -0.012 | -1.74 | 961 |
| Learned order, all four | 1089 | 25 | 3.811 | 0.279 | 7.58 | 0 | -0.005 | -0.84 | 790 |
| Random movement of the pitch alone (2) | 207 | 16 | 3.487 | -0.073 | -0.97 | 836 | -0.049 | -1.39 | 909 |
| Random movement, all three | 321 | 27 | 3.806 | 0.136 | 2.05 | 22 | -0.025 | -0.86 | 800 |
| The earlier model of the pitch alone (2) | 286 | 19 | 4.309 | 0.448 | 5.72 | 0 | 0.009 | 0.37 | 348 |
| The character through the app (3) | 817 | 56 | 2.803 | 0.317 | 8.88 | 0 | 0.052 | 3.97 | 0 |

**On paper.** The track each take was made from, before the synth and the reader, rebuilt from the
scripts' model and seeds. Seed 1 (`g2_seed1`, `held_seed1`) is 145 syllables in 3 sounds, one to a
phrase: 12.6 SD under its syllable shuffles, and no order of sounds to judge. Seed 2 is 188
syllables in 8 sounds: 9.7 SD, and 2.7 SD under its sound shuffles (0.074 bits, 12 of 1000 as
low). The random track of `g2_random1` is 20 syllables in 10 sounds: 0.15 and 0.36 SD. The reader
cut the takes into more syllables than were sent: 237 and 238 for the 145, 304 and 310 for the
188, 114 for the 20. Then seeds 1 to 20 of each kind at three lengths:

| On paper, 20 seeds | Syllables | Sounds | Syllables shuffled: gap, SD (least / mean / most) | At 3 or more | Sounds shuffled: gap, SD | At 3 or more |
|---|---|---|---|---|---|---|
| Learned order, 10 s | 82 to 188 | 3 to 14 | 8.7 / 11.2 / 14.1 | 20 of 20 | 1.4 / 2.9 / 5.2 | 6 of 19 |
| Random gestures, 10 s | 15 to 25 | 7 to 16 | -1.6 / -0.2 / 1.4 | 0 of 20 | -1.3 / -0.1 / 1.6 | 0 of 20 |
| Learned order, 30 s | 329 to 470 | 22 to 45 | 17.2 / 20.7 / 23.4 | 20 of 20 | 4.3 / 6.1 / 8.2 | 20 of 20 |
| Random gestures, 30 s | 58 to 72 | 23 to 42 | -1.1 / 0.2 / 3.3 | 1 of 20 | -1.2 / -0.1 / 1.0 | 0 of 20 |
| Learned order, 60 s | 728 to 924 | 46 to 78 | 25.8 / 29.2 / 32.0 | 20 of 20 | 6.3 / 8.5 / 12.3 | 20 of 20 |
| Random gestures, 60 s | 120 to 134 | 56 to 75 | -1.7 / 0.2 / 2.5 | 0 of 20 | -1.3 / 0.1 / 2.7 | 0 of 20 |

Seed 1 at 10 s has one sound to a phrase, so no other order of sounds, and is not counted there.
Of the random gestures, none reached 2 SD under its sound shuffles at 10 s or 30 s and 2 of 20 did
at 60 s.

**What it shows.**

- The takes made from the learned order do not read differently from the takes made at random in
  any way this measure can put down to the order. Against syllable shuffles the four learned-order
  takes read 2.7 to 5.7 SD under, 7.6 together. So do one random take (`g2_random1`, 4.3) and both
  takes of the pitch-only model (3.5 and 4.7), while the two takes of random pitch read
  level. That gap follows how the reader cuts a sweep: `g2_random1` was 20 syllables in 10 sounds
  on paper and read as 114 syllables in 11 sounds.
- Against sound shuffles all nine takes read level, from 1.8 SD over to 1.0 under, and the four
  learned-order takes together read 0.8 over. Those four hold 5 to 8 sounds each and 25 between
  them, from performances of 3 and 8 sounds on paper: too few to carry an order between sounds
  either way.
- The character through the app does show it. The three takes hold 16 to 23 sounds and read 3.0, 1.0 and
  2.7 SD under their sound shuffles; together, 56 sounds, 4.0 SD and no shuffle of 1000 as low.
- On paper the sound shuffles tell the two kinds apart once there are enough sounds. At 30 s
  every learned-order performance read 4.3 SD or more and no random one reached 2. At 10 s, 6 of
  19 learned-order performances reached 3.

**What it does not show.**

- Anything of timbre, level or how it sounds: it reads the order of syllable classes only.
- Who made the order. Any recording whose sweeps the reader cuts into the character's kinds of pieces
  reads under its syllable shuffles.
- That the character through the app differs from random movement through the app. No random take was
  made that way; the nearest are the three random takes above, 27 sounds together against 56,
  which read 0.9 SD over.
- Much from one short take. On paper the sound shuffles reached 3 SD every time only from 30 s
  (22 to 45 sounds), and of the three 12 s takes through the app one read 3.0 and two fell short. Score
  several takes together.
- That 3 and 2 SD are the right lines. They are conventions, not fitted.

**How it was checked.** The figures were worked out twice: in Python, and with the workspace's reader
and `ps3300_core::learned`. Both baselines agree within 1e-9 on every row. `learn_character` itself,
run in a test process on copies of the takes, gave the same rows to its rounding. The Python that
scored them, the takes and the earlier character are not published, so the tables cannot be run again
from this repository.
Reading is nearly all of the cost: the nine takes, 112.5 s at 192 kHz, took 128 s in an
unoptimized test build and 4.05 s to read with 0.12 s to score in a build at opt-level 1.

## Mixer law, note timing and release shapes on a flute patch (2026-12-14)

Two probe takes, run through `compare_gesture`, microAUDIO
722 at 44.1 kHz, panel 1 alone. Patch: triangle at 4', cutoff 0.45, peak 0, filter balance 0,
attack 0.2, decay 0.4, sustain 0.9. Level is RMS in the 600 Hz
to 6 kHz band, above the key thump, 4 ms window. Time zero is the first note's audio onset
(first frame 20 dB over the floor).

**CH1 VOLUME law (take 12).** Key 84 held, mixer stepped with a 10 ms keyframe ramp ending at
each step's time; level is the median 60 to 180 ms after the step, 2 ms hop.

| CH1 VOLUME | Level re 0.55 |
|---|---|
| 0.30 | -14.0 dB (two readings) |
| 0.35 | -10.1 dB |
| 0.45 | -3.9 dB |
| 0.55 | 0.0 dB |
| 0.65 | +2.3 dB |
| 0.70 | +2.9 dB |

0.30 sits 16.9 dB under 0.70, both ways. A step goes from 10 to 90 percent in 4 to 12 ms:
4 ms for three steps, 8 to 12 ms for the other four (0.35 to 0.45, 0.55 to 0.65, and the
0.70 to 0.30 drop and its return).

**CCs lead the notes.** With the note's onset as zero, every ramp reached half its step 6 to 13 ms
before the ramp's midpoint, and the note-off's fall reached half at 1945.6 ms against 1950
keyed. So a mixer move lands 6 to 13 ms earlier than the note's onset implies. A level model
with a fixed delay of about 9 ms on note-on alone, CCs and note-offs acting at once
(a script not kept in the repo), brackets or comes within 0.3 dB of three v3 takes' level error (3, 19,
8), reads 3.8 to 5.4 dB on take 9 against 3.6 measured, and predicted 5.7 to 7.3 dB for a later
take that measured 5.2 and 6.8 to 8.1 dB for one that measured 9.9. The delay is not measured
apart from that fit.

**Notes slip a tick (take 13).** The runner fires an event on the first engine tick at or after
its time (`runner.rs`, `tick` and `events_in`). Seven notes keyed on the 10 ms grid sounded, relative to
the first: 0, -1.6, +8.8, -0.7, +7.7, +8.0 and +9.3 ms off their keys. Two groups about 9 ms
apart, one tick: keys that sit on a tick boundary fire on that tick or the next one by chance.
In the next run (takes 6 and 7 of v3_1, 15 notes) every onset was within 2.4 ms of its key; in
v3's take 6 one of four was 10.8 ms late. A sound built from blips 40 ms long feels this.

**Flute level by key at mixer 0.55 (take 13).** Plateau median: key 85 -32.7, 90 -31.7,
93 -32.7, 96 -32.8 dBFS, and 96 with COARSE +4.22 -34.1 dBFS. Flat by key within 1.1 dB.

**Release shape (take 13).** Times from key-up carry the tick slip above, so this reads the fall's
own shape, 1 ms hop, from the plateau median:

| em_release | -6 to -20 dB | -6 to -40 dB | Notes |
|---|---|---|---|
| 0.1 | 3 to 4 ms | 4 to 5 ms | five notes |
| 0.3 | 7.0 ms | 9.9 ms | one note |
| 0.5 | 36.9 ms | 49.9 ms | one note |

**Key thump (take 13).** The 20 to 200 Hz band peaks at -58.2 to -77.3 dBFS by note, a 19 dB
spread across seven notes, so a sound cannot plan on it.

Scripts: `read_probe12.py` and `read_probe13.py`, not kept in the repo.

## Muted units in an FM measurement (2026-12-23)

**Finding.** For a single PSU-3301 measurement in multi-channel mode, send the note only to that
unit. With the other two SIGNAL switches off, sending them the same key still produced their
fundamentals and harmonics on the recorded synth output. Even at zero channel volume a residual
could be measured. This is a finding about this instrument and recording path. The precise point
of coupling is unknown.

### Checking the old 524 Hz partial

The earlier [FM test](#mg1-at-audio-rate-makes-fm-sidebands) tabulated only five peaks per depth.
In the original December 13 probe directory, fm1 and fm2 probe.json show an all-panel audition,
LEFT at 4 feet, CENTER and RIGHT at 8 feet, both off at the mixer with volumes 100/127. The
five bell_fm WAVs have **two** nearly stationary lines. From 0.8 to 2.3 seconds they peak at
521.09 to 521.25 and 523.86 to 523.95 Hz across all five depths. LEFT's carrier rises from 1074 to
1538 Hz. Both lines also occur in ft2_key84.wav with LEFT at 2 feet and pitch modulation off.

Six other all-panel auditions on key 96 (the two whistles in reach, two top2 takes and two
top2ft takes) show peaks at 1042.17 to 1042.59 and 1047.72 to 1048.06 Hz. Both are near twice their
key 84 frequencies while the strongest partial varies from 2212 to 6789 Hz. These observations
suggest the muted units follow the key. The archive alone cannot identify the signal path.

### Separating the contributions

PS-3300 FS firmware bytes 3, 0, 1, 0 in multi-channel mode, Global 1. The desktop app used
microAUDIO 722 input 1 at 192 kHz. Key 84 on the Bright Horn Section patch. The following
figures are Hann-windowed sine peak amplitudes in dBFS over a 1.5 s window, starting 350 ms
into a 2250 ms hold. The first row uses the recorder's nominal preroll. The other windows use
the send log relative to the rolling capture. No gain change between takes.

| Addressed unit | SIGNAL | Volume CC value | Fundamental Hz | Level dBFS |
|---|---|---:|---:|---:|
| CENTER | on | 86 | 525.33 | −25.0 |
| CENTER | off | 86 | 525.33 | −86.1 |
| CENTER | off | 0 | 525.33 | −85.9 |
| RIGHT | off | 0 | 522.13 | −88.6 |

The off takes failed the normal measurement threshold. The recordings used here are from
capture_last on the synth input. No rejected take was added to the atlas. In the 508 to 537 Hz
band the largest peak before and after each muted strike was below −113 dBFS. These are
individual measurements, not an isolation specification.

### Routing control

A partial patch recreated the .08 FM test on LEFT (triangle 4 feet, FINE +35, MG1 triangle,
rate CC 125, depth CC 10, mixer CC 38). CENTER and RIGHT remained at 8 feet on that patch's settings,
SIGNAL off and volumes 86 and 0 respectively. Key 84, velocity 96, 3000 ms, 0.8 to 2.3 s after
note-on. The app logged matched note-offs on the addressed channels. No mixer edits between A,
B and C. The table gives the highest bin in each band. A noise peak is an upper bound only.

| Note channels | 521 to 523 Hz | 524 to 526 Hz | LEFT carrier |
|---|---:|---:|---:|
| A · LEFT | −114.4 | −125.7 | −61.8 |
| B · LEFT, CENTER, RIGHT | −88.7 | −86.1 | −61.8 |
| C · LEFT | −126.8 | −121.9 | −61.8 |

Only B showed the same pair as the individually addressed quiet takes, at 522.13 and 525.33 Hz.
The matching second and third harmonics also returned. A separate feature near 518 Hz in A
remains unexplained. The result strongly supports muted-unit bleed for the historical pair.
It does not identify a circuit, prove a particular unit produced each archived line or justify
subtracting every suboctave from a recording. The two dates differ in tuning and patch details.

The app undid each temporary edit. The semantic patch, raw CC values and route generation matched
afterward. No independent 640-byte readback was made. No program was stored.

To repeat the analysis offline, run scripts/measure/read_isolation.py with the app recordings
directory containing sl-gate-* and sl-iso-* and the December 13 2026-12-13-fm directory. Its
sibling probe directories are required. Use a fresh output directory for isolation.csv and the
optional --chart PNG. The FFT is zero-padded, so the bin coordinates above do not imply
hundredth-Hz measurement accuracy. The window duration sets the actual resolving power.

## CENTER FINE within CC 66 (2026-12-23)

### Why check this interval

The earlier beat-lock runs moved the pitch by 0.188 to 0.194 cents for each 10-bit FINE step.
Does every step move it, or does the observed pitch fall into pairs of adjacent FINE settings on
this part of the dial?

### Test and decision

The open desktop app drove CENTER only on key 84 of Bright Horn Section. Its plan moved
panel_2.fine_cents alone, resolution fine, 10 dumps/s maximum, no ordinary CC changes, guard
−8 dBFS for 150 ms. Codes 529 through 535 all sit inside CC 66. Every plateau was 1.4 s.
The first trial rose and fell, with returns to 532. The second used three permutations from
seed 3301 and returned to 532. The released files include both plans and code orders.

Synth input 1, microAUDIO 722, 192 kHz. From 0.3 to 1.2 s of each plateau, use a Hann window
and log-parabolic peak interpolation on harmonics 1 through 8. Divide each frequency by its
harmonic number and take the median pitch in cents relative to the trial's median at 532.
Each model fits a constant and time trend. Linear fits a slope per code. The two pair models
fit a slope after grouping consecutive codes in pairs, with opposite choices of the first pair.
Flat ignores the code. These are in-sample RMS errors, not confidence intervals.

| Order | Plateaus | Linear, cents per code | Linear RMS | Pair RMS, both alignments | Flat RMS |
|---|---:|---:|---:|---:|---:|
| Rising and falling | 17 | 0.220 | 0.084 | 0.131 / 0.140 | 0.408 |
| Shuffled | 23 | 0.230 | 0.082 | 0.127 / 0.148 | 0.446 |

Both trials have strictly increasing means for all seven codes. The simple pair models fit
worse. Retain the workstation's fine path. Do not infer the full dial law or the mechanism from this narrow test. Variability within a code is significant.
The local slope differs from the earlier low-register beat measurements.

The send logs record 21 and 38 accepted 41h dumps, as planned, and one matched note pair each.
They do not verify each payload at the instrument. Note durations differed from plan by +1.406
and −3.718 ms. The app's skipped grid tick count rose by 29 during the monitoring interval
containing these runs and concurrent software tests. Causality is unresolved. Both runs ended
with the starting semantic patch, CC readings, tracked FINE and route generation. No slot write.

Run scripts/measure/read_fine.py with the app recordings directory to re-analyze the two
sl-center WAVs and their send logs offline. Use a fresh output directory for fine.csv and
fine-models.json. Optionally pass --chart for the PNG with Pillow and macOS Arial.

### Rechecking the FINE windows after the repaint change

An empty send_log request starts at playback. The recording can include seconds of earlier audio. Even with equal requested lengths, recording and send-log ends differ because capture_last saves audio first. Using the send log start as WAV sample zero misassigned plateaus in the repeat. The current read_fine.py places the isolated test tone at the first absolute sample above 0.01 in the one region matching the logged onset and duration, splits regions at gaps over 100 ms to exclude an earlier tone in the rewind, subtracts the planned attack time and checks the result against the log end and measured tone duration. The threshold and 350 ms tolerance apply only to these isolated recordings. They are unsuitable for measuring attack latency. The isolation script requires equal window lengths for the quiet controls.

Using that same onset rule on both recordings from each build gives the following local slopes and linear-model RMS residuals, in cents. The earlier table above records the original analysis. These are additional analyses of the same unit.

| Build and trial | Cents per code | RMS |
|---|---:|---:|
| Earlier, rising and falling | 0.221 | 0.050 |
| Earlier, shuffled | 0.219 | 0.072 |
| Repaint relay, rising and falling | 0.209 | 0.087 |
| Repaint relay, shuffled | 0.215 | 0.073 |
| Repaint relay, rising and falling during Sound map drag | 0.221 | 0.062 |

To repeat the second pair, use a separate input folder with the sl-48963-resolution and sl-48963-shuffled files and their respective send logs linked under the sl-center-resolution and sl-center-shuffled stems. Substitute sl-48963-mapLive for the rising and falling pair to check the drag run. The map sends no notes or CC changes itself. Both ordinary and moving-map runs used CENTER, key 84. A new note is unnecessary for offline reanalysis.

## Match's vowel table made from VocalSet alone (2026-12-31)

The 96 vowels Match starts from were solved again, offline, from
[VocalSet](../docs/credits.md#vocalset) and the model of the panels. Nothing was played on the synth,
so every figure here is the model's.

**How.** 715 files of the 11 odd-numbered singers: the five vowels sung plainly on long tones and slow
scales and arpeggios. They hold 4984 held notes. Each note is one envelope, read as Match reads a voice,
and is taken a second time moved down as a full push moves it. Match's own search runs on each from six
fixed starts until it stands still. The 96 answers kept are those that bring the summed squared distance
to all the envelopes down the most, picked one at a time. The loudest panel of each goes on LEFT.
`crates/ps3300-mcp/tests/vowel_table.rs` holds the steps and makes the same file, byte for byte, each
time on one machine.

**Against the table before**, on the nine even-numbered singers, 4148 notes. dB rms between the voice's
envelope and the model's:

| | Before: mean / median / mean of the worst tenth | Now |
|---|---|---|
| The nearest row | 4.22 / 4.03 / 6.83 | 3.89 / 3.81 / 6.04 |
| Match after one tick from it | 3.57 / 3.37 / 6.27 | 3.25 / 3.11 / 5.63 |
| Match once it stands still | 3.11 / 2.95 / 5.50 | 2.88 / 2.72 / 5.22 |
| Pushed: the nearest row | 4.71 / 4.33 / 8.71 | 3.65 / 3.57 / 5.66 |
| Pushed: once it stands still | 3.29 / 3.01 / 6.19 | 2.75 / 2.57 / 5.05 |

Match following the same singers, a tick every 10 ms:

| | A solved vowel takes over, % of ticks | A resonator moves, CCs a tick | Mean error, dB |
|---|---|---|---|
| Plain vowels, 486,971 ticks, before / now | 0.10 / 0.13 | 0.35 / 0.35 | 3.48 / 3.35 |
| Songs, 55,207 | 1.05 / 1.03 | 0.62 / 0.61 | 3.51 / 3.35 |
| Speech, 7788 | 2.84 / 2.91 | 1.33 / 1.37 | 2.96 / 2.70 |
| Vibrato, belt, breathy and fast scales, 138,691 | 0.09 / 0.12 | 0.36 / 0.39 | 3.75 / 3.54 |

`HOLD` and `JUMP_DB` were left as they were.

**Pushes.** The answers to two notes of different singers keep 0.952 of their distance on a full push,
for 0.917 before, and the answer's middle of weight falls by over one point on 94.6% of notes, for
92.1%. Five made-up vowels in a test do worse than before: they keep 0.93 of their distance, and the
"ee" among them falls by 0.6 of a point.

The same asked of each of the nine singers alone, with one mean envelope a vowel
([the file](../crates/ps3300-core/src/voice_match/held_out_vowels.json)), the ten distances between the
five answers averaged:

| On a full push | Before | Now |
|---|---|---|
| Distance kept, mean of the nine singers | 0.891 | 0.954 |
| Lowest and highest singer | 0.814, 1.010 | 0.890, 1.053 |
| Singers under 0.95 | 7 | 6 |
| Least fall of the middle of weight, 45 vowels, points | 0.74 | 1.04 |

So a push does not keep every singer's vowels as far apart, with either table. The spectra moved down
keep 0.970 on average themselves and 0.940 at the least, before any search. The tests ask for 0.93 on
average, 0.85 of each singer and a fall of over one point on every vowel; the table before fails all three.

**A small push.** The answer to a push under 0.15 is mixed from the plain and the pushed search's
settings. The pushed search used to start from the table when a push began. It could then settle at other
settings of much the same error, and a mix of the two sounded like neither. It now starts from the plain
search's place. Each push here begins on one of the singers' 45 vowels after the plain search has stood
60 ticks on it, and is held 60 ticks. The answer moves from the plain one, dB, mean / most:

| Push | Started from the table | Started from the plain search's place |
|---|---|---|
| 0.004 | 0.07 / 0.95 | 0.00 / 0.02 |
| 0.02 | 0.29 / 4.10 | 0.05 / 0.32 |
| 0.05 | 0.92 / 6.50 | 0.23 / 0.64 |
| 0.1 | 2.18 / 7.36 | 0.87 / 1.42 |
| 0.15 | 2.04 / 2.75 | 1.82 / 2.52 |

The figures of a full push in the table above are the same with either start.

Known limits, on the same vowels:

- **Letting go.** The pushed search does not always come back to the plain one's place. After a full push,
  one of 0.004 stands 0.10 dB from the plain answer on average, but over 0.2 on four vowels and 0.96 on
  male8's "u". The start does not change this. Without the fade the mean would be 1.18.
- **Jumps in a slow push.** The pushed search can cross to other settings in one tick, with no solved vowel
  taking over. The worst with the start on the plain search's place is male2's "i" at every speed of the
  rise below, though on most ticks its sound stands still. How the two starts compare depends on the speed.
  The largest move of the sound in one tick, dB, mean / most over the vowels:

  | Push a tick | Rising, from the table | Rising, from the plain search's place | Falling, from the table | Falling, from the plain search's place |
  |---|---|---|---|---|
  | 0.002 | 0.45 / 2.65 | 0.43 / 2.69 | 0.42 / 1.74 | 0.42 / 1.90 |
  | 0.005 | 0.53 / 1.93 | 0.45 / 2.66 | 0.54 / 1.98 | 0.44 / 1.70 |
  | 0.01 | 0.71 / 2.88 | 0.51 / 2.66 | 0.72 / 3.01 | 0.54 / 1.99 |
  | 0.02 | 1.04 / 5.09 | 0.68 / 2.12 | 1.04 / 5.05 | 0.70 / 1.91 |
  | 0.05 | 1.80 / 7.27 | 1.19 / 2.41 | 1.86 / 7.47 | 1.34 / 2.32 |
- **A vowel that changes under a small push.** The two searches can part again there. A push of 0.004 held
  over the five made-up vowels moves the answers 0.27 dB on average, for 0.32 from the table. Held over each
  singer's five it moves none by over 0.02.

**What was tried.** Notes without their pushed copies came nearer on plain notes (3.72 dB from the
nearest row) and stood 5.01 dB from pushed ones. Adding vibrato, belt, breathy and fast scales to the
notes changed the means on plain notes by at most 0.04 dB. The variants were compared on the same nine
singers and on the tests, so the figures lean a little toward the one kept.
