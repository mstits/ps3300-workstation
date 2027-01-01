# MCP tools

The server exposes 67 tools. The oldest are defined in `crates/ps3300-mcp/src/server.rs`; the
rest live in one file per group (`voice_tools.rs`, `search_tools.rs`, `panel_tools.rs`,
`settings_tools.rs` and so on), each with its own `#[tool_router]`. The tests count the tools from
the server's own list, and the one in `crates/ps3300-mcp/src/knowledge.rs` asserts that the server
instructions and the acoustic guide name every tool.

`--tools core` (or `PS3300_TOOLS=core`) lists fifteen of them: `acquire_control`,
`release_control`, `get_synth_status_and_patch`, `apply_semantic_patch`, `undo_or_redo`,
`audition_chord`, `stop_trajectory_and_panic`, `start_job`, `get_job`, `cancel_job`, `measure`,
`listen`, `list_presets`, `load_preset` and `save_preset`. The initialize instructions then name each hidden
tool in one line, and a call to one is refused naming the flag, as is a `start_job` of one: under
core, `start_job` runs `measure` alone. The default lists every tool. A
stdio bridge's profile holds for its client even when the GUI it forwards to runs another.

Four names are retired. `measure_notes` and `compare_to_reference` became `measure`, which takes
their arguments; `manage_preset_library` and `calibrate_unit` were dropped. A call to one is
refused naming what to call instead, and `replay_session` maps them in an older manifest.

Every tool input refuses a key it does not know, by name, at any depth: a misspelt panel field in
a patch, a trajectory's settings or a note entry is an error, not a field quietly left out. A tool
that takes no arguments refuses any key, except `stop_trajectory_and_panic`: a stop is never
refused for what its call carries, so it runs and the log names the keys it ignored. The shared
types in `ps3300-core` are closed the same way: the physical patch and each panel in it, a
trajectory, its keyframes, note events and note clusters, and a cable. `replay_session` stays
lenient. A recorded call's key that the tool no longer takes is dropped from the replayed call, and
the step's note and the log name each key dropped. A preset file is read leniently too: a key in it
that this version does not take is dropped and the rest loads, while a field spelt by an older
name the type still reads stays. `load_preset` and `list_presets` name each dropped key by
its JSON path under `dropped_keys`, and the log names the file and the path; a file that still
does not load is listed with its `error` rather than left out.

A preset, a phrase, a performance or a recorded session whose file has a later `version` than this
app writes is refused, with the words to update the app, and nothing is loaded or played.

A tool's `#[tool(description)]`, which a client sees in `tools/list`, holds at most 600
characters. Each tool whose contract runs longer keeps the full text beside the tool as a
`<TOOL>_DETAILS` constant (listed in `TOOL_DETAILS` in `server.rs`), and the acoustic guide serves
each under its own heading in Tool details; the short description ends by pointing there. A test in
`server.rs` holds every description to the cap and every full text in the guide.

Each line below is a summary of the tool's description and details. The grouping follows the tool map in the
acoustic guide (`ps3300://knowledge/acoustic-guide`, text in `knowledge.rs`). The
[tool index](tools/README.md) links each tool to the page that shows how to call it. Resources and
prompts are in [Resources and prompts](resources-and-prompts.md).

## Look and change

| Tool | File | What it does |
| :--- | :--- | :--- |
| `get_synth_status_and_patch` | `server.rs` | Connection, Device Inquiry capabilities, the full patch in musical units, cables, trajectory progress, held notes, recent undo labels, control, governor, jobs and audio hub counters. |
| `apply_semantic_patch` | `server.rs` | A sparse patch in musical or physical units; one undo step, runs the speaker saver, sends only the changed CCs; `dry_run` lists them. |
| `set_microtuning` | `server.rs` | Retune the 12 TEMPERAMENT pots on each chosen panel from a temperament, a drift, custom offsets or Scala text; `apply_pot_law` takes offsets as cents to sound. |
| `set_note_swoop` | `server.rs` | Add a [COARSE pitch glide](tools/patches-and-presets.md#glide-into-an-audition) to ordinary auditions. This can affect all three panels. |
| `undo_or_redo` | `server.rs` | Restore controls and the saved wiring plan. Physical patch cords stay in place. `only: "assistant"` takes back the assistant's newest change and leaves what the person moved since. |
| `keep` | `keep_tools.rs` | Keep a panel, an attack, an envelope or a control as it is while the rest changes; `vary` the tone of what is free; `watch` a movement on the synth's own knobs and get it back as paths. |

## Presets

| Tool | File | What it does |
| :--- | :--- | :--- |
| `list_presets` | `server.rs` | List presets with category, tags and description; filter by category, tag or text. Read only. |
| `load_preset` | `server.rs` | Load a preset as one undo step; an ambiguous name loads nothing and lists candidates; adds this unit's tuning correction to presets stored at intended pitch. |
| `save_preset` | `server.rs` | Save the live patch, cables and swoop as a preset; keeps the old file when the name is saved again. |
| `play_factory_gesture` | `server.rs` | Load a trajectory preset and play it under the level guard; default preset 05. |

## Play

| Tool | File | What it does |
| :--- | :--- | :--- |
| `audition_chord` | `server.rs` | Play notes folded into 48 to 96 for a set time; `armed` strikes every panel at once and brings listed panels in later (see [architecture.md](architecture.md#audition_chord-with-armed-entries)). |
| `play_trajectory` | `server.rs` | A keyframed morph with timed notes at 100 Hz, non-blocking, one undo step, under the level guard; `resolution: "fine"` streams 10-bit fields as 41h dumps. |
| `play_spectrum` | `server.rs` | Partials 1 to 16 of a harmonic series as keys on one panel at 16', its pots tuned to the series through the pot law. |
| `run_swarm` | `swarm_tools.rs` | A job that holds every key at once and walks a cloud of them onto a chord's just landing, one shared-length `play_trajectory` leg after another, stopping between legs when someone takes over, the session cancels, or another playback starts. |
| `play_midi_file` | `server.rs` | Play a Standard MIDI File timed on the worker: tracks grouped onto panels, a patch per panel, a window, per-note automation, adaptive JI. |
| `stop_trajectory_and_panic` | `server.rs` | Emergency stop: ends trajectories, MIDI files, takes and jobs, releases notes, sends All Notes Off and All Sound Off. |

## Measure and record

| Tool | File | What it does |
| :--- | :--- | :--- |
| `measure` | `server.rs` | Play notes one at a time while recording; per note pitch, h2 to h8, octave and fifth below, vibrato, envelope; a wrong note is flagged, not averaged in. With `reference_wav` and each note's span it measures the reference the same way and returns synth minus reference per cell. With `check` alone it is the window's **Check the sound**: one note per panel, and what came back. |
| `compare_gesture` | `server.rs` | A sweep, step, blip or swoop against a reference WAV span: 5 ms pitch and level paths from aligned onsets. |
| `capture_last` | `server.rs` | Save the last seconds the audio hub heard (synth, mic or both on one clock) as a WAV and, with `send_log`, what the MIDI worker sent, beside it. Plays nothing. |
| `capture_voice` | `voice_tools.rs` | Record a hum or sung line from the mic once the recorder is seen writing; read notes, vibrato, formants. |
| `explore_modulation` | `modulation_tools.rs` | Set one panel's MG1 pitch modulation at a rate up to audio rate, play keys while recording, read the FM sidebands. |
| `render_take` | `take_tools.rs` | Redraw a saved take's spectrogram and analysis; read only through the recordings jail. |
| `listen` | `listen_tools.rs` | A sound's octave levels every 0.25 s, or a sound against the one before a change: per octave as recorded and at one level, and when. A side is a saved take or a stretch of the last 60 s. Plays nothing. |

## Voice

| Tool | File | What it does |
| :--- | :--- | :--- |
| `voice_to_patch` | `voice_tools.rs` | A voice take as a sparse patch with a reason per field, through the measured laws. |
| `voice_to_trajectory` | `voice_tools.rs` | A sung line as a `play_trajectory` spec: notes on one panel, fine pitch on FINE and COARSE, harmony on the others. |
| `voice_to_gesture` | `voice_tools.rs` | A vocal gesture as a `play_trajectory` spec on one held key: loudness, formants and centroid mapped to mixer, resonators and cutoff. `save_expression` keeps how it moves for a policy's `gesture`. With `play_from_a_key` it plays nothing and makes any sound of 0.05 to 4 s into phrases to play from the keys. With `say_from_a_key` it learns up to 4 s of speech as a saved sentence, as a job. |

## Calibrate

| Tool | File | What it does |
| :--- | :--- | :--- |
| `calibrate_tuning` | `server.rs` | Per-key cents off on each panel played alone; proposes FINE and TEMPERAMENT corrections and can apply them in one undo step. |

## Beats

| Tool | File | What it does |
| :--- | :--- | :--- |
| `hold_beating_drone` | `beat_tools.rs` | A job that holds an interval or chord and trims FINE with a PI servo to keep a beat rate or tempo between two panels. |
| `hold_beat_clocks` | `beat_clock_tools.rs` | Plan beat clocks made by tuning alone, through the pot law. Plans only. |

## Search

| Tool | File | What it does |
| :--- | :--- | :--- |
| `search_patch` | `search_tools.rs` | A job that plays and scores candidate patches over 1 to 8 knobs against a reference, by coordinate descent, by a screen that moves every knob at once over a two-level design, or by agent batches. |
| `search_propose` | `search_tools.rs` | Send an assistant's search its next batch of up to 8 candidates; returns each one's score and verdict. |
| `search_chain` | `search_tools.rs` | Run search_patch calls one after another with nobody at the synth: legs is a list of search_patch call arguments, run in order, each starting from what the leg before it left live, stopping at the first leg that ends in an error or that the governor will not admit. |

## Cords

| Tool | File | What it does |
| :--- | :--- | :--- |
| `suggest_patch_cables` | `server.rs` | Draw a [pending wiring plan](tools/cords.md). A reply to `await_human` applies only to the unchanged checklist. |
| `verify_cords` | `cord_tools.rs` | [Play test notes](tools/cords.md#check-cords-by-ear) to infer an effect for up to six listed cords. USB cannot identify either plug. Check `return_verified` separately for the sound. |

## Program memory

| Tool | File | What it does |
| :--- | :--- | :--- |
| `read_program_slot` | `server.rs` | Read one stored program (1Dh) without changing anything. Read only. |
| `write_program_slot` | `server.rs` | Store the live patch in a slot (4Dh) after a backup; refused until the person turns on **Allow program writes** in the window; `confirm` must repeat the slot label; verified on a 640-byte read-back match. |

## Front panel

The window's own buttons, each through the engine call the button makes.

| Tool | File | What it does |
| :--- | :--- | :--- |
| `program_change` | `panel_tools.rs` | Select a stored program; the synth's new edit buffer is read back and becomes the live patch as one undo step. |
| `pull_edit_buffer` | `panel_tools.rs` | PULL: read the synth's edit buffer into the live patch, so knob moves made on the synth come in; waits up to 2 s for it. |
| `send_edit_buffer` | `panel_tools.rs` | SEND: write the live patch into the synth's edit buffer as one dump built on the last one the synth sent; `confirm` must be true. |
| `set_speaker_saver` | `panel_tools.rs` | Turn the speaker saver on (any session) or off (the window's session only). |
| `compare_with_stored` | `panel_tools.rs` | A/B: show the stored patch in place of the live one, or bring the live one back. No undo step. |
| `morph_xy` | `panel_tools.rs` | Move the XY pad; the sound becomes the mix of the four corners, and an empty corner holds the sound that played. |
| `capture_corner` | `panel_tools.rs` | Keep the live sound in corner A, B, C or D of the XY pad. Changes nothing on the synth. |
| `select_midi_port` | `panel_tools.rs` | Choose the MIDI port by part of its name, or `auto`. |
| `unplug_cord` | `panel_tools.rs` | Erase one drawn cord by ID in one undo step. Unplug the physical cord separately. |

## Files

| Tool | File | What it does |
| :--- | :--- | :--- |
| `export_gesture` | `export_tools.rs` | Write a trajectory, as it would play now, to a format 1 MIDI file: one track per panel, a mixer track, an all-panels track. |

## Live policies

| Tool | File | What it does |
| :--- | :--- | :--- |
| `run_policy` | `policy_tools.rs` | A job that reads voice formants, level, pitch, held keys and time every 10 ms and moves patch fields by rules; it can also read the synth's own output (level, loudest partial, band levels, hf centroid), so the synth hears what it plays; factory `talkbox`. |
| `update_policy` | `policy_tools.rs` | Swap a running policy between two ticks, keeping each unchanged rule's state, or push a factory mode's own character from 0 to 1. |
| `replay_voice` | `policy_tools.rs` | Run a Stage mode or `chirp_voice` on a recorded voice in real time. Replay cannot take the mic while analog speech reserves it for private use or another replay holds it. Replay restores the previous mic or empty input only if it still holds the input. A new mic stays selected. |
| `learn_character` | `character_tools.rs` | Read WAV recordings as syllables and keep them as a character under `characters/` in the data folder, which a policy's `character` names; `fit` scores recordings against a character's order and saves nothing; `list` lists the characters. Reads files only. |

## Taste memory

| Tool | File | What it does |
| :--- | :--- | :--- |
| `rate_sound` | `atlas_tools.rs` | Rate the sound playing now, 1 to 5, with tags and a note, into the atlas with the patch in knobs and physical units. |
| `propose_sound_idea` | `server.rs` | Reply to an invitation in Sound Lab without sounding or editing the instrument. |
| `query_atlas` | `atlas_tools.rs` | Read the atlas filtered by tags, rating, physical ranges and unit; best rated first. |
| `explore_region` | `region_tools.rs` | A job that moves 1 to 8 knobs around the live patch, at most 60 takes, and stores each point's measurements in the atlas. |

## Long-form recording

| Tool | File | What it does |
| :--- | :--- | :--- |
| `record_session` | `session_tools.rs` | Record up to 3600 s of stems to disk; stop writes a manifest of every call that played, edited or stopped the sound. |
| `replay_session` | `session_tools.rs` | A job that plays a session's manifest again from its start patch, records it and scores it against the original. |

## Settings

| Tool | File | What it does |
| :--- | :--- | :--- |
| `get_settings` | `settings_tools.rs` | The saved settings, the ones in effect, which a launch flag holds, when each applies and who may change it, and the call output as it plays now. |
| `set_settings` | `settings_tools.rs` | Save and apply the MIDI port, Global channel, MIDI mode, echo cancelling, the Sing, Talkbox, Chirp and Vocoder choices and call output. Only the window can choose the presets folder, the inputs or where Vocoder and the loop are heard. |
| `list_audio_inputs` | `settings_tools.rs` | The input devices with their channels, which are open now, and each open input's level; the output devices, the call output's state, and whether the PS-3300 Call driver is ready. |

## Scenes

| Tool | File | What it does |
| :--- | :--- | :--- |
| `scenes` | `scene_tools.rs` | Whole sounds kept by name, each with its Stage mode and controls: list, save, recall, order, rename and forget them, bind pedals and knobs, and set how a MIDI clock is followed. Needs the window open. |

## Performances

| Tool | File | What it does |
| :--- | :--- | :--- |
| `performances` | `performance_tools.rs` | One file each for the whole patch, the policy that plays it with its sentence or character, and the tuning it was made under: list, save what plays now, open it after a restart, and export a MIDI file with its settings as text. |

## Looper

| Tool | File | What it does |
| :--- | :--- | :--- |
| `looper` | `loop_tools.rs` | Record what the synth or Vocoder plays and repeat it, up to 60 s and 8 layers: press, stop, undo, redo, clear, level, save as WAVs, and time the output it is heard on. |

## Sessions and jobs

| Tool | File | What it does |
| :--- | :--- | :--- |
| `acquire_control` | `server.rs` | Take control of the synth for this session, or take it back after the window was used; lapses after 120 s idle. |
| `release_control` | `server.rs` | Give control up so another session can play. |
| `start_job` | `server.rs` | Run `measure`, `compare_gesture`, `calibrate_tuning` or `explore_modulation` in the background. |
| `get_job` | `server.rs` | A job's state, estimated progress, live search summary and, once it ends, its result. |
| `cancel_job` | `server.rs` | Stop a running job through the panic, or let a policy's run end itself. |
