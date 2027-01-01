# Sessions

`record_session` records the synth to disk for up to an hour and writes a manifest of every call
that played or changed the sound. `replay_session` plays that manifest again and scores the new take
against the original.

| Tool | What it does |
| :--- | :--- |
| `record_session` | Starts, stops or reports a recording, with one WAV per input and a manifest |
| `replay_session` | Plays a recorded session again as a [job](../glossary.md#job) and scores it |

Neither tool is in the [core profile](../glossary.md#core-profile) (`--tools core`).

## Record a session

```json
{"action": "start", "name": "berlin-take-1"}
```

This records the audio hub's synth input to `synth.wav` and, with permission and an open mic, the mic to
`mic.wav`. Both land in `<data dir>/ps3300/recordings/sessions/berlin-take-1/`. The call returns
once every stem is writing.

Play, edit and load presets as usual, from any session. Then:

```json
{"action": "stop"}
```

This closes the stems and writes `manifest.json` beside them. A second `stop` while one is under way
waits for it and gets the same answer. Closing the window, or stopping `--headless`, stops a
recording too and waits a few seconds for its manifest. `{"action": "status"}` reports the
recording in progress.

`record_session` plays nothing and changes nothing on the synth.

The window's [Record button](../gui.md#record) uses the same recorder, so one recording runs at a
time, whoever started it, and `status` works on a take the window started. `stop` on it is refused:
the person ends it with Stop. Its takes are named for their time.

### Options at start

- `name`: 1 to 64 letters, digits, `-` or `_`. A name already recorded is refused,
  and so is one whose folder already holds a WAV.
- `stems`: up to 6 more inputs, each `{"name": "center", "channel": 3}` with an optional `device`.
  The default device is the hub's synth input's. A stem may not be named `synth`, `mic` or `vocoder`:
  the last is added by itself while [Vocoder](voice-and-stage.md#vocoder) runs.
- `include_mic` includes an open microphone when [recording access](../clients.md#microphone-access)
  is on. Asking explicitly for a live microphone without permission refuses the start.
  Additional input channels need recording access too.
- `max_s`: the longest the session records, 1 to 3600 s (default 3600). Each stem stops writing
  there.

### The files

Each stem is a mono 32-bit float WAV at the input's rate, and all of them begin at one moment, so
they line up when you drop them in an editor together. A stem is written as a `.part` file whose
header is rewritten every second, so it reads as a WAV even if the app stops. `stop` finishes it
and renames it into place.

An input that stops delivering for a time leaves its stem shorter: no silence stands in for the gap,
so what follows it is early. The stem then has a `trouble` line in the answer to `stop` and in the
manifest, with why and how many seconds the file holds.

`trouble` also reports input clock gaps and stream
errors observed during the take, even if the input recovers before
Stop. The missing frame count is an estimate from callback timing.
`lost_samples` counts a separate problem where this file writer fell
behind the input buffer. A zero there cannot rule out an input gap.
Older manifests may have no record of a recovered fault. None of
these counters measures when a MIDI note reached the instrument.

A stem at 192 kHz takes 768,000 bytes a second, about 2.76 GB an hour. At 48 kHz it takes a quarter
of that. The [disk budget](../control-and-safety.md#disk-budget) sweep never removes sessions, so
delete the ones you do not need.

The manifest holds:

- the unit's identity, firmware and [MIDI mode](../glossary.md#midi-mode)
- the tuning [calibration](../glossary.md#calibration) in use and its age
- the patch at the start and at the end
- every call that played, changed the patch or stopped the sound, with its arguments and its
  offset from the first recorded sample
- the presets loaded and the trajectories and policies run

The manifest stays on your computer. A replay needs the arguments as they were sent, so they can hold
the path of a file you named. No tool shows them: `stop` and `replay_session` give files by name.

A dry run is not logged. The log keeps at most 4096 calls and about 64 MiB of arguments; older ones
drop first, and `events_lost` says so. A call whose arguments take more than about 16 MiB is listed
with their size in place of them, under `unreplayable`.

## Replay a session

```json
{"name": "berlin-take-1", "calibrate_first": true}
```

This runs `calibrate_tuning` first, applies the session's start patch, waits for quiet, then makes
each recorded call at its offset while a new take records. It returns a job id. `get_job` shows the
progress and `cancel_job` stops it.

The steps in order:

1. With `calibrate_first`, `calibrate_tuning` runs with `calibrate_arguments` (default
   `{"apply": true}`). It runs on the replay's own calibration patch, not on whatever is live.
   That patch is sawtooth at 4', cutoff 0.5, no modulation and release knob 0.2, with all three
   channels on at volume 0.79.
2. With `restore_start_patch` (default true), the session's start patch is applied as one undo
   step. It is your own sound at the start, without what a policy that ran then had moved. After a
   calibration, each calibrated panel's FINE and TEMPERAMENT move from the correction the manifest
   recorded to the fresh one. So a detune between panels or a temperament the session played stays. With
   `restore_start_patch` false, the replay starts from the patch that is live now; after a
   calibration, that patch comes back with its tuning moved the same way.
3. In multi-channel mode, every panel's pots and FINE are sent again at the values the restored
   patch reads.
4. The replay waits for the synth input to fall quiet, at most 6 s. The wait is reported as
   `quiet_before_take`.
5. Each call runs at its offset, while the take records to `replay-<time>.wav` in the session's
   folder. A recorded `start_job` runs its tool directly.

**A replay saves its take and nothing else.** What the session kept stays as it is:

- `save_wav`, `save_expression` and `phrase` of `keep` are dropped from the calls that had them.
- `performances` with `save` or `export` is left out.
- What a replayed `calibrate_tuning` measures is used by the calls after it and not saved.
  `calibrate_first` does save what it measures.

The `note` of each such call says so, and `skipped.left_out` lists the calls that were not made.

**Recheck the wiring.** A saved starting patch may include a drawing
with old marks. During replay, new `suggest_patch_cables` proposals
start pending. The replay drops recorded `confirm_cable_ids`, skips
confirmation-only calls and never waits for someone to answer an
old prompt. Inspect [both ends of each physical cord](cords.md)
before you start.

Quiet means the newest 300 ms of the input sits near its noise floor. Its median 10 ms window must
be within 6 dB of the floor, and its loudest within 15 dB. The floor is the quietest 5% of the
10 ms windows the input's rewind holds.

### The score

Read `comparison.error` **before** reporting any scores. The job can
finish and save its WAV even when a comparison would be misleading.
The manifest must identify one synth stem named `synth.wav`. Resolve a
missing or ambiguous original before starting a replay.

These conditions withhold the score.

| What the report names | What to check |
| --- | --- |
| `session's synth stem` | Inspect the original `manifest.json`. Replaying it again cannot repair the source. |
| `replay take` | Inspect `take.trouble`, `take.lost_samples` and `take.reached_cap`. Check the interface before making another take. |
| `synth input changed` | Confirm the intended device and channel. Switching back during a replay still invalidates the comparison. |
| `replay interrupted` | Check `stopped`. A partial phrase can align well with the beginning of the original. |

For either synth track, an input warning, writer loss or recording
limit is enough. A limit can cut a performance short without a device
fault. A mic warning alone leaves the synth comparison available.
The input counters cover the recording as a whole. They cannot date
a gap within a phrase. A clean report cannot verify the physical wiring.

When a score is available, it compares the new take against the original
synth stem from aligned onsets over the first 300 s.

- pitch RMS
- the percentage within half a semitone
- level RMS
- note onsets

### Calls that are refused

A call that went through in the session can be refused in the replay: its preset is gone, or the
[governor](../glossary.md#governor) has no takes left. The replay goes on without it, so read
`refused` before the score. It gives how many of the calls were refused and the first one with its
reason, and `reading` begins with the same in words. `get_job` without a job id shows `refused` too.

### Calls a replay cannot run again

A replay runs as a job, and one job runs at a time, so it cannot start another. A manifest with any of
these is refused, naming them, unless `skip_unreplayable` is true. Then the replay runs without them
and lists them.

| Call | Why |
| :--- | :--- |
| `run_policy`, `update_policy` | A [policy](../glossary.md#policy) follows the live voice, keyboard and time, as a job of its own |
| `performances` with `open`, where a policy plays it | The policy runs as a job of its own. A sound kept by itself is opened again |
| `apply_semantic_patch` with `follow` | The movement runs as a job of its own. The rest of the change is made again |
| `replay_voice` | It runs a policy as a job of its own. Call it again with the same file |
| `search_patch`, `search_propose`, `search_chain` | A search picks its takes from what it measures |
| `verify_cords` | It checks cords the person at the synth plugs in |
| `explore_region`, `hold_beating_drone`, `run_swarm` | Each runs as a job of its own |
| `set_settings` | It changes the saved settings, which outlive the session |
| `scenes` | The scenes may have changed since, and a scene's mode follows the live voice |
| `looper` | A loop holds what was played live. Its sound is in `loop.wav` |
| `select_midi_port` | The port belongs to the setup, not to the session |
| `replay_session` | A replay inside a replay |

A manifest holding `write_program_slot` is always refused: a replay never writes a slot. So is a
session that a newer version of the app recorded. Update the app to replay it.

## Limits

Recording and replaying:

- A replay needs [control](../glossary.md#control). Each call passes the same checks and the
  [governor](../glossary.md#governor) as it would directly.
- One mono input carries the mix of all three panels. A stem per panel needs an interface with a
  channel per panel output.
- A session records at most 3600 s.
- The synth drifts as it warms up. Without `calibrate_first`, a replay plays on the tuning in use
  now, not the session's.

The score:

- A replay scores at most the first 300 s.
- The score reads the synth stem whole, and a stem over 256 MiB is not scored. That is about
  1398 s of session at 48 kHz, or 349.5 s at 192 kHz. The replay still plays.
- A noise that gets past the quiet wait (a thump after a patch change, a release tail, a click)
  can align the score on the wrong span. Earlier replays that let one through scored 4.5 to 23.4%.

Measured on the synth:

- Three factory trajectories were recorded and replayed with `calibrate_first` and every other
  option at its default. They scored 100%, 99.3% and 100% within half a semitone, at 0.07, 0.78
  and 0.05 semitones pitch RMS.
- The 99.3% session's level RMS was 8.2 dB. Two plays of its original, scored the same way,
  differ by 7.4 dB.

## Sources

- Current measured figures: [Hardware facts](../hardware.md).
- The dated runs behind them: [the measurement record](../../reference/measured-response.md).
- Tuning calibration: [Tune the panels](measuring.md#tune-the-panels).
