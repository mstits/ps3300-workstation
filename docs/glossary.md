# Glossary

Terms used across these docs, A to Z, each with a link to the page that covers it in full.
`<data dir>` is the platform data folder; [Getting started](getting-started.md) gives it for each system.

## 10-bit value

A control's position as the synth stores it, from 0 to 1023. A MIDI CC reaches 128 of these values, and a [41h dump](#41h-dump) reaches all of them.
See [Hardware: 10-bit dumps](hardware.md#10-bit-dumps).

## 41h dump

A SysEx message that carries the whole [edit buffer](#edit-buffer), with each continuous control at 10 bits. The workstation reads one to learn what the synth holds, and sends one to set values more finely than a CC can.
See [Hardware: 10-bit dumps](hardware.md#10-bit-dumps).

## Assistant

Any program that drives the synth through the workstation's MCP tools, such as a chat program. The person at the window always wins over an assistant: see [control](#control).
See [Clients](clients.md).

## Atlas

A file of sounds rated 1 to 5, each kept with its tags, a note, and its patch in knob values and physical units. `rate_sound` adds a rating, `query_atlas` searches them, and `explore_region` adds unrated points.
See [Search and atlas](tools/search-and-atlas.md).

## Beat

The slow throb of two held notes on different panels whose partials lie close in pitch, at a rate equal to the gap between them in Hz. `hold_beating_drone` holds a beat at a set rate or tempo by trimming [FINE](#fine).
See [Beats](tools/beats.md).

## Calibration

Measuring each key's pitch on a panel and working out the FINE and TEMPERAMENT settings that centre the keys on equal temperament or a target. `calibrate_tuning` does it and saves the result to the [unit profile](#unit-profile), applied or not.
See [Measuring](tools/measuring.md).

## CC step

One step of a MIDI control change value, which runs from 0 to 127. One CC step spans 8 or 9 [10-bit values](#10-bit-value), so a sweep sent as CCs moves in coarser steps than one sent as 41h dumps.
See [Playing](tools/playing.md).

## Cents

A hundredth of an equal-tempered semitone, so an octave is 1200 cents. Pitch errors, FINE and the TEMPERAMENT pots are all given in cents.
See [Measuring](tools/measuring.md).

## COARSE

A panel's FREQUENCY COARSE knob, `coarse_semitones` in a patch, which shifts every key of the panel by -7 to +7 semitones. For octaves, use [footage](#footage).
See [Hardware: knob laws](hardware.md#knob-laws).

## Control

The right to make sound or change the patch, held by one MCP session at a time. A session takes it with `acquire_control` or its first such call, and loses it after an idle spell, on `release_control`, on disconnect, or when the person at the window acts.
See [Control and safety](control-and-safety.md).

## Core profile

A list of 15 tools instead of all of them: control, reading and editing the patch, undo, a chord, [PANIC](#panic), jobs, `measure`, `listen` and the presets. Start the workstation with `--tools core` or set `PS3300_TOOLS=core`; the default, `all`, lists every tool.
See [Getting started](getting-started.md).

## Edit buffer

The synth's working copy of the program that sounds now, apart from its stored [program slots](#program-slot). Every CC changes it, and a [41h dump](#41h-dump) reads it or replaces it whole.
See [Architecture](architecture.md).

## FINE

A panel's FREQUENCY FINE knob, `fine_cents` in a patch, which shifts every key of the panel by -100 to +100 cents. [Calibration](#calibration) and the beat tools trim pitch with it.
See [Hardware: knob laws](hardware.md#knob-laws).

## Footage

A panel's SCALE switch: 16', 8', 4' or 2', written `ft16` to `ft2` in a patch. At 4' a key sounds at its MIDI note, at 8' an octave lower, at 16' two octaves lower and at 2' an octave higher.
See [Hardware: the instrument](hardware.md#the-instrument).

## Gesture

A sound that moves over time, such as a sweep, a pitch step, a short blip or a swoop. The workstation plays one as a [trajectory](#trajectory) and compares it with a recording through `compare_gesture`.
See [Playing](tools/playing.md).

## Governor

One budget of [takes](#take) and sound time that every MCP session shares, so a client left running cannot play the synth without end. A call over budget is refused before anything plays, and the refusal says when the next take is allowed.
See [Control and safety](control-and-safety.md).

## JI

Just intonation: intervals tuned to whole-number frequency ratios, such as 3:2 for a fifth. `play_midi_file` with `tuning` set to `adaptive_ji` retunes a silent panel's TEMPERAMENT pots to just ratios above each chord's root before the chord plays.
See [Playing](tools/playing.md).

## Job

A long tool call that runs in the background: `start_job` returns an id at once, `get_job` reads its progress and result, and `cancel_job` stops it. One job runs at a time. A sentence being learned from a recording plays nothing and runs beside it.
See [Control and safety](control-and-safety.md).

## Level guard

A watch on the synth's audio input that sends [PANIC](#panic) when the peak level stays over a ceiling past a hold time, or when the input stops delivering audio. A call may set its own ceiling and hold through `level_guard`, within limits, but cannot turn the guard off.
See [Control and safety](control-and-safety.md).

## Live patch

The patch the workstation holds as sounding now: three panels and the mixer, in musical units. Edits change it and send only the changed values, and `save_preset` and `write_program_slot` store it.
See [Patches and presets](tools/patches-and-presets.md).

## MIDI mode

The synth's Multi-channel MIDI setting (Global mode, PROG 11), which the workstation detects each time it connects. In multi-channel mode each panel has its own MIDI channel and its own notes, while in single-channel mode every panel plays every note.
See [Hardware: MIDI modes](hardware.md#midi-modes).

## Mixer

The PSU-3302 unit, `mixer` in a patch: each panel's on switch and volume, plus the sample and hold and the general envelope generator. The [speaker saver](#speaker-saver) acts on its volumes.
See [Hardware: the instrument](hardware.md#the-instrument).

## Panel

One of the three PSU-3301 synthesizer units, LEFT, CENTER and RIGHT, written `panel_1` to `panel_3` in a patch. Each has its own controls and, in multi-channel mode, its own MIDI channel, 1 to 3.
See [Hardware: the instrument](hardware.md#the-instrument).

## PANIC

The emergency stop: the `stop_trajectory_and_panic` tool, the PANIC button, or Esc in the window. It stops playback and jobs, releases every note and sends All Notes Off and All Sound Off, and any session may use it.
See [Control and safety](control-and-safety.md).

## Policy

A small set of rules that turns live inputs into patch moves every 10 ms: the voice on the mic, the keys held on the synth's keyboard, or the time. `run_policy` runs one as a job, and the factory policies are `talkbox`, `match`, `voice`, `sing`, `robot`, `chirp`, `chirp_voice`, `weird` and `vocoder`.
See [Voice and stage](tools/voice-and-stage.md).

## Pot law

The map from the value sent to a [TEMPERAMENT pot](#temperament-pot) to the cents it sounds. The pot moves in small steps, so pot moves are planned through a measured table of those steps.
See [Hardware: tuning and the pot law](hardware.md#tuning-and-the-pot-law).

## Preset

A saved sound: a JSON file holding a patch in musical units, with a name, a category and tags. It may also carry patch cords, a program slot, a trajectory to play, a note swoop, or its intended pitch.
See [Presets](presets.md).

## Program slot

One of the synth's stored programs, labelled by bank letter and number, such as `A-01`. `write_program_slot` stores the live patch in one after saving the slot's old contents as a backup.
See [Patches and presets](tools/patches-and-presets.md).

## Speaker saver

A limit, on by default, that turns down a panel's mixer volume when its `peak` and `reso_intensity` are both above 0.75. It judges the knob values, while the [level guard](#level-guard) judges the sound.
See [Control and safety](control-and-safety.md).

## Stage Mode

The window laid out for performing: the mode that runs, what to do and what has come, the mode's face, where the sound goes, the loop and a large PANIC button, over a keyboard, with the rest behind SET UP. Its mode buttons start and stop the vocoder, talkbox, match, voice, sing, robot, chirp and weird policies, and Cmd/Ctrl+Shift+F turns Stage Mode on and off.
See [GUI](gui.md).

## Take

One playing of the synth that the [governor](#governor) counts, such as an audition, a measurement or a MIDI file. The audio recorded during one, or from the mic, is also a take, and saved takes are WAV files under `<data dir>/ps3300/recordings`.
See [Measuring](tools/measuring.md).

## TEMPERAMENT pot

One of 12 trim pots on each panel, one per pitch class from C to B, which shifts every key of that class (`temperament_cents` in a patch). Its value is set in cents from -100 to +100, and the [pot law](#pot-law) gives what it sounds.
See [Hardware: tuning and the pot law](hardware.md#tuning-and-the-pot-law).

## Trajectory

A timed patch change: keyframes of patch values over 0.1 to 60 s, glided between at 100 Hz, with optional notes. `play_trajectory` plays one, and a trajectory preset carries one.
See [Playing](tools/playing.md).

## Unit profile

A JSON file under `<data dir>/ps3300/profiles` that keeps each panel's latest [calibration](#calibration), so a preset stored at its intended pitch loads in tune. It is keyed by the synth's Device Inquiry reply, which has no serial number, so two PS-3300 FS units would share one.
See [Measuring](tools/measuring.md).
