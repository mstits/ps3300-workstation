# PS-3300 hardware

This page lists what the Korg PS-3300 FS does when the workstation drives it, as measured. Each
figure links to the dated section of the lab notebook,
[reference/measured-response.md](../reference/measured-response.md), which holds the method and the
raw numbers.

Raw data is in [reference/archaeology/](../reference/archaeology/) and
[reference/calibration/](../reference/calibration/). Terms such as [panel](glossary.md#panel),
[footage](glossary.md#footage) and [41h dump](glossary.md#41h-dump) are defined in the
[glossary](glossary.md).

## The instrument

The PS-3300 FS is three synthesizer panels and a mixer, played from one 49-key keyboard.

| Part | What it is |
| :--- | :--- |
| Panels | Three PSU-3301 units: LEFT, CENTER and RIGHT. Each gives every key its own filter and envelope. |
| Mixer | The PSU-3302 mixer and utility unit: an on switch and a volume per panel, sample and hold, and a general envelope (GEG). |
| Keyboard | 49 keys, C3 to C7 (MIDI 48 to 96). |
| Pitch | 12 tone generators per panel, one per pitch class, each with its own TEMPERAMENT pot. Every octave of a pitch class on one panel comes from the same generator. |
| USB MIDI | Four ports. SOUND (out) and KBD/KNOB (in) reach the synth. MIDI OUT and MIDI IN pass through to its DIN jacks. |
| Audio | A mono main output. Each panel also has a SIGNAL OUT jack ahead of the mixer. |

- The synth ignores note velocity. The keyboard sends every note at velocity 64.
  [Hardware spikes, 2026-12-09](../reference/measured-response.md#phase-0-hardware-spikes-2026-12-09)
- Velocity, pitch bend, channel and poly aftertouch, and notes outside 48 to 96 sent to it moved
  nothing. [Archaeology full run, 2026-12-12](../reference/measured-response.md#archaeology-full-run-2026-12-12)
- With every key held on all three panels, all 36 lowest-octave keys read as sounding, together
  2.95 dB over the sum of their solo levels.
  [Archaeology full run, 2026-12-12](../reference/measured-response.md#archaeology-full-run-2026-12-12)
- This unit answers Device Inquiry with version bytes 3 0 1 0.
  [Hardware spikes, 2026-12-09](../reference/measured-response.md#phase-0-hardware-spikes-2026-12-09)
- There is no documented USB command to wire two analog jacks or report
  which plugs are inserted. [The drawing](gui.md#patch-bay) records a
  plan. [An audio probe](tools/cords.md#check-cords-by-ear) can only
  test for an effect at a supported destination.

### Which modulation paths work without patch cords?

Each PSU-3301 has its own built-in paths. MIDI CC numbers here are decimal.

| Within one panel | Switch | Amount |
| --- | --- | --- |
| MG1 to pitch | Frequency modulation, CC 92 | MG1, CC 36 |
| MG1 to cutoff | Cutoff modulation, CC 93 | MG1, CC 43 |
| MG2 to resonators | Peak frequency modulation by MG2, CC 94 | Resonance intensity, CC 50, sets the resonator effect |

The separate EXT amounts for pitch and cutoff are CC 37 and 44.
They set the depth of the signal at the corresponding input. Neither
selects a source. Using LEFT's MG1 output at CENTER's external
cutoff input requires a physical cord. The app cannot trace that
cord from the value of CC 44.

## MIDI modes

Leave the mode as it is: the workstation detects it each time it connects. Turn on multi-channel
mode only to play different notes on each panel.

The synth has two [MIDI modes](glossary.md#midi-mode), set in Global mode with PROG 11. Single-channel is the
factory setting. Each mode ignores the other's form of a panel edit. A wrong guess drops every knob
move, while preset loads still work because they go by SysEx.

| Sent | Single-channel mode | Multi-channel mode |
| :--- | :--- | :--- |
| Panel edit | NRPN on the Global channel: CC 99 is the unit (0 RIGHT, 1 CENTER, 2 LEFT), CC 98 the panel's CC number, CC 6 the value | A plain CC on channel 1 (LEFT), 2 (CENTER) or 3 (RIGHT) |
| Plain CCs on channels 1 to 3 | Ignored | Applied |
| Mixer edit, bank select, program change | Global channel | Global channel |
| Notes | Global channel; each note plays on all three panels | Channel 1, 2 or 3 plays that panel |
| SysEx edit-buffer dump | Applied | Applied |

[MIDI mode, 2026-12-08](../reference/measured-response.md#midi-mode)

- To turn on multi-channel mode, power on holding **PANEL**, press **PROG 11**, then **PROG 16**
  to save. [Multi-channel mode, 2026-12-08](../reference/measured-response.md#multi-channel-mode-measurements-2026-12-08)
- To set the Global channel, power on holding **SHIFT** (MIDI channel setting mode). The
  workstation assumes channel 1; its flag for another channel is in
  [getting-started.md](getting-started.md).
- In multi-channel mode the keyboard's own notes arrive on channel 1 only.
  [Hardware spikes, 2026-12-09](../reference/measured-response.md#phase-0-hardware-spikes-2026-12-09)
- Anything that plays a note on one panel alone needs multi-channel mode.

How detection works: [Connecting to the synth](architecture.md#connecting-to-the-synth).

## MIDI implementation

The workstation sends knob moves as the CCs below and whole programs as SysEx dumps. This map is
built from the workstation's own tables, which follow Korg's MIDI Implementation rev 1.00. The
Field column is the name `apply_semantic_patch` takes.

**Panel controls**, one set per panel:

| CC | Control | Field | Values |
| :--- | :--- | :--- | :--- |
| 88 | SG WAVE FORM | `sg_waveform` | TRI, SAW, REC 1, REC 2, PUL, PWM |
| 33 | SG PWM INTENSITY | `sg_pwm_intensity` | 0 to 1 |
| 34 | SG FREQUENCY FINE | `fine_cents` | -100 to +100 cents |
| 35 | SG FREQUENCY COARSE | `coarse_semitones` | -7 to +7 semitones |
| 90 | SG SCALE | `scale` | 16', 8', 4', 2' |
| 91 | SG FREQ MOD REVERSE | `sg_mod_reverse` | switch |
| 92 | SG FREQ MOD ON | `sg_mod_on` | switch |
| 36 | SG FREQ MOD MG1 INTENSITY | `sg_mod_mg1` | 0 to 1 |
| 37 | SG FREQ MOD EXT INTENSITY | `sg_mod_ext` | 0 to 1 |
| 39 | DLPF CUTOFF | `cutoff` | 0 to 1 |
| 40 | DLPF PEAK | `peak` | 0 to 1 |
| 41 | DLPF KBD FILTER BALANCE | `kbd_filter_balance` | -1 to +1 |
| 42 | DLPF EXPAND | `expand` | 0 to 1 |
| 93 | DLPF CUTOFF MOD ON | `cutoff_mod_on` | switch |
| 43 | DLPF CUTOFF MOD MG1 | `cutoff_mod_mg1` | 0 to 1 |
| 44 | DLPF CUTOFF MOD EXT | `cutoff_mod_ext` | 0 to 1 |
| 45 | EM ATTACK | `em_attack` | 0 to 1 |
| 46 | EM DECAY | `em_decay` | 0 to 1 |
| 47 | EM SUSTAIN | `em_sustain` | 0 to 1 |
| 48 | EM RELEASE | `em_release` | 0 to 1 |
| 49 | KBD VOLUME BALANCE | `kbd_volume_balance` | -1 to +1 |
| 50 | RESONANCE INT | `reso_intensity` | 0 to 1 |
| 51 | RESONATOR 1 | `reso_1` | 0 to 1 |
| 52 | RESONATOR 2 | `reso_2` | 0 to 1 |
| 53 | RESONATOR 3 | `reso_3` | 0 to 1 |
| 94 | RESO PEAK FREQ MOD BY MG2 | `reso_mg2_mod_on` | switch |
| 54 | AMPLITUDE MODULATION | `amp_mod` | 0 to 1 |
| 95 | AMP MOD ON | `amp_mod_on` | switch |
| 89 | MG1 WAVEFORM | `mg1_waveform` | TRI, SAW 1, SAW 2, REC, PINK, WHITE |
| 55 | MG1 FREQUENCY | `mg1_freq` | 0 to 1 |
| 56 | MG2 FREQUENCY | `mg2_freq` | 0 to 1 |
| 57 to 62 | TEMPERAMENT ADJUST C, C#, D, D#, E, F | `temperament_cents` | -100 to +100 cents each |
| 80 to 85 | TEMPERAMENT ADJUST F#, G, G#, A, A#, B | `temperament_cents` | -100 to +100 cents each |

**Mixer controls**, on the Global channel:

| CC | Control | Field | Values |
| :--- | :--- | :--- | :--- |
| 16 | S&H SYNCHRO | `sh_synchro` | switch |
| 17 | GENERAL EG TRIGGER AUTO | `geg_trigger_auto` | switch |
| 18, 19, 20 | SIGNAL MIXER CH 1, 2, 3 on | `ch1_on`, `ch2_on`, `ch3_on` | switch |
| 22, 23, 24 | SIGNAL MIXER CH 1, 2, 3 VOLUME | `ch1_volume`, `ch2_volume`, `ch3_volume` | 0 to 1 |
| 25 | S&H CLOCK FREQ | `sh_clock` | 0 to 1 |
| 26 | GENERAL EG DELAY | `geg_delay` | 0 to 1 |
| 27 | GENERAL EG ATTACK | `geg_attack` | 0 to 1 |
| 28 | GENERAL EG RELEASE | `geg_release` | 0 to 1 |

Mixer CC numbers (16 to 28) never meet panel CC numbers (33 to 95), so one channel can carry both.

**How a value rides on one CC:**

- A 0 to 1 control maps to CC 0 to 127.
- A centred control (FINE, COARSE, the two balances, TEMPERAMENT) puts 0 on CC 64. CC 0 to 63
  cover the negative half in 64 steps, and 64 to 127 the positive half in 63.
- A switch sends 0 or 127, and any value of 64 or more reads as on.
- A selector spreads its positions evenly: four positions send 0, 42, 85 and 127; six send 0, 25,
  51, 76, 102 and 127. Any value in a position's band selects it.

**Other messages:**

- Program select, on the Global channel: CC 0 = 0, CC 32 = bank (0 to 15 for A to P), then a
  program change 0 to 15 (01 to 16).
- PANIC sends All Notes Off (CC 123) and All Sound Off (CC 120) on channels 1 to 3 and the Global
  channel.
- Outside the chart, CC 120 and CC 123 on channel 1 silenced LEFT, and CC 64 (sustain) on channel
  1 lengthened its release. No other CC outside the chart confirmed an effect.
  [Archaeology full run, 2026-12-12](../reference/measured-response.md#archaeology-full-run-2026-12-12)

**SysEx.** Korg exclusive messages are framed `F0 42 3g 00 01 6E <function> <data> F7`, where `g`
is the Global channel less one.

| Function | Message |
| :--- | :--- |
| 11h | Request the edit buffer |
| 1Dh | Request a stored program: bank, then program, 0 to 15 each |
| 41h | Edit-buffer dump: 640 bytes packed into 732 |
| 4Dh | Program dump: bank, program, then the 732 packed bytes |
| 23h to 29h | Status: 23h load completed, 24h busy, 26h parameter error, 27h no data, 28h timeout, 29h data error |

Device Inquiry is the universal `F0 7E 7F 06 01 F7`. The PS-3300 answers with family `6E 01` and
member 1. The layout of the 640 bytes is under [10-bit dumps](#10-bit-dumps).

**Timing:**

| What | Measured | Notebook |
| :--- | :--- | :--- |
| Note-on to sound | 8.2 ms mean, 7.8 to 8.9 ms over 20 notes, including the audio input's own delay | [Hardware spikes, 2026-12-09](../reference/measured-response.md#phase-0-hardware-spikes-2026-12-09) |
| A mixer CC against a note | Lands 6 to 13 ms earlier than the note's onset implies | [Mixer law, 2026-12-14](../reference/measured-response.md#mixer-law-note-timing-and-release-shapes-on-a-flute-patch-2026-12-14) |
| Edit-buffer requests (11h) | Two sent 2 ms or more apart get two replies, in order. Two sent at once get one. | [Slot replies, 2026-12-13](../reference/measured-response.md#edit-buffer-and-slot-replies-to-back-to-back-requests) |
| Stored program request (1Dh) | A stored slot answers in 2.4 to 2.9 ms. A-01 answers 27h (no data) after 417.5 to 436.5 ms. | [Slot replies, 2026-12-13](../reference/measured-response.md#edit-buffer-and-slot-replies-to-back-to-back-requests) |
| Voice to synth through the factory talkbox | The volume follows the voice in 31 ms. A vowel change reaches the resonators in 46 to 54 ms, starting at 36 ms. | [Talkbox latency, 2026-12-13](../reference/measured-response.md#voice-to-synth-latency-through-the-talkbox-policy-2026-12-13) |

| A pitch CC against a note | FINE and COARSE are heard 3 to 7 ms sooner than a note-on sent at the same instant. The step itself lands in under 2 ms: pitch is not smoothed. | [How fast the synth follows a message, 2026-12-22](../reference/measured-response.md#how-fast-the-synth-follows-a-message-2026-12-22) |
| An edit-buffer dump (41h) against a CC | Heard 12 to 15 ms later than a pitch CC sent on the same tick | [How fast the synth follows a message, 2026-12-22](../reference/measured-response.md#how-fast-the-synth-follows-a-message-2026-12-22) |
| How a control moves after its message | Mixer volume smooths over about 5 ms. A large CUTOFF or resonator move takes roughly 15 to 35 ms. EM SUSTAIN did not move a note already held. | [How fast the synth follows a message, 2026-12-22](../reference/measured-response.md#how-fast-the-synth-follows-a-message-2026-12-22) |
| CCs a second | 2,300 a second on one channel beside 50 on another: every one followed, none late. The synth's own ceiling is not found. | [How fast the synth follows a message, 2026-12-22](../reference/measured-response.md#how-fast-the-synth-follows-a-message-2026-12-22) |

A flood of CUTOFF CCs kept its final value at every rate tried. Above 100 a second the rate was
capped by the workstation's 10 ms send tick, not by the synth.
[Archaeology full run, 2026-12-12](../reference/measured-response.md#archaeology-full-run-2026-12-12)

The link is USB 1.1 at full speed, 12 Mb/s, and every port speaks MIDI 1.0. macOS lists no MIDI 2.0
endpoint for the synth (read 2026-12-22, firmware 3.0.1.0).

**Where an older CC map differs.** An early map used by this project had some ranges wrong. Use this
table to correct notes or patches made from it. The tables above follow Korg's documents, the code
and the measurements.

| Control | Older map | This map |
| :--- | :--- | :--- |
| Mixer CCs | Channel 1 only | The Global channel |
| Panel CCs | Multi-channel mode only | Channels 1 to 3 in multi-channel mode, NRPN on the Global channel in single-channel mode |
| WAVE FORM (CC 88) | 4 positions: triangle, sawtooth, rectangle, PWM | 6 positions: TRI, SAW, REC 1, REC 2, PUL, PWM |
| FINE (CC 34) | -50 to +50 cents | -100 to +100 cents |
| COARSE (CC 35) | -12 to +12 semitones | -7 to +7 semitones |
| SCALE (CC 90) | 32', 16', 8', 4' | 16', 8', 4', 2', on the same CC values |
| TEMPERAMENT (CC 57 to 62, 80 to 85) | -50 to +50 cents | -100 to +100 cents |
| MG1 WAVEFORM (CC 89) | SawDown, SawUp for the two saws | SAW 1, SAW 2; the old names still parse |
| Program select | CC 32 = slot / 128, program change = slot % 128 | CC 32 = bank (0 to 15), program change = program (0 to 15) |
| KBD FILTER BALANCE (CC 41) | +1 gives one-to-one key tracking | At 0 the cutoff already follows the key by about 85% |
| Patch jacks | Includes EXPAND IN and AMP MOD IN | The silkscreen names, with neither of those two. Older names still parse where one maps cleanly. |

## Knob laws

Most knobs are far from linear. Use these readings to pick a starting value, then measure the
result.

**Pitch.**

| Control | Set to | Sounded |
| :--- | :--- | :--- |
| SCALE | 4' | At the MIDI note: A3 read 216.6 Hz, 27 cents flat that day |
| SCALE | 8', 16' | One and two octaves under 4' |
| SCALE | 2' | One octave over 4' |
| FINE | +50, -50, +100 cents | +50.6, -50.4, +99.4 cents |
| COARSE | +7, -7, +3.5 semitones | +697, -707, +353 cents, continuous |
| TEMPERAMENT A | +50, -100 cents | +52, -86 cents |

[Pitch, 2026-12-08](../reference/measured-response.md#pitch-cal_pitchpy-a3--midi-57-unless-noted)

- The highest pitch is 6789 Hz: key 96 at 2' with COARSE +7, FINE +100 and C TEMPERAMENT +50.
  It sounds about 12 dB quieter than the same settings at 4' (3396 Hz).
  [The top pitch, 2026-12-13](../reference/measured-response.md#the-top-pitch)
- COARSE follows fast: a fall of 2.78 semitones scheduled over 30 ms read 94.4 semitones a second.
  [MG1 on LEFT's pitch, 2026-12-13](../reference/measured-response.md#mg1-on-lefts-pitch-sweep-speed-fm-depth-per-step-and-am-against-fm)

**Filter.** The -6 dB point of a sawtooth A3 at 16' (54 Hz), KBD FILTER BALANCE 0:

| CUTOFF | 0.0 | 0.1 | 0.2 | 0.3 | 0.4 | 0.5 | 0.6 | 0.7 | 0.8 and up |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| Hz | 54 | 163 | 488 | 1083 | 2058 | 3737 | 5578 | 8612 | open |

- The cutoff follows the key by about 85% at balance 0: two octaves up moved it 1.7 octaves.
- KBD FILTER BALANCE above 0 darkens low keys and brightens high ones. Below 0 does the reverse.
- PEAK up to 0.5 adds under 1 dB.
- EXPAND closes the filter as the envelope falls. Below about 0.5 it is inaudible. At CUTOFF 0.2
  it mutes the note.

[Filter, 2026-12-08](../reference/measured-response.md#filter-cal_filterpy-cal_sinepy-cal_exppy)

**Envelope.** Times are read from level curves and rounded.

| Knob | Measured |
| :--- | :--- |
| ATTACK, 10 to 90% rise | 0.2: 10 ms. 0.4: 35 ms. 0.6: 250 ms. 0.66: 1 s. 0.8: 1.26 s. |
| DECAY to -20 dB, SUSTAIN 0 | 0.2 and 0.4: 150 ms. 0.6: 500 ms. 0.7: 1 s. 0.8: 2.5 s. 0.9: 5.5 s. 1.0: still -25 dB after 9 s. |
| RELEASE to -40 dB | 0.0 to 0.2: 20 to 40 ms. 0.3: 50 ms. 0.5: 150 ms. 0.6: 250 ms. 0.7: 650 ms. 0.8: 1.85 s. 0.9: still -13 dB after 2 s. |
| SUSTAIN level | 0.9: 0 dB. 0.8: -0.8 dB. 0.7: -2.3 dB. 0.6: -4.0 dB. 0.5: -5.9 dB. 0.3: -13.2 dB. |

[Envelope, 2026-12-08](../reference/measured-response.md#envelope-cal_reso_envpy-cal_suspy)

**Resonators.** The peak with all three bands at one setting and RESONANCE INT 1.0:

| RESONATOR | 0.4 | 0.6 | 0.8 | 1.0 |
| :--- | :--- | :--- | :--- | :--- |
| Hz | 434 | 1192 | 3577 | 9756 |

- Together the bands follow f = 10^(1.74 + 2.25 x) Hz.
  [Resonators, 2026-12-08](../reference/measured-response.md#resonators-cal_reso_envpy-cal_morepy)
- RESONANCE INT boost at the band: 0.5 gives +2 dB, 0.6 +2.5, 0.75 +8.8, 0.9 +13.4 and 1.0 +14 to
  +16 dB. [Resonators, 2026-12-08](../reference/measured-response.md#resonators-cal_reso_envpy-cal_morepy)
- Each band alone sits 40 to 230 cents above that line, most at the low end. Q is 3.7 to 4.7 and
  does not narrow with frequency. A band alone boosts 10.2 to 13.8 dB.
  [Hardware spikes (d), 2026-12-09](../reference/measured-response.md#phase-0-hardware-spikes-2026-12-09)
- The resonators lift a band; they do not replace the fundamental. Aimed at h3 of key 96, they left
  h1 the strongest partial.
  [A whistle, 2026-12-13](../reference/measured-response.md#a-whistle-from-one-key-and-the-resonators)

**Modulation generators.**

| MG1 FREQUENCY | 0.1 | 0.2 | 0.3 | 0.45 | 0.6 | 0.65 | 0.7 | 0.75 | 0.8 | 0.85 | 0.9 | 0.95 | 1.0 |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| Hz | 0.34 | 0.55 | 1.6 | 7.1 | 32.5 | 57 | 92.8 | 147.5 | 261.5 | 425 | 687 | 1201 | 1922 |

| MG2 FREQUENCY | 0.0 | 0.03 | 0.06 | 0.1 | 0.3 | 0.5 | 0.7 |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| Hz | 0.12 | 0.78 | 1.41 | 2.1 | 5.8 | 9.8 | 13.5 |

[Modulation, 2026-12-08](../reference/measured-response.md#modulation-cal_mgpy-cal_sinepy) for MG1 up to
0.6 and for MG2; [Hardware spikes (e), 2026-12-09](../reference/measured-response.md#phase-0-hardware-spikes-2026-12-09)
for MG1 from 0.6.

- MG1 reaches audio rate from about 0.72.
- MG1 runs free. It does not restart on a note or a beat, so the phase of a wobble against the beat
  differs from take to take.
- SG MG1 INTENSITY bends pitch steeply. Peak to peak: 0.01 gives 6 cents, 0.03 gives 261, 0.06
  gives 626, 0.12 gives 1168 and 0.25 about 2400.
  [Modulation, 2026-12-08](../reference/measured-response.md#modulation-cal_mgpy-cal_sinepy)
- At audio rate MG1 makes FM with no cord. With MG1 at CC 93 on key 86, the first sidebands sat
  -20.0, -12.9, -9.0 and -6.1 dB under the carrier at `sg_mod_mg1` CC 2, 3, 4 and 5. Deeper
  modulation also raises the mean pitch. AM from MG1 rides in phase with the FM, and
  `sg_mod_reverse` flips the tilt.
  [MG1 on LEFT's pitch, 2026-12-13](../reference/measured-response.md#mg1-on-lefts-pitch-sweep-speed-fm-depth-per-step-and-am-against-fm),
  [MG1 FM, 2026-12-13](../reference/measured-response.md#mg1-at-audio-rate-makes-fm-sidebands)
- MG1 sweeps pitch at up to 146.6 semitones a second (90th percentile, triangle on key 93).
  [MG1 on LEFT's pitch, 2026-12-13](../reference/measured-response.md#mg1-on-lefts-pitch-sweep-speed-fm-depth-per-step-and-am-against-fm)
- Each panel's MG1 depth pot has its own dead zone near 0, so one CC value gives a different
  vibrato on each panel:

| `sg_mod_mg1` CC | LEFT | CENTER | RIGHT |
| :--- | ---: | ---: | ---: |
| 1 | +/-4 cents | +/-0 cents | +/-1 cents |
| 2 | +/-28 cents | +/-3 cents | +/-12 cents |
| 3 | over 50 cents | +/-21 cents | over 50 cents |

[Multi-channel mode, 2026-12-08](../reference/measured-response.md#multi-channel-mode-measurements-2026-12-08)

A second reading on 2026-12-18, one panel at a time at C3 with MG1 triangle at 0.4 (4.5 Hz), gave
LEFT CC 1 20 cents and CENTER CC 2 13 cents peak to peak (about +/-10 and +/-6.5; the tracker
read 3 at rest), about 2.5 times the table. The cause, key or footage or the pots' dead zones
drifting, is not yet known, and the table is unchanged until a reading settles it.

**Mixer.** CH 1 VOLUME, level against 0.55, from two readings:

| CH 1 VOLUME | 0.30 | 0.35 | 0.45 | 0.55 | 0.65 | 0.70 | 0.75 | 0.85 | 0.95 |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| [2026-12-14](../reference/measured-response.md#mixer-law-note-timing-and-release-shapes-on-a-flute-patch-2026-12-14), dB | -14.0 | -10.1 | -3.9 | 0 | +2.3 | +2.9 | | | |
| [2026-12-08](../reference/measured-response.md#multi-channel-mode-measurements-2026-12-08), dB | | -8.9 | -3.4 | 0 | +2.1 | | +3.3 | +4.0 | +4.5 |

A volume step goes from 10 to 90% in 4 to 12 ms.
[Mixer law, 2026-12-14](../reference/measured-response.md#mixer-law-note-timing-and-release-shapes-on-a-flute-patch-2026-12-14)

**Waveforms and noise.**

- The triangle is not odd-harmonic on this unit: h2 -13.4, h3 -32.8, h4 -23.7 and h5 -30.2 dB
  under h1 (LEFT, 4', key 57, filter open).
  [Hardware checks, 2026-12-10](../reference/measured-response.md#morning-hardware-checks-2026-12-10)
- There is no sine. Triangle at 4' with CUTOFF 0.13 and KBD FILTER BALANCE -0.5 keeps h3 33 to
  50 dB under h1 from C3 to C7, with an 11 dB level spread.
  [Filter, 2026-12-08](../reference/measured-response.md#filter-cal_filterpy-cal_sinepy-cal_exppy)
- At 8', use CUTOFF 0.06: h2 sat 28 to 34 dB under h1 on keys 48 to 95.
  [Room response, 2026-12-13](../reference/measured-response.md#room-response-from-a-sine-ladder-at-two-mic-positions-2026-12-13)
- Keys 48 to 96 held on three sawtooth panels a third of a semitone apart read as noise below
  2 kHz. In each octave band there, spectral flatness came within 0.06 of a heavy-rain recording.
  Above 2 kHz it is 0.18 to 0.37 less flat.
  [Cluster, 2026-12-13](../reference/measured-response.md#a-49-key-cluster-reads-as-noise-below-2-khz)

## Tuning and the pot law

Calibrate right before any take that needs fine pitch ([tools/measuring.md](tools/measuring.md)).
This unit drifts by about 10 cents, and its TEMPERAMENT pots move in steps of about 0.95 cents.

**Drift.**

- One morning each panel read 10 to 12 cents flat on average: LEFT -12, CENTER -10 and RIGHT -11
  cents, single keys -1 to -21. After the correction, 35 of 36 keys sat within 1 cent; RIGHT C#
  read -2. [Tuning calibration, 2026-12-09](../reference/measured-response.md#tuning-calibration-2026-12-09)
- Tuning moves by about that much within a day.
  [Hardware checks, 2026-12-09](../reference/measured-response.md#phase-1-hardware-checks-2026-12-09)
- Pitch moved about 1 cent on every panel in ten minutes.
  [Hardware checks, 2026-12-10](../reference/measured-response.md#morning-hardware-checks-2026-12-10)
- Each key also drifts on its own, up to about 1 cent over minutes, worst on E and F.
  [Night runs, 2026-12-10](../reference/measured-response.md#night-runs-2026-12-10)
- A key can sit apart from its neighbours: LEFT F sat about 8 cents flat of D and E. A calibration
  takes that up. [Afternoon reruns, 2026-12-10](../reference/measured-response.md#afternoon-reruns-2026-12-10-late)

**The pot is a staircase.** The [pot law](glossary.md#pot-law) is the cents a pot sounds for the
cents it is sent.

- The pitch holds flat for 4.8 to 5 ten-bit values, then moves one level of about 0.9555 cents.
  There is no slope between levels and no hysteresis.
- Each pot changes level at its own values. One CC step spans 8 or 9 ten-bit values, so CC steps
  sound 0.9, 1.9 and 1.9 cents in turn.
- A gain read between two pot positions belongs to those positions, not to the pot. Grouped by the
  two positions they were read between, 108 gains spread 0.012 RMS inside a group, while the group
  means ran 0.959 to 1.048.

[Evening runs, 2026-12-10](../reference/measured-response.md#evening-runs-2026-12-10)

- Small moves are close to one to one: 7 pots moved -18.86 to +15.25 cents read a gain of 0.96 to
  1.06, mean 0.994. [Pitch, 2026-12-09](../reference/measured-response.md#pitch-cal_pitchpy-a3--midi-57-unless-noted)
- A 30-cent step lands within 2 cents a median of 20 ms after it starts moving (65 ms at most over
  12 steps). It overshoots by 0.37 to 1.91 cents. A step back to 0 undoes the step out to within
  0.2 cents, so there is no hysteresis.
  [Pot settle, 2026-12-13](../reference/measured-response.md#temperament-pot-settle-and-adaptive-retuning-at-tempo-2026-12-13)

**The shipped table.** [reference/calibration/pot_law.json](../reference/calibration/pot_law.json)
holds each pot's own levels, measured by 41h dump over 10-bit values 330 to 700. Inside it a pot
sounds from about -35 to +37 cents. Each pot has 76 to 78 levels.

| | LEFT | CENTER | RIGHT |
| :--- | :--- | :--- | :--- |
| Mean level, cents | 0.9517 | 0.9522 | 0.9539 |
| Rising less falling per level, rms cents | 0.060 | 0.066 | 0.082 |

[Wide pot tables, 2026-12-10](../reference/measured-response.md#wide-pot-tables-2026-12-10)

- With the table in use, the workstation sets every pot by dump, at the middle of a level. Past the
  table's ends it plans on the shape of a five-point curve built from the readings above, and
  marks the result extrapolated.
- With no table, every pot plans through that curve. A table file that does not read leaves the curve
  in use too: the startup log says so, and each pot law report gives the reason under `table_error`.
- The environment variable `PS3300_POT_LAW` names another table file
  ([getting-started.md](getting-started.md)). To rebuild the table, see
  [development.md](development.md).

The table holds the spacing of the levels, not each key's offset. Keys drift against it by up to
about 1 cent, so the offset is calibrated right before a take.
[Night runs, 2026-12-10](../reference/measured-response.md#night-runs-2026-12-10)

## 10-bit dumps

A [41h dump](glossary.md#41h-dump) sets every continuous control at 10 bits (0 to 1023), and the synth keeps
every byte it is sent. It is the only 10-bit path found.

**What a dump holds.**

| Part | Size and place |
| :--- | :--- |
| PSU-3302 block | 64 bytes, first. The program name is 32 bytes at offset 16. |
| PSU-3301 blocks | 192 bytes each, in the order RIGHT, CENTER, LEFT. Two 16-byte text fields sit at offsets 160 and 176. |
| Continuous value | 10 bits over two bytes, low byte first. The high byte uses bits 0 and 1. |
| Switch or selector | One byte: 0 or 1, or the position's index. |
| On the wire | The 640 bytes packed 7-bit into 732. |

Of the 640 bytes, 16 are block markers ("MXER" and three "PNEL"), 128 hold text, 253 hold the
controls the workstation maps, and 243 are unmapped: 9 in the mixer block and 78 in each panel
block.

A CC value `v` lands on the 10-bit value `(v << 3) | (v >> 4)`: its 7 bits on top and its top 3
bits again below. CC 64 lands on 516, the zero of every centred control.
[Evening runs, 2026-12-10](../reference/measured-response.md#evening-runs-2026-12-10),
[Night runs, 2026-12-10](../reference/measured-response.md#night-runs-2026-12-10)

**What the synth does with one.**

- It keeps all 640 bytes. An edit buffer read and sent back unchanged read back equal.
- A dump rebuilt from 7-bit values alone lost 111 bytes: the names, unmapped bytes and the low bits
  of 10-bit values. So the workstation builds every dump on the last edit buffer the synth sent,
  with the live patch applied.

[Hardware spikes (a), 2026-12-09](../reference/measured-response.md#phase-0-hardware-spikes-2026-12-09)

- After power-on the edit buffer follows the panel, and a dump does not stick until a stored
  program is selected.
  [Archaeology full run, 2026-12-12](../reference/measured-response.md#archaeology-full-run-2026-12-12)
- Image offset 4, the byte after "MXER" (value 2), set to 0 makes the synth read the image another
  way (31 knob bytes at 0 or 1023). It reads back as 2.
  [Armed entry, 2026-12-13](../reference/measured-response.md#armed-entry-timing-and-the-audition_chord-option-2026-12-13)

**Streaming dumps.**

- At 1, 5, 10 and 20 dumps a second under a held note: no clicks and no level dips.
  [Hardware spikes (c), 2026-12-09](../reference/measured-response.md#phase-0-hardware-spikes-2026-12-09)
- At 20, 40, 60 and 100 a second: no clicks, no dips, and the edit buffer read back equal at every
  rate. [Archaeology full run, 2026-12-12](../reference/measured-response.md#archaeology-full-run-2026-12-12)
- A CUTOFF sweep by CC moved in 70.6-cent steps. The same sweep as dumps at 10 a second showed a
  3.4-cent step at the CC rate, under the noise.
  [Hardware checks, 2026-12-10](../reference/measured-response.md#morning-hardware-checks-2026-12-10)
- One 10-bit FINE step moved pitch 0.188 to 0.194 cents, against 0.1955 predicted.
  [Hardware checks, 2026-12-10](../reference/measured-response.md#morning-hardware-checks-2026-12-10)
- Chords fit the 10-bit TEMPERAMENT values at 0.233 cents RMS, against 0.336 for 7-bit rounding.
  [Reruns, 2026-12-10](../reference/measured-response.md#reruns-after-the-mornings-fixes-2026-12-10)

**No 14-bit CC.** In multi-channel mode, CC 38 (Data Entry LSB) after COARSE did nothing. One MSB
step moved pitch 12.9 cents; stepping the LSB moved it at most 1.5 cents, with no trend.
[Hardware spikes (c), 2026-12-09](../reference/measured-response.md#phase-0-hardware-spikes-2026-12-09)

How the workstation shares the wire between dumps and CCs: [architecture.md](architecture.md).
Playing at 10-bit resolution: [tools/playing.md](tools/playing.md).

## Attack bit 7 hold

A key struck while its panel's hold bit is set stays silent until the bit is cleared, then comes in
at full level. `audition_chord` uses this to bring panels in one after another
([tools/playing.md](tools/playing.md)).

**Where the bit is.** Bit 7 of each panel's EM ATTACK high byte, at offset 65 of the panel block.
That is image offset 513 for LEFT, 321 for CENTER and 129 for RIGHT. Bits 0 and 1 of that byte carry the
10-bit value, and bit 2 is ignored. The archaeology probe found it.
[Archaeology full run, 2026-12-12](../reference/measured-response.md#archaeology-full-run-2026-12-12)

**What it does.**

| Case | LEFT, dB from its open level |
| :--- | :--- |
| Chord struck with the bit set, 0.2 to 4 s after | -69 |
| Bit cleared with those keys still held | +0.2 |
| Bit set and cleared twice under a chord already sounding | -0.1 to +0.2 |

[Attack bit 7, 2026-12-13](../reference/measured-response.md#attack-bit-7-silent-at-strike-released-on-clear-2026-12-13)

**Timing.**

- An armed panel comes in 80 ms after its clearing dump leaves, all five cycles within one 5 ms
  step. It rises from 20 dB under to 1 dB under its final level in 60 ms.
- While armed, a panel sits 68 to 82 dB under its open level.
- For comparison, a panel's own attack came in 45 to 55 ms after the strike.
- On the unit's stored program, entries at 1.5 and 3.0 s, and at 2.0 and 4.0 s, each landed within
  one 0.1 s frame.

[Armed entry, 2026-12-13](../reference/measured-response.md#armed-entry-timing-and-the-audition_chord-option-2026-12-13)

So `audition_chord` strikes 300 ms after the arming dump and sends each clearing dump 80 ms before
its entry. How the code does it:
[audition_chord with armed entries](architecture.md#audition_chord-with-armed-entries). Raw takes:
[reference/archaeology/2026-12-13/](../reference/archaeology/2026-12-13/).

On some panels the synth ignores the hold; see [Open questions](#open-questions).

## Open questions

These behaviours are measured and not yet explained.

| Question | What is known | Notebook |
| :--- | :--- | :--- |
| Why does the hold fail on some panels? | With a library preset loaded that moved LEFT and CENTER from 8' to 4', each panel was armed alone for 2.0 s. CENTER came in on time; LEFT and RIGHT sounded from the strike. A footage change was ruled out: RIGHT's footage did not change. | [Armed entry, 2026-12-13](../reference/measured-response.md#armed-entry-timing-and-the-audition_chord-option-2026-12-13) |
| Is the edit buffer the synth reports the one it keeps? | With that preset loaded, an edit buffer sent straight back read back about 90 bytes different 25 ms later, the same both times. EM ATTACK read 459, then 677. Next test: compare the echo after an arming dump with the dump sent, at image offsets 513, 321 and 129. | [Armed entry, 2026-12-13](../reference/measured-response.md#armed-entry-timing-and-the-audition_chord-option-2026-12-13) |
| How many program slots does the unit hold? | 31 slots answer a 1Dh request: A-02 to A-16 and B-01 to B-16. A-01 answered 29h (data error) once and 27h (no data) later, after about 0.42 s. Either the unit holds 32 programs, or the request addresses them differently. The workstation waits 2 s for a slot reply. | [Hardware checks, 2026-12-09](../reference/measured-response.md#phase-1-hardware-checks-2026-12-09), [Slot replies, 2026-12-13](../reference/measured-response.md#edit-buffer-and-slot-replies-to-back-to-back-requests) |
| What do the name field's last 16 bytes hold? | In six programs they carry short codes after space padding. What the panel text fields at 160 and 176 hold is not known either. | [Hardware checks, 2026-12-09](../reference/measured-response.md#phase-1-hardware-checks-2026-12-09) |
| What does LEFT block byte 24 do? | Any nonzero value lowered LEFT by 2.0 dB. The same byte on CENTER and RIGHT moved nothing. | [Archaeology full run, 2026-12-12](../reference/measured-response.md#archaeology-full-run-2026-12-12) |
| Does single-channel mode take a 14-bit NRPN value? | Not tested: switching modes needs a power cycle by hand. | [Hardware spikes (c), 2026-12-09](../reference/measured-response.md#phase-0-hardware-spikes-2026-12-09) |
| Do the oscillators pull into lock? | Two just-intonation pairs read 0.00 to 0.04 Hz of beat where the pot rounding predicts 0.70 Hz. | [Hardware checks, 2026-12-10](../reference/measured-response.md#morning-hardware-checks-2026-12-10) |
| Why is the talkbox's vowel path slow to finish? | A vowel change starts to show at 36 ms but reaches 90% only at 242 ms. The rules smooth over 8 ms, so the tracker or the resonators' own slew are the candidates. | [Talkbox latency, 2026-12-13](../reference/measured-response.md#voice-to-synth-latency-through-the-talkbox-policy-2026-12-13) |
| Where does the muted signal couple into the output? | Sending key 84 to the switched-off units reproduced two faint peaks absent with LEFT-only routing. This likely explains the old 524 Hz peak. For isolation, address only the desired unit. | [Routing comparison, 2026-12-23](../reference/measured-response.md#muted-units-in-an-fm-measurement-2026-12-23) |
| Does Voice mode's duck hold with another noise seed? | With the shipped synthetic take `paired_A`, LEFT and CENTER duck to 0 from the second tick of every "sss". Rebuilt with another noise seed, the take left CENTER slightly open on some "sss" ticks. Not explained. | Not in the notebook |
| Does writing a program slot also load it into the edit buffer? | Not measured. After a write the workstation keeps its own copy of the edit buffer, so its next dump still carries the pots it last sent. | Not in the notebook |
| How do the EXT jacks respond? | Not measured: it needs cords from an audio interface output to an EXT jack. | [Hardware spikes, 2026-12-09](../reference/measured-response.md#phase-0-hardware-spikes-2026-12-09) |

## Limits

- Every figure comes from one unit. Another unit will differ, most of all in tuning.
- The pitch checks ran after 45 to 52 minutes of warm-up. How long this unit needs to settle is not
  measured.
  [Hardware checks, 2026-12-10](../reference/measured-response.md#morning-hardware-checks-2026-12-10)
- Readings through a room microphone hold for one mic position only. Three runs over ten minutes at
  one spot agreed to a median 0.6 dB under 400 Hz. Moved about a metre, the curve's shape no longer
  matched above 200 Hz: r 0.25 from 200 to 400 Hz and -0.07 above, against 0.96 and 0.82 at one
  spot.
- A close-up reading at the woofer told the parts apart. 520 Hz was the monitor's own peak. 347 and
  390 Hz held at both spots, so they belong to the room. 232 and 825 Hz belonged to one spot.
  [Room response, 2026-12-13](../reference/measured-response.md#room-response-from-a-sine-ladder-at-two-mic-positions-2026-12-13)
- Where this page and the notebook differ, the notebook wins.
