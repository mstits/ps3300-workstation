//! The acoustic guide served as `ps3300://knowledge/acoustic-guide`, plus the
//! short rule summaries embedded in tool descriptions for clients that never
//! read resources.

pub const GUIDE_URI: &str = "ps3300://knowledge/acoustic-guide";
pub const GUIDE_NAME: &str = "PS-3300 acoustic guide";

// Compile both profiles from one copy of the operating rules. Only the full profile offers
// the additional tools and prompts. Keep the public instruction and prompt constants in sync.
macro_rules! initialize_instructions {
    ($shared:literal, $extra:literal, $prompts:literal) => {
        pub(crate) const CORE_INSTRUCTIONS: &str = $shared;
        pub const PROMPTS_SENTENCE: &str = $prompts;
        pub const SERVER_INSTRUCTIONS: &str = concat!($shared, "\n\n", $extra, "\n", $prompts);
    };
}

initialize_instructions!(
    "Korg PS-3300 FS. In an emergency any session can call stop_trajectory_and_panic. Check sent_to_synth.\n\
    Start with get_synth_status_and_patch. Read ps3300://knowledge/acoustic-guide before designing sounds.\n\
    Audition notes span MIDI 48 to 96. The synth ignores velocity. There is no sine oscillator. Filter a triangle instead.\n\
    If peak and reso_intensity both exceed 0.75 on an active panel, the speaker saver limits its mixer volume. \
    Lower one of the two. Modulation depths need their switches on (sg_mod_on, cutoff_mod_on, reso_mg2_mod_on, amp_mod_on).\n\
    Only one session can play or edit. The first play or edit takes control until release_control, disconnect or 120 s idle. \
    Using the workstation window ends your control. Wait until the person finishes, then call acquire_control.\n\
    The governor limits all sessions together to 60 takes per 10 minutes and 30 minutes of sound per hour. Reconnecting keeps these limits.\n\
    Preview patch changes with apply_semantic_patch and dry_run=true. Use undo_or_redo for patch edits. \
    For long takes use start_job, poll get_job and stop with cancel_job.\n\
    Audition with audition_chord. Judge the result with measure for held notes or listen for changes between takes. \
    Manage presets with list_presets, load_preset and save_preset.\n\
    In multi-channel mode LEFT, CENTER and RIGHT use MIDI channels 1, 2 and 3. The mixer uses the Global channel.\n\
    See the guide's Tool details section for full rules and measured values. Use only tools in tools/list.\n\
    Resources include ps3300://unit/capabilities, ps3300://calibration/current, ps3300://live/patch (subscribable), \
    ps3300://knowledge/control-curves, ps3300://governor/state, ps3300://memory/taste, ps3300://synth/programs and \
    ps3300://takes with ps3300://takes/{id}/audio.wav, spectrogram.png and analysis.json.",

    "Additional tools by task\n\
    Tuning and beats | calibrate_tuning, set_microtuning, play_spectrum, hold_beating_drone, hold_beat_clocks (plan only)\n\
    Performance | play_trajectory, play_factory_gesture, run_swarm, set_note_swoop, play_midi_file, export_gesture, performances, scenes, looper\n\
    Modulation and cords | explore_modulation, suggest_patch_cables, verify_cords, unplug_cord\n\
    Programs | program_change, read_program_slot, write_program_slot (overwrites a slot: refused until the person turns on Allow program writes in Settings; you fill in confirm yourself and no person is asked again; a backup of the slot is saved first)\n\
    Live patch | keep, pull_edit_buffer, send_edit_buffer (confirm first), compare_with_stored, capture_corner, morph_xy\n\
    Recording | capture_last, render_take, record_session, replay_session, compare_gesture\n\
    Voice | capture_voice, voice_to_patch, voice_to_trajectory, voice_to_gesture, replay_voice, learn_character\n\
    Live policies | run_policy, update_policy\n\
    Sound search | search_patch, search_propose, search_chain, explore_region, query_atlas, rate_sound, propose_sound_idea\n\
    Setup | get_settings, set_settings, select_midi_port, list_audio_inputs, set_speaker_saver (only the person can turn it off in the window)",

    "Prompts script five workflows: hum, match_reference, patch_bay_session, explore_the_unknown and duet_with_me."
);

pub const RULE_SINE: &str = "No native sine: sg_waveform=triangle, scale ft4, kbd_filter_balance -0.5, cutoff 0.13, peak 0.0, expand 0.0, reso_intensity 0.0.";
pub const RULE_BRASS: &str = "Fading poly brass (after a published 80s polysynth recipe): all sawtooth at ft8 (play an octave higher than written), fine -4.5 / 0 / +4.5; cutoff 0.62, peak 0.3, expand 0 (no filter sweep); EM attack 0, decay 1.0, sustain 0 (slow fade while held), release 0.35; reso_intensity 0.65 with reso_1/2/3 0.71 / 0.77 / 0.83 (2.2, 3, 4 kHz presence); mixer 0.68 each; add reverb outside the synth.";
pub const RULE_SAFETY: &str = "Speaker saver: an active panel with peak > 0.75 AND reso_intensity > 0.75 has its mixer volume clamped (0.79, or 0.69 when all three panels are hot).";

/// Full markdown guide.
pub const ACOUSTIC_GUIDE: &str = r#"# Korg PS-3300 FS acoustic guide

## Topology

- Three PSU-3301 synthesizer panels, each a fully polyphonic divide-down voice bank:
  LEFT = `panel_1` (MIDI ch 1), CENTER = `panel_2` (ch 2), RIGHT = `panel_3` (ch 3).
- Signal path per panel: SG (signal generator) -> DLPF (dynamic low-pass filter, shaped by the
  EM envelope through EXPAND) -> 3-band RESONATOR (formant filter bank) -> VCA (AM) -> mixer.
- PSU-3302 (`mixer`): per-panel SIGNAL switch and volume, sample & hold, general EG. Sent on the
  synth's Global MIDI channel. With Multi-channel MIDI off (Global mode PROG 11) the workstation
  sends panel parameters as NRPN on the Global channel instead; the sound is the same.
- Keyboard range for auditions: MIDI 48 (C3) to 96 (C7). The PS-3300 ignores note velocity.
- All values are musical units. Unipolar knobs are 0.0-1.0. `fine_cents` is -100..+100,
  `coarse_semitones` -7..+7, `kbd_filter_balance` and `kbd_volume_balance` are -1..+1 with 0 flat,
  `temperament_cents` is 12 values (C..B) of -100..+100.
- `sg_waveform`: triangle, sawtooth, rectangle_1, rectangle_2, pulse, pwm. `scale`: ft16, ft8,
  ft4, ft2. `mg1_waveform`: triangle, saw_1, saw_2, rectangle, pink_noise, white_noise.
- MG2 is a triangle LFO wired internally to PWM and to the resonator sweep; PWM follows MG2 unless
  a cord is in EXT PWM CONTROL.
- Depth knobs need their switch: `sg_mod_on` for `sg_mod_mg1`/`sg_mod_ext`, `cutoff_mod_on` for
  `cutoff_mod_mg1`/`cutoff_mod_ext`, `reso_mg2_mod_on` for the MG2 resonator sweep, `amp_mod_on`
  for `amp_mod`.
- Use `all_panels` for shared settings and `panel_1`/`panel_2`/`panel_3` for per-panel overrides
  in one `apply_semantic_patch` call. Only the fields you send change.

## Measured response (PS-3300 FS, 2026-12-08)

These come from recording the synth, not from the manual. Most knobs are far from linear.

- Pitch: `ft4` sounds at the MIDI note, `ft8` one octave below, `ft16` two below, `ft2` one above.
  FINE and COARSE are accurate across their ranges.
- `cutoff` (per-key, tracks the key about 85%): -6 dB point on a 54 Hz note is 0.1 = 160 Hz,
  0.2 = 490, 0.3 = 1.1k, 0.4 = 2.1k, 0.5 = 3.7k, 0.6 = 5.6k; 0.8 and up is open.
- `expand` closes the filter below `cutoff` as the envelope falls. Under about 0.5 it does almost
  nothing; at a low `cutoff` it silences the note. Envelope sweeps need `cutoff` 0.85 or more.
- `kbd_filter_balance` positive darkens low keys and brightens high ones; negative the reverse.
- EM times are steep. Attack (10-90% rise): 0.2 = 10 ms, 0.4 = 35 ms, 0.6 = 250 ms, 0.66 = 1 s,
  0.8 = 1.3 s. Decay to -20 dB at sustain 0: 0.6 about 0.5 s, 0.7 1 s, 0.8 2.5 s, 0.9 5.5 s,
  1.0 over 9 s. Release to -40 dB after note-off took 20-40 ms at 0.0-0.2,
  0.3 about 50 ms. Longer releases on PWM gave 0.5 about 150 ms, 0.6 about 250 ms,
  0.68 about 500 ms, 0.7 about 650 ms and 0.8 about 1850 ms. Treat these as
  starting points. A different patch or panel can ring longer. Check the synth input
  before the next phrase if silence matters.
  Sustain is gentle: 0.7 = -2.3 dB, 0.5 = -6 dB, 0.3 = -13 dB.
- `sg_mod_mg1` (pitch depth) is very steep: 0.01 = +/-3 cents, 0.03 = +/-130, 0.06 = +/-310,
  0.12 = +/-580. A natural vibrato is not reachable; stay under 0.04 unless you want a siren.
- `mg1_freq`: 0.1 = 0.34 Hz, 0.2 = 0.55, 0.3 = 1.6, 0.45 = 7, 0.6 = 32.5, 0.7 = 93, 0.8 = 262, 1.0 = 1922 Hz.
  `mg2_freq` is close to linear: 0 = 0.12 Hz, 0.03 = 0.8, 0.1 = 2.1, 0.3 = 5.8, 0.5 = 9.8, 0.7 = 13.5.
- Resonator peak frequency is about 10^(1.74 + 2.25 x) Hz: 0.4 = 440, 0.5 = 730, 0.6 = 1.2k,
  0.8 = 3.5k, 1.0 = 9.8k. `reso_intensity` boost: 0.5 = +2 dB, 0.75 = +9, 0.9 = +13, 1.0 = +15.
- Physical units: `apply_semantic_patch` and each `play_trajectory` keyframe take `physical`
  (`cutoff_hz`, `reso_1_hz` to `reso_3_hz`, `em_attack_ms`, `em_decay_ms`, `em_release_ms`,
  `mg1_rate_hz`, `mg2_rate_hz`, `sg_mod_mg1_cents`) and turn each into its knob through these
  measured curves, per band for the resonators and per panel for vibrato depth. The cutoff follows
  the key (about 85%): knob 0.3 is 1.08 kHz on A3, 1.3 kHz on C4 and 3.9 kHz on B5, so give
  `physical.key` for the note `cutoff_hz` is meant for (default 57). Each result says
  whether the value was between measured points, extrapolated past them, or clamped at the knob's
  end. `dry_run` on `apply_semantic_patch`, `set_microtuning`, `play_trajectory` and
  `play_spectrum` returns the CCs that would be sent and changes nothing; it refuses what the
  real call would refuse, an out-of-range `level_guard` included.
- A CC moves a knob in 7-bit steps (cutoff about 90 cents of filter per step, a resonator band
  about 71). `play_trajectory` with `resolution: "fine"` sends the cutoff, resonator bands, FINE
  and temperament pots the trajectory moves at 10 bits instead, as edit-buffer dumps (`fine_rate_hz`
  1 to 20 per second, default 10) built from the edit buffer the synth last sent, each keyframe at
  its own 10-bit value (FINE 3.3 cents holds 3.373, not the 7-bit step 3.175); everything else
  still goes by CC. Dumps at those rates made no clicks on this unit, and a CUTOFF sweep at 10 a
  second moved in 10.3-cent centroid steps where the same sweep by CC stepped 70.6 cents.
  FINE follows its low bits (0.188 to 0.194 cents a 10-bit step against 0.1955, measured under the
  beat lock), and so do the temperament pots: on 2026-12-10 notes played through 10-bit pot dumps
  fit the 10-bit values at 0.233 cents RMS, against 0.370 for 7-bit truncation and 0.336 for 7-bit
  rounding. Judge a pot sweep's sound by `compare_gesture` or `measure` all the same. With no
  edit buffer read, the result says it played by CC.

## Checking a sound against the original

`measure` plays held notes and reads them frame by frame; given `reference_wav`, with each note's
span in it (`ref_start_s`, `ref_end_s`), it does the same to the WAV of the original and returns
synth minus reference per harmonic h2 to h8, per octave
band above h8 (h9-h16, h17-h32, h33-h64, h65-h128, each ending at its last harmonic under 16 kHz),
octave and fifth below, vibrato and attack. A recreated sound is done only after that comparison.
- Read `harmonic_err_db`: it averages every harmonic h2 to h8 and every band above h8 the reference
  has above its own floor that the take can judge, pooled over all notes, so two takes that differ
  only above the 8th harmonic do not score the same; `scored_harmonics` and `scored_bands` count
  them. That is the `present` cells (both sides above their
  floors) and the `synth_missing` cells (the reference sits well above the take's floor and the
  synth reads at that floor: the synth does not make that harmonic, and its difference is a lower
  bound; fix it in the patch, not with the input gain). `reference_null` (more than 60 dB under h1,
  such as a chip's duty null) and `below_floor` cells have nothing to match. `synth_floor` cells
  mean the take's floor sits at the reference's level there, so the take cannot judge them: only
  those call for more input gain and a retake. The take level, both
  floors and the search width sit beside every score: +/-8.8 Hz, narrower for a note under about
  94 Hz, whose frame holds 8 periods. `mean_abs_harmonic_err_db_all_cells`
  is the old mean over every cell, kept for continuity; against a chip reference it misleads.
- A take whose first note peaks under -70 dBFS, or less than 35 dB above the input noise recorded before it, is refused. Check SIGNAL and channel volume before input gain. For isolated measurements target one panel explicitly in multi-channel mode. Notes sent to switched-off units can still leave faint pitched lines even with volume at zero.
- A take with any sample at or above -0.5 dBFS is refused as clipped, naming the input gain: an overloaded input adds harmonics the synth does not make. A replay_session take that clips gets the refusal in place of its comparison.
- save_wav takes a relative .wav path, saved under the app's recordings folder; an absolute path works only inside that folder or a folder in PS3300_SAVE_DIRS.
- get_synth_status_and_patch reports the synth's identity and firmware under capabilities, and keyboard_notes_seen counts notes the synth's own keyboard sends.
- MG1 FREQUENCY reaches audio rate: 0.6 is 32.5 Hz, 0.7 is 93 Hz, 0.8 is 262 Hz, 0.9 is 687 Hz, 1.0 is about 1.9 kHz (measured 2026-12-09). The three resonator bands share one law, about f = 10^(1.80 + 2.19 x), with Q near 4.
- measure against a reference scores present cells, synth_missing cells (a harmonic the synth lacks) and synth_extra cells (a partial the synth makes where the reference has a null or its floor, scored by its excess). A closed filter or a filled-in null both cost points.
- Sweeps wider than 60 cents, gestures under 0.3 s, pitch steps and swoops go to `compare_gesture`:
  it plays one held key or one trajectory, tracks pitch and level every 5 ms on the take and on a
  span of the reference with the same tracker and band, aligns the onsets, and returns pitch RMS
  in semitones, frames within half a semitone, level RMS and step timing. The onset is the start
  of a sustained pitched sound: a click or a low thump inside the 30 dB gate does not move it, and
  neither does a release tail already sounding at the head of a span that dies away before the
  loudest frame and stays 12 dB under it. A large
  `pitch_mean_diff_semitones` with a small RMS around it is tuning, not shape.
- Give reference spans at a held note's onset; legato spans read attack as 0.
- `wrong_note` means the pitch heard is not the one expected: check footage (4' sounds as written,
  8' an octave down) or `expect_offset_semitones` before touching the patch.
- `beating_suspected` means the pitch wobble comes with a level swing at the same rate: detuned
  layers, not MG1. Read a modulation depth with `panel` set and fine detune at zero.
- Each panel's MG1 depth pot has its own dead zone; measure per panel before choosing a depth.

## Finding a preset

`list_presets` returns every preset with its category and tags, and a
count per category. Narrow it with `category` (Fundamentals, Brass, FX, Choir, Lead, Console,
Bass, Keys, Strings, Pad, Trajectory), `tag` (such as `8-bit`, `handheld`, `arcade`, `vibrato` or
an era such as `80s`) and `text` (every word must appear). Load by the
full name or the file name from that list: a part of a name that fits several presets, such as
"brass", loads nothing and returns the candidates. A Trajectory preset carries a gesture:
`load_preset` sets its starting patch, `play_factory_gesture` with its name plays it.
The genre set (presets 25 to 67) sits under Bass, Keys, Strings, Pad, Lead, Brass, FX and
Trajectory with the genre as the first tag (`acid`, `funk`, `vaporwave`, `avant-garde`, `ambient`,
`trap`, `dubstep`, `berlin-school`, `trance`, `lofi-hip-hop`, or an era such as `70s` or `80s`
for the string machine and the synth toms). Presets 51 to 67 add an ambient pad and a drone, an FM
bell, a drum machine style bass and a wobble bass, a Berlin sequence, a robot vowel voice and synth toms; each was
fitted to a render of a written target or a model, not a recording, and its description says which.
Presets 68 to 71 (tag `recreation`: a beating drone, two basses and a stab pad) and 79 (a plucked
bass) were matched to recordings of other synths. No preset has a number from 72 to 78.
When saving, give a `category` and a few lowercase `tags` so the preset groups in the picker.

## 1. Pure sine waves (there is no sine oscillator)

An ideal triangle has only odd harmonics (3rd at -19 dB), so a low cutoff leaves the fundamental.
This unit's triangle is skewed, though: on LEFT it measured h2 at -13 dB and h4 at -30 (and at 4',
key 57, filter open, h2 -13.4, h3 -32.8, h4 -23.7, h5 -30.2 dB on 2026-12-10), and the
low-pass at bass cutoffs adds its own 2nd harmonic (REC 1 at 8', key 48: h2 -21 dB at cutoff 0.3,
-10 at 0.2). That is why a stepped triangle bass as old consoles made it could not be matched. Pulse widths
measured on the RIGHT panel: REC 1 about 50%, REC 2 about 25%, PULSE about 8 to 9% (narrower than
a console's 12.5%); PWM INTENSITY does not change PULSE. Duty error varies by panel and divider (C keys
cleaner than G keys).

- `sg_waveform = triangle`, `scale = ft4`
- `cutoff = 0.13`, `kbd_filter_balance = -0.5` (keeps low keys from going quiet)
- `peak = 0.0`, `expand = 0.0`, `reso_intensity = 0.0`
- Measured: 3rd harmonic 33 to 50 dB under the fundamental from C3 to C7.

## 2. Fading poly brass (02_Fading_Poly_Brass)

Built from a published recipe for an 80s polysynth brass (one sawtooth, 4-voice unison over
9 cents, low-pass 85% with 25% resonance, no filter envelope, attack 0, decay 10 s, sustain 0,
release 80 ms, 30% reverb) and matched on the hardware:

- All three panels sawtooth at `ft8`, so the keyboard's C3 sounds C2 (play an
  octave higher than written), `fine_cents` -4.5 / 0 / +4.5 (the unison spread), and
  `vintage_drift` about 2 cents so each note beats at its own rate. Mixer 0.68 each.
- Filter: `cutoff = 0.62` (-6 dB near 7 kHz on C4), `peak = 0.3`, `expand = 0`.
- EM: `em_attack = 0`, `em_decay = 1.0`, `em_sustain = 0` (held chords fade: -5 dB at 1 s,
  -12 dB at 3.5 s), `em_release = 0.35` (about 80 ms).
- The synth has no reverb; add a medium room after it.
- `reso_intensity` 0.65 with `reso_1` / `reso_2` / `reso_3` at 0.71 / 0.77 / 0.83 (2.2, 3 and 4 kHz)
  adds the presence a plain sawtooth lacks; raising CUTOFF past 0.62 does not reach that band.
- Checked against a recording of a polysynth playing the same notes: within 2.3 dB from 125 Hz to 8 kHz.

## 3. Sci-fi hover / UFO / semi-modular FX

- All panels `pwm` at `ft8`, `sg_pwm_intensity = 0.7`, `coarse_semitones` 0.0 / +0.15 / -0.15.
- Warble: `sg_mod_on = true`, `mg1_waveform = triangle`, `mg1_freq` 0.42 / 0.46 / 0.5,
  `sg_mod_mg1 = 0.032` (about +/-50 cents measured with all three panels).
- Swirl: `reso_intensity = 0.8`, `reso_mg2_mod_on = true`, resonators 0.45 / 0.6 / 0.75,
  `mg2_freq` 0.02 / 0.03 / 0.045 (0.5 to 1.1 Hz) so the panels phase against each other.
- Cords: `suggest_patch_cables` with `{"mg1_out": 1} -> sample_hold_in` and
  `sample_hold_out1 -> {"ext_freq_control": 2}`, then `panel_2.sg_mod_ext` about 0.15.

## 4. Cluster to Chord (play_trajectory, 14000 ms, 05_Cluster_to_Chord_Trajectory)

Divide-down voices cannot glide one note at a time, so the gesture crossfades two note sets and
glides each panel's pitch, and the panels come home one at a time:

- t = 0: hold D4 to A4 chromatic (62-69). Panels LEFT/CENTER `ft4`, RIGHT `ft16` at volume 0.
  `coarse_semitones` -5 / +3 / +7, temperament scattered up to +/-90 cents, `mg1_waveform =
  pink_noise`, `mg1_freq = 0.25`, `sg_mod_mg1 = 0.025`, `cutoff = 0.5`, attack and release 0.75.
- t = 0.25: release the cluster, hold a wide E flat chord with its sixth, seventh and ninth
  (51, 58, 65, 67, 72, 74, 79).
- t = 0.5 LEFT, 0.65 CENTER, 0.8 RIGHT (`ease_in_out_cubic`): each panel in its turn takes coarse 0,
  temperament just intonation on E flat, `sg_mod_mg1 = 0`, `cutoff = 0.8` and volume 0.46 / 0.46 /
  0.48. The 16' panel sweeps down into Eb1 as it swells in, last.
- t = 1.0: hold, volumes 0.5 / 0.5 / 0.52. `play_factory_gesture` with no name plays the factory
  version.

## 5. Formant choir

- LEFT and CENTER sawtooth at `ft4`, `fine_cents` -6 / +6; RIGHT `pwm` at `ft8`,
  `sg_pwm_intensity = 0.6`, `mg2_freq = 0.03` for ensemble motion.
- Vowel "ah" (750 / 1150 / 2600 Hz): `reso_1 = 0.5`, `reso_2 = 0.59`, `reso_3 = 0.74`,
  `reso_intensity = 0.88`. "oh" is 0.41 / 0.52 / 0.74, "ee" 0.33 / 0.72 / 0.77, "oo" 0.34 / 0.49 / 0.74.
- `cutoff = 0.35`, `em_attack = 0.66` (about 1 s swell), `em_release = 0.68`.
- Leave `reso_mg2_mod_on` off (MG2 is too fast to read as a vowel morph) and skip MG1 vibrato.

## 6. Plucked trance lead (06_Trance_Lead)

A lead in the style of a late 90s trance record. The record's own lead also needs an 8-bit sample and
a multiband fuzz, which the synth cannot make.

After a published recipe (saw plus a pulse 31 semitones up, low-pass 70% with 40% resonance,
attack 0, decay 6 s, sustain 0, release 20 ms, heavy distortion). The distortion is the sound and
the synth has none: the patch is the tone to feed a fuzz or overdrive. Through about 18 dB of drive
its harmonics and its note shape each sit within 3 dB of the record; dry, no patch gets the
record's top end.

- LEFT `sawtooth` at `ft8`; RIGHT `rectangle_1` (measured 50% duty) at `ft2` with
  `coarse_semitones = 7`, 31 semitones over the saw. CENTER off. Mixer 0.68 / off / 0.35: at
  equal level the square overshoots the record's 6th harmonic by 11 dB once distorted.
- `cutoff = 0.21` (-6 dB at 2.4 kHz on the B5 key), `peak = 0.45`, `expand = 0`.
- EM: `em_attack = 0`, `em_decay = 0.15`, `em_sustain = 0.15`, `em_release = 0.1`. Each note is a
  pluck, down about 11 dB in 80 ms then held, as on the record (the recipe's 6 s decay plays flat).
- Play an octave above the written riff (8'), 16ths legato.
- Effects chain after the synth: bitcrusher (8 bits, about 8 kHz) then fuzz. The record's lead was an
  8-bit sample through a multiband fuzz; the crush puts noise between the upper harmonics as on the record.
  MG1 white noise on pitch or amp cannot do it (its noise is modulation-rate, 1 to 4 dB of floor).

## 7. Rave swoop lead (07_Rave_Swoop_Lead)

The rave sound called a hoover, all on the synth, matched against a recording of one:

- All three panels `pwm`, `sg_pwm_intensity = 0.8`; LEFT `ft16` (carries the note), CENTER `ft8`,
  RIGHT `ft2`, mixer 0.75 / 0.5 / 0.45. The recording's strong 2nd, 4th and 8th harmonics are these
  stacked octaves. `cutoff = 0.72`, `peak = 0.2`.
- Swirl: each panel's PWM from its own MG2, `mg2_freq` 0.15 / 0.36 / 0.42 (about 3, 7 and 8 Hz).
- Chorus: `sg_mod_on`, `sg_mod_mg1 = 0.012` (about +/-4 cents) with `mg1_freq` 0.18 / 0.22 / 0.26,
  plus `fine_cents` -7 / 0 / +7. The synth has no chorus effect; this is one made from vibrato.
- Swoop, virtual, no cords: the preset carries `note_swoop` {semitones 6.5, time_ms 1100,
  ease_out_quad}. Use `audition_chord` without armed entries. The workstation starts COARSE
  on all three panels 6.5 semitones high and glides back, even for a solo note. Measured on the
  synth it tracks the recording's first note within 0.5 semitone the whole way. Note auditions
  in `measure` also start a glide. Playing the window keyboard, physical keys, armed entries,
  trajectories or MIDI files does not start one. A connected synth needs a known edit buffer.
  If any 10-bit COARSE position would change on return by CC, the audition is refused.
  To play straight, use `set_note_swoop` with 0 semitones and try again.

## 8. Brightening pulse sequence (08_Brightening_Pulse_Sequence_Trajectory)

A trajectory that plays its own notes: `play_factory_gesture` with name "brightening". Keys
74 69 65 67 72 64, then 70 65 62 69 67 60, with lengths of 3 3 2 4 2 2 sixteenths in each bar, at
96 BPM (156.25 ms a sixteenth), 90% gate, five times round.
LEFT `rectangle1` `ft8`, CENTER `rectangle2` `ft4` and louder,
`fine_cents` -6 / +6, `peak = 0`, `kbd_filter_balance 0.2`. The filter envelope deepens: cutoff
0.2 to 0.45 to 0.62 while `expand` goes 0 to 0.5 to 0.8, so notes get brighter and more
percussive. RIGHT `rectangle1` `ft16` fades in from 70% to 90% (the octave drop near the end).
EXPAND 0.5 costs about 10 dB above 1 kHz at the note head; raise cutoff with it.

## 9. Mellow swell brass (09_Mellow_Swell_Brass)

Fitted to a recording of a 70s polysynth brass line. The tone is mellow: h2 about -17 dB,
h3 -25, h4 -34 under the fundamental, nothing like a bright sawtooth or PWM. All panels `triangle`; LEFT and CENTER at `ft4` (keys sound as
written: G#5 is key 80), `fine_cents` -5 / +5; RIGHT at `ft8` as the octave below that follows
every note on the recording, 13 to 20 dB under (mixer 0.7 / 0.7 / 0.37). A comparison with
the recording (measure with reference_wav) puts it at -14 to -15 dB on G#5, F5 and F#5, within 2 dB of the recording; B4 comes out 5 to 7 dB
over, because the recording has it at -20 there. That octave is the depth. The CH3 pot is steep at
the low end: 0.30 to 0.37 is +6 dB, and 0.40 overshoots.
`cutoff 0.3`, `peak 0`, `expand 0`. The record's size is a long reverb after the synth.
Swell `em_attack 0.63`, `em_sustain 0.9`, `em_release 0.72`. Vibrato `sg_mod_on`, `mg1_waveform
triangle`, `mg1_freq 0.4` (4.4 Hz), `sg_mod_mg1` set per panel in MIDI steps (n/127): LEFT 1, CENTER 3,
RIGHT 2. Each panel's depth pot has its own dead zone near zero; measured alone, steps 1 / 2 / 3
give LEFT +/-4 / 28 / over 50 cents, CENTER 0 / 3 / 21, RIGHT 1 / 12 / over 50.
For the release tail see the EM times above.

To perform a MIDI file, run `play_midi_file` with `dry_run` first and put each part on its own
panel with `groups`. Bass goes on LEFT; pads and brass on CENTER; lead, bells and harp on RIGHT.
Give each panel its sound in the same call's `patch`. A lead that should breathe like a played
instrument gets delayed vibrato from `note_automation`: `sg_mod_mg1` 0 at each onset, then 0.016
after 450 ms on notes held at least 700 ms. Keep `sg_mod_on` true on that panel, or the depth does
nothing. If the dry run returns `plan_error` about multi-channel mode, set the synth to
multi-channel before playing with groups. Starting a trajectory stops a MIDI playback and the other
way round; the result says which.

`tuning` retunes panels as the file plays, in multi-channel mode only. `adaptive_ji` plays each
chord (notes starting within 10 ms) on a silent panel after setting that panel's 12 pots to just
ratios above the chord's root (`ji_limit` 5 or 7), so a sounding note is never retuned; when all
three panels are sounding, the chord goes to the one with the fewest sounding notes and the result
lists it under `compromised_chords`. Among silent calibrated panels it picks the one whose pot grid
predicts the slowest beat for the chord, and it rounds the chord's pots together to minimise the
fastest pair beat in Hz. Once an edit buffer has been read, each retune goes as one 41h dump with
the panel's pots at 10 bits (`pot_resolution` fine, the default; cc sends 7-bit CCs; retunes due in
one 10 ms tick share a dump). The synth follows the pots' low bits: on 2026-12-10 the notes fit
the 10-bit pots at 0.233 cents RMS against 0.336 for 7-bit rounding, and pot rounding at 10 bits
added at most 0.09 Hz to any pair's beat. `plan.tuning.pot_resolution` says which path ran. Each
placement lists the pots sent and `predicted_worst_beat_hz`, a model figure to check against a
take, not a measurement: read at each panel's footage (SCALE and COARSE, `transpose_semitones`), it
counts the pots' grid and gains only, and leaves out each key's error after the calibration (never
measured), the calibration's reading error and drift (`predicted_worst_beat_leaves_out`). On
2026-12-10 movement II of Thirty-Six Strings measured above it in 58 of 60 chords, a median of 17
times it, so treat it as a floor. `scale36` reads consecutive keys as steps of a 36-note octave
(`scale_content`, `scale_root_key` default 60) and plays step d on panel d % 3. Every tuned note
starts `settle_ms` (default 30) later than written. `channel_routing: true` plays a file as
`export_gesture` writes it: each note on the panel its MIDI channel names (1 LEFT, 2 CENTER,
3 RIGHT, any other channel all three) and the file's control changes as the knobs they name.
`groups`, `tuning` and `channel_routing` each place the notes, so no two of them go together, and
`tuning` also refuses a `note_automation` entry that names a panel or sets `fine_cents` or
`temperament_cents`. Those refusals come before the mode check, so switching the synth's mode
will not help them.

## The swarm (run_swarm)

`run_swarm` holds every key, puts the 36 TEMPERAMENT pots and the three FINE controls on slow
random walks, then drops the keys outside a target chord while the walks shrink onto the chord's
landing offsets: a cloud of 49 keys condenses into a just chord. It is the station's own piece,
not a preset: the same seed walks the same path, and a different seed a different one.

- `chord` is the chord the cloud condenses onto, MIDI notes, folded into the keyboard range;
  pitch classes outside it are walked back to equal temperament as the cloud shrinks.
- `landing` is cents against equal temperament, C to B, where the chord's pitch classes end: the
  just intonation the cloud condenses onto. A just C major triad lands E and G at -13.7 and +1.96
  (5/4 and 3/2); all zeros condense onto equal temperament, a pure swarm with no chord in it.
- A leg before halfway holds every key; from halfway on it holds only the chord. Every leg
  releases its notes at its end, so the next leg's note-on is fresh, and the cloud's half-width
  shrinks from `spread_start_cents` (default 300) to `spread_end_cents` (default 3, the jitter
  that keeps a held cloud alive).
- A walk is one trajectory per leg (`leg_ms`, default 60000) played as a job, leg after leg: the
  first leg is charged before the walk starts, each later leg only as it runs, and the walk stops
  at the first leg that ends in an error or that the governor will not admit, as `search_chain`'s
  legs do. The patch stays where the last leg got to.
- The cloud is loud, every key at once, so the level guard watches it like `play_trajectory`'s.
  `dry_run` returns the plan and plays nothing; unless `resolution` is "cc" the walks stream the
  pots and FINE as edit-buffer dumps, which matters here more than most, since 39 fields move at
  once and a 7-bit pot step is about 1.6 cents.
- The landing is cents sounded: the pots are planned through each panel's pot law and its latest
  tuning correction (`use_calibration` false leaves the correction out). A chord note's landing
  its pot was not measured to reach is refused. With two legs or more the cloud has landed when
  the last leg starts, and that leg holds the chord.

## Microtuning

Each panel has 12 temperament trimpots (one per pitch class). `set_microtuning` sets them from
equal, just_intonation, pythagorean, meantone, wendy_carlos_alpha (approximated within each
octave), vintage_drift, custom_cents, or raw Scala `.scl` text. `root_note` anchors the scale
(for example "Eb" for Cluster to Chord). Pots clamp at +/-100 cents.

A CC and a 41h dump set the same 10-bit value for the same cents. The synth reads a CC v by bit
replication, (v << 3) | (v >> 4), CC 64 on 516: measured on 2026-12-10 for FINE at CC 40, 64, 68
and 100 (321.7, 516.0, 548.3, 806.3) and for one pot at CC 64 (about 517), and settled against
rounding, v x 1023/127, by FINE glides at CC 12 and 114 (96.25 and 919.71, where bit replication
gives 96 and 919 and rounding 97 and 918). The workstation uses that map,
with 0 cents on 516, so a pot or FINE moved by dump sounds where the same cents sent by CC would.
It was centred on 512 before, which put dumps 0.3 to 0.7 cents low on FINE and about 1 cent low on
a pot. COARSE, the balances and the other pots use the same map unmeasured.

This unit drifts flat, by panel and by key, and over hours: measured overnight RIGHT -21 to -30
cents, LEFT -11 to -28, CENTER -1 to -16, G keys flatter than C keys; on the afternoon of
2026-12-09, from FINE 0 and pots 0, LEFT -12 to 0 (mean -5.8), CENTER -14 to +1 (mean -7.3),
RIGHT -13 to +1 (mean -7.3), and single keys moved 2 to 6 cents within 20 minutes. `calibrate_tuning` plays the
12 pitch classes on each panel alone (multi-channel mode), reads cents off per key and proposes
`fine_cents` (the mean) and `temperament_cents` (each key's remainder); `apply` writes them as one
undo step. The pots move in steps of about 1.6 cents; before a panel's first take its pots and
FINE are sent again at the 7-bit values the patch reads, so a 10-bit playback's leftovers do not
bias the reading, and the take waits until the synth input has fallen quiet (up to 6 s, reported as
`quiet_before_take`), so a release still ringing from before the call is not read as the input's
noise, which made the first key's preflight refuse the take. It reads no key over the last key's release: when a measured panel's
`em_release` takes longer than `gap_ms` to fall 40 dB, it lengthens the gap (up to 2000 ms) and
says so in `gap_lengthened` (on 2026-12-10 a release of 0.74 read LEFT -20.7 cents mean against
-13.7 at 0.2). A panel whose release outlasts even 2000 ms (a pad's) plays its keys, the
`pot_gains` take's too, at `em_release` 0.2 instead, with no undo step, and gets its release back
before the calibration is written (`release_shortened`); the release acts after note-off and does
not move the pitch read. What does move it is held for the takes and put back the same way
(`pitch_held_still`): `sg_mod_on` goes off and a PWM wave plays as a sawtooth. A key 3 cents or
more from where the panel's last run read it, within 30 minutes, is still moving and
`unsettled_warning` names it: tell the person, and calibrate again after a few minutes of playing. `set_microtuning` overwrites the
temperament pots, so to keep a temperament and the correction, pass the temperament to
`calibrate_tuning` as `target_cents` instead. In multi-channel mode it sends every pot of its
panels again, unchanged ones too, so pots a `pot_resolution` fine playback left between 7-bit
steps land on the step their reading names; a beat servo trim or a later retune then starts from
those steps.

The pots are close to one to one from about -19 to +15 cents (gain 0.96 to 1.06 on 7 pots, mean
0.994) and not at large offsets: +50 sent sounded +52, -100 sent sounded -86 (one pot measured).
`apply_pot_law` sends each offset through that law. Up close the law is not a straight line: on
2026-12-10 its 7-bit steps ran about 0.9, 1.9 and 1.9 cents in turn on every pot swept, and pot
gains read between the same two positions agreed across all 36 pots within 0.012 RMS while gains
read between different positions ran 0.959 to 1.048. Swept by 10-bit dump the same day, each
pot is a staircase: one level of about 0.9555 cents every 4.8 to 5 values, flat between. LEFT D
and RIGHT F# change level at the same values, CENTER A 1 to 3 values off, with no hysteresis,
and the same span gave 14 to 16 levels by pot, so a level table is kept per pot. A per-pot
straight line left 0.68 cents RMS over 48 interval pairs, a staircase shared by all pots 0.44,
each pot's own levels 0.16. Pot plans read the law through one function (`InUse::for_panel`):
the shipped curve, or a measured table (per panel a run of levels, each the first and last
10-bit value it holds and its cents, with per-pot overrides) read at startup from the file
`PS3300_POT_LAW` names, else `reference/calibration/pot_law.json`, which ships: the wide sweep of
2026-12-10, all three panels, 76 to 78 levels a pot over 10-bit 330 to 700 (about -36 to +35 cents
sent), drift-corrected against anchors, a mean level of 0.952 to 0.954 cents. Where a pot changes
level repeated exactly; a key's cents over its level drift by up
to about 1 cent over minutes, so calibrate_tuning right before a take that relies on them. Under a
table a pot is sent at
the middle of a level's run, and a chord's pots choose among the nearest level and one either
side, the set whose fastest pair beats slowest. `play_midi_file`'s adaptive_ji keeps a chord's own
pots inside the table: when one would pass an end it moves the silent panel's FINE by whole 10-bit
steps and every pot the other way (`fine_shift_cents`, `fine_ten_bit` in the retune's dump), passes
over a panel no FINE can fit, and refuses the plan when none fits; pots past an end that do not
sound in the chord are listed (`retunes_past_table`). The table is read at 10-bit values, which only
41h dumps set, so under one no pot leaves by CC: the MIDI worker waits for the edit buffer, or
for a slot write to end, rather than send one. `calibrate_tuning` sets each pot by dump to the
middle of the level nearest 0 cents (or of the level holding each `table_read_at` value, such as
a `play_midi_file` plan's `calibrate_at`), whatever the last playback left, measures each key
there, and keeps the key's offset over the
table (`table_offset_cents`; `pot_gains` is refused). `set_microtuning`, `play_spectrum` with
retune and a replay plan through the table and those offsets and send by dump; a calibration
made by CC under the curve is refused under a table, and `play_midi_file` tunes only
`adaptive_ji` at `pot_resolution` fine.
The `pot_law_in_use` of a `set_microtuning` result, the `pot_law` of a `play_midi_file` plan and
the control-curves resource say which law each panel reads. `calibrate_tuning` with `pot_gains: true` measures each pot's gain between
two fixed points, the same for every pot: after a panel's 12 keys every pot goes to -14.06 cents
sent, the keys play, then +14.29, then -14.06 again, and the pots go back. Before, each gain was
read from wherever the pot stood, which made it the shared law's slope at that place (0.82 to
1.13 on 2026-12-10). The gain is the second point's take against the mean of the two at the
first, over the law's move between the points, so a drift that runs through the takes cancels;
a key whose two first-point readings differ by more than 0.5 cents gets no gain (the panel
drifted) and keeps its saved one. Three more takes, charged before anything plays (`dry_run`
states the takes and their sound at the gap the release check gives). A gain outside 0.7 to 1.3
is taken for a misread and dropped; a misread under 8.5 cents in the second point's take still
stays inside that range. The gains are saved in the profile beside the pot offsets and kept by
later runs without `pot_gains`; a run with `apply` false still replaces them. Under the shipped
curve the proposal moves each pot by its key's error over its gain, and `set_microtuning`,
the harmonic series and the JI planner start each pot from the value the calibration proposed,
which sounded the calibration's own target, and move it by the new target's distance from that one
over the pot's gain where known (the result's `per_pot_gain` lists those classes), else through the
shared law. Under a table no gain applies: each pot's levels carry what the gains measured, every
2026-12-10 gain move being a whole number of levels (14 to 17, the whole 0.937 to 1.077 spread). A preset load still adds the offsets as cents sent. Every `set_microtuning` result
gives each panel's `sounding_cents`, what each pot should sound on its 7-bit step through that law
(on a calibrated panel read as the pot plans read it: from the pot the calibration proposed, by
the pot's own gain where measured), and `sounding_error_cents`, the largest gap to the target, so
a temperament sent without the law shows where it lands off.

Harmonic series: `set_microtuning` mode `harmonic_series` tunes each pitch class to the lowest
partial of `root_note` that lands on it (h3 G +2.0, h5 E -13.7, h7 Bb -31.2, h11 F# -48.7, h13
G# +40.5, h21 F -29.2 over C; A is h27, +5.9). Partials 1 to 22 never put two offsets on one
class; h23 is the first that would. It goes through the pot law and, when `calibrate_tuning` has
run since the workstation started, adds that panel's correction and sets its FINE (the result says
which; uncalibrated, every key carries the unit's drift). `play_spectrum` does this on one panel
at 16' and plays chosen partials 1 to 16 together: from key 48 (C1) partial n is the key nearest
12 log2(n) semitones up, keys 48 to 96. The synth ignores velocity, so every partial sounds at
the same level. Give each panel its own root to hold three series.

## Patch cords (suggest_patch_cables)

Names follow the panel silkscreen.
PSU-3301 (per panel 1-3): outputs `signal_out`, `mg1_out`, `mg2_out`; inputs `ext_freq_control`,
`ext_pwm_control`, `ext_cutoff_control`, `ext_attack_control`, `ext_release_control`,
`ext_mg1_level_control`, `ext_mg1_freq_control`, `ext_peak_freq_control`.
PSU-3302: inputs `mixer_ext_input` and `ext_switch_input` (1-3), `channel_level_control`,
`total_level_control`, `sample_hold_in`, `geg_trigger_in` (1-2), `voltage_processor_in`; outputs
`channel_out` (1-3), `sample_hold_out1`, `sample_hold_out2`, `geg_out` (1-3),
`voltage_processor_out`; `junction` (1-8) are passive multiples, either end.
PS-3010 keyboard outputs: `kbd_trig_out` and `kbd_switch_out` (1-3), `momentary_out`,
`aftertouch_out`, `xy_manipulator_x`, `xy_manipulator_y`.
Numbered jacks are written as objects, for example `{"mg2_out": 1}`; single jacks as strings.
USB cannot patch or identify jacks. Recheck saved marks at both ends. Older drawings can
carry automatic ticks. Use `await_human` to ask the player. If the client cannot ask, show
the routes and use `confirm_cable_ids` only after the player confirms those exact connections.
For external pitch check `sg_mod_on` and `sg_mod_ext` on the receiving panel. For cutoff
check `cutoff_mod_on` and `cutoff_mod_ext`. EXT PEAK FREQ, EXT ATTACK and EXT RELEASE have
no separate EXT depth knob. Check the source and destination before assuming an effect.
The optional `verify_cords` changes the sound and plays notes to estimate an effect at
supported inputs. It refuses a probe that would round a 10-bit control. Check the sound
after a stop. Only `return_verified: true` confirms a matching edit buffer reply.

## Unit profile and preset pitch

`calibrate_tuning` saves each panel's result into the connected unit's profile, keyed by the
synth's Device Inquiry answer. Presets 10 to 24 and 68 to 81 store their intended pitch; loading one with
`load_preset` (or in the window) adds each panel's correction, from this server's latest
run or else the profile, and the load result's `tuning` field lists what was added, from which
source and how old it is. With no correction it says the unit is uncalibrated and the preset plays
its intended pitch. `ps3300://calibration/current` shows the profile. Every physical unit goes
through the shipped measured curves: no tool fits this unit's knob curves yet.

## Closed-loop search

`search_patch` starts a job that sets candidate patches, plays and records each, and scores it as
`measure` with a reference or `compare_gesture` does. Name 1 to 8 continuous knobs as `scope.field`
with ranges; switches, selectors, FINE, COARSE and the temperament pots are refused. A knob starts
at the live patch, at `start`, or at `start_physical` through the same measured curves as
`apply_semantic_patch`. `coordinate_descent`, the default, moves one knob at a time. `screen`
moves every knob at once over a two-level design around the incumbent (all 2^k runs for 1 to 4
knobs, 16 runs in two batches of 8 for 5 to 8), each run a candidate under the same noise rule,
then steps along the effects that clear the noise, so knobs that pay off only together move
together; it goes on one knob at a time when the takes left cannot hold a design and one run
settled (the runs and 5), and the result's strategy then reads `screen, then coordinate_descent`.
Its take count on the synth is not yet measured. `agent` waits for batches
sent with `search_propose` (1 to 8 candidates, only from the session that started the search). A
candidate is kept only when its own take and a confirming take each beat the incumbent by more
than the measured noise, which is never less than the step the comparison reports (0.1 dB, or 1
cent for pitch) and unknown before the seed gives 4 scored takes. A take against a reference is
scored from the unrounded harmonic levels over the cells the seed's takes scored, the same cells
every take, so a candidate cannot win by losing a harmonic to the floor. An `all_panels` knob over
panels that differ in that field is refused unless `start` is given: search the panels one at a
time to keep a detuned patch's panels apart. `start_check` warns when the seed starts within 4
noise widths of a perfect 0: on 2026-12-10, under the scoring before the fixed part set, the tasks
that started 3.9 and 1.9 widths out found no win. It counts from 0, not from the best the
reference allows, so it cannot spot a reference no patch in the ranges can match: when the patch
that made the reference is known, score it with measure and reference_wav first. At most 120 takes and 10 minutes, at least 9 takes, and the governor's default 60 takes in any
10 minutes caps a search near 60; a candidate starts only when the takes left, under max_takes and
under the governor's take count and its sound budget, cover it to a settled best. Every
take needs control of the synth and counts against the governor. `get_job` shows progress and, at
the end, the best patch, which the synth is left on as one undo step. A near miss with
`ahead_of_best` true has a mean better than the best's by more than the noise: measure it and the
best again, alternating, before trusting the best. Each near miss's `not_kept` says why it is not
the best (a confirming take that lost, a take that did not beat the incumbent of its time, or a
former incumbent a later candidate beat), and `near_miss_ahead` adds why it was not measured
again: the search ran out of takes or time, was stopped, or ended on its own.

## Exporting a gesture

`export_gesture` writes a trajectory, as it would play from the live patch, to a format 1 .mid
under exports/: LEFT, CENTER and RIGHT on MIDI channels 1 to 3, MIXER on channel 1, ALL PANELS on
channel 4. It plays nothing. `play_midi_file` with `channel_routing: true` plays it back with
each CC at or just before the 10 ms tick that sent it, and each note at the time the trajectory
asked for it, rounded to the millisecond and to the file's grid. The trajectory's own playback
sends each note at its exact time, so at 120 BPM a file's note lands at most half a millisecond
after it and at most about one millisecond before it. At one instant the playback sends
note-offs, then the CCs, then note-ons.

## Beats and the beating drone

Two held notes beat where a partial of one sits close to a partial of the other: with the trimmed
partial d cents from a reference partial at P Hz, the rate is P * |2^(d/1200) - 1|. So 13.2 cents
beats once a second against C3's 130.8 Hz, and the same detune beats twice as fast an octave up.
The sharp and the flat detune for one rate differ slightly (0.4 cents at 2 Hz on C3). A tempo maps
to a rate through the throbs per beat: 120 BPM at one throb a beat is 2 Hz. A FINE CC step is about
1.57 cents (7.25 BPM at a 2 Hz beat on C3); at 10 bits in a 41h dump 0.188 to 0.194 cents,
measured under the beat lock on 2026-12-10, so ten_bit is the path to hold a tempo within 1 BPM.
Within two FINE steps of the target the servo moves one step a reading at most, so one outlying
reading cannot set it ringing. Once settled it leaves a grid point only on evidence that counts
the readings' correlation: successive readings at one FINE correlate about 0.6 on the synth, so
48 of them say about as much as 13 independent ones. The result counts the hold from the first locked reading within
1 BPM (`settled_after_s`) and gives the longest unbroken run within 1 BPM, the measure the
15-minute criterion names. `hold_beating_drone` holds 2 or 3 notes on their own panels, reads the beat from the
band around the coincident partials (unison, octave, fifth, third), and trims FINE with a PI servo
to a target_hz or a tempo_bpm. FINE starts where the plan puts the target, through both panels'
calibrations when both have one, not at the live FINE: a 4 s window reads nothing under 0.5 Hz, so
a pair left at the coincidence never locked. It probes which side of the coincidence it is on
first, and before that is known two windows with no reading move FINE back to where its search last
was or out by the target detune either way. The governor
counts the whole hold (up to 20 minutes) as sound. It stops on cancel_job, PANIC, a takeover, a
level-guard trip, a trajectory starting, a MIDI file starting that plays on or changes one of its
panels, its patch included, or an edit that sets FINE, COARSE, SCALE or TEMPERAMENT on one of its panels
(apply_semantic_patch, set_microtuning, load_preset, play_factory_gesture stop it first and name it under
stopped_drone; other fields leave it running). A file routed by groups to the panel it leaves free plays alongside it, for a line over the
drone; keep that line's partials out of the estimator band the plan reports. While locked it writes the pair's drift to the unit's
drift log, which `calibrate_tuning` also writes; `ps3300://calibration/current` shows the trend per
panel and per pair under drift. An entry written while `record_session` records names the session.

Beat clocks. Each panel has one TEMPERAMENT pot per pitch class, and it detunes every octave of
that class on its panel alike, so one detune between a key on two panels beats at r, 2r, 4r and 8r
on four held octaves: a rhythm with no sequencer. `hold_beat_clocks` plans such clocks (a reference
key, a trimmed key, the partials that beat, a rate or throbs of a tempo) or a chord whose unisons
beat in its ratios: under ratios_by just both panels sit in just intonation and the trimmed panel
moves on FINE alone, so a major triad's unisons beat 4:5:6. The rates are not all free: on one
pitch class LEFT to CENTER and CENTER to RIGHT fix LEFT to RIGHT, and a second clock on the same two
pots an octave up must ask twice the rate; the plan refuses anything else and lists the beats it
fixes as derived. Every pot is placed at the middle of a level of the measured table, so a clock
carries up to half that pot's own level of error (the table's levels average 0.95 cents and reach
1.10), about 0.018 Hz on a 65 Hz partial and 0.144 Hz on 523, and a clock that closes a loop
carries every pot round it: plan clocks on the lowest partial that gives the rate. Where a panel's pots cannot
reach (8 Hz on C3 is 103 cents, a pot about -35 to +37), FINE carries the common part. Each clock's
band shows the partials that share it; muddy means several rates mix there. It plans only in
this build (dry_run true); `hold_beating_drone` holds one clock live.

## MG1 as an audio-rate FM source

Measured on this unit (reference/measured-response.md, Phase 0 spike e, 2026-12-09): MG1 on pitch
at a small depth on a 4.2 kHz carrier, the rate read from the spacing of the FM sideband pairs.
`mg1_freq` 0.60 = 32.5 Hz, 0.65 = 57, 0.70 = 92.8, 0.75 = 147.5, 0.80 = 261.5, 0.85 = 425,
0.90 = 687, 0.95 = 1201, 1.00 = 1922 Hz. From 0.3 up, log10 of the rate rises about 4.3 per unit of
knob, and the top matches the manual's 2 kHz, so MG1 reaches audio rate from about 0.72. The 0.95
and 1.00 points were read by hand from the pair spectrum. A steady 6 Hz pair 29 dB under the
carrier (matching MG2's 5.8 Hz at 0.3) sat on every take. Not measured: the pitch depth at audio
rate (the `sg_mod_mg1` curve was read at 4.4 Hz), sideband levels on the unit, and how steady a
harmonic ratio stays as MG1 drifts.

`explore_modulation` sets one panel's `sg_mod_on`, `sg_mod_mg1`, `mg1_freq` and `mg1_waveform` in
one undo step, plays 1 to 4 keys on that panel alone (multi-channel mode) while recording under the
level guard, and reads each key's sidebands: the carrier, the spacing (the rate MG1 ran at, beside
the curve's rate for the CC sent), the level of each order's lower and upper sideband re the
carrier, and the ratio of rate to carrier: harmonic when it is within 5 cents of p/q with q up to 6
(every line then sits on the series of carrier/q), inharmonic otherwise, sub-audio under 20 Hz.
Depth is an index (half the peak-to-peak deviation in Hz over the rate) on the lowest key, cents,
or the knob. The rate must stay under 0.8 of the lowest key's pitch, so the lower sidebands do not
fold through 0 Hz; for rates near 2 kHz play high keys at `ft2`. On a pitch CV the bend is
exponential: at large depth the carrier reads sharp of the key and the two sides of an order differ.
Between 0.6 and 1.0 one CC step of `mg1_freq` moves the rate 7.6 to 9.4% (the table above, per
step), so a harmonic ratio is reached by moving the carrier instead: an inharmonic reading gives,
under `ratio.to_harmonic`, the carrier the nearest p/q needs and the cents to move it (FINE or the
key's pot).

The carrier is always a line: one within 20 dB of the strongest line within 2 semitones of the
key's pitch, chosen among those by the most level-symmetric sideband pairs about it. On the synth a
nearly closed filter once let folded and filtered lines pair about 217.42 Hz, where nothing
sounded, beside the real carrier at 228.61 Hz and -40.5 dBFS, and in a chord the carriers at 222.52
and 298.32 Hz paired about 260.4 Hz. A reading is trusted only when its carrier stands 20 dB over
the floor and no more than 30 dB under the strongest line read (`strongest_line_db_re_carrier`).
In a chord each key is read with the other keys' carriers and the lines about them at the rate set
left out (`other_keys_lines_hz`); a side on another key's line reads as missing. A line on the key's
own carrier or comb is kept for pairing even when another key's comb runs through it, as at a
harmonic rate in a consonant chord (260 and 390 Hz by 130), where leaving it out once read the
lower key 11 cents off and refused the upper. Each side's level
comes from a local peak within half a bin of its place, so a line a bin or two away does not stand
in for a weak side.

## Policies and the talkbox

`run_policy` runs a policy as a job: every 10 ms it reads the voice on the hub's mic input (F1,
F2, F3, level, pitch), the keys held on the synth's own keyboard (they arrive on channel 1 at
velocity 64) and the time, and moves patch fields by its rules. A rule smooths its input (one
pole, `smoothing_ms`; frequencies in octaves), maps it (`linear` in knob or physical units, or
`follow`, a Hz input onto a Hz field through its measured curve), and sends a new CC only when the
value has moved `hysteresis_steps` (at least one 7-bit step) and `max_rate_hz` allows. At most 32
rules and 33 outputs; no expressions, no loops. The speaker saver applies to all of it, and a
policy runs only while the saver is on. `factory: "talkbox"` sets RESONANCE INT 0.85 and then
sends F1, F2 and F3 to resonator bands 1 to 3 of every panel and the voice level to each panel's
volume: formants are per panel, so a chord shares one vowel. Over the keys it also takes Sing's
expression, listening to the voice as sung notes it does not play (`sung_notes` with no voices):
the cutoff follows the singer's own brightening (`voice_bright_db`), FINE carries their vibrato
and nothing else (`voice_wobble_cents`), the highest key held sets LEFT's and CENTER's RESONANCE
INT (0.7 at key 48 to 0.95 at key 96), and breath flattens RIGHT's (`voice_breathiness`: the
voice's breath and cepstral peak against the singer's own this run). `factory: "match"` comes
nearer the voice: every 10 ms it solves all nine resonators, the cutoffs and the volumes together
for the sound nearest the voice's whole spectrum (`voice_match`), 3.6 dB off on the synth where the
talkbox's settings stood 6.8 off. It sets its own sawtooth sound on all three panels while it runs
and the patch comes back after; low keys match best. With no key held it plays the note sung on all
three panels, bent with the voice on FINE; a key pressed takes over at once, and the voice plays
again 500 ms after the last is let go (`sung_notes.keys_first_ms`). In the talkbox and Match an "s" or "sh" turns
RIGHT's own keys to a hiss while it lasts, LEFT and CENTER ducked (switch `hiss` on `voice_consonant_own_db`: MG1 pink
noise into their pitch, cutoff open, RESONANCE INT 1.0, the volume on the consonant level, the
resonators on the HF centroid), and RIGHT's patch comes back after; no notes are added. Voice mode
does the same four on LEFT and CENTER, the breath on CENTER. Both read the level against the
singer's own loudest this run and over the room's noise (`voice_level_own_db`, `voice_band_own_db`,
`voice_consonant_own_db`; they need `sung_notes`), so the mic's gain needs no map of its own. Start
with `dry_run: true` to get it written out, change it, and swap it while it runs with
`update_policy`. The result reports the CCs per field and the latency from mic sample to CC sent;
the synth adds its own 8.2 ms from MIDI to sound. A trajectory or MIDI file rewrites the sound
every tick, so starting one stops a running policy, and run_policy is refused while one plays.
However a run stops (its length, cancel_job, PANIC, the window, a playback starting), every field
it moved, its setup included, goes back to its value from before the run, so the talkbox never
leaves the volumes at a silent voice's 0; a field the person or another edit moved during the run
keeps their value, and the result's `restored` lists both. A channel volume the person set, or an
edit set during the run, is the most the policy reaches on that panel, scaled in dB under it; one the
sound came with limits nothing. A saved sentence is one voice on three panels, so the lowest of those
settings holds all three down and one at 0 silences it: `silent` under `phrase` in get_job then says
so. A panel the person switched off stays off, and `panels_off` in
get_job names it. `mixer_under_run` in the status gives each channel's setting and level.

`factory: "voice"`: LEFT and CENTER are a two-band vocoder (250 to 900 and 900 to 3000 Hz, their
resonators on F1 and F2), and the keys held on the keyboard also sound on CENTER. RIGHT is set
once to a pink-noise hiss holding keys 84 to 95 for the whole run, silent until its volume follows
`voice_consonant_own_db` (the power above 2.5 kHz times its share of the whole, from one 20 ms
spectrum, against the singer's loud level): an "s" or "sh" opens it through 5 ms of smoothing and one volume CC, with no switch,
and its resonators follow the HF centroid. On a vowel RIGHT stays shut. LEFT's and CENTER's volumes
carry a `duck` on the same consonant level (whole at -40 dB, 0 at -36, 5 ms attack, 25 ms
release), so as RIGHT opens they go to 0 and an "s" or "sh" replaces the tone instead of layering
over it; without it an "sh" held CENTER open, its 900 to 3000 Hz band over CENTER's floor. A rule's
`duck` (input, `from`, `attack_ms`, `release_ms`) scales its value toward the low end of its range
in any policy. On hardware on 2026-12-11 the hiss reached half its rise 25 to 37 ms
after the voice's 3 to 10 kHz band did, over five "s" onsets, and fell 2 to 33 ms after it. The
175 to 190 ms first read there was the two capture_last calls that saved the mic and the synth,
about 149 ms apart, not the app: time a voice against the synth with capture_last input both or
record_session. It needs multi-channel mode. A policy can read
`voice_band_dbfs` (with `band_hz`), `voice_unvoiced`, `voice_hf_centroid_hz`,
`voice_consonant_dbfs`, `voice_air_db` (breath: 5 to 10 kHz over 2 to 5 kHz, dB), and
`voice_head` (head voice or falsetto, in standard deviations from plain singing at the same
pitch, started from recorded singers and becoming the singer's own) and `voice_fry` (0 to 8
semitones: 8 where the voice's pulses stand 12 ms or more apart, from 9 ms how far the pitch is
under C3, 0 with no separate pulses), hold up to three switches (a patch and keys while an input is
past its threshold; a switch may read `voice_head` and `voice_fry`), `mirror_keys` and `held_notes` (keys held from start to stop); a run's notes are
released however it stops, and its setup is put back. If a panel stays silent or always loud, move its map with `dry_run` and
`update_policy`.

The keyboard gives a policy more than which keys are down (`keys_held`, a count; `key_lowest` and
`key_highest`, MIDI notes, absent with no key). Three inputs read the playing gesture from the
same held-key list, timed on the run's own ticks, and any rule, switch, duck or motion drive may
read them: `key_held_s` (how long the newest key still down has been held, s: 0 on the tick it
goes down and 0 with no key; when the newest of two is let go it reads the older one's time),
`key_interval_semitones` (the step from the key pressed before to the key pressed last, signed,
-127 to 127: 0 until two keys have been pressed, kept after the keys are let go; keys that go
down on one tick count from the lowest up) and `key_rate_hz` (presses per second over the last
2 s, in steps of 0.5: each key of a chord is a press, a release is not). They are never absent
and need no mic. No factory policy reads them.

Talkbox, match, voice, sing and robot play from the keys alone (`key_voice`). While a key is down and no
voice is over the gate, the key stands in for the voice: every rule reads a level, a pitch, formants,
bands and a brightness worked out from the key, so the mode does what it does under a voice. A press
opens from a closed vowel to an open one, each press takes another vowel, a held key moves on from
vowel to vowel, and the release closes. The newest key is the note, keys pressed together count as
one press of the lowest, and faster playing and wider leaps are louder. In sing a key is the note
sung and its chord sounds. A voice over the gate leads, with a fade of 100 ms at either change.
`key_voice` takes `level_db` (how far over the singer's own loud level the keys speak at their
loudest, -24 to 24, 0 when absent) and
`consonants` (the share of presses that start on an "s", 0 to 1), and needs `sung_notes`; the report's
`key_voice` counts the syllables.

These five, chirp, chirp_voice and weird need no mic: they start without one, go on from the keys when it
stops, and read one again once it delivers. `mic_missing` in the result says why there is none. A
policy that only a voice moves, and vocoder, still need the mic. A program's run hears the live mic
only while the person has Allow recording on, in Settings under Microphone access for local assistants.

A policy can also read the synth's own output as the hub hears it (`synth_level_dbfs`,
`synth_pitch_midi`, `synth_pitch_hz`, `synth_hf_centroid_hz`, and `synth_band_dbfs` with
`band_hz`), so the chord the policy plays is what its rules hear next: the synth listens to
itself. The same analysis runs on it as on the mic, but a synth has no formants and no
articulation: there is no formant, unvoiced or consonant input for it, and its bands live in
their own list, so a policy may read the mic in one range and the synth in another. It needs the
hub's synth input open, which `--audio-input` at launch gives. A rule that reads the synth closes
a loop: it hears what it is playing, so keep the rule small (a touch of the level or a gentle
follow of the loudest partial) and let the level guard, the speaker saver and the run's own
length cap what it can do.

`factory: "sing"`: sing a melody, or press its notes. The sung pitch, rounded to a key, plays a just
major triad at the sung pitch: the root on LEFT, the fifth on CENTER, the major third an octave up
on RIGHT, all an octave up on the keys so the 8' footage sounds where the voice is. Each panel's pots
are detuned for the run, CENTER +2.0 cents and RIGHT -13.7 (3/2 and 5/2 against equal temperament),
planned through the pot law as `set_microtuning` plans them, so the chord is pure on any root; the
restore puts every pot back, at 10 bits under the measured pot law table (it needs the edit
buffer read). A note starts once the pitch holds within half a semitone for 20 ms over the note
gate (-48 dBFS at the window's +6 dB), moves only when the pitch stands 70 cents from the key for
80 ms (100 ms for a leap of an octave or more, which is how the tracker's octave errors look), so
a vibrato of +/-30 cents does not retrigger, and only once the median pitch over the last 200 ms
has left the key too, so a vibrato of +/-100 cents does not either (`sung_notes.centre_ms`; Quick
judges each reading), puts the new chord on before the old one goes off,
and ends 150 ms after the voice; the setting `sing_chords` quick makes both 40 ms. A reading with
half its power above 2 kHz (an "s") or a pitch at the tracker's 65 Hz floor starts nothing. The
voice shapes the chord: `voice_pitch_off_cents`, its distance from the key, bends FINE on every
panel, so vibrato and slides carry over (the setting `sing_pitch` corrected, `sung_notes.pitch`,
bends to the note itself and the vibrato alone, so slides step and off notes sound in tune); a move within 200 ms of the voice's last one (a trill, a
fast run, a melisma) holds the chord until the voice stands 200 ms on one note, and through it
LEFT alone bends with the voice while CENTER and RIGHT (`voice_chord_off_cents`) stay on the note
held (`sung_notes.ornament_ms`, 0 for a move on every note); a note sung straight for 0.5 to 0.7 s
takes on a vibrato of the chord's own (MG1 triangle into pitch on LEFT and CENTER at 4.0 and
4.8 Hz, at the smallest depth step each pot makes, LEFT 1 and CENTER 2; at C3 on 2026-12-18 they
read 20 and 13 cents peak to peak), dropped on the tick the singer's own vibrato passes 60 cents
peak to peak
(`voice_straight_ms`, `voice_vibrato_cents`) or the note moves; its formants set the resonators, holding the vowel read
lower down from F sharp 4 up, where the formant reading finds a harmonic; a note begun on a consonant burst (`voice_attack_ms`)
starts LEFT and CENTER at once; its level against that singer's own loud level opens LEFT
first, then CENTER and RIGHT (`voice_level_held_own_db`, `voice_level_line_own_db`: 0 at the 95th
percentile of the levels the run has sung, never under the note gate plus 18 dB; LEFT from 24 dB under
to CC 100 at it, CENTER and RIGHT from 18 dB under to 0.68), so a swell's loudest reaches the
volumes' tops and its middle sits under them whatever the mic's gain, and opens the cutoff as far as that singer's own voice brightens at that
level (`voice_bright_db`: the slope of its 2 to 5 kHz weight against its level, learned as it sings
within each note it plays, starting at 0.77 dB per dB and kept between 0.3 and 2, times
the level less its mean; -8 to +8 dB takes the cutoff from 0.36 to 0.72). CENTER and RIGHT also
bloom on the line's shape: a note reached by a leap of a major third or more
from the last note held 150 ms reads 6 dB louder on their map, and a note above that one 3 dB louder;
the setting `sing_meter` ({"beats": 3, "bpm": 120}, off by default) adds 3 dB to a note that starts
within a tenth of a beat of the downbeat, the first note sung being beat 1, and 1.5 dB on the middle
beat of 4 or 6; the whole lift applies from 18 dB under the loud level down, less nearer it, none at
it. A note held 250 ms or longer keeps its
volume as the voice stops and ends on its own release, which follows its length counted at most
two beats of the line's tempo (`voice_ring_ms`): up to 650 ms in a slow line, short in a fast one;
a shorter note stops with the voice. `voice_sung_register`, where the note sits in
the range the run has sung (learned as it goes, 5th to 95th percentile of the notes started, at
least an octave), sets RESONANCE INT on LEFT and CENTER from 0.7 low to 0.95 high, so high notes
ring more open in a bass's range and a soprano's alike. With no key every note plays the same major
chord; the setting `sing_key` (a tonic and major or minor) gives each note of the key its own major
or minor chord, tuned pure by FINE, and lets the notes between bend it. Ask for the song's key, or
set it from what is sung, before a melody is played with Sing; `{"scale": "auto"}` has the run find
it from the notes sung (Temperley's key profiles, each note rounded against the singer's
own tuning, the lowest settled note counting for its tonic, after 10 notes, changing only on a lead
held over 3 notes), playing as with no key until then. On VocalSet's three songs it ended on the
key sung in 89 of 97 takes. get_job gives the key found as `sing_key_found`. An "s",
an "sh" or a breath with most of its power above 2 kHz borrows RIGHT: the switch `hiss` turns its
third into twelve keys of MG1 pink noise while the consonant level lasts, LEFT and CENTER ducked
under it, and gives it back 40 ms after the keys let go. A held note carries no breath of its own,
since all three panels play the chord. Head voice or falsetto (`voice_head` at 1.15 or over,
smoothed 500 ms) turns LEFT's and CENTER's SG WAVE FORM to triangle, the purest wave, until it
falls to 0.25; vocal fry (`voice_fry` at 5 or over, smoothed 400 ms)
turns on LEFT's AMP MOD from MG1 at 40 Hz for a growl. Talkbox does the same with LEFT and CENTER, voice mode with LEFT alone;
both set the growl's AM depth and MG1 triangle in the switch. Breathy singing can read as head
voice; belt reads as chest. Mixed voice plays between chest and falsetto: the cutoff darkens by up
to 8 dB of `voice_bright_db` as `voice_head` climbs to 1.15, in all three modes. It needs multi-channel mode.

Two characters take the same voice further from a person. Factory `robot` is match with the pitch made
a machine's: the words keep the voice's spectrum, the note holds flat until the voice has left it by
2 semitones for 200 ms and then steps, nothing bends, LEFT sounds an octave under, CENTER and RIGHT
stand 9 cents either side, and CENTER's loudness beats at 70 Hz. A held key chooses the note. Factory
`chirp` drops the words: three triangle whistles three and four octaves over the voice, LEFT's COARSE on
the second formant (900 Hz is -7 semitones, 2300 is +7) and CENTER's on the first the other way up, so
vowels are pitches and diphthongs swoops; loudness brings in RIGHT's two-tone siren and shakes LEFT
into a scream, and an "s" plays falling chirps on RIGHT. Held keys play it with no voice: while a key
is down LEFT performs a `character` ({name: chirp, panel}), phrases improvised from the 154
syllables of an original machine voice, written as chirps, glides, warbles, steady beeps and falls and
taken from no recording, by SCALE, COARSE, wave form, CUTOFF, MG1 at audio rate
and the mixer, with no note sent; the key transposes it from the character's home key, where it
sounds as written or as recorded (90 for `chirp`; the job's `character.home_key`, the key on which SCALE and
COARSE reach the most of that character's pitch), and each press starts a new phrase. How the keys
are played steers it (`steer: keys`, which Chirp sets; a policy without it is not steered): an
energy of 0.5 on one held key, where it talks as learned with nothing leaned on, rises with the
presses a second to 1 at 4 a second, a leap between two presses adds up to 0.4 for about a
second, and it falls back within a few seconds of the playing stopping.
A higher energy leans the draw toward the louder, wider, buzzier syllables without leaving the
learned order, and shortens the rests (twice as long at 0, half as long at 1); a lower one, which
only `energy_input` reaches, leans to the quiet ones. In the engine `chirp` sounds 36%, 59%
and 74% of the time at energy 0, 0.5 and 1. The sizes are design choices not yet judged by ear. `energy_input`
({input, from}) lets a level, a pitch, a key input or time_s conduct the energy in place of the
keys, and the job report gives `character.energy`. With `sung_notes` it also takes the voice's level
or consonant level against its own loud level. A level reads all the time, so give it a `when`
({switch, on}) and it conducts only while that switch is in that state; the keys steer the rest of
the time. `recite: true` plays the recordings in their own order in place of improvising: a held key
runs through them phrase by phrase and round again, each key going down starts the next phrase, and
the report gives `character.recite` as {phrase, phrases}. For `chirp` a phrase is one of its 16 written
phrases; the rest between two phrases is 0.35 to 0.69 s, and the
energy only moves the rests. A rule's `strike` (fall, rise, blip, wobble or any, with `ms`, `depth`
and `seed`; under any the key picks the shape) is a one-shot move on a key going down, as on Weird.
It needs multi-channel mode. set_settings `sloppy` ({on, amount_pct, seed}) loosens every mode: strikes start up
to 40 ms late and vary in size and length, and the knobs a mode moves wander a little; volumes stay
exact and one seed repeats. To make another
character, dry_run one of these in run_policy, change the policy it returns, and try it on a recorded
voice with replay_voice's `policy`.

Factory `chirp_voice` turns `chirp` around: the voice makes no whistles, it makes the character talk.
Talk and the character answers in its own language. With no key held LEFT performs the character
chirp's keys perform for as long as the voice sounds, a louder voice agitates it, a higher one
lifts its register by up to an octave and a lower one lowers it, an "s" plays the same falling chirps on
RIGHT, and CENTER rests. Held keys perform it as in chirp and come first. None of chirp's mouth,
jaw, level, bend or scream rules is in it. It performs the settings' `stage_character`, needs
multi-channel mode, and the window's Stage switch has no position for it: run_policy and
replay_voice start it.

It is built from fields a policy of your own can use. A character's `when` ({switch, on: true})
makes it perform while that switch is on. The switch must hold `notes` on the character's panel:
the character sends no note, so those keys are what sounds, and the highest is the key it reads
for its register. `notes` with a panel and no `keys` holds the character's home key, where it
sounds as recorded. A `when` whose switch holds no note on that panel is refused and says so. The
switch turning on starts a new phrase, as a press does. That switch keeps its keys down until it
turns off, its `release_ms` included. A pause shorter than the release goes on in the same
phrase with the note still sounding. Ordinary switches stop their keys when the value falls,
unless a notes-only switch waits for continuous quiet with `quiet_ms`. Held keys
come first: a key pressed while the switch performs starts a new phrase on that key and rests the
switch's keys on the panel, and when the last key is let go with the switch still on the phrase
goes on, on the switch's key, one tick later. On CENTER or RIGHT a held key sounds the panel only
through `mirror_keys`, as with no switch. With neither a key nor the switch the run ends: the
panel's volume goes to 0 and its fields go back. The switch's key is let go when the switch turns
off and however the policy stops. `lift_input` ({input, from, semitones}) moves the register:
semitones, -24 to 24 at each end of `from`, added to each syllable as it is drawn and before it is
kept inside the character's own range. It holds its last reading while the input reads nothing,
starts each phrase from 0, and takes what `energy_input` takes or `voice_sung_register`. A dry
run's plan gives `character_by_switch` ({switch, key}); the job report gives
`character.runs_by_switch` and `character.lift_semitones`.

In chirp_voice the switch `voice` reads voice_level_own_db, turns on at -24 dB and off at -30 dB
with `release_ms` 250 and `hold_ms` 0, and lists no keys, so it holds the character's home key on
LEFT (90 for `chirp`); the energy runs from 12 dB under
the loud level to the loud level; the lift runs from -12 to 12 semitones over
`voice_sung_register`. Those levels are for a sensitivity of +6 dB, where run_policy builds it;
replay_voice builds it at its `sensitivity_db`. In the engine the key goes down on the voice's
second tick and the run ends, with the key let go, 26 ticks after the voice stops. Every size is a
design choice: it has not been played on the synth, the lift reads only while `sung_notes` hears a
note and has not been tried on speech, and with speakers in the room the character's own sound
reaches the mic: echo cancelling takes the synth out, and whether what is left holds the switch on
is not known.

`learn_character` makes the keys talk in another voice. Give it a `name` and `files`, WAV recordings
under recordings/ or the voice corpus: each is read every 10 ms as pitch, level, brightness and
buzz and cut into syllables at rests and at pitch steps over 2.5 semitones; every syllable is kept
whole, classed by length, shape and register, with which class followed which two. It needs at
least 20 syllables between the files, a few seconds of a lively voice, and more gives more to
improvise from. The character is kept as characters/<name>.json in the data folder, and a policy
performs it with `character` ({name, panel}) as chirp's is performed, inside the recordings' own
pitch range. The result gives the seconds read, the syllables, phrases, classes and contexts
counted, and the path it was saved to. `list` true lists the characters there are. It reads files
only: it plays nothing and needs no control. What comes out is the recording's movement on one panel's knobs, a triangle,
sawtooth or pulse with the filter and MG1, so a voice with words keeps its melody and rhythm and
loses the words. Judge a new character by ear, and by a take compared with its recordings.
For two original designs, choose Bright for high, clipped replies or Low for deep,
slower bends. Each plays at its designed pitch on C6 (84). Hold a key for a phrase and release
to stop. These are control contours played by the instrument. No recorded voice plays.
Choose the character Chirp performs with set_settings `stage_character` and its
name, or CHARACTER in the window's Stage while Chirp runs. Factory chirp and factory chirp_voice in
run_policy and replay_voice, and Chirp from the window, all read that setting (`chirp` by default).
Chirp running from the window takes a change at once, with a new phrase and no restart; any other takes it when
it next starts. A name with no character is refused with the list of those there are. When the
saved one's file is gone Chirp plays `chirp`, the log says why, and get_settings gives
`stage_character_now` ({plays, fell_back_because}). A scene keeps the character.

`fit` in place of `files` scores recordings against the character `name`, built-in or learned, and
saves nothing: give it 1 to 64 WAVs named as `files` names them. It asks whether their syllables
stand in an order the character's order predicts. `bits_per_syllable` is the mean number of bits
that order needs to say each syllable's class after the two before it; lower is likelier, and 5.6
is a guess among the 48 classes a syllable can fall in. It comes with two baselines of 1000 seeded shuffles made inside
each recording. `gap_bits` and `gap_sd` are against the same syllables shuffled one by one.
`sound_gap_bits` and `sound_gap_sd` are against the same sounds shuffled whole, a sound being a run
of syllables with no rest between them, with the syllables inside each left in order. Judge a
performance by the sounds: one sweep is cut into several syllables, and those pieces keep an order
of their own whoever made the sweep, so random movement on the synth read 4.3 standard deviations
under its syllable shuffles and level with its sound shuffles. 3 standard deviations or more read
as the character's order, 2 to 3 as a weak sign, less as none, and `reading` says so in plain
sentences. `overall` is all the files together and `files` has a row each, a file scored alone.
One short take holds few sounds and can miss 3 by chance, so score several takes in one call and read
`overall`. It reads the
order of syllable classes as cut, nothing of timbre or level, and a character's own source
recordings read lower than new ones would (`known_share` is 1 for them).

Factory `vocoder` speaks with the voice in the settings. set_settings `voice` moves its six dials (words, size,
machine, choir, breath, strange), starts from a character or a kept voice, blends toward another and
keeps one by name; the window's Vocoder takes it as it runs. `sounds_like` names a WAV of someone
speaking or singing, and the words take on that voice's average tone, as far as `sounds_like_pct`
says. It is the tone and not the person: pitch, accent and timing stay the speaker's.

Strange noises come from a rule's `motion`: the engine's own movement, added to the value the rule
reads, up to 100 times a second on every output at once. Shapes are sine, steps (sample and hold), glide,
chop (all the way up or down) and chaos (the Lorenz attractor); `rate_hz` and `depth` are each [at
rest, driven in full], and `rate_by` and `depth_by` name an input that drives them, such as
voice_level_own_db or key_highest. Each panel takes its own path, and `seed` picks another. For a knob
that only moves, map time_s to the middle of its range at both ends, give the `range`, and set
max_rate_hz 100 and smoothing_ms 0. Factory `weird` is the worked example: nine knobs on three panels,
MG1 at audio rate into the pitch and AMP MOD, wilder with a louder voice and faster with the mouth
and higher keys. Held keys play it with no voice.

`replay_voice` tests a Stage mode with no one at the mic: `file` is a take from corpus/voice by
name ("sing1", "sing1b", "sing2", "paired_A" and the others its README lists) or a .wav under
corpus/voice, the app's recordings folder or PS3300_SAVE_DIRS, `factory` is talkbox, match, voice, sing, robot, chirp, weird or vocoder (or give a `policy` of your own), as the window's Stage
switch runs it at `sensitivity_db` (default +6, the switch's start and the level the sing takes
were sung at). `factory` also takes chirp_voice, which the switch has no position for, at the
same sensitivity. The hub's mic input is swapped for one fed from the file in real time at its own
rate. The mode runs as a run_policy job for the file plus 1 s. The same checks apply as for
run_policy. Replay also cannot start while analog speech reserves the mic for private use or
another replay holds the input. When the replay ends, even after cancellation or PANIC, the hub
restores the original mic or empty input only if the replay still holds it. A new mic selected
during replay stays selected.
The job's result is run_policy's report with `replay` added (the file, its rate and length, and
what happened to the mic); `save_wav` writes the synth and the replayed voice cut to one moment,
as capture_last's input both, and with vocoder the words as a third file, `<name>_vocoder.wav`.
The computer makes those words and the synth plays the plain chord, so judge them from that file
with the synth silent. A name already there gets a number and no file is replaced. The same takes
run offline in the test suite, so a replay's notes can be checked against what the code predicts
for that file.

When the person runs a mode from the window's Stage switch, every call that plays or edits is refused until they turn it off: the
window wins. The same holds while a job or a take the person started from the window runs, until
it ends. Read-only calls still work.

## The atlas: what the person liked

When the person at the synth says what they think of a sound, keep it: `rate_sound` with a rating
from 1 to 5 and their own tags stores the live patch as knobs and, per panel, read through this
unit's measured curves (cutoff_hz, reso_1_hz to reso_3_hz, the envelope in ms, the MG rates in Hz,
sg_mod_mg1_cents), with the unit's identity and the age of the tuning calibration. Search it in
physical units, not knob values: the same SG MG1 INTENSITY step is +/-4 cents on LEFT and 0 on
CENTER. `query_atlas` filters by tags, rating and ranges such as cutoff_hz 500 to 2000 on any
sounding panel, and returns each kept sound's knobs for `apply_semantic_patch`. A rating's
cutoff_hz is read on A3 (key 57), an explored point's on the key it played; each panel names its
`cutoff_key`. Before designing
for this person, ask the atlas what they rated highly.

`explore_region` maps the sounds near the live patch: it moves 1 to 8 continuous knobs inside a
box around their live values, takes up to 60 points (the live patch first), holds one key per
point with the level guard on, and adds each point to the atlas with rating 0, the tags explored
and the region's name, the same physical summary a rating gets, and what the take sounded like
(level, pitch, h2 to h8, spectral centroid, attack, sustain, release). `query_atlas` with tags
["explored"] and a physical range reads them back; min_rating 1 leaves them out. Each take starts
once the synth input has fallen quiet (up to 6 s, as a replay's take does), so a long release from
the point before is not read as this point's sound or refused as input noise; each point's
`quiet_before_take` says how long it waited. The run is one undo step and puts back the patch it
started from. A trajectory, play_factory_gesture or a MIDI file started while explore_region or
search_patch runs ends that job: a playback rewrites the knobs every tick, so the take it started in
is not kept. Start a gesture after the job, or cancel_job first.

## Sessions: record a piece, play it again

`record_session` with action start and a name records the hub's synth input, the mic when it is
open, and any further input channels named in stems, each to its own WAV under
recordings/sessions/<name>/, and returns once every stem is writing. Then play: every call from any
session that plays, changes the patch or stops the sound is noted with its arguments and time.
Action stop writes manifest.json: the unit, its firmware and MIDI mode, the tuning calibration and
its age, the start and end patch, the calls with their offsets, the presets loaded and the
trajectories and policies run. One mono input carries all three panels mixed; a stem per panel
needs an interface with a channel per panel output. `replay_session` runs the manifest again as a
job, after `calibrate_tuning` when calibrate_first is true (the job's expected time counts the
takes calibrate_arguments ask for, four with pot_gains), from the start patch, and scores the
new take against the old one with the compare_gesture analysis. It calibrates on its own plain
patch (sawtooth at 4', no modulation, em_release 0.2), not on what is live, and the start patch it
then restores has its FINE and TEMPERAMENT moved from the correction the manifest recorded to the
fresh one, so a detune between panels or a temperament the session played stays; a pot whose gain
`calibrate_tuning` with `pot_gains` measured, in either correction, is read and moved by that gain,
and a pot with no gain through the shared pot law, as set_microtuning moves it (the manifest records
each pot's gain and the correction's target). After the restore it sends every panel's
pots and FINE again at their 7-bit readings, so pots a pot_resolution fine playback left between steps sound
the restored patch. Before the take starts it waits until the synth
input's last 0.3 s has its median 10 ms window within 6 dB of its floor and its loudest within
15 dB (at most 6 s), so a patch-change thump or a release tail is not scored. It refuses a manifest holding a
write_program_slot, and, unless skip_unreplayable is true, one holding what it cannot run again: a
policy, a performance one plays, a movement that follows a change, a search, a swarm, verify_cords or
a beating drone, among others. Those run as jobs of their own, or depend on the voice, the
measurements or the person's cords. The manifest notes `explore_modulation` calls too, which run again
like `measure`. A replay goes on past a call that is refused, so read `refused` before the score.

## Tool map

- Look and change: `get_synth_status_and_patch`, `apply_semantic_patch`, `set_microtuning`,
  `set_note_swoop`, `undo_or_redo`, `keep` (what stays as it is while you change the rest).
- Presets: `list_presets`, `load_preset`, `save_preset`, `play_factory_gesture`.
- Play: `audition_chord`, `play_trajectory`, `play_spectrum`, `play_midi_file`, `run_swarm`,
  `stop_trajectory_and_panic`. `audition_chord` with `armed` strikes every panel at once and
  brings listed panels in later, each on its own entry_ms (staggered entrances from one strike).
- Measure and record: `measure` (held notes, alone or against `reference_wav`), `compare_gesture`, `capture_last`
  (the last 0.1 to 60 s the audio hub heard, as a WAV), `capture_voice` (a hum or sung line),
  `explore_modulation` (MG1 FM on one panel, read as sidebands), `render_take` (a saved take's
  spectrogram and analysis, written under recordings/), `listen` (octave levels over time of one
  sound, or of a sound against the one before a change; plays nothing).
- Voice: `voice_to_patch`, `voice_to_trajectory` and `voice_to_gesture` turn a `capture_voice` take
  into a patch, a played line or a one-key gesture.
- Calibrate: `calibrate_tuning`.
- Beats: `hold_beating_drone`, `hold_beat_clocks` (plans only).
- Search: `search_patch`, `search_chain`, `search_propose`.
- Cords: `suggest_patch_cables`, `verify_cords`.
- Program memory: `read_program_slot`; `write_program_slot` overwrites a slot with the live patch. It
  is refused until the person turns on Allow program writes in the window (Settings, Files and
  assistants, Stored programs), which is off at every launch. You repeat the slot's label in `confirm`
  yourself and no person is asked again. A backup of the slot is saved first, and the slot is read
  back after.
- Front panel: `program_change` (select a stored program and read it in), `pull_edit_buffer`
  (knob moves made on the synth come in), `send_edit_buffer` (the live patch into the synth's edit
  buffer), `compare_with_stored` (A/B), `morph_xy` and `capture_corner` (the XY pad),
  `unplug_cord` (one cord), `select_midi_port`, and `set_speaker_saver` (on for anyone; off only
  from the window).
- Files: `export_gesture`.
- Live policies: `run_policy`, `update_policy`, `replay_voice` (a Stage mode on a recorded
  voice instead of the mic), and `learn_character` (recordings made into a character a policy
  performs on held keys, or scored against one with `fit`).
- Sound Lab: `propose_sound_idea` accepts one invited suggestion for review. It cannot play or apply it.
- Taste memory: `rate_sound`, `query_atlas`, `explore_region` (measured points around the live
  patch).
- Long-form recording: `record_session`, `replay_session`.
- Settings: `get_settings` reads them, `set_settings` changes the MIDI port, the Global channel, the
  MIDI mode and the call output (all but the MIDI mode at once;
  a new Global channel first releases the notes sounding on the old one), and `list_audio_inputs`
  lists the inputs with their channels and levels. The assistant port, the tool list, the disk budget,
  both inputs, the microphone track, Vocoder and loop output (where they are heard), the presets and
  save folders and the speaker saver are the window's to set.
- Scenes: `scenes` keeps the patch, the Stage mode and its controls under a name, in the order of a
  set, changes between them, binds pedals, pads and knobs to them, and says whether an outside MIDI
  clock is followed. It needs the workstation window open.
- Performances: `performances` keeps what plays now in one file, with the sentence or character it
  names, opens it again after a restart, and exports it as a MIDI file with its settings. `open` with
  `dry_run` says what is missing here and how far the tuning is off, and changes nothing.
- Looper: `looper` records what the synth or the Vocoder plays and repeats it, in layers, on this
  computer's own output. `status` says how it stands, and `time_output` measures how late that
  output is heard.
- Sessions and jobs: `acquire_control` and `release_control` (one session has control of the synth;
  it lapses after 120 s idle), and `start_job`, `get_job`, `cancel_job` for long takes. Over HTTP
  the server drops a session that sends nothing for 30 minutes, and its id then answers 404: open
  a new session. A job runs on without its session, and get_job reads it from any session.

## Safety

The speaker saver is on by default. When an active panel has `peak > 0.75` and
`reso_intensity > 0.75`, its mixer volume is clamped to 0.79 (0.69 when all three panels are hot)
and the tool result carries a warning. Prefer lowering one of the two rather than fighting it.
`stop_trajectory_and_panic` silences everything immediately and stops every running take and job,
the drone, a policy and a replay included.
"#;

/// The acoustic guide as `ps3300://knowledge/acoustic-guide` serves it: [`ACOUSTIC_GUIDE`], then
/// Tool details, one heading per tool whose description was cut to 600 characters,
/// holding the description it had in full: its long rules, measured figures and history.
pub fn acoustic_guide() -> String {
    let mut text = String::from(ACOUSTIC_GUIDE);
    text.push_str(
        "\n## Tool details\n\nEach tool's description in tools/list holds at most 600 characters. The text below is the full \
         contract of each tool cut to that: its rules, refusals and measured figures.\n",
    );
    for (tool, details) in crate::server::TOOL_DETAILS {
        text.push_str(&format!("\n### {tool}\n\n{details}\n"));
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guide_separates_release_after_note_off_from_decay_during_a_note() {
        use ps3300_core::curves::EM_RELEASE;
        let guide = acoustic_guide();
        let (_, after) = guide
            .split_once("Release to -40 dB after note-off")
            .expect("specify the release threshold");
        let (release, _) = after.split_once("Sustain").unwrap();
        for knob in [0.3, 0.5, 0.6, 0.68, 0.7, 0.8] {
            let ms = EM_RELEASE.forward(knob).value;
            let example = format!("{knob} about {ms:.0} ms");
            assert!(release.contains(&example), "missing {example} in {release}");
        }
    }

    #[test]
    fn swoop_help_explains_which_notes_move_the_three_pitch_controls() {
        let tools = crate::server::Ps3300McpServer::tool_definitions();
        let help = tools.iter().find(|t| t.name == "set_note_swoop").unwrap().description.as_deref().unwrap();
        let guide = ACOUSTIC_GUIDE.split_once("Swoop, virtual").unwrap().1.split_once("## 8.").unwrap().0;
        for content in [help, guide] {
            for clue in ["all three", "COARSE", "10-bit", "0 semitones", "armed", "keyboard", "MIDI file"] {
                assert!(content.contains(clue), "missing {clue} in {content}");
            }
        }
    }

    #[test]
    fn guide_and_rules_have_no_dashes_that_break_house_style() {
        for text in [acoustic_guide().as_str(), SERVER_INSTRUCTIONS, RULE_SINE, RULE_BRASS, RULE_SAFETY] {
            assert!(!text.contains('\u{2014}') && !text.contains('\u{2013}'));
        }
        assert!(ACOUSTIC_GUIDE.contains("no sine oscillator"));
    }

    /// Agents are told to read the guide first, so every tool the server routes is named in the
    /// server instructions, and every one of them in the guide; a retired name is in neither, so
    /// an agent is not sent to a tool that is gone.
    #[test]
    fn the_instructions_and_the_guide_name_every_tool() {
        let tools = crate::server::Ps3300McpServer::tool_definitions();
        assert_eq!(tools.len(), crate::server::Ps3300McpServer::tool_names().len(), "every tool has its own name");
        let named = |text: &str| -> Vec<String> {
            let words: std::collections::BTreeSet<_> = text.split(|c: char| !c.is_ascii_alphanumeric() && c != '_').collect();
            tools.iter().map(|t| t.name.to_string()).filter(|n| !words.contains(n.as_str())).collect()
        };
        assert_eq!(named(SERVER_INSTRUCTIONS), Vec::<String>::new(), "tools the server instructions leave out");
        assert_eq!(named(ACOUSTIC_GUIDE), Vec::<String>::new(), "tools the acoustic guide leaves out");
        // search_patch's objective field keeps the name compare_to_reference, so the field's form
        // is no reference to the retired tool.
        let guide = acoustic_guide();
        for (retired, _) in crate::server::RETIRED_TOOLS {
            assert!(!SERVER_INSTRUCTIONS.contains(retired), "the instructions send an agent to {retired}");
            let kept = guide.matches(&format!("the field {retired}")).count();
            assert_eq!(guide.matches(retired).count() - kept, 0, "the guide sends an agent to {retired}");
        }
    }

    /// Both texts say who confirms a slot write: the calling program, and no person. They said "after
    /// confirmation" and "confirmed with the slot's label", which read as a person's yes.
    #[test]
    fn the_instructions_and_the_guide_say_that_no_person_confirms_a_slot_write() {
        for (name, text) in [("instructions", SERVER_INSTRUCTIONS), ("guide", ACOUSTIC_GUIDE)] {
            let lines = text.replace("\n  ", " ");
            let said = lines.lines().find(|l| l.contains("rogram") && l.contains("write_program_slot") && l.contains("overwrites a slot"));
            let said = said.unwrap_or_else(|| panic!("the {name} do not say what write_program_slot does"));
            for words in ["confirm", "yourself", "no person is asked", "backup of the slot is saved"] {
                assert!(said.contains(words), "the {name} leave out {words:?}: {said}");
            }
        }
    }

    /// A program that connects is told, in the instructions, the guide and the tool's own description,
    /// that a slot write waits for the person's switch and which one it is. Seen failing with the switch
    /// left out of the instructions.
    #[test]
    fn every_text_on_slot_writes_names_the_person_s_switch() {
        let tools = crate::server::Ps3300McpServer::tool_definitions();
        let tool = tools.iter().find(|t| t.name == "write_program_slot").unwrap();
        let said = tool.description.as_deref().unwrap();
        for (name, text) in [("instructions", SERVER_INSTRUCTIONS), ("guide", ACOUSTIC_GUIDE), ("description", said)] {
            let text = text.replace("\n  ", " ");
            let line = text.lines().find(|l| l.contains("write_program_slot") && l.contains("overwrites a slot") || name == "description");
            let line = line.unwrap_or_else(|| panic!("the {name} do not say what write_program_slot does"));
            let asks = format!("efused until the person turns on {}", crate::server::ALLOW_PROGRAM_WRITES);
            assert!(line.contains(&asks), "the {name} leave out the switch: {line}");
        }
        assert!(crate::server::Ps3300McpServer::WRITE_PROGRAM_SLOT_DETAILS.contains(crate::server::STORED_PROGRAMS));
    }

    /// The guide's MIDI file section names the options a playback can take and the rule that
    /// keeps them apart.
    #[test]
    fn the_guide_covers_play_midi_file_s_tuning_and_channel_routing() {
        for needle in ["adaptive_ji", "scale36", "channel_routing", "no two of them go together", "export_gesture"] {
            assert!(ACOUSTIC_GUIDE.contains(needle), "{needle} missing from the guide");
        }
    }
}
