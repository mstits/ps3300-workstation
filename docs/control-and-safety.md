# Control and safety

Press **PANIC** in the window or call `stop_trajectory_and_panic` to stop workstation playback.
The rest of this page runs on its own:

- The [speaker saver](#speaker-saver) turns down a panel whose filter peak and resonators are both near full.
- The [level guard](#level-guard) stops a sound that stays too loud at the audio input.
- One MCP session at a time has [control](#control), and [the window always wins](#the-window-always-wins).
- The [governor](#governor) caps how much all MCP sessions together may play.
- A program slot is [backed up](#program-slot-backups) before anything overwrites it.
- Any program on this computer can connect, with no password: [Who can reach the app](#who-can-reach-the-app).

## Stop everything: PANIC

[PANIC](glossary.md#panic) stops every sound the workstation started, whoever started it.

```json
{}
```

That is the whole call to `stop_trajectory_and_panic`. It answers `{"stopped": true, "sent_to_synth": true}`,
once the job or recording it stopped has ended. One that takes over a second is named in `still_ending`.

| From | How |
| :--- | :--- |
| The window | PANIC in the toolbar, STOP (PANIC) on the driver strip, PANIC in Stage Mode, or Esc |
| An MCP client | `stop_trajectory_and_panic` |
| The process | Closing the window, Quit (Cmd-Q), a window thread panic that unwinds the event loop, Ctrl-C, SIGTERM or SIGHUP |

Quit stops the window's own MIDI worker before the window returns control to macOS.
The same cleanup runs if the window thread unwinds. A forced process kill or loss
of the MIDI connection can still prevent the release messages from arriving.

What it does:

- stops a trajectory or a MIDI file
- stops a `measure`, `compare_gesture` or `calibrate_tuning` take before its next note, with nothing measured or applied
- stops every other [job](glossary.md#job) at its next check
- releases every held note
- sends All Notes Off (CC 123) and All Sound Off (CC 120) on MIDI channels 1 to 3, and on the Global channel when that is another one

Any session may send it, whoever has control.
With a synth connected, the tool reports `"sent_to_synth": true` once the MIDI worker confirms the messages went out.
With no synth connected, PANIC stops local playback and reports `"sent_to_synth": false`.

Esc panics only when no text field or menu is open, so an Esc that closes a menu stops nothing.
A window hidden or minimized after a PANIC still reads the answer and keeps it with its notices. One that failed is still on screen when the window comes back.

**If Stage is still starting**, press PANIC once. This
cancels the pending choice too. Check that Stage is off before
selecting a mode again. If the synth disconnects during a performance,
Stage can wait for it and resume. Press PANIC while waiting to cancel
that restart. A disconnected synth cannot receive note releases from
the app. Check the instrument itself if a note is still sounding.
The [recorder](recording-guide.md#save-a-performance) has its own Stop button.

## Speaker saver

The [speaker saver](glossary.md#speaker-saver) caps a panel's mixer volume while its PEAK and RESONANCE INT are both above 0.75.
It is on by default.

```text
Speaker saver: panel 2 (CENTER) has DLPF peak and resonator intensity both above 0.75; mixer CH 2 volume
clamped from 1.00 to 0.79. Lower peak or reso_intensity, or disable the speaker saver, to go louder.
```

| Panels over the line | Volume cap |
| :--- | :--- |
| One or two | 0.79 |
| All three | 0.69 |

- It checks every change to the patch, from the window or from an MCP session.
- A panel counts only while its mixer channel is on.
- It never raises a volume that is already under the cap.
- Each cap shows as an orange SPEAKER SAVER line in the window's banner, and as a warning in the tool's result.

Only the window can turn it off: click **Speaker saver** in the toolbar twice within 4 s.
While it is off, an orange SPEAKER SAVER OFF chip sits next to PANIC.
One click on the chip turns the saver back on and caps the live patch at once.
Turning the saver off also ends a running [policy](glossary.md#policy).

## Level guard

The [level guard](glossary.md#level-guard) listens to the synth's audio input and sends PANIC when the peak level stays over a ceiling.
It is always on, and no call can turn it off.

Five tools take a `level_guard` argument to set their own ceiling.
This [trajectory](glossary.md#trajectory) runs under a ceiling of -6 dBFS:

```json
{
  "trajectory": {
    "name": "Filter swell",
    "duration_ms": 4000,
    "keyframes": [
      {"time_norm": 0.0, "patch_target": {"all_panels": {"cutoff": 0.2}},
       "note_events": [{"notes": [48, 55], "action": "hold"}]},
      {"time_norm": 1.0, "patch_target": {"all_panels": {"cutoff": 0.8}}}
    ]
  },
  "level_guard": {"ceiling_dbfs": -6, "hold_ms": 200}
}
```

The result says what watches the sound:

```json
"level_guard": {"watching": true, "device": "microAUDIO", "ceiling_dbfs": -6.0, "hold_ms": 200}
```

### What it watches

| Ceiling | Watched |
| :--- | :--- |
| Play: -3 dBFS for 300 ms unless the call sets another | `play_trajectory`, `play_factory_gesture`, `play_spectrum`, `audition_chord`, `play_midi_file`, `voice_to_trajectory` and `voice_to_gesture` with `play` true, `run_policy`, `replay_voice`, `hold_beating_drone`, `explore_modulation`, `explore_region` |
| Play, from the window | A preset's trajectory, **Macros > Play Cluster to Chord**, the on-screen keyboard and the Stage switch's run |
| Clip: -0.5 dBFS for 300 ms | `measure`, `compare_gesture`, `calibrate_tuning`, `search_patch` and the batches `search_propose` sends to it, `verify_cords` |

- A trajectory or a key from the window is watched from before it starts, as a tool's is, while the synth input delivers.
- Keys from `audition_chord`, `play_spectrum` and `play_midi_file` stay watched for 1 s after they end, for the release.
- A measuring take is watched on the input it records, at the clip level. A take the guard stops would have been [refused as clipped](#refused-takes) anyway.
- `replay_session` sends each recorded call through its own tool, so each is watched as that tool is.

### Set the ceiling

`play_trajectory`, `play_spectrum`, `hold_beating_drone`, `explore_modulation` and `explore_region` take `level_guard`:

| Field | Range | Default |
| :--- | :--- | :--- |
| `ceiling_dbfs` | -60 to -0.5 | -3 |
| `hold_ms` | 20 to 5000 | 300 |
| `enabled` | `true` only | `true` |

`enabled: false` is refused, and so is a value out of range.
A dry run refuses what the real call would.

### How a stop happens

- The hold counts the time the peak is over the ceiling. Time under it counts back at half speed, so a short dip does not reset the count.
- Every call on one input counts into one hold, so a new call cannot start it from zero.
- An input that goes blind stops the sound too: closed, unplugged, or no audio for 500 ms. A sound nothing can hear does not play on.
- A stop shows on the window's banner, and under `audio_hub.last_guard_trip` in `get_synth_status_and_patch`.

## Control

One MCP session at a time may play notes or change the patch: the session that has [control](glossary.md#control).
The first such call takes control when nobody has it.
Call `acquire_control` only to claim it ahead of time, or to take it back after the window took it.

Another session's call is refused, and nothing plays or changes:

```text
MCP session 3 has control of the synth (last used 12 s ago; the lease lapses in 108 s if it stays idle,
sooner if they call release_control or someone uses the workstation window). Nothing was played or
changed. Read-only tools and stop_trajectory_and_panic still work.
```

Control ends when one of these happens:

- the holder is idle for 120 s, counted from its last call or the end of the last sound it started, whichever is later
- the holder calls `release_control`
- the holder's session disconnects
- someone uses the window

Not every tool needs control:

| Needs control | Does not |
| :--- | :--- |
| Every call that plays notes or changes the patch | Read-only tools and `stop_trajectory_and_panic` |
| `voice_to_trajectory` and `voice_to_gesture` with `play` true | `capture_last`, `capture_voice` and `voice_to_patch`, which play nothing |

`capture_voice` asks the person at the window to sing, so it is still refused while another session has control.
So is a save or an edit of the set list through [`scenes`](tools/voice-and-stage.md#scenes), which takes no control either.
`get_synth_status_and_patch` names the holder under `control`.

### The window always wins

Any action in the window ends an MCP session's control: a knob, a key, Undo, PANIC, a preset load or a program change.
That session is refused until it calls `acquire_control`, which it may do at once.

The workstation remembers who started each sound, so an action in the window ends what an assistant started, even after `release_control`, and leaves the window's own alone:

| What an assistant started | A knob, a key, Undo or a preset in the window |
| :--- | :--- |
| A trajectory, or a MIDI file that moves a knob | Stops |
| Keys from `audition_chord` or `play_spectrum` | Stop |
| A measurement, a search or any other take or job | Stops before its next note |
| A change of [scene](tools/voice-and-stage.md#scenes) not finished yet | Given up, and the assistant is told so |
| A MIDI file that only plays notes | Plays on |
| A loop in the [looper](tools/voice-and-stage.md#the-looper) | Plays on |

- What stops, stops through PANIC. `calibrate_tuning` checks control again before it applies, so the pots stay as they were.
- The notice line says what happened: "The music stopped because you touched LEFT CUTOFF", and whose it was.
- A MIDI file that plays on sends no PANIC, so a chord you hold is not cut.
- To end that file, click **Stop file** on the driver strip, which leaves the keys you hold sounding. PANIC, PATCH in Stage Mode and `stop_trajectory_and_panic` end it too.
- Starting a sound of your own ends it as well: a Stage mode, a scene, **Macros > Play Cluster to Chord** or a preset with a gesture.
- A loop moves no knob either. The notice says whose it is. Press **STOP LOOP** at the top of Stage to silence the loop. Whoever started it can still stop it without asking for control until someone else presses the loop's button. PANIC also stops the loop. Choosing a sound leaves it playing.

### The knob you touched

A knob, switch or pot you move in the window is yours for 10 s after its last move. The 10 s is a starting value, to be tuned by use.

- No assistant's change reaches that control on that panel. The same knob on the other panels, and every other control, is open to an assistant that has asked for control again.
- An edit, a preset or an undo from an assistant makes its other changes. Its answer names what it left alone, under `kept_by_hand`:

```json
"kept_by_hand": {"controls": ["panel_1.cutoff"], "why": "not moved: the person at the workstation moved it ..."}
```

- `apply_semantic_patch` with `dry_run` names it the same way, as what would be left alone.
- A call that would go on moving that control is refused before it plays: a trajectory, a MIDI file, a policy, a search. So is one that replaces the whole sound at once, such as a program change or a scene. A policy that detunes the panels sets all 36 TEMPERAMENT pots, so any one of them holds it up. The refusal names the control and the seconds left.
- With **Link LEFT, CENTER and RIGHT** on, the control is yours on all three panels.
- A channel volume you set is also the most a Stage mode or a policy may reach on that panel, for as long as the sound stays, and a panel you switched off stays off: [The mixer while a run plays](tools/voice-and-stage.md#the-mixer-while-a-run-plays).
- The speaker saver may still lower a volume you set. The assistant's answer then has its warning, and names the volume when the assistant asked for another.
- Macros, Undo, the XY pad and a preset load move the whole sound, so they hold no single control.

A knob turned on the synth itself ends no job but one. While an assistant's job, gesture or file goes on, any control you turn there is yours until it ends: the rest plays on without it, and the log names it. A job's result names it when the job went on asking for it. A gesture or a file has answered before you turn anything, so ask `keep` with no fields, which lists it under `theirs_until_the_job_ends`. A search or a sweep that moves the control you turned stops there and says so, since its next sound would not be the one it scores. With no job running, an assistant may still move it. A channel volume or switch moved there counts for a running mode as the window's does. An assistant's MIDI file of notes alone plays on past it.

To hold something for longer, use **Macros > Keep as it is…** for a panel or the attack, or the [`keep`](tools/patches-and-presets.md#keep-what-is-good) tool for a single control too: it stays as it is until you let it go or close the app. A white bar on the front panel marks each control that is kept. Runs, gestures and files play on without it, and the window says what they leave. Keep moves nothing by itself: what a run has somewhere else when you press it goes back to your own value as the run stops. Your own hand still moves it, and so do a preset or a scene you load in the window, Undo and the XY pad.

### Your recording

An assistant may stop your Stage mode with `cancel_job` or PANIC. It may not end a recording you started in the window: `record_session` with `stop` is refused, and the assistant is told to ask you to press Stop. PANIC from anyone ends the mode and leaves the recording running.

### A Stage run from the window

Pressing a mode in [Stage Mode](gui.md#stage-mode) starts a run that belongs to the window.

- It takes control first and ends everything an assistant plays on the synth, a MIDI file of notes alone included. A loop plays on.
- It is a job on the list `get_job` shows, owned by "the workstation window".
- It is not charged to the governor.
- While it runs, every call that plays or edits is refused, `acquire_control`, `run_policy` and edits of the set list included. Read-only tools, `cancel_job` and PANIC still work.
- A run the switch stopped reads `stopped` in `get_job`, not `failed`.

The run has no length: it goes on until you stop it. An assistant's `run_policy` still ends at its own, 600 s at most. Your run ends on the first of these. When neither you nor a PANIC ended it, Stage reads STOPPED and says why until you press DISMISS or PATCH, or play a key.

- You press PATCH or another mode, a scene changes the mode, or the window closes.
- PANIC or `cancel_job`.
- The speaker saver is turned off, or the mic stops under Vocoder. The other modes go on [from the keys](tools/voice-and-stage.md#the-key-voice).
- The level guard finds the synth too loud, or can no longer hear it.
- A trajectory or MIDI file starts. Stage names it until you press DISMISS or a mode's button, or play a key, and the log says who started it: [The keys seem dead](getting-started.md#the-keys-seem-dead).

**With no synth connected, a mode waits.** Stage reads NO SYNTH, with the mode's name still over it, and the mode starts by itself when the synth connects. An ordinary disconnect during a run can also put the mode back into this wait.

**After a level stop**, lower TOTAL VOLUME and check the interface input gain.
If Stage saw the run, it shows the level at the trip and the time accumulated above the limit.
Check the PANIC message. If no port was open or the worker could not confirm the stop,
turn the instrument down, check the connection and press PANIC before trying again.
An unconfirmed stop can prevent automatic restart.

- The wait has no length. PATCH, another mode, a scene, PANIC, leaving Stage or closing the window ends it.
- An assistant that took control meanwhile keeps it. The mode starts once the assistant lets go, or when you press the mode again.
- The mode makes no sound as it starts, until you sing or play. A key held when the synth went away has to be pressed again.
- For Vocoder the audio inputs it reads then have 10 s to come back. After that it starts, or says what is missing. Every other mode starts at once, from the keys.

## Governor

All MCP sessions together may play at most 60 [takes](glossary.md#take) in any 10 minutes, and 30 minutes of sound in any hour.
A call past either budget is refused before anything plays:

```text
the governor allows 60 takes in any 10 min for all MCP sessions together, and 60 were played in the
last 10 min. Nothing was played. The next take is allowed in 42 s.
```

- A take is one call that plays notes: an audition, a measurement, a trajectory or a MIDI file. A patch edit is not a take.
- Each take is charged when it starts, for the time it is planned to sound.
- A trajectory is charged the length the engine will play, at most 60 s. One the engine would reject takes no control and no budget.
- A trajectory, chord, MIDI file, policy run or drone whose sound never starts gets its charge back.
- The budget belongs to the synth, not to a session, so reconnecting does not reset it.
- The window's own playing is not charged.

`get_synth_status_and_patch` shows the budget under `governor`:

```json
"governor": {"takes_used": 3, "takes_limit": 60, "take_window_s": 600, "next_take_in_s": 0,
             "sound_used_s": 12, "sound_limit_s": 1800, "sound_window_s": 3600}
```

## Jobs

A [job](glossary.md#job) runs a long call in the background and returns an id at once.
Start one with `start_job`:

```json
{"tool": "measure", "arguments": {"notes": [{"midi": 69}]}}
```

It answers with a `job_id` such as `"job-1"`.
`get_job` with that id reads the progress and, once the job ends, the result the direct call would have returned.
`cancel_job` with the id stops it through PANIC. A `run_policy` or `replay_voice` run ends itself
instead, with no PANIC, so your sound comes back exactly. Its reply says whether it has ended in
`run_ended`. With a key down a saved sentence is silent and waits for the lift, and a second
`cancel_job` ends it at once through PANIC.
In a successful reply, `panic_sent` means the MIDI worker acknowledged the stop request.
Check `all_notes_off_sent` separately. With no synth port open, the worker can clear
its own notes without sending MIDI. Both fields are false if the job had already ended, if a run
ended by itself, and if the job plays nothing.
The reply comes once the job has ended, and its `state` is then `cancelled`, so the next job can start.
A job that takes over a second still reads `cancelling`. Use `get_job` to see when it has ended.
Two replies come before the end and read `cancelling` as well: a saved sentence's with a key down, and
that of a job that plays nothing. Read `get_job` for those too.

| Starts a job | Tools |
| :--- | :--- |
| `start_job` | `measure`, `compare_gesture`, `calibrate_tuning`, `explore_modulation`. Under the [core profile](glossary.md#core-profile), `measure` only. |
| The tool itself | `search_patch`, `search_chain`, `run_swarm`, `verify_cords`, `hold_beating_drone`, `explore_region`, `run_policy`, `replay_voice`, `replay_session` |

- One job runs at a time, since every job uses the same audio input.
- A direct `measure`, `compare_gesture`, `calibrate_tuning` or `capture_voice` call is refused while a job runs. A job is refused while one of those runs.
- A job starts only for a session that has control and room in the governor, as the tool itself would.
- `voice_to_gesture` with `say_from_a_key` starts a job of another kind. It plays and records nothing, so it runs beside any other job and needs no control, and `cancel_job` ends it with no PANIC.
- At most 4 jobs are kept, and a finished one for 10 minutes.
- Any session may read a job. A path holds your user name and the names of your folders, so only you in the window and the session that started the job see one. Any other session reads the file's name.
- Any session may cancel a job. One that has not ended 30 s after it was asked to stop is dropped, and its `reason` says so. Work it had begun on a thread cannot be dropped with it. When the job keeps count of that work, the `reason` says it may still be running, and the log says when it ended.

A job reads as `running`, `cancelling`, `done`, `failed`, `cancelled`, or `stopped` when the window's Stage switch ended it.
Its progress is an estimate: the time since the start over the planned length. A mode you started in the window has no planned length, so its `progress` and `expected_s` are null while it runs.

## Refused takes

A take that measures the synth refuses to report numbers it cannot trust.
Nothing is measured, and the error names the input gain to change:

```text
preflight: the first note peaked at -78 dBFS on microAUDIO 22 input 1, under -70 dBFS, so the upper
harmonics would sit on the input's noise floor. Turn up the INPUT GAIN for that input (and check the
cable and the panel's mixer volume), then retake. Nothing was measured.
```

| Refusal | When |
| :--- | :--- |
| Recorder not writing | Less than 40% of the expected audio arrived in the 250 ms of silence recorded before the first note. Nothing plays. |
| Too quiet | The first note's loudest 10 ms is under -70 dBFS, or less than 35 dB over the input's noise in that silence. |
| Clipped | Any sample at or above -0.5 dBFS. An overloaded input adds harmonics the synth does not make. |

Turn the INPUT GAIN up for "too quiet" and down for "clipped".
[Getting started](getting-started.md#3-patch-the-audio) shows how to find the input the synth is patched into with
**Check the sound**.

## Who can reach the app

While the window or `--headless` runs, it answers on `127.0.0.1`, port 3300. Other computers on your
network cannot connect to that address. **There is no password.** Any program on this computer can
connect, one run by another person logged in to it included.

A program that connects can:

- play the synth and change its sound, within the limits on this page
- make recordings of the synth, and read what the app recorded from it

It cannot, unless you allow it in the window:

- overwrite a program slot, after a [backup](#program-slot-backups)
- save sound from the microphone, follow it live or read microphone takes ([Microphone access](clients.md#microphone-access))
- open WAV or MIDI files outside the app's own folders ([Input folder](clients.md#let-a-client-open-a-reference-file))

It can never turn the [speaker saver](#speaker-saver) off. Only a person at the window can.

Those limits hold for calls to the app. A program that runs under your account may be able to read
the files on your disk without asking the app. So run only programs you trust, and quit the app when
you leave a shared computer.

A request that says it comes from a page on another site is refused, and so is one that names any host
but this computer. A page served from this computer, at `http://localhost` or `http://127.0.0.1`, passes
that check, and the browser still keeps it from opening a session or calling a tool. The code is in [`http.rs`](../crates/ps3300-mcp/src/http.rs). The app refuses
to start as root.

**Found a security problem?** Report it in private, not in a public issue: on the project's GitHub
page open **Security**, then **Report a vulnerability**. Say what you did, what happened and which
version you run (`ps3300 --version`). Take your name and folder names out of any log you attach.

## Files and folders

The workstation writes its own files under `<data dir>/ps3300/`, and presets only into the preset library.
[Getting started](getting-started.md#where-files-go) gives `<data dir>` for each system.

| Folder | What goes there |
| :--- | :--- |
| `recordings/` | WAV takes: `save_wav`, `capture_last`, `capture_voice`. A take's [send log](tools/measuring.md#what-was-sent-and-when-send_log) lies beside it as `<name>_sends.json` |
| `recordings/sessions/<name>/` | A `record_session` recording and its manifest |
| `exports/` | MIDI files from `export_gesture` |
| `backups/` | Program slot backups, `<slot>-<unix ms>.syx` |
| `profiles/` | [Unit profiles](glossary.md#unit-profile) and each unit's drift log |
| `search/` | `search_patch` trial logs |
| `atlas/` | `rate_sound` ratings and `explore_region` points |
| `characters/` | `<name>.json`, a character [learned from recordings](tools/voice-and-stage.md#learn-a-character-from-recordings) by `learn_character`: its syllables and which follows which |
| `phrases/` | `<name>.phrase.json`, a [sentence or a sound](planned-speech.md#play-a-phrase-from-the-keys) that plays from a key: the settings of the synth, how they move, and the words you typed for it. The window writes them (**Play this sound**, **Make it breathe**, **Say a recording**, **Keep that part**), and so does `voice_to_gesture` with `play_from_a_key` or `say_from_a_key`. You can put one there yourself |
| `expressions/` | `<name>.expression.json`, a [movement](tools/voice-and-stage.md#play-a-movement): when a sound was struck, and how loud, how bright and how high it was from moment to moment. Written by the [Movement window](gui.md#movement), by **From a WAV…** in the Movement row of [Play from the keys](player-guide.md#keys-or-words), and by `voice_to_gesture` with `save_expression` |
| `performances/` | `<name>.performance.json`, a [performance](tools/voice-and-stage.md#performances): every knob, the cords, and a copy of the sentence, character or movement that plays the keys. Written by **Keep this performance** and the `performances` tool. **Export** adds a MIDI file and a text file of settings |
| `voice_profiles/` | One file for each microphone input, with [what the app learned of your voice there](tools/voice-and-stage.md#it-learns-your-voice-as-you-use-it). A live run that hears a voice writes it, and the next one starts from it |

None of the last five holds sound. A phrase, a movement or a performance is never written over: a name in use is refused, or gets a number. A character learned again under its name takes the place of the one before.

A path a tool call names is checked before anything is written:

- A relative path goes under the tool's own folder, and must end in that tool's extension.
- An absolute path is taken only when its folder lies under the tool's own folder, or under a folder listed in `PS3300_SAVE_DIRS`. The list is separated as `PATH` is: colons on macOS and Linux.
- A `..` in the path, a target that is itself a symlink, or a path that escapes through a symlink is refused.
- A file is written beside its target and renamed into place.

## Disk budget

Recordings, search logs and slot backups share a budget of 2 GiB.
Set `PS3300_DISK_BUDGET_MB` to change it.

At startup, every mode adds up the three folders and logs what it would remove to get under the budget, oldest first.
It removes files only when `PS3300_SWEEP=remove` is set, and logs each removal.
It never removes:

- a file modified in the last 7 days
- every program backup, including the first copy of each slot
- anything under `recordings/sessions/`
- a file it does not recognise, or a symlink

A [send log](tools/measuring.md#what-was-sent-and-when-send_log) goes with its take, the last of the two when `input` was `both`.
No other file goes for the room send logs take, new logs included: when the rest fits without them, only logs go, oldest first.
When logs from the last 7 days alone keep the folders over the budget, nothing goes, and the app log says how much they take.

Between startups, `capture_last` and `record_session`'s stop say so under `disk_budget` in their results when the folders are over the budget.

## Program slot backups

Nothing overwrites a [program slot](glossary.md#program-slot) without saving its old contents first.
WRITE in the window and `write_program_slot` follow the same four steps:

```json
{"slot": "B-03", "confirm": "B-03"}
```

1. Read the slot from the synth and save it as `backups/B-03-<unix ms>.syx`. Reopen it and check the slot and every byte against the reply. The write stops if the slot does not answer within 2 s, answers for another slot or the backup fails verification.
2. Apply the confirmed settings to that image. Preserve the slot name and unmapped bytes. Where the worker's edit buffer agrees with the setting, copy its exact [10-bit value](glossary.md#10-bit-value). During a performance, use the saved settings with the speaker saver applied. Without exact values, a changed control has MIDI controller precision.
3. Wait up to 2 s for the synth's status reply.
4. Read the slot back and compare all 640 bytes. The window's notice, or `verified` in the tool's result, says whether they match.

`confirm` must repeat the slot label exactly. In the window, choose
**WRITE**, then **Replace** with the correct slot number within 4 s.
Changing banks, changing connections or pressing PANIC cancels the review.
**Cancel write** returns without starting a write.

### Restore a recent write

On the same connection, select the same slot, choose **WRITE**, then **Restore B-03 from backup** for this example. The window offers this action for a verified write still in the last 32 reports. It saves a second backup and checks that the slot still contains exactly what was written. If it changed, the restore stops. The window sends the complete previous program and checks all 640 bytes again.

The button uses the verified image kept in memory. It expires on reconnect or quit. The backup files remain on disk. Keep them for recovery. The window cannot import an older backup: [send it with another program](#send-an-older-backup-back).

If the window says the restore did not land as sent, do not press **WRITE** again. That would store the sound you have now. Send the file of the program you want back in the way below.

A connected program can write a slot only after you turn on **Allow program writes** in **Settings > Files and assistants > Stored programs**. It is off each time you open the app, applies to every connected program until you stop it or quit, and no program can turn it on. Once it is on, a program that has control can write without asking you again: it repeats the slot label, and the backup checks must succeed. WRITE in the window works without it. Without the window (`--headless`) no program can write a slot.

### Send an older backup back

A `.syx` file in `backups/` is one whole SysEx message: the program dump exactly as the synth sent it. It is the same kind of message **WRITE** sends, and it carries the slot it came from. So any program that can send a SysEx file can send it. This way has not been tried on the synth, so read the slot back afterwards.

1. Find the file in the app's [data folder](getting-started.md#where-files-go). `backups/B-03-<unix ms>.syx` holds what slot B-03 had at that moment, and a later write of the slot has a higher number.
2. Write down what the slot holds now, or read it with `read_program_slot`, if you may want that back too. Another program makes no backup.
3. Quit the workstation, so that two programs do not send to the synth at once.
4. Check that the synth is on the Global channel it had when the backup was made. The message names that channel.
5. Open the file in a SysEx program, choose the synth's MIDI output and send the file once, unchanged. It is 742 bytes long, starts with `F0 42` and ends with `F7`.
6. Start the workstation, select the slot and listen.

The file always goes to its own slot. The slot is two bytes inside the message, and no step here changes them. [The SysEx table](hardware.md#midi-implementation) has the message.

## Output limits

The MIDI worker caps and orders what it sends, so a busy patch cannot flood the synth.

- It sends at most 35 messages per 10 ms, however many times it wakes in between. In single-channel
  mode one panel change costs three.
- Switches and selectors go first, then mixer volumes, then CUTOFF, PEAK and RESONANCE INT, then the rest.
- A value the synth already has is not sent again.
- An incoming CC on a channel and controller it wrote in the last 40 ms is ignored as its own echo.
  A channel volume is also ignored if it is within one step of a value written in the last 60 ms, so a
  run's own level never becomes your setting.

## When an input is missing

The synth input or the microphone in your settings can be missing at launch, be unplugged, or belong to a Mac whose audio does not answer. The workstation waits for it and opens it when it is there, with no restart.

- It looks every 3 s for the first minute, then every 10 s, and less often while macOS is slow to answer. With every input there it asks macOS nothing.
- An input that was open comes back only on the device and channel it was on. Another interface never takes its place: a take made meanwhile on another device or channel uses that for itself alone.
- macOS gives two devices of one name no way to be told apart. When two were listed as the input opened and one is pulled out, the workstation waits until both are back, and says so. To use the one that is left, turn the input off in Settings and pick it again.
- A microphone with no name in the settings is the first input macOS lists that is not the synth's interface, PS-3300 Call or the device the call output plays to.
- A recording that runs while its input stops goes on if macOS brings the same stream back. After a cable was pulled it does not. Stop then says which file lacks sound and how much it holds.
- A choice you make in Settings replaces the one waited for. A role you turn off stays off.
- When the synth input opens and [Call output](video-calls.md) is on, that starts too.
- The window's [driver strip](gui.md), Stage's INPUT, Set up and `audio_hub.waiting_for` in `get_synth_status_and_patch` name the input and why it is missing. The log says once that it is missing and once that it is back.
- When macOS itself has not answered for 5 s, or for up to 30 s after it has been slow, they say so. One call waits for the answer and no other is started. If it stays so, quit the workstation and open it again.

## Limits

What the speaker saver and the level guard cannot catch:

- The speaker saver reads knob values. It cannot hear a patch cord or audio-rate modulation; the level guard can.
- The level guard hears only the synth input. With none open (`--no-audio-hub`, or no interface at launch), sound plays unwatched, the result says `"watching": false`, and the log says why.
- `--mcp-stdio` running its own engine opens the synth input on a thread of its own. A call in its first moments plays unwatched.
- A synth input that is missing or stopped delivering is [opened in the background](#when-an-input-is-missing). The sound plays unwatched until it delivers.
- The guard reads peaks over time, not loudness. A level above the ceiling a third of the time or less, in bursts shorter than the hold, never trips it. Above it half the time, it trips after four holds: 1200 ms at the 300 ms default.

Budgets and stops:

- No flag or variable changes the governor's budget.
- PANIC confirms only that the messages left. If the result says it was not confirmed, turn the synth's volume down.
- The disk budget counts recordings, search logs and slot backups only. Exports, profiles and the atlas are not counted.
- When kept files alone hold more than the budget, the sweep cannot get under it, and its log says so.

## Sources

Every limit on this page is a constant in the code.
[Architecture](architecture.md#runtime-flow) names the part of the workstation behind each rule.
