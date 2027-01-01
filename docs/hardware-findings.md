# Hardware findings

The headline facts measured on this unit, a Korg PS-3300 FS (firmware bytes 3 0 1 0 from its
Device Inquiry reply), each with a link to the section of
[reference/measured-response.md](../reference/measured-response.md) that holds the numbers, the
method and the date. That file is the record; this page is a map of it. Where the two differ,
the record wins. Raw archaeology output is under [reference/archaeology/](../reference/archaeology/),
and the tuning calibration JSON under [reference/calibration/](../reference/calibration/).

A plan that rests on one of these behaviours cites the measurement, or runs the smallest step
that shows it on the synth first.

## MIDI and SysEx

- **The two MIDI modes ignore each other's form.** In single-channel mode, plain CCs on
  channels 1 to 3 are ignored and NRPN on the Global channel is applied. A SysEx edit-buffer
  dump applies in both modes. This is why the app probes the mode at every connect.
  [MIDI mode](../reference/measured-response.md#midi-mode)
- **Note-on to sound is about 8 ms.** Mean 8.2 ms over 20 notes, 7.8 to 8.9 ms, including the
  audio input's own delay.
  [Phase 0 spikes (f)](../reference/measured-response.md#phase-0-hardware-spikes-2026-12-09)
- **The synth keeps whatever edit buffer it is sent.** A 41h read sent back unchanged reads back
  equal in all 640 bytes. Decoding and re-encoding through the patch model lost 111 bytes
  (names, unmapped bytes, 10-bit low bits), so every dump is now built on the last edit buffer
  with the live patch applied.
  [Phase 0 spikes (a)](../reference/measured-response.md#phase-0-hardware-spikes-2026-12-09)
- **CC 38 (Data Entry LSB) is not honoured** after COARSE in multi-channel mode.
  [Phase 0 spikes (c)](../reference/measured-response.md#phase-0-hardware-spikes-2026-12-09)
- **41h dumps are the 10-bit path.** Streamed dumps made no clicks and no level dips at 1 to 20
  a second, and later at 20 to 100 a second with read-back equal at every rate. A CUTOFF sweep
  streamed as dumps showed none of the 70.6-cent staircase the same sweep made by CC. FINE's
  10-bit steps moved pitch 0.188 to 0.194 cents each, and the TEMPERAMENT pots' low bits act too.
  [Phase 0 spikes (c)](../reference/measured-response.md#phase-0-hardware-spikes-2026-12-09),
  [Phase 2 and 3](../reference/measured-response.md#morning-hardware-checks-2026-12-10),
  [reruns](../reference/measured-response.md#reruns-after-the-mornings-fixes-2026-12-10),
  [archaeology limits](../reference/measured-response.md#archaeology-full-run-2026-12-12)
- **After power-on a dump does not stick.** The edit buffer follows the panel and a 41h dump is
  dropped until a stored program is selected. Armed auditions and the archaeology probe need a
  stored program selected.
  [Archaeology full run](../reference/measured-response.md#archaeology-full-run-2026-12-12)
- **Program slot reads answer for 31 slots.** 1Dh got a dump for A-02 to A-16 and B-01 to B-16;
  A-01 and C-01 onward got status 29h. Unresolved whether the unit holds 32 programs or the
  request addresses them differently. On 2026-12-13 A-01 answered 27h (no data) instead, about
  0.42 s after the request, while stored slots answered in under 3 ms.
  [Phase 1 checks](../reference/measured-response.md#phase-1-hardware-checks-2026-12-09),
  [slot replies](../reference/measured-response.md#edit-buffer-and-slot-replies-to-back-to-back-requests)
- **Back-to-back edit-buffer requests are answered in order** when 2 ms or more apart; sent in
  the same instant they get one reply. Around a program change, requests 10 ms or more apart
  answer the old program, then the new one.
  [slot replies](../reference/measured-response.md#edit-buffer-and-slot-replies-to-back-to-back-requests)
- **The keyboard sends notes over USB, without velocity** (every note at 64), on channel 1.
  Pitch bend, aftertouch, velocity and out-of-range notes sent to it moved nothing.
  [Phase 0 spikes](../reference/measured-response.md#phase-0-hardware-spikes-2026-12-09),
  [archaeology](../reference/measured-response.md#archaeology-full-run-2026-12-12)

## Sound

- **Pitch.** At 4' a key sounds at its MIDI note (this unit about 27 cents flat before
  calibration); 8' is an octave below and 2' an octave above. FINE and COARSE are accurate.
  [Pitch](../reference/measured-response.md#pitch-cal_pitchpy-a3--midi-57-unless-noted)
- **The top pitch is 6789 Hz**: key 96 at 2' with COARSE +7, FINE +100 and C TEMPERAMENT +50,
  about 12 dB quieter than the same settings at 4' (3396 Hz).
  [The top pitch](../reference/measured-response.md#the-top-pitch)
- **Tuning drifts by 10 to 12 cents and calibrates to within 1 cent.** `calibrate_tuning` read
  each panel 10 to 12 cents flat on average, and after applying its correction 35 of 36 keys sat
  within 1 cent. Tuning moves by this much within a day.
  [Tuning calibration](../reference/measured-response.md#tuning-calibration-2026-12-09),
  [Phase 1 checks](../reference/measured-response.md#phase-1-hardware-checks-2026-12-09)
- **Every key on every panel can be read.** One scan of the whole keyboard accepted all 49 keys
  on each panel after one retry: [Every key on every panel](#every-key-on-every-panel).
- **A temperament pot settles in tens of milliseconds.** A 30-cent step lands within 2 cents a
  median of 20 ms after it starts moving (max 65 ms over 12 steps), overshoots by under 2 cents,
  and steps back to within 0.2 cents of where it was. `adaptive_ji` with its 30 ms lead played
  0 of 24 chords with an onset bend over 2 cents from 60 to 120 BPM; the 2 to 3 cent deviations
  at 160 BPM also occur on chords whose pots did not move.
  [Pot settle](../reference/measured-response.md#temperament-pot-settle-and-adaptive-retuning-at-tempo-2026-12-13)
- **The talkbox answers the voice in 31 ms for level and about 50 ms for vowels.** Mic to synth
  out, through `run_policy`: the volume follows the voice level 31 ms later, and the resonators
  follow a vowel change 46 ms later on a sung take and 54 ms (95% interval 44 to 70) on a
  synthetic step, starting at 36 ms and fully there after about 240 ms. With the synth loud in
  the room the mic hears it and the talkbox follows its own chord.
  [Talkbox latency](../reference/measured-response.md#voice-to-synth-latency-through-the-talkbox-policy-2026-12-13)
- **The mic reads the room precisely at one spot, and a metre's move rearranges it.** A sine
  ladder read through the mic, as mic level over synth level per key, repeats to 0.6 dB (median)
  under 400 Hz over ten minutes. Moved a metre, the curve's shape no longer matches above 200 Hz
  (r 0.25 and -0.07 against 0.96 and 0.82 at one spot). A close-up reading at the woofer takes
  the speaker out: 520 Hz is the monitor's own peak, while 347 and 390 Hz stay as room features at
  both spots (+6 to +13 dB); 232 and 825 Hz were the spot. For a near-sine at 8', CUTOFF 0.06
  rather than the 4' recipe's 0.13.
  [Room response](../reference/measured-response.md#room-response-from-a-sine-ladder-at-two-mic-positions-2026-12-13)
- **Filter.** The CUTOFF law from 54 Hz at 0.0 to open at 0.8, tracking the key by about 85%;
  PEAK adds little. A near-sine comes from triangle at 4', CUTOFF 0.13, balance -0.5.
  [Filter](../reference/measured-response.md#filter-cal_filterpy-cal_sinepy-cal_exppy)
- **Envelope times** for ATTACK, DECAY, RELEASE and SUSTAIN levels.
  [Envelope](../reference/measured-response.md#envelope-cal_reso_envpy-cal_suspy)
- **Resonators have Q near 4.** Each band follows f = 10^(a + b x) with its own fit, Q 3.7 to
  4.7 across the range, boost about 10 to 14 dB.
  [Resonators](../reference/measured-response.md#resonators-cal_reso_envpy-cal_morepy),
  [Phase 0 spikes (d)](../reference/measured-response.md#phase-0-hardware-spikes-2026-12-09)
- **MG1 reaches audio rate.** 1922 Hz at 1.0, audio rate from about 0.72.
  [Modulation](../reference/measured-response.md#modulation-cal_mgpy-cal_sinepy),
  [Phase 0 spikes (e)](../reference/measured-response.md#phase-0-hardware-spikes-2026-12-09)
- **MG1 makes FM with no cable, and sweeps pitch at up to 147 semitones a second.** Into SG
  frequency at audio rate it puts sidebands -20 to -6 dB under the carrier for sg_mod_mg1 CC 2
  to 5; deeper modulation also raises the mean pitch. AM from MG1 rides in phase with the FM,
  and sg_mod_reverse flips the tilt.
  [MG1 FM](../reference/measured-response.md#mg1-at-audio-rate-makes-fm-sidebands),
  [sweep speed and AM](../reference/measured-response.md#mg1-on-lefts-pitch-sweep-speed-fm-depth-per-step-and-am-against-fm)
- **Each panel's MG1 depth pot has its own dead zone**, so one CC value does not give the same
  vibrato on all three panels.
  [Multi-channel mode](../reference/measured-response.md#multi-channel-mode-measurements-2026-12-08)

## Every key on every panel

Scanned on 2026-12-24. This page is the record of that run. The notebook has no
section for it. Five interleaved groups of keys on three panels gave 15 completed takes and 159
observations, key 60 repeated in each group. That covers 147 different pairs of panel and key.

| Panel | Accepted keys | Sounding shift | Key 60 change over the scan | Elapsed |
| --- | ---: | ---: | ---: | ---: |
| LEFT | 49 | 0 semitones | -0.6 cents | 11.29 min |
| CENTER | 49 | 0 semitones | -0.3 cents | 11.24 min |
| RIGHT | 49 | -24 semitones | 0.0 cents | 11.20 min |

- Key 49 on LEFT failed the pitch check once. A retry on its own, held 2.4 s, passed.
- A Stage mode interrupted one more take. Its partial results were left out.
- Neither input stream had dropped a frame by the end.
- The patch used a custom temperament. The power-on time and the temperature are not known, and the
  elapsed time includes a break. So the run shows that every key can be read. It says nothing about
  warm-up or drift.

To scan your own instrument, see [Keyboard in My PS-3300](sound-lab.md#keyboard-in-my-ps-3300).

## Attack bit 7 hold

Found by the archaeology probe and timed the next day. Raw results:
[reference/archaeology/2026-12-13/](../reference/archaeology/2026-12-13/).

- **Byte 65 of each panel block (EM ATTACK high byte) reads bit 7.** The 10-bit value uses bits
  0 and 1; bit 2 is ignored; bit 7 silenced the strike.
  [Archaeology full run](../reference/measured-response.md#archaeology-full-run-2026-12-12)
- **Bit 7 holds a key at its start.** A chord struck with the bit set stayed 69 dB under its
  open level over 4 s. Clearing the bit with the keys still held brought them in at full level.
  Setting or clearing it under keys already sounding changed nothing.
  [Attack bit 7](../reference/measured-response.md#attack-bit-7-silent-at-strike-released-on-clear-2026-12-13)
- **The entry is 80 ms after the clearing dump leaves**, all five cycles within one 5 ms step,
  with a 60 ms rise. While armed a panel sits 68 to 82 dB under open. `audition_chord` therefore
  sends each clearing dump 80 ms before its entry, and strikes 300 ms after the arming dump.
  [Armed entry](../reference/measured-response.md#armed-entry-timing-and-the-audition_chord-option-2026-12-13)
- **Staggered entrances worked on the stored program.** With no patch change, entries at 1.5 and
  3.0 s, and at 2.0 and 4.0 s, each landed within one 0.1 s frame.
  [Armed entry](../reference/measured-response.md#armed-entry-timing-and-the-audition_chord-option-2026-12-13)

The code that uses this is described in
[architecture.md](architecture.md#audition_chord-with-armed-entries).

## Open: the reported edit buffer is not what the synth keeps

Recorded on 2026-12-13 and not yet explained.
[Armed entry](../reference/measured-response.md#armed-entry-timing-and-the-audition_chord-option-2026-12-13)

- **The hold is ignored on some panels.** With a formant choir preset from the library loaded,
  each panel armed alone for 2.0 s: CENTER waited and came in on time; LEFT and RIGHT sounded
  from the strike. A footage change over MIDI was first suspected and then ruled out: RIGHT's
  footage was unchanged and it still ignored the hold. What decides it is open.
- **The edit buffer the synth echoes is not the image it keeps.** With the choir loaded by the
  app, the probe read the edit buffer, sent it straight back as a 41h dump, and the read-back
  25 ms later differed in about 90 bytes across all three panels and the resonator area, the same
  both times. EM ATTACK read 459 in the first read and 677 (the choir's 0.66) after. Files:
  `hold-echo-base-not-kept-1.json` and `-2.json` in
  [reference/archaeology/2026-12-13/](../reference/archaeology/2026-12-13/).
- **Consequence.** Every armed dump is built from the worker's copy of the edit buffer
  (`Worker::last_dump`, seeded from what the synth reports). In this state that copy is not a
  reliable base for setting one bit. This is the lead for the ignored hold.
- **Next test named in the record:** compare the edit buffer the synth echoes after the arming
  dump with the dump sent, at image offsets 513, 321 and 129 (EM ATTACK high byte of LEFT,
  CENTER and RIGHT), to see whether the synth kept bit 7.
