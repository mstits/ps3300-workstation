# Beats

`hold_beating_drone` holds two or three notes and keeps the [beat](../glossary.md#beat) between two
panels at a rate or a tempo you choose. `hold_beat_clocks` plans rhythm made by tuning alone, and
sends nothing.

Both need multi-channel [MIDI mode](../glossary.md#midi-mode). The drone also needs the synth's
output patched into an audio input: see [Getting started](../getting-started.md).

## Hold a beat at a tempo

```json
{
  "notes": [{"panel": 1, "key": 48}, {"panel": 2, "key": 48}],
  "tempo_bpm": 120,
  "minutes": 5,
  "dry_run": true
}
```

With LEFT and CENTER at 8', key 48 sounds C2 (65.4 Hz). This plans a unison that throbs once a
beat at 120 BPM, a 2 Hz beat. The dry run returns the plan and plays nothing. Drop `dry_run` to
start the hold as a [job](../glossary.md#job). The call returns a job id at once.

What the hold does:

- Finds the pair's coincident partials: unison 1:1, octave 2:1, fifth 3:2 or third 5:4, within 25
  cents.
- Reads the beat rate from a narrow band around them, one reading per window.
- Trims [FINE](../glossary.md#fine) on the trimmed panel with a PI servo to keep the rate.
- Sends FINE at 10 bits by [41h dump](../glossary.md#41h-dump), about 0.2 cents a step. With
  `"resolution": "cc"` it sends CCs, about 1.57 cents a step.
- Logs the rate against time. `get_job` shows it while the hold runs.

| Argument | What it does | Default |
| :--- | :--- | :--- |
| `notes` | 2 or 3 notes, each `{"panel", "key"}` on its own panel, key 48 to 96. | required |
| `target_hz` | Beat rate to hold, 0.2 to 8 Hz. Give this or `tempo_bpm`. | |
| `tempo_bpm` | Tempo to hold the beat at, through `throbs_per_beat`. | |
| `throbs_per_beat` | Throbs of the drone per beat of the tempo, 0.25 to 8. | 1 |
| `trim_panel` | The panel whose FINE the servo moves. | the second note's panel |
| `against_panel` | The panel it beats against. | the first other note's panel |
| `side` | `sharp` or `flat`: where the trimmed partial sits against the reference. | `sharp` |
| `minutes` | How long to hold, 0.5 to 20. | 5 |
| `resolution` | `ten_bit` or `cc`. | `ten_bit` |
| `window_s` | Audio per reading, 2 to 10 s. It must hold two beats. | 4 |
| `max_partial` | Highest partial searched for the coincidence, 1 to 16. | 8 |
| `when_unsure` | `search` moves FINE to look for a beat it cannot read. `wait` leaves FINE alone until it can. | `search` |
| `put_back` | `true` returns FINE at the end to its value from before the run. | `false` |
| `minutes_since_power_on` | Kept in the drift log. | none |

It also takes `level_guard`, as [`measure`](measuring.md#measure-held-notes) does.

The beat is read from the Synth audio input chosen in the window's Settings, and no input is opened
for it. With none chosen, or one that looks like a microphone, the call is refused. `input_device`
names another input, and `input_channel` its channel, counted from 1. That input needs
[Allow recording](../clients.md#microphone-access), for as long as the drone reads it. Without
`input_device` a call that gives another channel than the chosen input's is refused.

### Hold on a low partial

To hold within 1 BPM, hold on a low coincident partial: at 8', or one near 65 Hz. There one 10-bit
FINE step moves the beat by under about 0.5 BPM.

A unison on C3 at 120 BPM moves about 0.9 BPM per 10-bit step. Wherever the target falls between
two FINE points, some readings leave 1 BPM. On C2 a step is about 0.46 BPM.

The plan's `hold_check` tests this before anything plays. It warns when half a FINE step leaves no
room for 2.5 reading standard deviations inside 1 BPM.

### How the servo holds

- FINE starts where the plan puts the target (`start_fine_cents`), not at the live FINE. Near the
  coincidence the beat is too slow to read: under 0.5 Hz at a 4 s window.
- When both panels have a [calibration](../glossary.md#calibration), the start is read through
  them (`start_from` is `calibration`). Otherwise it comes from the knobs.
- A rate has no sign. So the servo first moves FINE a known step to learn which side of the
  coincidence it is on.
- Near the target a reading moves FINE one step at most.
- Once on target, FINE holds its point. It moves only when a line fitted to the last 48 readings
  puts the target past half a step, by 2.5 standard errors.

### Wait when the beat is unsure

With `"when_unsure": "wait"` FINE stays where it is while there is any of these doubts:

- a key other than the held one is down on a panel of the pair
- a key on the free panel has a partial inside the band the beat is read from
- two rates beat in the band
- a window holds no beat, or one read with less than 70% confidence

The notes sound on. The servo goes on 8 s after the last doubt, and only after two clean readings in
a row. Each wait is a line in the app's log and an entry under `waits` in the result, with its time
and its reason. A minute with no beat does not end this hold. A lost connection does, and so does a
hand on the pitch of either panel.

START on the window's [Pulse page](../pulse.md#hold-a-pulse) runs this way, with `put_back`.

### What stops it

The hold runs for `minutes`, or until one of these happens:

| Event | Note |
| :--- | :--- |
| `cancel_job` or PANIC | |
| The workstation window takes [control](../glossary.md#control) | |
| The [level guard](../glossary.md#level-guard) trips | |
| A sample of the input reaches -0.5 dBFS | Turn the input gain down and start again. |
| A [trajectory](../glossary.md#trajectory) starts | FINE cannot be trimmed while one plays. |
| A MIDI file starts that plays on or changes a held panel | A file routed to the free panel plays alongside. |
| An edit sets FINE, COARSE, SCALE or TEMPERAMENT on a held panel | The edit waits for the drone to stop, then lands. Its result names the stop under `stopped_drone`. |
| The person turns the trimmed panel's FINE or comes to keep it, or loads another sound | The servo moves it no further. A call that would trim a FINE they keep already is refused. |
| The Synth audio input is turned off or another is chosen | Not when the call named its own input. |
| Allow recording is taken back | Only when the call named its own input. |
| FINE sits at its end stop for 5 readings | The target is out of reach. |
| The servo loses the beat's side more than 10 times | The readings are not steady enough. |
| No beat reads for 60 s | Check that both panels sound and that the input hears them. |

The edits that stop it come from `apply_semantic_patch`, `set_microtuning`, `load_preset` and
`play_factory_gesture`. An edit to other fields, such as a filter, an envelope or the mixer, leaves
it running. So does an edit to a free panel.

The [governor](../glossary.md#governor) counts the whole hold as sound. A hold that does not fit
the hour's budget is refused before anything plays. One job runs at a time.

### Read the result

Once the hold ends, `get_job` returns its result:

- `hold.settled_after_s`: when the first locked reading within 1 BPM came.
- `hold.fraction_within_1_bpm_settled` and `hold.longest_run_within_1_bpm_s`: counted from then.
  The side probe and the pull-in before it are left out.
- `servo`: the final FINE, `reading_noise_cents` and `reading_lag1`.
- `log`: rate against time, the newest 1200 rows.
- `prediction`: the calibration used, with its source and age, and the first clean reading beside
  the rate the plan gives at the same FINE.
- `waits`: when the servo left FINE alone, why, and when it went on.
- `stopped`: why it ended early, when it did.

FINE stays where the servo left it. `undo_or_redo` with `{"direction": "undo"}` returns to the
patch before the drone. With `put_back` FINE goes back by itself and there is nothing to undo. It
stays only where something else set it during the run: a hand, a trajectory that names it, a file's
`patch`, a loaded sound. When the person comes to keep the panel during the run, FINE still goes back
to their own value, since the one it stood at was the servo's. Under a trajectory it goes to its
nearest control change step at once, and to its 10 bits when the trajectory has ended. The job runs
until then.

## Plan beat clocks

`hold_beat_clocks` plans clocks and sends nothing. Pass `"dry_run": true`; any other call is
refused. To hold one clock live, use `hold_beating_drone`.

Each panel has one [TEMPERAMENT pot](../glossary.md#temperament-pot) per pitch class, and it
serves every octave of that class. So one detune between a key on two panels beats at r, 2r, 4r
and 8r on four held octaves.

```json
{
  "notes": [{"panel": 1, "key": 48}, {"panel": 2, "key": 48}],
  "clocks": [
    {"reference": {"panel": 1, "key": 48}, "trim": {"panel": 2, "key": 48}, "throbs_per_beat": 1}
  ],
  "tempo_bpm": 90,
  "dry_run": true
}
```

This plans CENTER's C pot so that key 48 on LEFT and CENTER throbs once a beat at 90 BPM.

A clock takes:

- `reference` and `trim`: a key on each side. The trimmed key sits on another panel or another
  pitch class, and its pot is set for the rate.
- `partials`: the partial of each key that beats, 1 to 16. Default: the coincidence at the base
  tuning.
- `rate_hz`, 0.2 to 20 Hz, or `throbs_per_beat`, 0.25 to 16, of `tempo_bpm` (10 to 400). A rate
  past 8 Hz is planned without a servo.
- `side`: `sharp` (default) or `flat`.

### A chord whose beats keep its ratios

```json
{
  "notes": [
    {"panel": 1, "key": 48}, {"panel": 1, "key": 52}, {"panel": 1, "key": 55},
    {"panel": 2, "key": 48}, {"panel": 2, "key": 52}, {"panel": 2, "key": 55}
  ],
  "chord": {"reference_panel": 1, "trim_panel": 2, "base_rate_hz": 1},
  "dry_run": true
}
```

Both panels hold C, E and G. Under `"ratios_by": "just"` (the default) both panels are tuned in
[just intonation](../glossary.md#ji) on `root_note` (default C). CENTER then moves on FINE alone,
so the unisons of C, E and G beat 4:5:6, the root at `base_rate_hz`.

`"ratios_by": "pots"` keeps the base tuning and gives each key its own rate. The rates come from
`ratios` with `base_rate_hz`, or from `throbs` with `tempo_bpm`. Three against two at 90 BPM is 4.5
and 3 Hz.

### Other options

| Argument | What it does | Default |
| :--- | :--- | :--- |
| `base_tuning` | What the pots no clock sets sound: `equal`, `just` (on `root_note`) or `current`. | `equal`; `just` for a just chord |
| `root_note` | Root for `just`: a note name or 0 to 11. | C |
| `master_clock` | The clock, numbered from 0, that would be its panel's FINE servo. | the lowest partial on each trimmed panel |
| `fine_spill` | Let FINE carry what a panel's pots cannot reach. | true |
| `use_calibration` | Read each panel's pots through its calibration. | true |
| `max_partial` | Highest partial searched and listed in bands, 1 to 16. | 8 |

### What the plan checks

- The pots are nodes and the clocks are edges. On one pitch class, LEFT to CENTER and CENTER to
  RIGHT fix LEFT to RIGHT. The plan lists that under `derived_clocks`.
- A clock that closes a loop any other way is refused, naming the clocks in it. A second clock on
  the same two pots an octave up must ask twice the rate.
- Where a panel's pots cannot reach the detune, FINE carries the common part. For example, 8 Hz on
  C3 needs 103 cents. When no FINE fits all of a panel's held pots, the plan is refused.
- A clock is refused when a partial of another held key sits too close to it for the beat to be read.
  Ask a slower rate, move the clock to another register, or drop that key. For a clock past the rate
  `hold_beating_drone` can hold, 8 Hz, this is a warning and not a refusal.
- Beats between held keys that no clock asked for, from 0.2 to 20 Hz, are listed under
  `incidental_clocks`.

Each clock reports:

- its planned rate, and its error in Hz, percent and BPM
- its worst rounding, what one cent of drift costs, and how long it holds within one BPM
- its octave ladder, each rung marked `pulse` or `roughness`
- its band: the partials that share it, `muddy` when several rates mix there
- its role: its panel's FINE servo, a pot nudger, or unservoed

A pot moves only in the steps its [pot law](../hardware.md#tuning-and-the-pot-law) allows, so each
clock carries some rounding. It grows with the partial: about 0.018 Hz on a 65 Hz partial, 0.144
Hz on 523 Hz. Plan clocks on the lowest partial that gives the rate.

## The drift log

`calibrate_tuning` and `hold_beating_drone` append what they measure to the unit's drift log, at
`<data dir>/ps3300/profiles/<unit>.drift.jsonl`. It sits beside the
[unit profile](measuring.md#unit-profiles).

Each entry holds its time, the minutes since power on when given, and:

- from `calibrate_tuning`, per panel: the mean cents off target (`mean_cents`), and the same with
  FINE and the pots taken out (`bare_cents`)
- from `hold_beating_drone` while locked, once a minute and at the end: how far the pair's partials
  sit apart beyond what the knobs say (`pair`), with the two `keys` held, since each key has an error
  of its own
- while `record_session` records: the session's name, so a reading can be found beside its take

The file keeps the newest 5000 lines. `ps3300://calibration/current` shows the trend per panel and
per pair under `drift`: see [Resources and prompts](../resources-and-prompts.md).

## Limits

The drone:

- A beat slower than two per window does not read. At the default 4 s window that is under 0.5 Hz.
- A third note's partials inside the band join the reading. The plan lists them under `crowding`.
  A line on the free panel must keep its partials out of the plan's `estimator` band.
- How long the synth takes to settle after a FINE move is not measured. The drone skips 100 ms of
  audio after each move.
- The notes are renewed every 5 s. If the job dies, they stop within 15 s.

Beat clocks:

- `hold_beat_clocks` plans only. Nothing is sent.
- A clock with an uncalibrated panel gets null rates and an `uncertainty_hz` instead.
- A calibration older than 600 s is warned about, with what its drift could cost. Keys move up to
  about 1 cent over minutes: run [`calibrate_tuning`](measuring.md#tune-the-panels) right before.
- `base_tuning: "current"` is refused while a job, the window's Stage run or a MIDI playback runs.
  The pots may be passing values.

The drift log:

- One servo sees only the difference of two panels' drifts.
- `bare_cents` is exact only near pots at 0, because the
  [pot law](../hardware.md#tuning-and-the-pot-law) is not exact.

## Sources

- FINE and pot writes at 10 bits: [10-bit dumps](../hardware.md#10-bit-dumps).
- The pot law and tuning drift: [Tuning and the pot law](../hardware.md#tuning-and-the-pot-law).
- Each tool's full contract: the Tool details section of `ps3300://knowledge/acoustic-guide`.
