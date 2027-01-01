# Patches and presets

Read the live patch, change it, retune the pots, add a glide, undo, and keep sounds as presets or
in the synth's own program slots. A patch edit, a retune and a preset load are each one undo step.

## Read the live state

`get_synth_status_and_patch` returns what the workstation holds. It changes nothing on the synth
and writes no file. Call it first.

```json
{}
```

It returns:

- `connection`, `midi_mode` and `capabilities`: whether the synth answers and how
- `worker`, `midi_refusal` and `tick_lateness`: whether sends reach the synth, which process
  holds the synth when MIDI was refused, and how late the output ticks came
  - `last_late_wait` samples the most recent grid tick at least 1 ms late,
    even if every tick ran. It can be null when the worker had no wait
    or could not publish it immediately. Repeated polls can show the
    same event. Use `ticks_skipped` to count missed ticks.
  - Compare `timer.host_wait` with an [independent process](voice-and-stage.md#compare-a-late-wake-with-another-process).
- `patch` and `recent_undo`: the full patch in musical units, three panels and the mixer, and the
  last 5 undo labels. `can_undo` and `can_redo` report whether each stack has a
  step. Check the newest label before undoing. A hardware read or a window edit
  can add a step between calls.
- `virtual_cables`, `note_swoop`, `held_notes` and `trajectory`: what is set and playing
- `control`, `governor`, `jobs` and `audio_hub`: who may play, what is left and what runs.
  `audio_hub` gives each open input's device, level and seconds buffered. Its `stats.overruns`
  counts every loss of audio and should stay at 0. `waiting_for` lists each input that should be
  open and is not there, with `why` and a sentence in `says`:
  [When an input is missing](../control-and-safety.md#when-an-input-is-missing)
- `keyboard_notes_seen`: notes played on the synth's own keyboard, counted per MIDI channel, with
  the last one and the keys held now. Stage shows the same count as
  [KEYS](../gui.md#stage-mode). `forgotten` names keys that were held through a PANIC, a port
  change or a reconnect, with why and when. One still down plays nothing until it is pressed again.
  It is `null` once any key is pressed or all of them are let go

Add `"include_raw_ccs": true` for the raw 7-bit CC rows. The patch reads FINE on its 7-bit step;
`sounding_fine_cents` gives FINE as the synth holds it, at 10 bits.

The panels are LEFT (`panel_1`, MIDI channel 1), CENTER (`panel_2`, channel 2) and RIGHT
(`panel_3`, channel 3). See [panel](../glossary.md#panel) and [mixer](../glossary.md#mixer).

## Change the sound

`apply_semantic_patch` changes only the fields you send.

```json
{
  "patch_name": "Saw stack",
  "rationale": "Three sawtooth panels, the right one two octaves down.",
  "patch": {
    "all_panels": {"sg_waveform": "sawtooth", "cutoff": 0.6},
    "panel_3": {"scale": "ft16"},
    "mixer": {"ch3_volume": 0.7}
  }
}
```

`all_panels` applies first, then `panel_1`, `panel_2` and `panel_3`, then `mixer`. The window
shows `patch_name` and `rationale` in its banner and undo history.

| Arguments | What they do |
| :--- | :--- |
| `patch_name` | Required. A short name for the sound. |
| `patch` | Knob settings in musical units (table below). |
| `physical` | Settings in Hz, ms and cents (next section). |
| `dry_run` | `true` returns the CCs it would send and changes nothing. |
| `keep` | Parts of an earlier take, brought in under `patch` (see [Keep a part of a take](#keep-a-part-of-a-take)). |
| `leave` | Panels that stay as they are with their mixer channels, `[3]` for RIGHT. |
| `follow` | A movement the other panels follow from then on (see [Keep, follow and leave in one call](#keep-follow-and-leave-in-one-call)). |
| `clear_cables`, `store_as_reference` | Remove the drawing in the same undo step as the sound change. The second option makes the result the stored reference for comparison. |

The result lists `fields_set`, `changed_ccs`, `safety_warnings` and the `undo_label`. The
[speaker saver](../glossary.md#speaker-saver) runs on every edit and may lower a mixer volume; see
[Control and safety](../control-and-safety.md).

### Keep a part of a take

`audition_chord` names what it played, `take 1`, `take 2` and so on. Up to ten, `take two` is read too.
`get_synth_status_and_patch` lists the last eight under `changes`. This call takes the attack of
the first one and leaves RIGHT alone:

```json
{"patch_name": "Quick with a slow start", "keep": "attack from take 1", "leave": [3], "dry_run": true}
```

The parts are attack, envelope, filter, resonance, tone, tuning, modulation and mix. `says` and
`controls` name each control that moves, old and new. With `dry_run` nothing is sent: the window
shows the proposal under the toolbar, with a button that makes it. The names last until the app
closes.

### Keep, follow and leave in one call

"Keep the attack from take two, follow my humming, leave RIGHT alone" is one call:

```json
{"patch_name": "Quick hum", "keep": "attack from take 2", "follow": "my hum", "leave": [3], "dry_run": true}
```

`follow` names a [movement](voice-and-stage.md#play-a-movement): `Rising hum`, `Breathe`, or one of
your own that `voice_to_gesture` kept with `save_expression`. `"my hum, 0.5"` goes half as deep.
With no `patch` and no `keep` it is a movement alone, "make it breathe":
`{"patch_name": "Breathing", "follow": "Breathe"}`.

`says` answers in words: `This changes 2 controls on LEFT and CENTER, and LEFT and CENTER follow my
hum. RIGHT stays as it is.` `follow.controls` lists each control the movement moves, with its lowest
and highest setting and where it stands. Without `dry_run` the change is made and the movement waits
for the first key. It then plays for 120 s, and in the window until you stop it. A panel left alone
is sent nothing, notes included.

- `{"direction": "restore"}` in `undo_or_redo` stops the movement and brings back your sound, to the
  10-bit value of each control where the app has read the synth's edit buffer. With a key down it
  lands within one step of a control change, and says so.
- `undo` takes the whole request back in one step: the movement stops and the change goes. It goes by
  control changes, as every undo does, so a control the change had moved then stands on its MIDI step,
  within one step of where a hand had left it. For the exact value use `restore` in its place, not after
  it. A movement asked for alone is one step too, and leaves the history as it was. `redo` brings back
  the change without the movement.
- `cancel_job` with `follow.job_id` stops the movement and leaves the change. `update_policy` moves
  its depth and speed as it does for any [movement](voice-and-stage.md#play-a-movement).
- While anything else plays or runs, or A/B plays the stored sound, the call is refused and nothing is
  changed. An earlier `follow` gives way to the new one, and plays on when the governor has no room for
  that.

### Patch fields

Knobs run 0 to 1 unless the table says otherwise. Switches are `true` or `false`.

| Section | Fields |
| :--- | :--- |
| Signal generator | `sg_waveform` (triangle, sawtooth, rectangle_1, rectangle_2, pulse, pwm), `sg_pwm_intensity`, `fine_cents` (-100 to 100), `coarse_semitones` (-7 to 7), `scale` (ft16, ft8, ft4, ft2) |
| Pitch modulation | `sg_mod_on`, `sg_mod_reverse`, `sg_mod_mg1`, `sg_mod_ext` |
| Filter | `cutoff`, `peak`, `kbd_filter_balance` (-1 to 1), `expand`, `cutoff_mod_on`, `cutoff_mod_mg1`, `cutoff_mod_ext` |
| Envelope | `em_attack`, `em_decay`, `em_sustain`, `em_release` |
| Resonators | `reso_intensity`, `reso_1`, `reso_2`, `reso_3`, `reso_mg2_mod_on` |
| Level | `kbd_volume_balance` (-1 to 1), `amp_mod`, `amp_mod_on` |
| Modulation generators | `mg1_waveform` (triangle, saw_1, saw_2, rectangle, pink_noise, white_noise), `mg1_freq`, `mg2_freq` |
| Tuning | `temperament_cents`: 12 values, C to B, each -100 to 100 |
| Mixer | `ch1_on` to `ch3_on`, `ch1_volume` to `ch3_volume`, `sh_synchro`, `sh_clock`, `geg_trigger_auto`, `geg_delay`, `geg_attack`, `geg_release` |

A depth knob acts only when its switch is on: `sg_mod_on` for `sg_mod_mg1` and `sg_mod_ext`,
`cutoff_mod_on` for the cutoff depths, `reso_mg2_mod_on` for the resonator sweep, `amp_mod_on`
for `amp_mod`. `ft4` sounds at the key, `ft8` an octave below, `ft16` two below, `ft2` one above.

### Physical units

`physical` sets a knob from the value you want to hear, through the curve measured for that knob.

```json
{
  "patch_name": "Dark swell",
  "physical": {"all_panels": {"cutoff_hz": 800, "em_attack_ms": 400}, "key": 60}
}
```

| Field | Sets | Measured over |
| :--- | :--- | :--- |
| `cutoff_hz` | `cutoff` | Keys 57, 60 and 83; open from about knob 0.8 |
| `reso_1_hz` | `reso_1` | 290 Hz to 9.6 kHz |
| `reso_2_hz`, `reso_3_hz` | `reso_2`, `reso_3` | 300 Hz to 10 kHz |
| `em_attack_ms` | `em_attack` | 10 ms to 1.26 s, 10 to 90% rise |
| `em_decay_ms` | `em_decay` | 150 ms to 5.5 s, to -20 dB at sustain 0 |
| `em_release_ms` | `em_release` | 20 ms to 1.85 s, note-off to -40 dB |
| `mg1_rate_hz` | `mg1_freq` | 0.34 Hz to 1.92 kHz |
| `mg2_rate_hz` | `mg2_freq` | 0.12 to 13.5 Hz |
| `sg_mod_mg1_cents` | `sg_mod_mg1` | Each panel's own law; needs `sg_mod_on` |

The filter follows the key, so `key` names the MIDI key `cutoff_hz` is meant for (default 57,
A3). The result gives each knob sent, the value it should sound, and whether that value was
`measured`, `extrapolated` past the measured points, or `clamped` at the knob's end. The curves
are in [Knob laws](../hardware.md#knob-laws).

## Retune the temperament pots

`set_microtuning` sets the 12 [TEMPERAMENT pots](../glossary.md#temperament-pot) on each chosen panel, 36 in all.

```json
{"mode": "meantone", "root_note": "D"}
```

| `mode` | Tunes the pots to |
| :--- | :--- |
| `equal` | 0 cents: equal temperament |
| `just_intonation` | 5-limit just intonation from `root_note` |
| `pythagorean` | A chain of pure 3:2 fifths from `root_note` |
| `meantone` | Quarter-comma meantone, pure major thirds |
| `wendy_carlos_alpha` | Carlos alpha, 78-cent steps, approximated within each octave |
| `vintage_drift` | A random detune per pot, up to `drift_max_cents` (default 3), repeatable by `seed` (default 1977) |
| `custom_cents` | Your 12 offsets in `custom_cents`, C to B, each -100 to 100 |
| `scala_scl` | The text of a Scala `.scl` file in `scala_content` |
| `harmonic_series` | The overtones of `root_note` on each pitch class |
| `steady` | Every key at its equal-tempered pitch, with each panel's calibration taken out |
| `spread` | What the instrument already does, plus up to `drift_max_cents` (default 6, at most 25) a key, repeatable by `seed` |
| `natural` | The pitch from before the first `steady` or `spread` |

The last three are the window's [tuning keys](../pulse.md#choose-how-it-is-tuned). They set FINE
too, and take only `panels`, `dry_run`, `drift_max_cents` and `seed` of the options. In `spread` no
two keys of a panel share an offset, and no key has the same one on two panels. `natural` answers
with `back_within_cents`: 0 where the pots go by [41h dump](../glossary.md#41h-dump), else how far
the nearest control change steps are.

A Scala scale of 12 notes that ends on the octave sets one pot per degree, counted up from
`root_note`. With any other scale, each pot takes the scale pitch nearest its key. An offset past
100 cents stops there. A scale whose degrees do not rise from 1/1 is refused.

A sentence or sound [played from the keys](../planned-speech.md#play-a-phrase-from-the-keys) follows a
scale set here, until another sound is loaded or the app is closed.

Options:

- `root_note`: a note name ("C", "F#", "Bb") or 0 to 11. Default "C".
- `panels`: any of 1, 2 and 3. Default all three.
- `apply_pot_law`: `true` reads each offset as cents to sound, through the measured
  [pot law](../glossary.md#pot-law). Default `true` for `harmonic_series`, `false` for the rest.
- `use_calibration`: `true` adds each panel's latest `calibrate_tuning` correction. Same defaults.
- `dry_run`: `true` returns the CCs and changes nothing.

Each panel in the result has `sounding_cents`, what each pot should sound, and
`sounding_error_cents`, the largest gap to the target. Just intonation from D, for example, puts
F# at -13.7 and A at +1.96 cents. The three scale files that ship with the workstation are listed
in [Presets](../presets.md#scale-files).

## Glide into an audition

**Protect fine edits.** A swoop moves COARSE on all three panels,
even when the notes go to LEFT alone. The workstation
checks the edit buffer before moving a dial. It refuses the audition if
returning by MIDI CC would round any 10-bit position, or if it lacks the
connected synth's edit buffer. For example, RIGHT at 519 would return to
516 even though both read 64 on screen.

To keep that setting and play straight, send `{"semitones": 0}` to
`set_note_swoop` and retry the chord. Loading a preset can turn the glide back on.
The worker checks again before playing. A late change can cancel a queued
glide after the tool has accepted it.

To hear the glide on a patch with room on the COARSE dials, send
this setting to `set_note_swoop`, then use `audition_chord` without
armed entries.

```json
{"semitones": 6.5, "time_ms": 1100}
```

The Rave Swoop Lead's swoop starts 6.5 semitones high and glides down.
COARSE stops at seven semitones above or below center.

- `semitones`: -7 to 7. Positive starts above the note. 0 turns the swoop off.
- `time_ms`: 20 to 5000. Default 1100.
- `easing`: `ease_out_quad` (default), `linear`, `ease_in_out_cubic`, `exponential_in`,
  `exponential_out` or `step` (hold the initial offset until the end).

The setting also affects note auditions in `measure`. Holding keys
in the window, playing the physical keyboard, using armed entries
or playing a trajectory or MIDI file does not start this glide.

When two auditions of the same key and destination arrive before
the first glide's note starts, only the latest strike plays.
Once the first note has started, a second strike releases it and
starts it again.

## Undo and redo

`undo_or_redo` steps through the history that the window, the tools and trajectories share.

```json
{"direction": "undo", "steps": 2}
```

`steps` is 1 to 20, default 1. Each step restores the editor's controls
and the wiring plan saved with that edit. A checkbox change alone
creates no undo step. Old marks can return with a drawing. [Recheck
both jacks](../gui.md#patch-bay) on the instrument. The result lists
the labels it reverted. The history keeps the last 100 steps.

`{"direction": "restore"}` goes back to your sound from before the first change an assistant
made, and takes an assistant's `set_note_swoop` glide off. It goes over every change since, your own
too: only what you [keep](#keep-what-is-good), or moved in the last 10 s, stays. It is one undo
step. Add `"leave": [3]` to keep RIGHT as it is now. A preset, a performance, a scene or a program
you put in yourself is your sound from then on. A gesture or a MIDI file that moves controls ends first, and the answer
names it. It is refused while A/B plays the stored sound. Once an assistant's change is undone, there
is nothing to go back to until it is redone. In the window the same is the button "Back to your sound".

An undo, a redo and a restore first stop a
[movement that a change started](#keep-follow-and-leave-in-one-call), named under `stopped_movement`
or in `says`.

To take back only what the assistant changed:

```json
{"direction": "undo", "only": "assistant"}
```

Each control that still holds what the assistant wrote goes back to its value from before. What
the person moved since stays, and so does what they keep. Only knobs and switches go back: the
patch's name and its drawn cords stay as they are. It is one undo step, so a plain undo takes it
back. What a run moves is not noted this way: a gesture is one undo step of its own, a
policy puts its controls back as it ends, and a MIDI file's control changes make no undo step.

## Keep what is good

`keep` leaves a part of the sound as it is while the rest changes. Edits, runs, gestures and files
leave it alone and say so, until it is let go or the app closes. The person's own hand still moves it.
It holds the sound as it is now and saves nothing: for another day use `performances` or
`save_preset`, and for a part of an earlier take `apply_semantic_patch` with its `keep`. In the window a
white bar marks each control that is kept.

```json
{"keep": ["left attack"], "vary": 0.3}
```

- `keep` and `let_go` take `"left"`, `"center"` or `"right"` for a whole panel, `"left attack"`
  (attack, decay and EXPAND), `"attack"` for all three, `"left envelope"`, or a control as a patch
  names it, such as `"panel_1.cutoff"`. `let_go` also takes `"all"`.
- `vary` moves the tone of everything that is free, 0 to 1. The same `seed` on the same sound gives
  the same variation. It is one undo step.
- `watch` with `"start"`, then `"done"`, gives back what the person turned on the synth in between:
  each control with its times and values, and a trajectory that `play_trajectory` plays. A control
  that reported only where it began and where it ended says so, and holds its place in between.
- A call that cannot leave one control out is refused and names it: a program change, a scene, a
  trajectory in fine steps, a search over that control, and a tuning calibration that would hold it
  still for its takes. A search or a sweep under way stops when a control it moves is kept.

## Presets

A [preset](../glossary.md#preset) is a saved patch, with its cables, its swoop and sometimes a
[trajectory](../glossary.md#trajectory). The factory set, the lookup rules and the tuning a load adds are on
the [Presets](../presets.md) page.

List the presets, filtered by category, tag or words:

```json
{"category": "Console", "tag": "8-bit"}
```

Load one by name or file name. A name that fits several loads nothing and returns the candidates:

```json
{"name": "Trance Lead"}
```

Save the live patch, its cables and its swoop:

```json
{"name": "My Pad", "description": "Slow saw pad.", "category": "Pad", "tags": ["warm", "slow"]}
```

Play a trajectory preset with `play_factory_gesture`. With no `name` it plays preset 05:

```json
{"name": "Trance Sixteenth Gate Pad"}
```

- `list_presets` reads only. Its `categories` field counts the presets in each. Each row has
  `verified_against`: the last comparison with a recording of the original, or "not verified
  against stored audio". A file that does not load is a row with its `error`.
- `load_preset` returns the preset's `description`, `cables`, `has_trajectory`, `note_swoop` and
  `tuning`. A trajectory preset loads its starting patch; `play_factory_gesture` plays it. A key
  the file holds that this version does not take is dropped, the rest loads, and
  `dropped_keys` names it by its JSON path. A file that a newer version of the app saved is
  refused. Details: [Older and broken files](../presets.md#older-and-broken-files).
- `save_preset` over the same name keeps the old file beside the new one, and a different name never
  replaces another preset's file: `path` in the result is the file written, `kept` the old file's
  copy, and `note` says which of the two happened
  ([Your own presets](../presets.md#your-own-presets)). It needs no control and plays nothing.
- `play_factory_gesture` plays under the [level guard](../glossary.md#level-guard) and refuses a preset
  with no trajectory.

## Program slots

The synth stores programs in slots A-01 to P-16. Read one without changing anything:

```json
{"slot": "A-02"}
```

`read_program_slot` returns the program's name, its patch in musical units and the panels' text
fields. `"include_raw_image": true` adds its 640 bytes as hex. It waits up to 2 s for the reply.

Store the live patch in a slot with `write_program_slot`. It is refused until you turn on **Allow program
writes** in **Settings > Files and assistants > Stored programs**, which is off at every launch. `confirm`
must repeat the slot label:

```json
{"slot": "A-02", "confirm": "A-02"}
```

The write runs in four steps:

1. Read the slot and save it as a `.syx` backup under `<data dir>/ps3300/backups`. With no
   backup, nothing is written.
2. Apply the live patch's changes to that backup and send it. While a policy runs, that is the
   patch as it would be if the policy stopped as you called.
3. Wait for the synth's status reply.
4. Read the slot back. `verified` is `true` only when all 640 bytes match what was sent.

The program keeps its name unless the live patch names it. Bytes the workstation does not map,
and the low bits of unchanged [10-bit values](../glossary.md#10-bit-value), stay as they were. One write runs at
a time. `ps3300://synth/programs` lists the slots read so far
([Resources and prompts](../resources-and-prompts.md)).

## Select a program

`program_change` selects a stored program on the synth, as the window's program buttons do:

```json
{"slot": "B-03"}
```

The synth loads the program into its edit buffer. The workstation drops its copy of the edit
buffer, asks the synth for the new one, and makes it the live patch as one undo step. The call waits
up to 2 s for it and says whether it came under `edit_buffer_read`. It writes no slot.

## Pull and send the edit buffer

`pull_edit_buffer` takes no arguments. It does what the window's PULL does: it reads the synth's
edit buffer into the live patch, so knobs you moved on the synth come in. Undo brings back the patch
you had. The call waits up to 2 s for the synth's reply, and it is refused if none comes.

`send_edit_buffer` does what SEND does. It writes the live patch into the synth's edit buffer as one
dump, which overwrites knob moves made on the synth, so `confirm` must be true:

```json
{"confirm": true}
```

The dump starts from the last edit buffer the synth sent. Names, bytes the workstation does not map
and the low bits of [10-bit values](../glossary.md#10-bit-value) the live patch does not move stay as
the synth had them. Nothing is stored in a slot.

## Compare with the stored patch

`compare_with_stored` and the window's **A/B** button share one comparison across all sessions.
Start or finish it from either place. Check `compare.showing` in `get_synth_status_and_patch` before editing.

`"show": "stored"` plays the stored patch (the last one loaded, saved or written) and keeps your cords.
`"show": "live"` brings the live patch back. Neither makes an undo step.

```json
{"show": "stored"}
```

If the sound changes while the stored patch plays (an edit, a load, a knob on the synth), the
compare ends and the change stays. A MIDI route change also ends the comparison.
The live patch from before the compare is then one undo back,
under "Live patch from before A/B".

`"show": "stored"` is refused while a mode or policy runs, since its next write would end the compare.

## The XY pad

`capture_corner` keeps the live sound in corner A (top left), B (top right), C (bottom left) or D
(bottom right). It changes nothing on the synth, but it changes what the next morph plays, so it
is refused when another session has control:

```json
{"corner": "B"}
```

`morph_xy` moves the pad, `x` across from A to B and `y` down from the top to the bottom, each 0 to
1. The sound becomes the mix of the four corners:

```json
{"x": 0.25, "y": 0.6}
```

A corner you have not captured holds the sound the morph started from, so with empty corners the
sound stays as it is. Each move that changes the sound is one undo step. `morph_xy` is refused while
A/B plays the stored patch.

## Unplug one cord

`unplug_cord` removes one virtual cord by the id `get_synth_status_and_patch` lists under
`virtual_cables`. The other cords stay, even those on the same jack:

```json
{"cord": "cable-3"}
```

It is one undo step. The result's `unplugged` field identifies the
removed drawing. `drawing_removed` gives both jack names. A physical
cord stays in until you pull it.

## Choose the MIDI port

`select_midi_port` picks the port the synth is on by part of its name, or `"auto"` to let the
workstation find it:

```json
{"port": "PS-3300"}
```

A name that matches no listed port is refused. The workstation reconnects on its next scan, so read
`get_synth_status_and_patch` to see the connection.

## Speaker saver

`set_speaker_saver` with `"on": true` turns the speaker saver on and clamps the live patch at once.
Any session may do that. Turning it off is up to you: an assistant's `"on": false` is refused, and you
turn it off in the window with two clicks on Speaker saver.

## Limits

Patch edits:

- The knob curves were measured on one unit. Another PS-3300 may sound different at the same knob.
- `em_decay_ms` cannot go below 150 ms. Past the measured points a physical value is extrapolated,
  and one past the knob's travel stops at its end.
- A knob and its physical field at the same level, both in `all_panels` or both in one panel, are
  refused.
- A pitch edit on a panel that `hold_beating_drone` holds stops the drone first, and the result
  names it under `stopped_drone`. A preset load stops a running drone.

Pitch and program slots:

- COARSE stops at -7 and +7 overall, swoop included. Keys played on the synth itself do not swoop.
- The TEMPERAMENT pots and FINE reach -100 to +100 cents. A preset correction past that stops
  there and is listed under `clamped`.
- With the measured [pot law](../glossary.md#pot-law) table in use, which is the default, the
  TEMPERAMENT pots move only by [41h dump](../glossary.md#41h-dump), built on an edit buffer read
  from the synth. Until one has been read, `set_microtuning`, `calibrate_tuning` and a
  `play_spectrum` that retunes are refused: reconnect the synth and try again. A pot moved by a
  knob, an undo or a preset waits until the edit buffer arrives, or until a running slot write ends.
- On the unit measured, 31 slots answered a read: A-02 to A-16 and B-01 to B-16. A-01 and C-01 to
  P-16 sent an error and no program, so they cannot be backed up or written. See
  [Open questions](../hardware.md#open-questions).
- A write that has not finished after 15 s is reported as failed. Read the slot before trusting it.

## Sources

- [Knob laws](../hardware.md#knob-laws) and [Tuning and the pot law](../hardware.md#tuning-and-the-pot-law)
- [MIDI implementation](../hardware.md#midi-implementation) for the CCs and the SysEx dumps
- [Glossary](../glossary.md)
