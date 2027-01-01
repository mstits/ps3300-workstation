# Measuring the synth

These tools play the synth, record what comes out and report it in numbers. Use them to check a
patch, match a recording, tune the panels or keep a sound you just heard.

| Task | Tool |
| :--- | :--- |
| Measure held notes, alone or against a recording | `measure` |
| Compare a sweep, step or swoop with a recording | `compare_gesture` |
| Measure and correct each panel's tuning | `calibrate_tuning` |
| Read the FM sidebands MG1 makes at audio rate | `explore_modulation` |
| Save the last seconds the audio input heard | `capture_last` |
| Draw and analyse a saved take again | `render_take` |

Before you start:

- The synth's output must be patched into an audio input. Setup is in
  [Getting started](../getting-started.md).
- Every tool here except `capture_last` and `render_take` plays notes. It needs
  [control](../glossary.md#control) of the synth and time in the [governor](../glossary.md#governor).
- Under the [core profile](../glossary.md#core-profile), this page lists `measure` and the job tools (`start_job`, `get_job`,
  `cancel_job`), and `start_job` runs `measure` alone. The flag is in
  [Getting started](../getting-started.md).

## Measure held notes

`measure` plays notes one at a time, records each [take](../glossary.md#take) and reports what
each note did.

For a synth measurement, choose the interface and channel in the window first.
A call that names no `input_device` records the input chosen there. With none
open it is refused, and no other input is opened in its place: the Mac's own
input is a microphone.

Measuring a microphone, a channel shared with the microphone, or an input
that the workstation must open separately takes `input_device` with its name,
and recording permission in **Settings > Files and assistants > Microphone
access**. Reading the saved WAV from that input requires separate permission.
Both start off.

```json
{"notes": [{"midi": 48}, {"midi": 60}, {"midi": 72}], "panel": 1}
```

This plays C3, C4 and C5 on the LEFT [panel](../glossary.md#panel), one at a time. `panel` needs
multi-channel [MIDI mode](../glossary.md#midi-mode).

Each note reports:

- pitch, and [cents](../glossary.md#cents) off the expected pitch
- harmonics 2 to 8 against the fundamental, and octave bands above them
- the level an octave and a fifth below
- vibrato rate and depth
- attack, sustain and release

A note more than 60 cents off, or whose loudest partial is not one of its harmonics, comes back
as `wrong_note`. It is not averaged in. The other verdicts are `ok`, `no_signal` and `too_short`.

**A moving pitch can fail the steady note check.** If the detail names a panel with
frequency modulation enabled, keep the sound you made. To check the tuning, select
one panel, switch off SG FREQUENCY MODULATION on that panel, measure the same key
and restore the switch. To compare an intentional pitch sweep, use
`compare_gesture` with a reference recording. Measure leaves the switch alone.

Repeated notes use the same clock. A small delay can use less than 10 ms of the
gap before the next note. After a longer stall, the next interval starts from the
delayed note. Holds and the final release keep their requested durations.

| Argument | What it does | Default |
| :--- | :--- | :--- |
| `notes[].midi` | Key to play, 48 (C3) to 96 (C7). Other keys fold by octaves. | required |
| `notes[].hold_ms` | Hold time, 400 to 15000 ms. Hold 1000 ms or more to read vibrato. | 2500 |
| `gap_ms` | Silence after each note, 200 to 5000 ms, so the release is recorded. | 1200 |
| `panel` | Play one panel only: 1 LEFT, 2 CENTER, 3 RIGHT. | every panel |
| `expect_offset_semitones` | Semitones from the key played to the pitch you expect. | from the loudest panel's [footage](../glossary.md#footage) and COARSE |
| `input_device` | The audio input to record, by name or part of it. Any other than the synth's needs permission. | the open Synth audio input |
| `input_channel` | Its channel, counted from 1. A channel other than the synth's needs `input_device` too. | the synth's, or 1 on another device |
| `save_wav` | Also write the take to this WAV file. | none |
| `minutes_since_power_on` | Written on the result, so a take can be read against warm-up time. | none |

### Check that the synth is heard

```json
{"check": true}
```

This is the window's **Check the sound**. It plays C4 for 1.5 s on LEFT, CENTER and RIGHT in turn,
listens on the synth's input and keeps no file. In single-channel mode no panel can be played alone,
so it plays one note on all three and `says` has two lines. It takes no other argument, changes nothing
in the sound and counts as one take.

- `says` begins with when it was, and then has a line for each panel: heard, heard but very quiet, not
  heard, too loud for the input, heard and still getting louder at the end, switched off, or cannot
  tell, when the panel before it still sounded. A check that was ended has a last line that begins with
  "Stopped" and names the panels it did not reach.
- `look_at` names what to look at, the likeliest first.
- `heard` holds the levels.

A panel under 10 dB over the silence before its note counts as not heard. The check is refused while
Call is open, while a key is held and while anything plays or records. A key, a knob, other notes,
the window or PANIC ends it, and `ended` in `heard` says why.

### Compare with a recording

Add `reference_wav` and give each note its span in the recording. `measure` reads those notes in
the WAV first. Then it plays the same notes on the synth and reads them the same way.

```json
{
  "reference_wav": "/path/to/brass.wav",
  "notes": [
    {"midi": 57, "ref_start_s": 1.20, "ref_end_s": 2.60},
    {"midi": 64, "ref_start_s": 3.05, "ref_end_s": 4.40}
  ],
  "panel": 1
}
```

- `ref_start_s` is where the note starts in the recording. Put it at the onset.
- `ref_end_s` is where the held part ends.
- The synth holds each note as long as the reference note lasts, at least 1000 ms.
- The reference note is expected at the same sounding pitch as the synth's.

The result gives synth minus reference per note: each harmonic, each octave band, the octave and
fifth below, vibrato and attack. `summary.harmonic_err_db` is the score. It averages every cell
both sides can judge, pooled over the notes.

Each harmonic and band cell is marked:

| Cell | Meaning | Scored |
| :--- | :--- | :--- |
| `present` | Both sides read above their floors. | yes |
| `synth_missing` | The reference has it and the synth reads at the take's floor: the synth does not make it. | yes, as a lower bound |
| `synth_extra` | The synth makes a partial where the reference has a null or its floor. | yes, as a lower bound |
| `reference_null` | The reference has it more than 60 dB under the fundamental. | no |
| `below_floor` | The reference reads within 6 dB of its own floor. | no |
| `synth_floor` | The take's floor is too high to judge it. Raise the input gain and take again. | no |
| `not_measured` | Above Nyquist, or one side did not read cleanly. | no |

Two options apply only with `reference_wav`:

- `reference_channel`: the channel of the recording to read, 1-based. Default: all channels
  averaged.
- `repeats`: takes of the synth, 1 to 5, each scored against one reading of the reference.
  Default 3 when more than one panel sounds, else 1. `save_wav` keeps the first take.

With several takes, `summary.repeats` gives each take's `harmonic_err_db` with their mean, sd and
95% interval. Two patches differ beyond the take noise only when their intervals do not overlap.

The result also carries `beat_check`: the beats the knobs set between sounding panels, per note.
`warnings` names a note held shorter than one cycle of its slowest beat.

A reference WAV may be up to 256 MiB. Convert other formats first, for example
`ffmpeg -i clip.mov clip.wav`.

### Compare a texture

Add `texture` to compare a sound with no one pitch, such as rain, a dense cluster or a hiss. It
needs `reference_wav`, and one span of it serves every note.

```json
{
  "reference_wav": "/path/to/rain.wav",
  "notes": [{"midi": 48}, {"midi": 55}, {"midi": 60}],
  "texture": {"mode": "steady", "ref_start_s": 2.0, "ref_end_s": 8.0}
}
```

- Every key sounds at once for one hold, then a 500 ms tail. `texture.hold_ms` sets the hold,
  400 to 15000 ms; the default is the span's length.
- Both sides get the same reading: octave band levels, band flatness, onsets per second and level
  swing. Every difference is take minus reference.
- `mode` `steady` compares the long-term figures over the hold, with no alignment. `event` also
  walks the band path frame by frame from aligned onsets, for a crash, a burst or a swell.
- `summary` pools the bands both sides read: `band_level_rms_db` and `flatness_rms`.
- With no notes, only the reference span is read. Nothing plays, so a span the analysis refuses
  costs no take.

### How a note is read

- Each note is read frame by frame. A frame lasts 85 ms whatever the sample rate, so a 192 kHz
  input reads the same as 48 kHz.
- A note under about 94 Hz gets a longer frame that holds 8 periods.
- Each harmonic is the loudest point within about 8.8 Hz of its place. A longer frame searches
  narrower.
- The octave bands are h9 to h16, h17 to h32, h33 to h64 and h65 to h128. Each ends at its last
  harmonic under 16 kHz.
- Attack runs from 10% to 90% of the held level. Release runs from note-off until the level falls
  40 dB, or to the noise floor when that is higher.

Vibrato is the strongest pitch wobble from 1.5 to 12 Hz. When the level swings with the pitch at
the same rate, `beating_suspected` is true: detuned layers beating, not an LFO.

## Compare a gesture

`compare_gesture` handles what a held-note reading cannot. Use it for sweeps wider than 60 cents,
gestures shorter than 0.3 s, pitch steps and swoops.

```json
{
  "reference_wav": "/path/to/swoop.wav",
  "ref_start_s": 0.90,
  "ref_end_s": 3.40,
  "note": {"midi": 60, "hold_ms": 2000, "panel": 1}
}
```

This holds C4 on LEFT for 2 s with the live patch's own modulation. It compares the take with 0.9
s to 3.4 s of the recording. Start the span a little before the onset, on silence or a quiet part.

Give `trajectory` instead of `note` to play a [trajectory](../glossary.md#trajectory): the shape
[`play_trajectory`](playing.md) takes, at most 30 s, as one undo step.

The tool tracks pitch and level every 5 ms on both sides, with the same tracker and pitch band. It
aligns the two onsets, then returns under `comparison`:

- `pitch_rms_semitones` and `within_half_semitone_pct`
- `pitch_mean_diff_semitones`: a constant offset, which is tuning, not the gesture's shape
- `level_rms_db`, and `band_level_rms_db` over 20 to 200 Hz and 400 Hz to 8 kHz
- each side's onset, length and loudest level, and the timing of pitch steps
- both paths, one row every 20 ms

A positive pitch difference means the take is sharp. Levels are relative to each side's loudest
frame.

| Argument | What it does | Default |
| :--- | :--- | :--- |
| `ref_start_s`, `ref_end_s` | The span in the recording, 0.05 to 30 s long. | required |
| `note` | One held key: `midi`, `hold_ms` (100 to 15000), `panel`. | give `note` or `trajectory` |
| `pitch_band_hz` | `[low_hz, high_hz]` tracked on both sides, from 20 Hz up. | 50 to 2500 Hz, narrowed to a fifth past the reference's own range |
| `tail_ms` | Recording kept after the gesture, 0 to 5000 ms. | 500 |
| `reference_channel` | Channel of the recording, 1-based. | all channels averaged |

It also takes `input_device`, `input_channel`, `save_wav` and `minutes_since_power_on`, as
`measure` does.

An onset is the start of a sound that lasts. At least 6 of the next 8 frames must be pitched and
within 30 dB of the loudest frame, so a click or a short thump does not move it. A release tail
already sounding at the start of the span is skipped when it dies away before the loudest frame and
stays at least 12 dB under it. Set `pitch_band_hz` when a strong octave below would be tracked.

## Tune the panels

`calibrate_tuning` plays each panel's 12 pitch classes alone, reads how far each key is off, and
proposes a correction.

```json
{"panels": [1, 2, 3], "minutes_since_power_on": 60, "dry_run": true}
```

The dry run lists the keys, the takes and the seconds of sound, and plays nothing. Run it again
without `dry_run` to measure. Add `"apply": true` to write the correction. It needs multi-channel
MIDI mode.

What a run does:

1. For each panel, waits up to 6 s for the input to fall quiet, so an earlier release is not read
   as noise.
2. Plays the 12 keys from `start_key` on that panel alone, and reads each key's cents off.
3. Proposes `fine_cents` (the mean) and `temperament_cents` (each key's remainder). These centre
   the keys on equal temperament, or on `target_cents`.
4. With `apply` true, writes every measured panel's proposal as one undo step.
5. Saves the result to the [unit profile](#unit-profiles), applied or not.

Applied or not, the run's correction replaces the one other tools plan pitch with.

| Argument | What it does | Default |
| :--- | :--- | :--- |
| `panels` | Any of 1 LEFT, 2 CENTER, 3 RIGHT. | all three |
| `start_key` | First of the 12 keys, 48 to 85. | 60 (C4) |
| `hold_ms` | Hold per key, 600 to 5000 ms. | 1000 |
| `gap_ms` | Silence after each key, 200 to 2000 ms. | 400 |
| `target_cents` | 12 offsets, C to B, -100 to 100 cents: the temperament to centre on. | all 0 |
| `apply` | Write the proposals to the live patch. | false |
| `minutes_since_power_on` | Kept with the profile and the drift log. | none |
| `dry_run` | Plan only. | false |

It also takes `input_device` and `input_channel`, as `measure` does.

Things the run takes care of:

- **The pots' starting point.** Under the [pot law](../hardware.md#tuning-and-the-pot-law) table
  that ships, every [TEMPERAMENT pot](../glossary.md#temperament-pot) first goes to a known point
  by [41h dump](../glossary.md#41h-dump). `table_read_at` picks other points: 12 values for each
  chosen panel, or the 36 of a [`play_midi_file`](playing.md) plan's `tuning.calibrate_at`.
- **Long releases.** When a panel's release outlasts `gap_ms`, the gap is lengthened, up to 2000
  ms (`gap_lengthened`). A longer release is shortened for the takes and put back afterwards
  (`release_shortened`).
- **Sounds that move their own pitch.** A panel's frequency modulation is switched off and a PWM
  wave plays as a sawtooth for the takes, then both are put back (`pitch_held_still`). On
  2026-12-17 the modulation put LEFT's C 11 cents sharp and the PWM wave moved CENTER's keys by up
  to 9 cents from run to run.
- **A note swoop** is paused while the keys play.
- **Warm-up.** Under 45 minutes since power on, the result carries `warm_up_warning`.

Each panel in the result lists its keys (`cents_off`, `measured_hz`, `level_dbfs`, `verdict`), the
current FINE and pots, the `proposal` and `quiet_before_take`. With `apply` the result lists what
was `written`.

Some notes take minutes of playing to settle. On 2026-12-17 CENTER's D rose 12 cents in four minutes
of playing and was back down after five minutes' rest. So each panel is held against its last run,
when that was within 30 minutes:

- `since_last_run` lists the keys that moved 3 cents or more, and by how much. An empty `moved`
  means the panel has settled.
- `unsettled_warning` names them all. The run still saves where they stood. Play for a few
  minutes and calibrate again.
- A first run, or one made more than 30 minutes after the last, has nothing to compare with and
  says nothing either way.

`pot_gains` measures each TEMPERAMENT pot's own gain. It applies only when no measured table is in
use. With the table that ships it is refused.

### Unit profiles

Every `calibrate_tuning` run is saved to the connected unit's profile, at
`<data dir>/ps3300/profiles/<unit>.json`. [Getting started](../getting-started.md) gives the data
folder for each system.

- The file is named from the synth's Device Inquiry reply, for example
  `mfr42-family00ee-member0001.json`.
- That reply carries no serial number, so two PS-3300s share one profile.
- Each panel keeps its cents off per key and its FINE and pot correction. It also keeps when it
  was measured, and the minutes since power on if given.
- A panel that a later run leaves out keeps its earlier entry.

Tools use the latest run in this process for a panel it measured, else the profile. A preset that
stores its intended pitch gets this correction when it loads: see [Presets](../presets.md). A sentence
or sound [played from the keys](../planned-speech.md#play-a-phrase-from-the-keys) is put in tune by it
while all three panels' runs are at most 3 hours old.
`ps3300://calibration/current` shows the profile, each panel's age and the drift trend: see
[Resources and prompts](../resources-and-prompts.md). The drift log is described in
[Beats](beats.md#the-drift-log).

## Explore audio-rate FM

`explore_modulation` sets MG1 to modulate one panel's pitch at a rate in Hz. It plays keys on that
panel alone and reads the FM sidebands.

```json
{"panel": 1, "rate_hz": 200, "index": 1, "keys": [72], "dry_run": true}
```

This plans MG1 on LEFT near 200 Hz at FM index 1, playing key 72 (C5). The dry run returns the
settings and the CCs it would send. Drop `dry_run` to play it. It needs multi-channel MIDI mode.

The call sets `sg_mod_on`, `sg_mod_mg1`, `mg1_freq` and `mg1_waveform` on that panel. The change
is one undo step and stays after the take. The rate goes through the measured MG1 rate curve to
the nearest 7-bit step, and `rate_hz_at_cc` says what that step stands for.

Give the depth one of three ways:

- `index`: the FM index on the lowest key, above 0 and at most 20. The default is 1.
- `depth_cents`: plus or minus cents, through the panel's measured depth curve.
- `depth`: the `sg_mod_mg1` knob, 0 to 0.25, the highest setting measured.

Per key the result gives:

- the carrier, and its cents from the expected pitch
- the sideband spacing: the rate MG1 actually ran at
- each order's lower and upper sideband in dB against the carrier
- the ratio of rate to carrier: harmonic (within 5 cents of p/q, q up to 6), inharmonic, or
  sub-audio (under 20 Hz)
- `trusted`: the carrier stands 20 dB over the floor and no more than 30 dB under the strongest line

An inharmonic reading also gives, under `ratio.to_harmonic`, the carrier the nearest p/q needs and
the cents to move it. Move the carrier, not the rate: between 0.6 and 1.0 one CC step of `mg1_freq`
moves the rate by 7.6 to 9.4%, which is too coarse. Use FINE or the key's TEMPERAMENT pot.

| Argument | What it does | Default |
| :--- | :--- | :--- |
| `panel` | 1 LEFT, 2 CENTER, 3 RIGHT. | required |
| `rate_hz` | MG1 rate, 10 to 2000 Hz, under 0.8 of the lowest key's pitch. | required |
| `keys` | 1 to 4 keys held together, folded into 48 to 96. | the lowest C from C3 up that sounds at least twice the rate |
| `mg1_waveform` | `triangle`, `saw_1`, `saw_2` or `rectangle`. | `triangle` |
| `hold_ms` | How long the keys sound, 1500 to 10000 ms. Read from 0.4 s after the start. | 2500 |
| `dry_run` | Return the settings and play nothing. | false |

It also takes `level_guard`, `input_device`, `input_channel` and `save_wav`.

## Keep what you just heard

`capture_last` saves the last seconds the audio hub heard as a WAV. It plays nothing and needs no
control.

```json
{"save_wav": "riff.wav", "seconds": 20}
```

The hub keeps the newest 60 s of the synth input, and of the mic input when one is open. A relative
path lands under `recordings/` in the data folder. A file already at `save_wav` is replaced.

- `seconds`: 0.1 to 60. Default 10.
- `input`: `synth` (default), `mic` or `both`. `both` writes `<name>_synth.wav` and
  `<name>_mic.wav`, cut to end at the same moment. Two separate calls each end at their own call.
- `render`: true adds a spectrogram PNG as an image.
- `send_log`: also writes [what was sent](#what-was-sent-and-when-send_log) beside the WAV.

The result gives the path, the seconds written and the peak level. `live` false means the input
had stopped delivering, so the audio ends then, not now.

The synth input opens when the app starts, unless it runs with `--no-audio-hub`. A mic input opens
with `--mic-input`.

### What was sent, and when: send_log

`send_log` writes what the MIDI worker handed to the output port to a JSON file,
`<name>_sends.json` beside `<name>.wav`. Use it when a move was not heard and you need to know
whether the app sent it.

A single-input WAV saved with its log also has
`audio_rewind.single_wav` in the log. Check `input`, `live`,
`sample_rate`, `frames` and `crc32_f32_le`. The checksum covers the
little-endian 32-bit float samples in order. It catches accidental swaps
and changes. It cannot authenticate a recording, identify the original
reference or establish what the instrument sounded like. A two-input
capture omits this field. See [capture a WAV and send log](../recording-guide.md#capture-a-wav-and-send-log).

```json
{"save_wav": "riff.wav", "seconds": 20, "send_log": {}}
```

| Ask | What the file covers |
| :--- | :--- |
| `{}` | From the start of the last MIDI file or trajectory to now. Refused when none has played |
| `{"last_s": 20}` | The last 20 seconds. Over 0, at most 3600 |

`seconds` is for the audio alone. The audio and the log stand alone too: with no input open the
log is still written, and `audio_refused` says why there is no WAV. `send_log_refused` says the
same of a log. The call fails only when both are refused. From the command line:

```bash
ps3300 call capture_last '{"save_wav": "riff.wav", "send_log": {}}'
```

A log already there is replaced. A later take under the same name without `send_log` leaves the old
log in place. The sweep that keeps the disk budget removes a log with its take
([Control and safety](../control-and-safety.md#disk-budget)).

The answer's `send_log` holds the file's `path` and the same summary the file starts with:

| Field | What it holds |
| :--- | :--- |
| `sent`, `refused`, `no_port` | Counts by message type for deliveries the port accepted, errors the port returned and attempts with no port open |
| `gaps` | Time between one message taken and the next: the middle one, the 95th in a hundred, and the longest with where it began |
| `timed_controls` | What the wakes that served a MIDI file's control changes did: `wakes`, `wakes_with_two_or_more`, `controls` taken, and `worst_late_ms` |
| `timed_controls.replaced`, `.cancelled` | Moves that nothing had taken yet, from this wake or an earlier one, when another value for the same control came, or put it back |
| `timed_controls.staged_replaced`, `.staged_cancelled`, `.staged_dropped` | Moves that waited in the output queue and were replaced, put back, or dropped because a dump or the synth set another value |
| `timed_controls.staged_untimed` | Queued values that never left and were no waiting move: what a preset or a hand edit set, or a value a dump had already carried. Not in `merged` |
| `timed_controls.merged` | All the moves that never left: `replaced`, `cancelled`, `staged_replaced`, `staged_dropped` and twice `staged_cancelled`, which stands for the move that waited and the one that undid it |
| `pot_law` | `table` when the TEMPERAMENT pots leave inside 41h dumps, `cc` when they leave as CCs |
| `playback` | The name of the last piece played, or null |
| `playback_start` | Its `kind`, `started_ms` on the log's clock, `started_unix_ms` and `length_ms` |
| `audio_rewind` | Present when the WAV and log both succeeded. `read_before_ms` and `read_after_ms` bound the host copy on the log clock. `estimated_end_ms` holds two estimates of the newest sample boundary, before and after the copy. This pair is null for two-input captures or missing clock data. Input latency and clock error remain unknown. Check the onset in the waveform. |
| `clock.anchors` | The log's clock and the Unix clock read together at the app's start and at this call, to lay another program's times beside these |
| `messages_lost`, `wakes_lost` | Entries overwritten before they were read. With `exact` false the count is the most that can be missing |

The file adds one row a message (`messages`, named by `message_columns`) and one row a wake that
took timed controls or lost a value (`wakes`, `wake_columns`). `since_start_ms` counts from the
playback's start. `last_due_ms` is when the last control a wake took was due, on the same clock:
the wake had served every control due by then. A SysEx row has its kind and length and no bytes.

- Older logs can show `demo` for messages handled entirely in software. Those messages never reached a MIDI port.
- `accepted` means the port took the message. What CoreMIDI, USB and the synth did with it after
  that is not in the log.
- A move is a step that changes a control's 7-bit value after the speaker saver. The moves a file
  makes equal those carried by a CC or a dump plus `merged`, whether they wait for a pot dump, a
  program change, a connect or a fine stream. A move still waiting at the call is in neither. A
  preset or a hand edit makes no move, but its CCs are among the messages. A CC that repeats a value
  a dump already carried is a message too, and no second move.
- The log keeps the last 262,144 messages: 74.9 s at 3,500 a second, longer when less is sent.
- To set a file that played beside its log, move by move, run
  [`send_log.py`](../development.md#scriptsmeasure).

## Redraw a saved take

`render_take` draws a saved take's spectrogram and analysis again. It plays nothing and needs no
control.

```json
{"take": "voice/voice-1"}
```

`take` accepts an id from `ps3300://takes` (the path under `recordings/` without `.wav`)
or a WAV path. For an external WAV, use its full path in the
[input folder approved for this launch](../clients.md#let-a-client-open-a-reference-file).
Save folders grant no read access. Microphone and unclassified takes require
[Allow saved takes](../clients.md#microphone-access) even with `save` set to false.

The result holds the spectrogram of the first 60 s, as an image, and the analysis. The analysis
lists notes with onset and release, vibrato, keys, formants, centroid, tilt and peak level.

- With `save` true (the default), both are written beside the take as `<id>.spectrogram.png` and
  `<id>.analysis.json`.
- A take outside `recordings/` gets its two files under `recordings/renders/`, by its file name.
- `save` false writes nothing.

### The vibrato of a held key

A Talkbox or Voice run with a key held (replay_voice's `hold_keys`) moves the resonators with your
vowels. The loudest harmonic changes from vowel to vowel, so a pitch read from the loudest partial
wobbles when the pitch does not. Give `held_midi` and the analysis gains `held_pitch`, read from all
the harmonics at once:

```json
{"take": "talk_breathy_synth.wav", "save": false, "held_midi": 36, "spans": [[1.1, 7.8], [9.2, 17.6]]}
```

- `held_midi` is the pitch that sounds, not the key: at 8' key 48 (C3) sounds at 36, an octave
  under it.

- Each span gives `median_cents` from the held note and `wobble_cents`: the median, over 0.3 s
  windows, of each window's peak to peak.
- Frames more than 15 dB under the span's loud ones, the gaps between words, are left out, with
  the mains hum they hold.
- A ±50 cent vibrato at 5.5 Hz reads 85 to 100 cents: the 80 ms frame reads a vibrato a little
  shallow.
- On Voice replays of GTSinger with C3 held, plain phrases read 9 to 17 cents and vibrato phrases
  28 to 76. The loudest-partial reading gave 76 to 105 on plain Talkbox phrases.
- `spans` needs `held_midi`. Leave `spans` out to read the whole take.

## Run a measurement as a job

`start_job` runs `measure`, `compare_gesture`, `calibrate_tuning` or `explore_modulation` in the
background and returns a [job](../glossary.md#job) id at once.

```json
{"tool": "measure", "arguments": {"notes": [{"midi": 69}]}}
```

Poll `get_job` with the id for progress and, once it ends, the result. `cancel_job` stops it. One
job runs at a time. Jobs, control and the governor are described in
[Control and safety](../control-and-safety.md).

## Limits

Takes:

- A take that is too quiet or clipped is refused before any number comes back. The thresholds and
  the fix are in [Control and safety](../control-and-safety.md).
- Every take runs under the [level guard](../glossary.md#level-guard).
- `measure` takes at most 24 notes, and at most 120 s with gaps.
- Panels that sound together beat. Measure one panel at a time when you judge a modulation depth.
- A fast vibrato reads shallower, because each frame averages the pitch: a 6 Hz vibrato of
  50 cents reads 44.

Textures:

- The span lasts 0.05 to 30 s, and the reference needs a rate of 33,685 Hz or more, so its top
  band reaches 16 kHz.
- At most 49 keys, each from 48 to 96. A note's own span or hold, `repeats`, `gap_ms` and
  `expect_offset_semitones` are refused, since nothing reads them.
- A take during which the live patch changed holds two sounds. It is refused with no comparison.

Tuning:

- Keys drift over minutes. Run `calibrate_tuning` right before a take that depends on pitch.
- A panel with fewer than 6 pitch classes measured gets no proposal.
- `set_microtuning` overwrites the TEMPERAMENT pots. To keep a temperament and the correction, pass
  the temperament as `target_cents`.
- PANIC, or any action in the workstation window, stops a run before its next key. Nothing is
  applied.

Calibrations and profiles:

- Until the synth answers the Device Inquiry, a run is kept in memory only, not in a profile.
- A calibration made by CC, without the measured table, is refused by `set_microtuning`,
  `play_spectrum` and `hold_beat_clocks` while the table is in use. Run `calibrate_tuning` again, or
  pass `use_calibration: false` to go on without one.

FM:

- The depth curve was measured at 4.4 Hz. Its law at audio rate is not measured, so `index` and
  `depth_cents` are estimates there.
- Deeper modulation raises the carrier. A patch tuned at one depth is out of tune at another.
- In a chord, a sideband that falls on another key's line reads as missing. Play the keys one at
  a time to confirm.
- MG1 on the cutoff, or amplitude modulation, adds sidebands of its own. The result warns when
  either is on.

Knob curves: every unit uses the shipped curves. No tool fits a unit's own curves yet.

## Sources

- MG1 rate and depth curves: [Knob laws](../hardware.md#knob-laws).
- The pot law and tuning drift: [Tuning and the pot law](../hardware.md#tuning-and-the-pot-law).
- Each tool's full contract: the Tool details section of `ps3300://knowledge/acoustic-guide`.
