# Tools

The server offers 67 tools. The table below gives each one a line and links to the page that shows
how to call it. Start every session with `get_synth_status_and_patch`:

```json
{"include_raw_ccs": false}
```

That call returns the connection, the live patch, who has [control](../glossary.md#control) and
what is running. It changes nothing.

## Before you call

- For external WAV or MIDI files, [approve an input folder](../clients.md#let-a-client-open-a-reference-file)
  in the window for this launch. Use full paths. Save folders and `PS3300_SAVE_DIRS` grant no read access.
- [Allow saved takes](../clients.md#microphone-access) is separate from **Allow recording**.
  Clients need it to read microphone takes and unclassified WAVs in `recordings/`.
- A call that plays notes or changes the patch needs control of the synth. Reading never does,
  and neither does the stop. The rules are in [Control and safety](../control-and-safety.md).
- A tool with a `dry_run` argument shows what it would do, and changes nothing, when it is true.
- A tool's description in your client holds at most 600 characters. Where a description was cut
  to fit, the full rules are in the Tool details section of the acoustic guide,
  `ps3300://knowledge/acoustic-guide` ([Resources and prompts](../resources-and-prompts.md)).
- Every edit can be undone. The window, the tools and trajectories share one history.

## The core profile

Start the server with `--tools core` to list 15 tools instead of every one:

```sh
ps3300 --mcp-stdio --tools core
```

`PS3300_TOOLS=core` does the same when the flag is not given. The flag wins over the variable,
and the default is every tool. An unknown profile name stops the server at startup. The 15 are:

| Need | Tools |
| :--- | :--- |
| Control | `acquire_control`, `release_control` |
| Read and edit the patch | `get_synth_status_and_patch`, `apply_semantic_patch`, `undo_or_redo` |
| Play and stop | `audition_chord`, `stop_trajectory_and_panic` |
| Jobs | `start_job`, `get_job`, `cancel_job` |
| Measure | `measure`, `listen` |
| Presets | `list_presets`, `load_preset`, `save_preset` |

Under the core profile:

- The server's opening instructions name each hidden tool in one line.
- A call to a hidden tool is refused, and the refusal names the flag that lists it.
- `start_job` runs `measure` and nothing else.
- No prompt is listed, since each of the five names a tool core hides. A request for one is
  refused, naming those tools and the flag. A stdio bridge does the same under its own profile.

## Every tool

Every tool, grouped by what they do. Each name links to the page that shows how to call it.

| Group | Tool | What it does |
| :--- | :--- | :--- |
| Look and change | [`get_synth_status_and_patch`](patches-and-presets.md#read-the-live-state) | Read the connection, the full patch, cables, held notes, control, the governor, jobs and the audio hub. |
| | [`apply_semantic_patch`](patches-and-presets.md#change-the-sound) | Change only the fields you send, in musical units or in Hz, ms and cents. One undo step. |
| | [`set_microtuning`](patches-and-presets.md#retune-the-temperament-pots) | Retune the 12 TEMPERAMENT pots of each chosen panel to a temperament, a drift, your own offsets or Scala text. |
| | [`set_note_swoop`](patches-and-presets.md#glide-into-an-audition) | Add a pitch glide to auditions. Check all three COARSE settings first. |
| | [`undo_or_redo`](patches-and-presets.md#undo-and-redo) | Step back or forward through the shared history, or take back the assistant's change alone. |
| | [`keep`](patches-and-presets.md#keep-what-is-good) | Keep a panel, an attack or a control as it is, vary the rest, and learn a movement shown on the synth. |
| Presets | [`list_presets`](patches-and-presets.md#presets) | List presets with category, tags and description; filter by category, tag or text. |
| | [`load_preset`](patches-and-presets.md#presets) | Load a preset as one undo step. A name that fits several loads nothing and lists them. |
| | [`save_preset`](patches-and-presets.md#presets) | Save the live patch, its cables and its swoop as a preset. |
| | [`play_factory_gesture`](patches-and-presets.md#presets) | Load a trajectory preset and play it. The default is preset 05. |
| Play | [`audition_chord`](playing.md) | Play notes, folded into keys 48 to 96, for a set time. `armed` brings panels in late. |
| | [`play_trajectory`](playing.md) | Play a keyframed morph with timed notes at 100 Hz, as one undo step. |
| | [`run_swarm`](playing.md) | Hold every key and walk the cloud onto a chord's just landing, as a job. |
| | [`play_spectrum`](playing.md) | Play partials 1 to 16 of a harmonic series as keys on one panel, its pots tuned to the series. |
| | [`play_midi_file`](playing.md) | Play a Standard MIDI File: tracks grouped onto panels, a patch per panel, retuning as it plays. |
| | [`stop_trajectory_and_panic`](../control-and-safety.md) | Stop every trajectory, MIDI file, take and job, release all notes, send All Notes Off and All Sound Off. |
| Measure and record | [`measure`](measuring.md) | Play notes while recording and report each one. With `reference_wav`, report the difference from a recording. |
| | [`compare_gesture`](measuring.md) | Compare a sweep, step, blip or swoop with a span of a reference WAV, every 5 ms. |
| | [`capture_last`](measuring.md) | Save the last 0.1 to 60 s the audio hub heard as a WAV and, with `send_log`, what was sent to the synth. Plays nothing. |
| | [`capture_voice`](voice-and-stage.md) | Record a hum or sung line from the mic and read its notes, vibrato and formants. |
| | [`explore_modulation`](measuring.md) | Drive one panel's pitch from MG1 up to audio rate and read the FM sidebands. |
| | [`render_take`](measuring.md) | Draw a saved take's spectrogram and analysis again. |
| | [`listen`](listen.md) | Say what a change did to a sound, octave by octave and over time, from takes or the last minute. Plays nothing. |
| Voice | [`voice_to_patch`](voice-and-stage.md) | Turn a voice take into a sparse patch, with a reason for each field. |
| | [`voice_to_trajectory`](voice-and-stage.md) | Turn a sung line into a `play_trajectory` spec, with harmony on the other panels. |
| | [`voice_to_gesture`](voice-and-stage.md) | Turn a vocal gesture into a `play_trajectory` spec on one held key, keep how it moved to play on any sound (`save_expression`), or make a short sound (`play_from_a_key`) or up to 4 s of speech (`say_from_a_key`) playable from the keys. |
| Calibrate | [`calibrate_tuning`](measuring.md) | Measure each key's cents off per panel, propose FINE and TEMPERAMENT corrections, and apply them if asked. |
| Beats | [`hold_beating_drone`](beats.md) | A job that holds an interval or chord and trims FINE to keep a beat rate or tempo between two panels. |
| | [`hold_beat_clocks`](beats.md) | Plan beat clocks made by tuning alone. It plans and sends nothing. |
| Search | [`search_patch`](search-and-atlas.md) | A job that plays and scores candidate patches over 1 to 8 knobs: by coordinate descent, by a screen, or in batches you send. |
| | [`search_chain`](search-and-atlas.md#a-chain-of-searches) | Run several searches one after another with nobody at the synth, each from what the one before left live. |
| | [`search_propose`](search-and-atlas.md) | Send your search its next batch of up to 8 candidates and get each one's score. |
| Cords | [`suggest_patch_cables`](cords.md) | Show patch-cord steps in the window with a checklist, and wait for the person if asked. |
| | [`verify_cords`](cords.md) | Test up to six listed connections by ear. This cannot identify the source jack. |
| Program memory | [`read_program_slot`](patches-and-presets.md#program-slots) | Read one stored program without changing anything. |
| | [`write_program_slot`](patches-and-presets.md#program-slots) | Store the live patch in a slot after a backup, once the person allows program writes in the window. `confirm` must repeat the slot label. |
| Front panel | [`program_change`](patches-and-presets.md#select-a-program) | Select a stored program and read it in as the live patch. |
| | [`pull_edit_buffer`](patches-and-presets.md#pull-and-send-the-edit-buffer) | Bring knob moves made on the synth into the live patch. |
| | [`send_edit_buffer`](patches-and-presets.md#pull-and-send-the-edit-buffer) | Write the live patch into the synth's edit buffer. `confirm` must be true. |
| | [`compare_with_stored`](patches-and-presets.md#compare-with-the-stored-patch) | A/B: hear the stored patch, then go back to the live one. |
| | [`morph_xy`](patches-and-presets.md#the-xy-pad) | Move the XY pad between the four corner sounds. |
| | [`capture_corner`](patches-and-presets.md#the-xy-pad) | Keep the live sound in a corner of the XY pad. |
| | [`unplug_cord`](patches-and-presets.md#unplug-one-cord) | Unplug one cord by its id; the others stay. |
| | [`select_midi_port`](patches-and-presets.md#choose-the-midi-port) | Choose the MIDI port the synth is on. |
| | [`set_speaker_saver`](patches-and-presets.md#speaker-saver) | Turn the speaker saver on. Only the person turns it off, in the window. |
| Files | [`export_gesture`](playing.md) | Write a trajectory, as it would play now, to a format 1 MIDI file. |
| Live policies | [`run_policy`](voice-and-stage.md) | A job that reads the mic, the keyboard and the clock every 10 ms and moves patch fields by rules. |
| | [`update_policy`](voice-and-stage.md) | Swap the rules of a running policy between two ticks, or push its mode. |
| | [`replay_voice`](voice-and-stage.md) | Run a Stage Mode, or the factory `chirp_voice`, on a recorded voice instead of the mic. |
| | [`learn_character`](voice-and-stage.md#learn-a-character-from-recordings) | Make a character from recordings, for a policy to perform on held keys; [score recordings](voice-and-stage.md#score-recordings-against-a-character) against one; or list the characters. |
| Taste memory | [`rate_sound`](search-and-atlas.md) | Keep a 1 to 5 rating, tags and a note for the sound playing now. |
| | [`propose_sound_idea`](search-and-atlas.md) | Offer one filter and envelope idea for local review. |
| | [`query_atlas`](search-and-atlas.md) | Find rated sounds by tag, rating, physical range and unit, best first. |
| | [`explore_region`](search-and-atlas.md) | A job that measures up to 60 points around the live patch and adds them to the atlas. |
| Long-form recording | [`record_session`](sessions.md) | Record up to 3600 s as stems, with a manifest of every call that played or changed the sound. |
| | [`replay_session`](sessions.md) | A job that plays a manifest again and scores the new take against the old one. |
| Settings | [`get_settings`](../getting-started.md#settings) | Read saved and current settings, check when changes apply and [compare a Stage voice](../voice-designs.md#ask-an-assistant-what-would-change) silently. |
| | [`set_settings`](../getting-started.md#settings) | Change the MIDI port, Global channel, MIDI mode, echo cancelling, the Sing, Talkbox, Chirp and Vocoder choices and call output. Only the window can choose the presets folder, the inputs or where Vocoder and the loop are heard. |
| | [`list_audio_inputs`](../getting-started.md#settings) | List the input devices, which are open, and their levels. |
| Scenes | [`scenes`](voice-and-stage.md#scenes) | Keep whole sounds by name in the order of a set, change between them, bind pedals and knobs, and follow a MIDI clock. |
| Performances | [`performances`](voice-and-stage.md#performances) | Keep what plays now in one file, open it again after a restart, and export it as a MIDI file with its settings. |
| Looper | [`looper`](voice-and-stage.md#the-looper) | Repeat what was played, in up to 8 layers, and keep them as WAVs. |
| Control and jobs | [`acquire_control`](../control-and-safety.md) | Take control for this session, or take it back after someone used the window. |
| | [`release_control`](../control-and-safety.md) | Give control up so another session can play. |
| | [`start_job`](../control-and-safety.md) | Run `measure`, `compare_gesture`, `calibrate_tuning` or `explore_modulation` in the background. |
| | [`get_job`](../control-and-safety.md) | Read a job's state and progress, and its result once it ends. |
| | [`cancel_job`](../control-and-safety.md) | Stop a running job through the panic, or let a policy's run end itself. |

## Retired names

A call to one of these names is refused, and the refusal says what to call instead.
`replay_session` maps them when it plays an older manifest.

| Name | Call instead |
| :--- | :--- |
| `measure_notes` | `measure`, with the same arguments |
| `compare_to_reference` | `measure`, with the same arguments and `reference_wav` |
| `manage_preset_library` | `list_presets`, `load_preset`, `save_preset` or `play_factory_gesture` |
| `calibrate_unit` | Nothing: it was removed |

## Limits

- A tool refuses an argument it does not know, by name, in every input type. That includes the
  shared ones: physical settings and each panel's part of them, a trajectory, its keyframes, its
  note clusters and note events, and a patch cord.
- A preset file is read more gently. A key this version does not take is dropped, the rest
  loads, and `dropped_keys` names it ([Presets](patches-and-presets.md#presets)).
- `stop_trajectory_and_panic` runs whatever keys its call carries. The log names the keys it ignored.
- The core profile hides tools; it does not guard them. A client that names a profile in a call's
  `_meta` gets that profile for that call.
- A stdio bridge keeps its own profile when it forwards calls to a window that runs another. See
  [Clients](../clients.md#fewer-tools-the-core-profile).

## Sources

- [Resources and prompts](../resources-and-prompts.md), for the acoustic guide and its Tool details
- [Control and safety](../control-and-safety.md)
- [Glossary](../glossary.md)
