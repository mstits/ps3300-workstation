# Playing

These tools make the synth sound: a chord, a gesture that morphs over time, a harmonic series, or
a MIDI file. `export_gesture` writes a gesture to a MIDI file, and `stop_trajectory_and_panic`
stops everything.

| Tool | Use it to |
| :--- | :--- |
| [`audition_chord`](#play-a-chord-audition_chord) | Hear the patch on a chord, on all panels or one |
| [`play_trajectory`](#play-a-gesture-play_trajectory) | Morph the sound over time, with notes at set moments |
| [`run_swarm`](#the-swarm-run_swarm) | Walk a cloud of every key onto a chord's just landing, leg after leg |
| [`play_spectrum`](#play-a-harmonic-series-play_spectrum) | Play partials of one harmonic series on one panel |
| [`play_midi_file`](#play-a-midi-file-play_midi_file) | Play a `.mid` file, with optional just intonation |
| [`export_gesture`](#write-a-gesture-to-a-midi-file-export_gesture) | Write a gesture to a `.mid` file without playing it |
| [`stop_trajectory_and_panic`](#stop-everything-stop_trajectory_and_panic) | Stop all sound now |

A call that plays needs [control](../control-and-safety.md) of the synth and counts against the
governor. Dry runs, `export_gesture` and `stop_trajectory_and_panic` do not. Terms such as panel,
trajectory, edit buffer and 41h dump are defined in the [glossary](../glossary.md).

Several options need the synth in multi-channel MIDI mode, where each panel listens on its own
channel. [Getting started](../getting-started.md) shows how to turn it on.

## Play a chord: audition_chord

`audition_chord` plays notes on the current patch for a set time.

```json
{"midi_notes": [48, 55, 64], "hold_ms": 3000}
```

This plays C3, G3 and E4 on all three panels for 3 seconds.

- Notes outside 48 to 96 (C3 to C7) are folded into that range by octaves.
- `hold_ms` runs from 100 to 15000. The default is 2000.
- `panel` (1 LEFT, 2 CENTER, 3 RIGHT) plays one panel alone. It needs multi-channel mode.
- A note swoop set with `set_note_swoop` plays on these notes. See
  [Patches and presets](patches-and-presets.md).

### Bring panels in late: armed

`armed` strikes every panel at once and holds the listed panels silent until their entry time.

```json
{"midi_notes": [48, 52, 55, 60], "hold_ms": 4000,
 "armed": [{"panel": 2, "entry_ms": 1500}, {"panel": 3, "entry_ms": 3000}]}
```

LEFT sounds at the strike. CENTER comes in 1.5 s later and RIGHT 3 s later, each at full level.

- One 41h dump arms the listed panels. The strike follows 300 ms later.
- `entry_ms` counts from the strike. It must be at least 100 and under `hold_ms`.
- `hold_ms` also counts from the strike.
- `armed` and `panel` do not go together.
- The result gives `lead_ms` and, per panel, `clear_sent_ms`: when its clearing dump leaves.

How the hold works on the synth: [Attack bit 7 hold](../hardware.md#attack-bit-7-hold). How the
workstation times it: [Architecture](../architecture.md#audition_chord-with-armed-entries).

## Play a gesture: play_trajectory

`play_trajectory` glides the patch between keyframes at 100 Hz and plays notes on the way. Each
note leaves at its own time, between the glide's 10 ms steps when that is when it falls.

```json
{
  "trajectory": {
    "name": "Slow open",
    "duration_ms": 8000,
    "keyframes": [
      {"time_norm": 0.0, "patch_target": {"all_panels": {"cutoff": 0.15}},
       "note_events": [{"notes": [48, 55, 60], "action": "hold"}]},
      {"time_norm": 1.0, "easing": "ease_in_out_cubic",
       "patch_target": {"all_panels": {"cutoff": 0.7}}}
    ]
  },
  "rationale": "Filter opens over a held C chord"
}
```

This holds a C chord and opens the filter on every panel over 8 seconds. The notes are released
at the end.

The call returns at once and the gesture runs in the background. The whole run is one undo step.

| Field | What it does |
| :--- | :--- |
| `trajectory.duration_ms` | Length, 100 to 60000 ms |
| `keyframes[].patch_target` | A sparse patch, the same shape as `apply_semantic_patch`'s `patch`. Unset fields carry over from the keyframe before, or from the live patch for the first |
| `keyframes[].physical` | Settings in physical units (`cutoff_hz`, `mg1_rate_hz` and others), the same shape as `apply_semantic_patch`'s `physical` |
| `keyframes[].easing` | `linear` (default), `ease_in_out_cubic`, `exponential_in`, `exponential_out`, `ease_out_quad` or `step` |
| `keyframes[].note_events` | Chords to `hold`, `release` or `release_all` when the keyframe is reached |
| `trajectory.audition_notes` | Note events at any `time_norm`. Each may name a `panel` to play it alone (multi-channel mode) |
| `trajectory.release_notes_at_end` | Release every held note at the end. Default `true` |
| `rationale` | Text shown in the window's banner while it plays |
| `level_guard` | `ceiling_dbfs` (-60 to -0.5, default -3) and `hold_ms` (20 to 5000, default 300) |
| `dry_run` | Lists the CCs each keyframe would send and the note events, and plays nothing |
| `resolution`, `fine_rate_hz` | See [Fine resolution](#fine-resolution) |

Use `step` on the destination keyframe for an abrupt control change. The engine holds
the preceding settings until the boundary and sends the target on the first eligible tick.
This works for filter tests and rhythmic switches without inserting an intermediate knob
position. It does not guarantee sample-accurate timing or instantaneous analog response.
Use `dry_run` to review the changes before playing them.

A `release` or `release_all` that names a panel ends only the notes started on that panel. Without
one it ends the matching notes on every panel.

Continuous values glide between keyframes. Switches and selectors flip when their keyframe is
reached.

Starting a trajectory stops a trajectory or MIDI file already playing, and a running `run_policy`
or `hold_beating_drone` job. The result names a MIDI playback it stopped under
`stopped_midi_playback`. To play a gesture stored in a preset, use
`play_factory_gesture` ([Patches and presets](patches-and-presets.md)).

### Fine resolution

`"resolution": "fine"` sends the moving 10-bit fields as 41h dumps instead of 7-bit CCs.

```json
{"trajectory": {"name": "Fine sweep", "duration_ms": 8000, "keyframes": [
   {"time_norm": 0.0, "patch_target": {"panel_1": {"cutoff": 0.3}}},
   {"time_norm": 1.0, "patch_target": {"panel_1": {"cutoff": 0.4}}}]},
 "resolution": "fine", "fine_rate_hz": 10}
```

- The fields that stream are `cutoff`, `reso_1` to `reso_3`, `fine_cents` and
  `temperament_cents`. Every other field still goes by CC.
- `fine_rate_hz` sets dumps per second, 1 to 20. The default is 10.
- Each keyframe holds its own 10-bit value. FINE 3.3 cents is sent as 3.373, where the nearest
  7-bit step is 3.175.
- Each dump is the edit buffer the synth last sent, with the live patch applied, so nothing else in
  the program moves.
- `dry_run` lists the dumps (count, rate, fields) and each keyframe's 10-bit values.

The run falls back to CC when no edit buffer has been read from the synth yet, or when none of
those fields move. The result's `resolution` says which path played, and `fine_fallback` says why.
On the synth, a filter sweep sent this way moves in finer steps than by CC: see
[10-bit dumps](../hardware.md#10-bit-dumps). How the dumps and the CCs share the wire is in
[Architecture](../architecture.md).

## The swarm: run_swarm

`run_swarm` holds every key the synth has, then walks the cloud of all 49 of them onto a chord,
one leg after another: each leg is a `play_trajectory` over one shared length that narrows the
cloud's spread from `spread_start_cents` to `spread_end_cents` and lands on
`landing`, the cents each pitch class sits from equal temperament at the end. It runs as a
[job](../glossary.md#job): poll it with `get_job`, cancel it with `cancel_job`.

```json
{"chord": [48, 55, 60, 64, 67], "legs": 6, "leg_ms": 60000,
 "landing": [0, 0, 0, 0, -13.7, 0, 0, 1.96, 0, 0, 0, 0], "seed": 7}
```

- `chord` is 2 to 8 MIDI notes, C3 to C7; the last spread holds them and the landing holds each
  chord pitch class's just interval, 5/4 for E and 3/2 for G above. The cents are what
  sounds: the pots are planned through each panel's [pot law](../hardware.md#tuning-and-the-pot-law)
  and its latest tuning correction. A chord note's landing past what its pot was measured to sound
  is refused.
- `use_calibration` (default `true`): `false` leaves the tuning correction out.
- `legs` is 1 to 8. `leg_ms` is 1000 to 60000, default 60000, and is every leg's own length, so
  the whole walk lasts `legs` times it.
- `spread_start_cents` is 0 to 600 (default 300), `spread_end_cents` is 0 to the start (default
  3): the cloud condenses onto the chord's landing and holds a little jitter there. With two legs or
  more it has landed when the last leg starts, and that leg holds the chord.
- `seed` is optional: without it the walk takes the clock, so every run is a different path; with
  the same seed and chord the path is the same, for a run you can hear again.
- `level_guard` and `resolution` work as they do for `play_trajectory`, except that `resolution`
  defaults to `"fine"`; `dry_run` true returns
  the plan and plays nothing, and the whole walk is validated leg by leg before the first one
  starts, so an unreachable landing refuses everything with nothing played.

The walk stops between legs when the person at the workstation takes over, the session cancels,
or another playback starts; the synth keeps the last leg's sound either way, and the reply says
how many legs ran and, when it stopped early, at which one. A walk is not a recording tool: it
never captures audio, and it plays notes rather than moving patch values alone.

## Play a harmonic series: play_spectrum

`play_spectrum` tunes one panel to a harmonic series and plays chosen partials as keys, together.

```json
{"root_key": 48, "partials": [1, 2, 3, 4, 5, 6, 7, 8], "panel": 2, "hold_ms": 4000}
```

This sets CENTER to 16', tunes its 12 TEMPERAMENT pots to the series on C, and plays partials 1 to
8 for 4 seconds.

- Partial n plays on the key nearest 12 log2(n) semitones above `root_key`.
- `root_key` runs from 48 to 96. All 16 partials fit only from 48, where key 48 sounds C1
  (32.7 Hz) at 16'.
- `retune` (default `true`) sets the footage and pots first, as one undo step. `false` plays the
  keys on the panel as it is.
- `use_calibration` (default `true`) adds the panel's latest calibration.
- `panel` defaults to 1. The tool needs multi-channel mode.

`hold_ms` runs from 100 to 15000, default 3000. `dry_run` returns the keys, the tuning and the CCs.
The pots are tuned through the [pot law](../hardware.md#tuning-and-the-pot-law).

## Play a MIDI file: play_midi_file

`play_midi_file` plays a Standard MIDI File through the workstation's MIDI worker. Each note and
control change leaves at its own millisecond, not at the worker's next 10 ms tick. Start with a
dry run.

```json
{"path": "/path/to/prelude.mid", "dry_run": true}
```

The dry run plays nothing. For each track it lists the index, name, program, channel, note count,
key range, first and last note in seconds, maximum polyphony and median note length. A format 0
file shows one track per MIDI channel. With `groups`, `tuning`, `channel_routing`, a window or
`note_automation`, the dry run also returns the plan, or `plan_error` with the reason it would be
refused.

Then choose how the notes reach the panels. Use one of these at most:

| Option | Where the notes go | Multi-channel mode |
| :--- | :--- | :--- |
| none | Every track on all three panels | Not needed |
| `groups` | The tracks you list, on the panels you list | Needed |
| `tuning` | Each chord on a panel the tuning picks | Needed |
| `channel_routing: true` | Each note on the panel its MIDI channel names | Needed for panel notes |

```json
{"path": "/path/to/prelude.mid",
 "groups": {"panel_1": [2], "panel_2": [1, 3], "panel_3": [4]},
 "patch": {"panel_1": {"scale": "ft16", "sg_waveform": "sawtooth"},
           "panel_3": {"sg_waveform": "pulse"}}}
```

This plays track 2 on LEFT, tracks 1 and 3 on CENTER and track 4 on RIGHT, each with its own sound.
Tracks not listed are skipped. A track listed on two panels plays on both.

| Option | What it does |
| :--- | :--- |
| `patch` | A sparse patch applied before playing, as one undo step. Notes start 500 ms later so the knobs land first |
| `start_s`, `end_s` | Play part of the file. Notes held at `end_s` are released there |
| `note_automation` | Panel settings that change on one track's note onsets. No undo entries |
| `tuning`, `ji_limit`, `pot_resolution`, `settle_ms` | See [Just intonation](#just-intonation-tuning-adaptive_ji) |
| `scale_content`, `scale_root_key` | See [A 36-note octave](#a-36-note-octave-tuning-scale36) |

`note_automation` gives a lead delayed vibrato:

```json
{"path": "/path/to/prelude.mid", "groups": {"panel_3": [9]},
 "note_automation": [{"track": 9, "panel": 3, "at_onset": {"sg_mod_mg1": 0},
                      "after_ms": 450, "min_hold_ms": 700, "delayed": {"sg_mod_mg1": 0.016}}]}
```

`at_onset` applies one 10 ms tick before each onset. `delayed` applies `after_ms` into each note
held at least `min_hold_ms`, unless the track's next onset comes first. Keep `sg_mod_on` true on
that panel, or the depth does nothing.

### Just intonation: tuning adaptive_ji

`adaptive_ji` retunes a silent panel to just intonation before each chord, then plays the chord
there.

```json
{"path": "/path/to/chorale.mid", "tuning": "adaptive_ji", "ji_limit": 7, "dry_run": true}
```

- **Chords.** Notes that start within 10 ms of a chord's first note form one chord.
- **Ratios.** The root is the lowest key among the chord and the notes still sounding. A root struck
  with the chord sits at equal temperament. A root still sounding from before keeps the pitch it
  has, and the new chord is tuned from there. The panel's
  12 TEMPERAMENT pots go to just ratios above it: 5-limit by default, or with 7/5 for the tritone
  and 7/4 for the minor seventh at `ji_limit: 7`.
- **A silent panel.** The chord plays on a panel with nothing sounding from its pot move to the
  chord, so no sounding note bends.
- **When all three sound.** The chord goes to the panel with the fewest sounding notes. The pitch
  classes it is sounding keep their pots, and the result lists the chord under
  `compromised_chords`.
- **10-bit retunes.** Each retune goes as one 41h dump with the panel's pots at 10 bits
  (`pot_resolution: "fine"`, the default).

The plan sits under `plan.tuning` in the result:

| Field | What it holds |
| :--- | :--- |
| `chords`, `retunes`, `compromises` | How many of each |
| `pot_resolution` | The path the plan took: `fine` or `cc` |
| `placements` | Per chord, up to 64: time, panel, keys, root, the pots sent and `predicted_worst_beat_hz` |
| `compromised_chords` | Up to 20 compromised chords, with each held class's `wanted_cents` and `sounding_cents` |
| `calibrate_at` | Under the measured pot law table: where to read each pot when calibrating for this file |

For the purest chords, in this order:

1. Run the dry run and keep `plan.tuning.calibrate_at`.
2. Run `calibrate_tuning` with `table_read_at` set to it ([Measuring](measuring.md)).
3. Play the file straight away.

### A 36-note octave: tuning scale36

`scale36` spreads a 36-note octave across the three panels. It is refused while the measured pot
law table is in use, which is the default (see [Limits](#limits)).

```json
{"path": "/path/to/steps.mid", "tuning": "scale36", "scale_root_key": 60}
```

- Consecutive keys of the file are consecutive steps of the scale, from `scale_root_key`
  (default 60).
- Step d plays on panel d % 3. Each panel is tuned once, before the first note.
- `scale_content` takes Scala text with 36 notes, the last the 2/1 octave. The default is 36
  equal steps of 33.33 cents.

### Play an exported file: channel_routing

`"channel_routing": true` plays a file laid out as `export_gesture` writes it.

```json
{"path": "/path/to/slow-open.mid", "channel_routing": true}
```

- Each note goes to the panel its MIDI channel names: 1 LEFT, 2 CENTER, 3 RIGHT. Any other channel
  plays all three.
- The file's control changes play at their times as the knobs they name: panel CCs on channels 1
  to 3, mixer CCs on channel 1. Others are skipped and counted.
- Each control's last value before `start_s` is set at the start.
- Notes keep their length down to 10 ms. Without `channel_routing`, notes shorter than 100 ms are
  held for 100 ms.

### While a file plays

- Progress shows as `midi_playback` in `get_synth_status_and_patch`.
- What the playback really sent, and how many moves merged, is in the
  [send log](measuring.md#what-was-sent-and-when-send_log) `capture_last` writes.
- `stop_trajectory_and_panic` stops it. A new `play_midi_file` call replaces it.
- When the person moves a control in the window, a file that only plays notes plays on, and the
  session that started it loses [control](../control-and-safety.md#the-window-always-wins). **Stop
  file** on the window's driver strip ends it. A file that moves any knob stops at the touch, also
  after `release_control`: one with `note_automation`, with `tuning` that retunes as it plays, or
  with control changes under `channel_routing`.
- A file is refused when it would move a control the person moved in the window in
  [the last 10 s](../control-and-safety.md#the-knob-you-touched). So is a trajectory.
- A playback and a trajectory can target the same controls. Starting either stops the other
  and releases its notes. Each tick of a trajectory updates the controls named anywhere in
  its keyframes, including explicit holds. A hand edit to an omitted control survives the
  final tick, subject to speaker protection. The result names what it stopped
  under `stopped_trajectory`.
- Starting a playback stops a running `run_policy` job. It stops a `hold_beating_drone` job only
  when it plays on, or changes, a panel the drone holds ([Beats](beats.md)).

## Write a gesture to a MIDI file: export_gesture

`export_gesture` writes a trajectory to a `.mid` file, as it would play now. It plays nothing and
changes nothing.

```json
{"trajectory": {"name": "Slow open", "duration_ms": 8000, "keyframes": [
   {"time_norm": 0.0, "patch_target": {"all_panels": {"cutoff": 0.15}},
    "note_events": [{"notes": [48, 55, 60], "action": "hold"}]},
   {"time_norm": 1.0, "patch_target": {"all_panels": {"cutoff": 0.7}}}]},
 "tempo_bpm": 96, "save_mid": "slow-open.mid"}
```

It takes the shape `play_trajectory` takes, or what `voice_to_trajectory` and `voice_to_gesture`
return ([Voice and Stage](voice-and-stage.md)). It works out what the worker would send from the
live patch: the glides, the speaker saver, the CC budget and the notes. While a policy runs it
starts from your own sound, which a gesture puts back before it plays. So does a dry run.

The file is format 1 at 960 ticks per quarter:

| Track | Name | MIDI channel | Holds |
| :---: | :--- | :---: | :--- |
| 0 | The trajectory's name | | Tempo and 4/4 |
| 1 to 3 | LEFT, CENTER, RIGHT | 1 to 3 | Each panel's notes and CCs |
| 4 | MIXER | 1 | The mixer's CCs |
| 5 | ALL PANELS | 4 | Notes that play on every panel |

- `save_mid` must end in `.mid`. A relative path lands under `exports/` in the app data directory
  ([Getting started](../getting-started.md) gives its location). A file already there is replaced.
- The default name is the trajectory's name and the time, `<name>-<unix ms>.mid`.
- `tempo_bpm` runs from 20 to 300, default 120. It sets bars and beats in a sequencer only: every
  event keeps its time in seconds.
- Every control the trajectory moves starts with its value at 0 ms.

To play it back, call `play_midi_file` with the result's `play_back` arguments: the path and
`channel_routing: true`.

## Stop everything: stop_trajectory_and_panic

`stop_trajectory_and_panic` stops all sound. It takes no arguments.

```json
{}
```

It ends trajectories and MIDI playback, stops takes and jobs, releases every held note, and sends
All Notes Off and All Sound Off on MIDI channels 1 to 3, and on the Global channel when that is
another one. Any session may call it, whoever has
control. The result's `sent_to_synth` says whether it reached a connected synth. It answers once the
job or recording it stopped has ended, so the next one can start. If that takes over a second,
`still_ending` names it. More in [Control and safety](../control-and-safety.md).

## Limits

### All playing tools

- Under the [core profile](../glossary.md#core-profile) (`--tools core`), only `audition_chord` and
  `stop_trajectory_and_panic` are listed. See [Getting started](../getting-started.md).
- The PS-3300 ignores note velocity.
- The level guard watches every call that plays, by default at -3 dBFS for 300 ms. A call cannot
  turn it off. With no synth input open, the result says the guard is not watching.
- A misspelt key anywhere inside `trajectory` is refused by name, and nothing plays.
- Any use of the window stops a trajectory, a swarm and held keys an assistant started. Only a MIDI file
  of notes alone [plays on](#while-a-file-plays).

### audition_chord with armed

- It needs an edit buffer read from the synth and a stored program selected. After power-on the
  synth drops dumps.
- Panels set apart by COARSE came in on time. A panel whose SCALE had just been changed over MIDI,
  away from the stored program's, sounded at the strike in two runs. The cause is not known: see
  [Open questions](../hardware.md#open-questions).
- PANIC clears every hold.

### The fine stream

- No dump goes out while a program slot write runs. Those ticks go by CC.

### play_midi_file

- Files are format 0 or 1, at most 8 MB. A run is at most 10 minutes and 20000 notes.
- Notes fold into 48 to 96. Two notes overlapping on one key of one panel retrigger the key, which
  stays down until the last of them ends.
- If the synth's MIDI mode changes while a file plays, the playback stops.
- `tuning` refuses `groups`, `channel_routing`, and a `note_automation` entry that names a panel or
  sets `fine_cents` or `temperament_cents`. Switching the MIDI mode does not help these refusals.

### Tuning under the pot law table

- The measured [pot law](../hardware.md#tuning-and-the-pot-law) table is in use by default. Under
  it, TEMPERAMENT pots go only by 41h dump.
- So `adaptive_ji` needs an edit buffer read from the synth, and `scale36` and
  `pot_resolution: "cc"` are refused.
- A calibration made before the table was in use is refused. Run `calibrate_tuning` again.
- Each key's offset drifts by up to about 1 cent over minutes. Calibrate right before each take.

### Tuning and timing

- Every note starts `settle_ms` (0 to 1000, default 30) later than written. A retuned pot was
  measured to settle within about 65 ms, with no onset bend over 2 cents at 60 to 120 BPM with the
  default ([notebook](../../reference/measured-response.md#temperament-pot-settle-and-adaptive-retuning-at-tempo-2026-12-13)).
  Clicks from pot moves are not measured.
- A panel counts as silent from its last note-off. A long RELEASE can still ring when its pots
  move.
- The calibration in use is added to the pots, and its FINE is set before the first note. Without
  one, every key is off by the unit's drift.
- The pots stay where the playback last set them.

### How adaptive_ji chooses

- Among silent panels it prefers one already tuned for the chord. When every silent panel is
  calibrated, it then picks the one whose pots predict the slowest beat for the chord, then the
  one silent longest.
- It rounds the chord's pots to the grid together, choosing the set with the slowest fastest-pair
  beat.
- Under the table, a chord's own pots stay inside it. When one would pass an end, the panel's FINE
  moves by whole 10-bit steps and every pot moves the other way. Each placement's
  `fine_shift_cents` shows the move. FINE moves only on a silent panel, and the plan is refused
  when no panel fits.
- `predicted_worst_beat_hz` is a model figure and a floor, not a measurement. It leaves out each
  key's error after calibration, the calibration's reading error and drift
  (`predicted_worst_beat_leaves_out`). Measure the take to know the beats.

### export_gesture

- Played back with `channel_routing`, each CC and each note goes out at its time in the file. A
  CC sits at or just before the 10 ms tick that sent it. A note sits at the time the trajectory
  asked for it, rounded to the millisecond and to the file's grid.
- The trajectory's own playback sends each note at its exact time. At 120 BPM a file's note lands
  at most 0.5 ms after it and at most about 1 ms before it.
- At one instant the order differs. The trajectory sends its notes before the CCs. The playback
  sends note-offs, then CCs, then note-ons.
- Played from another starting patch, controls the trajectory never moves stay where they are.
- An absolute `save_mid` must lie under `exports/` or a folder listed in `PS3300_SAVE_DIRS`.

## Sources

- Argument names, ranges and defaults: each tool's input schema, and its full description under
  Tool details in the acoustic guide (`ps3300://knowledge/acoustic-guide`).
- Synth behaviour: [Hardware](../hardware.md), which links each figure to its measurement.
- Timing, the wire and the armed sequence: [Architecture](../architecture.md).
