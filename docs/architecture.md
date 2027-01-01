# Architecture

Six crates build one binary, `ps3300`. One process at a time drives the synth. Every tool
call, from the window or an MCP client, reaches the synth through that process's engine and its
100 Hz worker.

This page is for contributors, and each section names the source file it describes. The tools
are listed in the [tool index](tools/README.md). What was measured on the unit is in
[hardware.md](hardware.md). Terms are defined in the [glossary](glossary.md). How to build and
test is in [development.md](development.md).

## Crates

The workspace has six crates. Arrows point from a crate to the crates it depends on.

```mermaid
flowchart TD
    app["ps3300-app<br/>binary: ps3300"]
    mcp["ps3300-mcp<br/>MCP server, jobs, bridge"]
    midi["ps3300-midi<br/>engine and 100 Hz worker"]
    audio["ps3300-audio<br/>audio hub and analysis"]
    plan["ps3300-plan<br/>speech planner"]
    core["ps3300-core<br/>patch model and laws"]

    app --> mcp
    app --> midi
    app --> audio
    app --> core
    mcp --> midi
    mcp --> audio
    mcp --> core
    mcp --> plan
    midi --> core
```

| Crate | What it holds | Crate doc |
| :--- | :--- | :--- |
| `ps3300-core` | CC tables, the patch in musical units, codecs, the safety limiter, undo history, Scala tuning, trajectories, MIDI file reading and writing, presets, measured curves, the pot law, policies, characters and the learner that makes one from a recording's syllables (`learned.rs`), the atlas. It reads and writes its own files (presets, the atlas, the drift log, the pot law table, unit profiles, learned characters) and opens no device: its only dependencies are serde, serde_json, schemars and thiserror. | `crates/ps3300-core/src/lib.rs` |
| `ps3300-midi` | The shared `Engine` and its 100 Hz worker thread, port hot-plug, the MIDI lock (`authority.rs`), control (`control.rs`), the output scheduler with echo suppression, SysEx framing, the MIDI mode probe, the 10-bit fine stream, program slot backup and write, the tick-by-tick timeline the exporter uses (`timeline.rs`), and a fake synth for tests. | `crates/ps3300-midi/src/lib.rs` |
| `ps3300-audio` | The always-on audio hub (synth input and an optional mic, each a 60 s ring), takes, the level guard, WAV I/O, held-note analysis, gesture tracking, voice reading, FM sideband and beat readers, the reader that cuts a recording into syllables for a character (`syllables.rs`), spectrogram rendering, and the generators for the golden test WAVs (`fixtures.rs`). Depends on no other workspace crate. | `crates/ps3300-audio/src/lib.rs` |
| `ps3300-plan` | The planner that turns up to 4 s of recorded speech into a phrase the three panels can say from a key ([Planned speech](planned-speech.md)). A port of `scripts/measure/planned_speech`. It uses `ps3300-core` in its tests only. | `crates/ps3300-plan/src/lib.rs` |
| `ps3300-mcp` | The MCP server (`server.rs` plus one `*_tools.rs` file per tool group), resources (`resources.rs`) and prompts (`prompts.rs`), the acoustic guide (`knowledge.rs`), the governor, background jobs, idempotency keys, the Streamable HTTP endpoint (`http.rs`) and the stdio bridge (`stdio.rs`). | `crates/ps3300-mcp/src/lib.rs` |
| `ps3300-app` | The `ps3300` binary: CLI (`main.rs`), the egui front panel and patch bay (`app.rs`, `app/`, `cables_ui.rs`, `widgets.rs`), the window's gamut and lamps above white (`colour.rs`), and the `--spike` hardware probes including archaeology (`spike.rs`, `spike/`). | `crates/ps3300-app/src/main.rs` |

## Folders

| Folder | What it holds |
| :--- | :--- |
| `crates/` | The six crates |
| `presets/` | The 74 factory presets as JSON, generated from code, and three Scala scales in `presets/scales/` |
| `reference/` | The measurement notebook (`measured-response.md`), calibration data with the pot law table and its readings (`calibration/`), raw archaeology output (`archaeology/`), and the widget sketch (`widgets_prototype.rs`) |
| `scripts/` | Measurement scripts (`measure/`, `measure/probes/`), replicas (`replicas/`), the showcase piece and its test (`showcase/`), the voice corpus builder and the overnight property run |
| `corpus/voice/` | Four synthetic voice takes the Stage tests replay |
| `driver/` | The PS-3300 Call audio driver and its build script |
| `assets/` | The macOS app's icon, with the tile from [the logo](brand/README.md), and the top and bottom of the page **COMPARE TAKES** writes (`listening/`) |
| `vendor/egui-wgpu/` | egui-wgpu 0.38.0 with two settings added, for [the window's colour](development.md#the-windows-colour) |
| `.githooks/` | The pre-commit hook that caps `target/debug` |

What each script does is in [development.md](development.md#measurement-scripts).

## Tool files

The server has 67 tools in 22 files under `crates/ps3300-mcp/src/`. Each `*_tools.rs` file has
its own router, joined to the main one in `server.rs`. The structural tests read every file
listed in `TOOL_FILES` ([Adding a tool](development.md#adding-a-tool)).

| File | Tools |
| :--- | :--- |
| `server.rs` | 27 tools: get_synth_status_and_patch, propose_sound_idea, acquire_control, release_control, start_job, get_job, cancel_job, apply_semantic_patch, set_microtuning, play_trajectory, capture_last, play_spectrum, stop_trajectory_and_panic, suggest_patch_cables, measure, compare_gesture, calibrate_tuning, audition_chord, play_midi_file, set_note_swoop, undo_or_redo, list_presets, load_preset, save_preset, play_factory_gesture, read_program_slot, write_program_slot |
| `voice_tools.rs` | capture_voice, voice_to_patch, voice_to_trajectory, voice_to_gesture |
| `policy_tools.rs` | run_policy, update_policy, replay_voice |
| `search_tools.rs` | search_patch, search_chain, search_propose |
| `swarm_tools.rs` | run_swarm |
| `atlas_tools.rs` | rate_sound, query_atlas |
| `session_tools.rs` | record_session, replay_session |
| `beat_clock_tools.rs` | hold_beat_clocks |
| `beat_tools.rs` | hold_beating_drone |
| `cord_tools.rs` | verify_cords |
| `export_tools.rs` | export_gesture |
| `modulation_tools.rs` | explore_modulation |
| `region_tools.rs` | explore_region |
| `take_tools.rs` | render_take |
| `listen_tools.rs` | listen |
| `panel_tools.rs` | program_change, pull_edit_buffer, send_edit_buffer, set_speaker_saver, compare_with_stored, morph_xy, capture_corner, select_midi_port, unplug_cord |
| `settings_tools.rs` | get_settings, set_settings, list_audio_inputs |
| `scene_tools.rs` | scenes |
| `loop_tools.rs` | looper |
| `character_tools.rs` | learn_character |
| `keep_tools.rs` | keep |
| `performance_tools.rs` | performances |

Resources and prompts are described in [Resources and prompts](resources-and-prompts.md).

## Process modes

`crates/ps3300-app/src/main.rs` picks one mode per run. The flags are listed in
[Getting started](getting-started.md#flags-and-environment-variables).

| Mode | What runs |
| :--- | :--- |
| `ps3300` | GUI, engine, audio hub, MCP over Streamable HTTP at `127.0.0.1:3300/mcp` |
| `ps3300 --headless` | Engine, audio hub and HTTP MCP, no window |
| `ps3300 --mcp-stdio` | MCP on stdin and stdout. Forwards to a running window, or starts its own engine ([The stdio bridge](#the-stdio-bridge)) |
| `ps3300 --spike <name>` | One hardware probe with raw MIDI, then exit. Refuses while anything answers on the port |
| `ps3300 --hub-soak <minutes>` | Watches the audio hub's synth input and reports its counters. Opens no MIDI port |

Stdout carries JSON-RPC only. Every log line goes to stderr.

### One process drives the synth

An engine takes an OS file lock before it opens MIDI, so only one process drives the synth
(`crates/ps3300-midi/src/authority.rs`).

- The lock is `<data dir>/ps3300/midi.lock`
  ([Where files go](getting-started.md#where-files-go)). It is a `flock` lock taken through
  `File::try_lock`.
- The window, `--headless`, the stdio bridge's engine and a spike each take it.
- An engine that finds it held stays offline, names the holder and retries every 250 ms. A spike refuses instead.
- The OS drops the lock when the process ends, however it ends.

## Runtime flow

A tool call enters through the HTTP endpoint or the stdio bridge, passes
[control](glossary.md#control) and the [governor](glossary.md#governor), and reaches the
`Engine`. The engine's worker thread turns the [live patch](glossary.md#live-patch) into MIDI at
100 Hz. The synth's audio comes back through the audio interface into the audio hub, where the
measuring tools read it.

```mermaid
flowchart LR
    subgraph clients["MCP clients"]
        cstdio["Client that spawns a subprocess"]
        chttp["Client over HTTP"]
    end

    bridge["ps3300 --mcp-stdio<br/>stdio bridge"]
    http["Streamable HTTP<br/>127.0.0.1:3300/mcp"]
    server["Ps3300McpServer<br/>control, governor, jobs"]
    gui["egui window"]
    engine["Engine<br/>shared state behind a lock"]
    worker["Worker thread<br/>10 ms tick"]
    port["USB-MIDI port<br/>midir"]
    synth["Korg PS-3300 FS"]
    iface["Audio interface<br/>default microAUDIO input 1"]
    hub["AudioHub<br/>60 s ring per input"]
    analysis["Analysis<br/>notes, gestures, voice, FM, beats"]
    guard["Level guard"]

    cstdio -->|"JSON-RPC on stdin and stdout"| bridge
    bridge -->|"window answers on /health"| http
    bridge -->|"no window: own headless engine"| server
    chttp --> http
    http --> server
    server -->|"admit, then edit or play"| engine
    gui --> engine
    engine -->|"commands over a channel"| worker
    worker -->|"CCs, at most 35 per 10 ms"| port
    worker -->|"SysEx 11h, 41h, 1Dh, 4Dh"| port
    port --> synth
    synth -->|"41h, 4Dh, status 2xh, CCs, keyboard notes"| port
    port --> worker
    synth -->|"audio out"| iface
    iface --> hub
    hub --> analysis
    hub --> guard
    guard -->|"PANIC"| engine
    analysis -->|"measurements"| server
    server -->|"tool result"| clients
```

Notes on each hop:

- **Bridge.** `crates/ps3300-mcp/src/stdio.rs`, described in
  [The stdio bridge](#the-stdio-bridge).
- **Control and governor.** `admit` in `server.rs` checks both before a tool plays or edits. One
  session at a time holds control (`crates/ps3300-midi/src/control.rs`). It lapses 120 s after
  its last use, counted from the end of the sound that use started, and any action in the window
  ends it. The governor (`governor.rs`) is one budget for all sessions: by default 60 takes in
  any 10 minutes and 30 minutes of sound in any hour. Patch edits without notes are not takes.
  The rules as a user meets them: [Control and safety](control-and-safety.md#control).
- **Jobs.** `crates/ps3300-mcp/src/jobs.rs`. Long calls run in the background and are read with
  `get_job`. One job runs at a time, since every job records the same audio input.
- **Engine and worker.** `crates/ps3300-midi/src/engine.rs`. The GUI, the MCP server and the
  worker hold the same `Arc<Engine>`. The worker ticks on a 10 ms grid and wakes between ticks
  for the deadlines it holds: an audition's strike and release, a trajectory's next note or its
  end, a MIDI file's next step, and the end of the spacing an edit-buffer request or a program
  change waits for. Each of those leaves at its own time, not at the next tick. A message still
  inside its spacing waits in the worker's outbox, and what is sent after a waiting program change
  waits behind it. The worker runs trajectories and MIDI file playback, and sends what changed. Every
  2 s, connected or not, a tick hands a port scan to the scan's own thread (`ps3300-midi-scan`,
  `ScanThread`), and a later tick takes the result. CoreMIDI's list and open therefore hold up no
  send: the open took 1.4 and 2.8 s on 2 of 10 app starts on the unit.
- **Send log.** `crates/ps3300-midi/src/send_log.rs`. Every message leaves through `Worker::wire`,
  after the outbox and the spacing, and is logged there: when, how long the hand-off took, its
  bytes or a SysEx's kind and length, and whether a MIDI port accepted it. Each
  wake that served a MIDI file's control changes, or lost a CC value, is logged too, with when its
  last control was due and how many moves merged. The scheduler follows each move a file makes until
  a CC or a dump takes it, across wakes, so the moves carried and the moves merged add up to the
  moves made. Both logs are fixed rings of atomics (14 MiB) that the worker writes with no lock,
  allocation or file; a reader that falls behind gets a count of what it lost. `capture_last` writes
  them to a file beside the take ([send_log](tools/measuring.md#what-was-sent-and-when-send_log)).
- **Run record.** `crates/ps3300-midi/src/run_ticks.rs`. What a policy run heard and what the synth
  holds for it, one record a tick, for the live Stage figures of Sing, Robot, Talkbox, Voice, Chirp and
  Weird. It is written only while a figure holds a `RunWatch` open, and a read goes back 0.45 s. The
  policy's thread writes it and takes only locks that are free at once. The records end with the run.
  `crates/ps3300-app/src/app/stage_live.rs` reads it once a frame, with the records Vocoder and Match
  keep of their own, and lets go of a record when Stage no longer shows it: another view or mode,
  Stage left, or a window not drawn for 2 s. The bar and the lamp of a figure are one tick's, and the
  page keeps no trail of its own. `stage_live/calm.rs` stands between the record and the page: it holds
  each mark a moment so that it does not blink with the syllables, and with no synth connected it
  leaves only the voice. A value is held as the synth's once a CC or a dump has said it. After a
  program change or a new connection there is no record until the edit buffer has been read.
- **Scheduler.** `crates/ps3300-midi/src/scheduler.rs`. Deduplicates outgoing CCs, coalesces them
  through a dirty matrix, and sends at most 35 messages per 10 ms span of logical time, from one
  grid tick to the next, however many wakes the span holds. The CCs a connect's mode probe puts its
  pot back with count among them. All Notes Off, All Sound Off and a program change with its bank
  select go past the budget. Notes from the queues share a budget
  of 24 messages a span the same way. A panel CC costs three in single-channel mode. An incoming CC on a `(channel, cc)` it wrote within 40 ms is ignored.
- **10-bit path.** `crates/ps3300-midi/src/fine_stream.rs`, described in
  [The 10-bit stream and the CC path](#the-10-bit-stream-and-the-cc-path).
- **Audio hub.** `crates/ps3300-audio/src/hub.rs`. The GUI and `--headless` open the synth input
  at launch, a microAUDIO when the settings name no other, and the microphone they name. Each callback writes into a lock-free ring holding the last 60 s. Takes,
  `capture_last`, the level guard and the GUI's Listening Glass read that ring. A synth input that
  is a microphone by its name, or is the mic input too, is used with a warning in the log, in the
  answer of `set_settings` and in `get_settings` under `synth_input_warning_now`.
- **Missing inputs.** `crates/ps3300-mcp/src/settings_tools/inputs.rs`. The settings home alone
  decides which input each role should have, and its thread `ps3300-hub-inputs` opens one that is
  not there once macOS lists it. It polls: cpal has no notice of a device change, and CoreAudio's
  needs `unsafe` code. Its module doc lists what ends a wait. What the user sees:
  [When an input is missing](control-and-safety.md#when-an-input-is-missing).
- **One call to CoreAudio at a time.** `crates/ps3300-audio/src/door.rs`. Every listing and every
  opening of a device goes through one `Door`, with 5 s of patience. While a call hangs, the next
  ones are refused at once and start no thread.
- **Level guard.** `crates/ps3300-audio/src/guard.rs`, described in
  [The level guard](#the-level-guard).

## The level guard

The [level guard](glossary.md#level-guard) sends PANIC when the input it watches stays over a
ceiling for a hold time. Tools that play use the play policy; takes use the measurement policy
(`crates/ps3300-audio/src/guard.rs`).

| Policy | Ceiling | Hold | Watches |
| :--- | :--- | :--- | :--- |
| Play (`GuardPolicy::EXPLORATION`) | -3 dBFS | 300 ms | play_trajectory, play_factory_gesture, voice_to_trajectory and voice_to_gesture when they play, audition_chord, play_spectrum, play_midi_file, run_policy, replay_voice, hold_beating_drone, explore_modulation, explore_region. In the window: trajectories, the keyboard and a Stage run |
| Measurement (`GuardPolicy::MEASUREMENT`) | -0.5 dBFS | 300 ms | Every take through `guarded_take_on` in `server.rs`: measure, compare_gesture, calibrate_tuning, verify_cords and the takes of search_patch |

- play_trajectory, play_spectrum, hold_beating_drone, explore_modulation and explore_region take
  a `level_guard` parameter: a ceiling from -60 to -0.5 dBFS and a hold from 20 to 5000 ms.
- Time over the ceiling fills the hold. Time at or under it counts back down at half speed.
- The guard watches for 1 s past the hold of audition_chord and play_spectrum, and past a MIDI
  file's last note, to cover the release.
- A take's guard watches the input the take records from: the mic or another channel when that
  is a hub input, otherwise the synth input.

How a stop looks to the person playing: [Level guard](control-and-safety.md#level-guard).

## The stdio bridge

`ps3300 --mcp-stdio` forwards each request to the window when one is running, and otherwise
runs its own headless engine (`crates/ps3300-mcp/src/stdio.rs`).

### Picking a side

1. The bridge asks `GET /health` on `127.0.0.1:<port>` and waits up to 800 ms. Only an answer
   that names the service `ps3300-workstation` counts.
2. With an answer, the request goes to the window over Streamable HTTP.
3. With none, the bridge starts a headless engine: it takes the MIDI lock, starts a worker and
   opens the synth input, so the level guard watches its play paths.
4. A client-supplied idempotency key is remembered with the side it went to, and a retry of that
   key goes to the same side. The bridge keeps that from before the call is sent until 600 s
   after it ended. Of two calls that send one new key at once, the first to be sent picks the side.

### Keys and retries

- Every forwarded call carries an idempotency key in `_meta["ps3300/idempotency_key"]`. The
  window remembers up to 256 keys, each for 600 s after its call ends
  (`crates/ps3300-mcp/src/idempotency.rs`), so a call sent twice runs once.
- Only a failed connection is retried, twice more, 250 ms apart, with the same key. An error the
  window sends back goes to the client as it came.
- A call already sent to the window is never rerun on the headless engine.
- A window forgets its keys when it closes, and a headless engine when it stops. So a call sent to
  one window is not sent again to a window opened since (`/health` gives each its own id, `window`),
  nor is one that ran on a headless engine run by a later one. The retry is refused as possibly run.
- The stops and reads listed below are the exception: they go to whatever holds the synth now, and
  their first retry does not pause.

### Waits

The bridge never waits on the window for ever.

| Request | Wait |
| :--- | :--- |
| The MCP handshake | 5 s |
| A stop or a read: stop_trajectory_and_panic, cancel_job, get_job, get_synth_status_and_patch, release_control | 10 s |
| Any other tool call | 35 min: the governor's 30 min of sound in an hour, plus 5 min |
| A resource, prompt or subscription request | 30 s |

A request that runs out of its wait was sent, so the client is told it may have run. It is not
sent again and not run on the headless engine. The connection is dropped, and the next request
asks `/health` again.

### Refusals

- A window that answers `/health` but does not finish the handshake is refused, not replaced by
  the headless engine: it holds the synth.
- A window whose `/health` says its MIDI worker is down gets only the stops and reads above.
  Every other call is refused with the worker's reason.
- A call other than a stop or a read, on an engine another process keeps from the synth, waits up
  to 1 s for that engine to take the synth. It is then refused, naming the holder.

### Jobs, resources and prompts

- A job started on the headless engine keeps its result in the bridge, on a job list of its own,
  for 10 minutes. Its id starts with `headless-job-`, and `get_job` for it is answered by the
  bridge, never sent to the window.
- Resources, prompts and the live patch subscription go the same way as tool calls. Once a
  request has gone to the window, its answer is the window's, an error included.
- The bridge stamps its tool profile on each forwarded call under `_meta["ps3300/tools"]`, so the
  window applies the bridge's profile to that call
  ([The core profile](clients.md#fewer-tools-the-core-profile)).

## The handover

When the window starts while the bridge's engine drives the synth, the bridge hands the synth
over as soon as nothing runs on its engine. The window keeps the sound and its name.

1. The window finds the MIDI lock held, starts offline, and tries the lock again every 250 ms.
2. The bridge keeps its headless engine while a call, a job or a session recording runs on it.
   Each of these needs that engine, and the window knows none of them. The bridge looks once
   before it connects to the window and again as it takes its engine down, so a call that started
   in between keeps the engine too. While the connection is open no new engine starts.
3. Once nothing runs, the next request goes to the window, and the bridge takes its headless
   engine (`StdioBridge::take_idle_local`) and stops it. Its worker sends every edit the synth lacks and leaves a handover record
   (`midi.handover.json`, beside the lock). It then releases what it holds on the synth, closes
   the port and lets go of the lock. The bridge closes the synth input it opened.
4. The window takes the lock within 250 ms and one port scan, connects, and reads and removes the
   handover record ([Connecting to the synth](#connecting-to-the-synth)).
5. If the synth still holds the sound the record names, the window keeps the record's name,
   virtual cables and program slot (`adopt_at_connect` in `engine.rs`). A record whose sound the
   synth no longer holds, after a knob turned or a program loaded, is not used.

A worker that panics leaves no record. The next process then keeps its own name, cables and slot.

## Connecting to the synth

At every connect the worker (`on_connected` in `crates/ps3300-midi/src/engine.rs`) reads and
removes the handover record. It sends All Notes Off and All Sound Off on channels 1 to 3 and the
Global channel. It forgets what it knew of the [edit buffer](glossary.md#edit-buffer), sends a
Device Inquiry and starts the MIDI mode probe (`crates/ps3300-midi/src/mode_probe.rs`).

The probe reads the raw edit buffer and looks for a TEMPERAMENT pot whose exact 10-bit value
can be sent back by CC. It starts at LEFT C and checks all three panels in order. For example,
512 and 516 both read as CC 64, but sending 64 sets 516. Only the second value is safe to probe.
If no pot qualifies, the window takes the sound and reports the configured mode as unconfirmed.
The window also keeps the sound it read if a later probe reply times out. This requires at least
one matching read. The configured MIDI mode stays in effect until detection succeeds.

The probe nudges the selected pot in the multi-channel form and reads back. If the pot did
not move, it tries the single-channel NRPN form. The form the synth
applied names the mode, and the pot is put back. The two modes ignore each other's form, so a
wrong guess would drop every knob move while SysEx dumps still apply
([MIDI modes](hardware.md#midi-modes)).

The probe steps only on the reply to its own request. When the edit buffer is replaced under it, by a
program change or by a dump that left since its request, it begins again. An edit buffer or a knob that
came on the connection before, and was not read then, is thrown away: what the probe reads has it.

```mermaid
sequenceDiagram
    participant W as Worker
    participant S as PS-3300
    W->>S: All Notes Off, All Sound Off
    W->>S: Device Inquiry
    S-->>W: identity reply, firmware bytes
    W->>S: 11h current dump request
    S-->>W: 41h edit buffer
    alt a TEMPERAMENT pot can be restored exactly
    W->>S: selected pot nudged, multi-channel CC form
    W->>S: 11h current dump request
    S-->>W: 41h edit buffer
    alt pot moved
        Note over W: multi-channel mode
    else pot did not move
        W->>S: same nudge as NRPN on the Global channel
        W->>S: 11h current dump request
        S-->>W: 41h edit buffer
        Note over W: single-channel mode if it moved
    end
    W->>S: on detection, put the same pot back
    else no exact CC value available
        Note over W: keep the configured mode unconfirmed
    end
    Note over W: the read becomes the live patch, and the scheduler is seeded from it
```

Until the probe's first read is in and any attack hold in it is cleared, note messages wait off
the wire. An attack hold found there is cleared on the synth by one 41h dump (`scrub_holds`).

In the app the probe's read becomes the live patch as one undo step, "Edit buffer read at
connect" (`adopt_edit_buffer`, set in `engine_config` in `main.rs`):

- The program slot and the virtual cables are kept, or taken from the handover record as above.
- An edit made while the port opened and the probe read the synth is kept over the synth's
  value, and the next flush sends it.
- A field a policy run wrote, or its stop put back, while the cable was out keeps the live patch's
  value, if the synth still holds what it held as the link went: that is a value the run passed
  through, not a sound. Where the synth holds another, the synth's is taken, and the stop of a run
  still going puts that one back.
- A program change that reached no synth (asked for with none linked, or still waiting for its
  spacing as the port opened again) is dropped, with a line in the log.
- Pots asked for before the connect and still waiting are dropped, and whoever asked is told, unless
  they go over a run's.
- A sound loaded during the connect is kept whole, also where it matches a run's value or what the
  live patch read before it.
- A program picked on the synth with the cable out that has the same name, and the same value in a
  field a run was moving, cannot be told from the one before.
- The [speaker saver](glossary.md#speaker-saver) applies as to any load. A volume it lowers only
  because of what a run going holds goes back when the run stops.

An engine built with `EngineConfig::default()` does not adopt the read. It then only seeds the
scheduler, so only differences go out.

## Program dump and edit buffer lifecycle

The synth has one edit buffer (what sounds now) and stored program slots. SysEx functions, from
`crates/ps3300-midi/src/sysex.rs`:

| Function | Direction | Meaning |
| :--- | :--- | :--- |
| `11h` | to synth | Current (edit buffer) dump request |
| `41h` | both | Current dump: the edit buffer, 640 bytes packed to 732 |
| `1Dh` | to synth | Program dump request for one slot |
| `4Dh` | both | Program dump: one stored slot |
| `23h` | from synth | Load completed (ACK) |
| `24h`, `26h` to `29h` | from synth | Busy, parameter error, no data, timeout, data error |

A program is 640 bytes: a 64-byte PSU-3302 block, then three 192-byte PSU-3301 blocks in the
order RIGHT, CENTER, LEFT. Continuous values are 10-bit, little-endian over two bytes
(`sysex.rs` module doc).

### What the workstation believes the synth holds

There are two copies, kept apart on purpose:

- The **last edit buffer received** (`Engine::edit_buffer_image`): the raw 41h the synth last
  sent. `audition_chord` with `armed` refuses to run without one.
- **`Worker::last_dump`**: the worker's model of what the synth holds now. Seeded from each
  received 41h, then changed by every write. Every dump the worker builds starts from it, with
  the live patch applied (`ProgramImage::with_patch`), so names, unmapped bytes and 10-bit low
  bits survive.

```mermaid
stateDiagram-v2
    [*] --> Unknown
    Unknown --> Known : 41h received
    Unknown --> Known : 41h sent from the live patch on a blank image
    Known --> Known : CC sent, follow_cc writes that field
    Known --> Known : 41h sent, it becomes last_dump
    Known --> Known : 41h received, it replaces last_dump with later edits kept
    Known --> Unknown : program change sent
    Known --> Unknown : raw message with an unknown effect
    Known --> Unknown : port reconnects
```

What changes `last_dump`, from `engine.rs`:

- **Cleared** at every connect (`on_connected`), and by a program change sent or received. The
  synth then loads a stored program, so the worker asks for the edit buffer again: three requests
  at most to a synth that does not answer, `REPLY_TIMEOUT` apart.
- **Set** by an incoming 41h (`incoming`), with the edits sent since its request laid over it
  (`with_edits_since`), and by every dump the worker sends: `Command::CurrentDump`, the
  armed-audition dumps, the fine stream and pot dumps.
- **Changed one field at a time** by each outgoing CC (`follow_cc`), and by an incoming CC, a knob
  turned on the synth.
- **Kept, replaced or cleared** by a raw message (`send_as_given`), by what the message does.

An edit buffer that arrives outside the mode probe also replaces the live patch as one undo step
("Received from PS-3300: {name}"). There are two exceptions: a reply to a request sent before the
latest program change, and a reply that comes more than `REPLY_TIMEOUT` late with a CC or a dump sent
since its request, which would undo that edit. The worker drops the late one and asks again. After a
program change, WRITE and armed auditions wait for the reply to a request sent after it.

A reply in time can also be older than an edit: a CC or a dump that left after its request, in the
same tick for example. It is taken, since a trajectory sends an edit behind every request, and the live
patch and `last_dump` keep the edit. An edit not sent yet when the reply is read (made since the last
flush, queued behind the CC budget, or a pot waiting for a dump) stays in the live patch too, and the
next flush sends it (`unsent_edits`); a program change's reply is a new sound and replaces it. Each CC
sent since the request, and each knob turned on the synth since, is laid over the reply: the synth can
send a knob's CC ahead of a reply it made before the knob moved. A dump
sent since replaced the whole edit buffer, so `last_dump`, which it became, stands in for the reply.
After power-on the synth does not keep a dump; a PULL with a dump right behind it then shows that
dump, and the next PULL shows the synth.

A 41h does not say which request it answers, so it is read as the answer to the oldest one that could
still get a reply. That includes requests the worker stopped waiting for in the last 30 s
(`LATE_REPLY_WAIT`): their replies may still come late, with the previous program's sound. When such
a request is open, the first 41h after a program change is dropped and the worker asks again at once,
at most three times in a row. One reply lost for good so costs each program change in the 30 s after
it one more request, and later ones nothing.

Between a program change and its reply the live patch is still the old program's:

- An edit not sent yet as the program changes is dropped, as it was made on the old program. One made
  after goes to the synth, and is laid over the reply.
- What a policy run writes, and what its stop puts back, stays in the live patch and is not sent while
  the reply is due (`Engine::kept_for_reply`). The reply then shows what the new program stores, and
  that is the sound the run's stop goes back to. A run still going carries on over it. Which fields
  those are is one record (`RunWrites`), noted in the same step as the write (`Engine::write_run`) and
  read by the flush, the reply and the connect.
- A program picked or a knob turned on the synth just before a change sent from here is the older of
  the two, and its message changes nothing.
- While a run plays, the live patch is what sounds, since that is what the synth is sent. The person's
  own sound is kept whole beside it (`ps3300_core::run_mixer`, `SynthEngineState::own_patch`) and
  comes back at the stop. A run writes by one door (`set_run_ccs`), which moves only what sounds.
  Edits, undo, presets, scenes, WRITE and the Sound Lab but for its Find page work on the person's own
  sound, and a run makes no undo step. A/B is refused until the run stops. A dump read during a run
  holds the run's values, so each control the run holds stays the person's; one read as the synth
  connects gives the synth's own value for each volume the run has not sent yet.
- Once the worker stops asking, or with no synth linked, the run's writes go out again.

Each flush takes one copy of the live patch for its CCs and its dump, so an edit made meanwhile waits
whole for the next one.

`crates/ps3300-midi/src/engine/tests/drive.rs` checks these rules together: seeded random steps against
a model synth on a test's clock, each failure cut down to a short list of steps.
`PS3300_DRIVE_SEEDS=100000 cargo test -p ps3300-midi --lib tests::drive` runs more seeds than the suite
does.

Patch edits from the GUI or a tool reach the synth as CCs through the scheduler, not as dumps.
The GUI's SEND button (two clicks) sends the whole live patch as one 41h dump
(`send_program` in `crates/ps3300-app/src/app.rs`).

### Writing a program slot

`write_program_slot` goes through a backup gate (`crates/ps3300-midi/src/backup.rs`) and a
four-step write (`crates/ps3300-midi/src/slot_write.rs`). A session that is not the window's is
refused first, before it takes control or reads the slot, unless the person has turned on **Allow
program writes** (`AudioHub::agent_write_programs`). There is no write without a saved
backup of the same slot.

```mermaid
sequenceDiagram
    participant T as write_program_slot
    participant E as Engine and worker
    participant S as PS-3300
    participant D as Disk
    T->>E: slot, confirm label, live patch as of now
    E->>S: 1Dh program dump request
    S-->>E: 4Dh slot contents
    E->>D: backup saved as .syx
    Note over E: write image is the backup with the live patch applied
    E->>S: 4Dh program dump
    S-->>E: status 2xh, waited up to 2 s
    E->>S: 1Dh read back
    S-->>E: 4Dh slot contents
    Note over E: verified only on a 640-byte match
    E-->>T: report with backup path and verified flag
```

`read_program_slot` sends only the 1Dh request and keeps the 4Dh reply per slot. It changes
neither the live patch nor the edit buffer.

## Pitch writes and the 7-bit grid

Every tool that sets a pitch field writes it through `write_pitch` in `server.rs`. After the
edit, `write_pitch` sends each pitch field the tool set again, at the value the panel now reads:
the 12 TEMPERAMENT pots for TEMPERAMENT, FINE for FINE.

The resend is needed because a fine playback can leave a pot, or a beat servo's trim can leave
FINE, between 7-bit steps. The scheduler records such a field as sent at its 7-bit reading. A
plain write of that reading would then send no CC, and the synth would keep the low bits.

- Under a measured [pot law](glossary.md#pot-law) table the pots leave by a 41h dump instead
  (`write_pitch_by_dump`), and only FINE goes again as a CC.
- A pot edited while a 10-bit value for it waits for its dump goes as edited. The wait is up to a tick,
  or as long as a slot write.
- A stop puts a policy run's pots back by dump too. It counts the pots still waiting for a dump, or in
  one on its way out, as if the synth had them (`Engine::pots_to_come`), so a PANIC in the tick
  between the run's write and its dump leaves the synth in tune. A panel someone else asked pots for
  since stays whole. On the others a pot turned since the run set it stays, and the rest go back.
  The pots' readings go into the live patch at the stop, ahead of the dump, so a trajectory or a sound
  loaded right after it starts from them. The connect probe preserves exact tuning. On a voluntary
  port change or exit, a pending restore goes only to the original port. A physical disconnect
  during the nudge can prevent that restore. A newer program or knob turn takes priority.
  With 256 or more unread messages at close the worker cannot rule out an intervening edit
  and skips the restore.
- A run that starts before another's pots are back takes those to come as the ones from before it. A
  detune that comes after its run's stop writes nothing (`Engine::for_run`).
- A shutdown waits up to 250 ms (`STOP_FLUSH_WAIT`) for the pots a slot write holds, and logs those
  left. Whoever still waits is told they were not sent, and pots asked for later are refused.
- A program change drops the pots that wait, whoever asked, and tells who asked why
  (`read_after_program_change`): they were meant for the program before. Until the new edit buffer is
  read, more are refused.
- Callers: apply_semantic_patch; set_microtuning and play_spectrum (through
  `write_pitch_by_dump`); calibrate_tuning; load_preset and play_factory_gesture (through
  `apply_preset`); run_policy's setup; explore_modulation; and play_midi_file's patch.
- `every_pitch_write_in_a_tool_goes_through_write_pitch` fails on a tool that writes pitch
  another way.

## The 10-bit stream and the CC path

A trajectory with `resolution: "fine"` sends its moving 10-bit fields as a run of 41h dumps. The
CC path leaves those fields alone while the stream owns them (`crates/ps3300-midi/src/fine_stream.rs`).

- The streamed fields, per panel: cutoff, the three resonator bands, FINE and the 12
  TEMPERAMENT pots.
- The rate is 1 to 20 dumps a second, 10 by default. A trajectory that falls back to CCs says
  why in its result's `fine_fallback` field.
- Each dump is the last edit buffer the synth sent, with the live patch applied and the streamed
  fields set at 10 bits, so nothing else in the program moves.

While the stream runs:

- A field it owns is held: the scheduler drops every CC staged for it.
- Every other field is merged: each dump carries the live patch's value, the value the CC path
  sends in the same tick, so a dump never undoes a CC.
- No dump goes out while a slot write runs, since the write would take the dump's status reply
  for its own. For those ticks the owned fields go back to CCs.
- A CC that leaves the worker also sets its field in the stream's base (`FineStream::follow_cc`),
  so a later dump does not put back low bits the CC replaced.

At the edges:

- At the end, the scheduler records each owned field at the 7-bit value of the last dump, so no
  CC repeats that dump at 7 bits.
- After a reconnect, the next dump carries every owned field again, changed or not.
- A tuned MIDI playback's pot move is a dump of its own, and the stream is rebased onto it
  (`FineStream::rebase`).
- At most one 41h dump leaves for pot moves in a 10 ms span. A move due after that waits for the next
  tick's dump, and queued notes wait with it, so no note is struck at the old pitch.

A policy's rules send 7-bit CCs and do not use this stream. The stream sends at most 20 dumps a
second, and a policy runs every 10 ms.

What the 10-bit dumps do on the synth: [10-bit dumps](hardware.md#10-bit-dumps).

## Exporting a trajectory to a MIDI file

`export_gesture` runs a trajectory through the same parts the worker plays it with and writes
what they would send to a Standard MIDI File (`crates/ps3300-mcp/src/export_tools.rs`). The
parts run on a simulated 10 ms clock in `ps3300_midi::timeline`: keyframes glided at 100 Hz,
the speaker saver, the scheduler's dedupe and per-tick budget, and the notes.

The file is format 1 at 960 ticks per quarter:

| Track | Channel | Holds |
| :--- | :--- | :--- |
| 0 | | Conductor: the trajectory's name, the tempo and 4/4 |
| 1 to 3 | 1 to 3 | LEFT, CENTER, RIGHT: each panel's notes and CCs |
| 4 | 1 | MIXER: the mixer CCs |
| 5 | 4 | ALL PANELS: notes that play on every panel |

Timing:

- Each CC sits on the file's grid at or just before the 10 ms tick that sent it, so read back it
  falls in that tick.
- Each note sits at the time the trajectory asked for it, rounded to the nearest millisecond. The
  worker sends a played-back file's note at that millisecond and the trajectory's own at its exact
  time, so at 120 BPM the two lie at most half a millisecond apart, plus up to one step of the
  file's grid early. A test finds the same instants at each of 100 tick phases.
- At one instant, a trajectory sends its notes, then the CCs. A played-back file sends releases
  of keys already sounding, then the CCs, then the new notes.
- The tempo is 20 to 300 BPM, 120 by default. The round-trip test plays the file back through
  `play_midi_file`'s plan at 20, 37, 97, 120 and 300 BPM and checks the CCs land on the same
  ticks.

How to call it: [export_gesture](tools/playing.md#write-a-gesture-to-a-midi-file-export_gesture).

## audition_chord with armed entries

`armed` strikes every panel at once and brings listed panels in later. It uses bit 7 of each
armed panel's EM ATTACK high byte. A key struck while that bit is set stays silent until the bit
is cleared, then comes in at full level. Keys already sounding ignore it
([Attack bit 7 hold](hardware.md#attack-bit-7-hold)).

Constants in `crates/ps3300-midi/src/engine.rs`:

| Constant | Value | Meaning |
| :--- | :--- | :--- |
| `ARM_LEAD_MS` | 300 | Wait between the arming dump and the strike |
| `ARM_ENTRY_LAG_MS` | 80 | A panel comes in this long after its clearing dump leaves, so the clear is sent this much early |
| `ARM_MIN_ENTRY_MS` | 100 | Earliest entry after the strike: the lag plus a 20 ms margin |

Refusals, before anything is sent:

- In `server.rs`: `panel` given together with `armed`; a panel number outside 1 to 3; a panel
  armed twice.
- In `Engine::audition_armed`: no entry; an entry under 100 ms, or at or past the hold.
- Also there: a program change still waiting for its edit buffer; no edit buffer read from the
  synth yet; an attack hold already set in the edit buffer.

The governor is charged for 300 ms plus the hold.

```mermaid
sequenceDiagram
    participant C as MCP client
    participant M as Ps3300McpServer
    participant E as Engine
    participant W as Worker
    participant S as PS-3300

    C->>M: audition_chord with midi_notes, hold_ms, armed
    M->>M: check panels, admit play for 300 ms plus hold
    M->>E: audition_armed
    E->>E: check entries, fold notes, need an edit buffer
    E->>W: ArmedAudition command
    E-->>M: folded notes
    M-->>C: notes, lead_ms 300, armed with clear_sent_ms equal to entry_ms minus 80
    Note over W: t = 0
    W->>W: end any earlier armed audition
    W->>S: 41h dump, last_dump with live patch, bit 7 set on each armed panel
    Note over W: t = 300 ms, the strike
    W->>S: note-ons on every panel
    Note over S: armed panels silent, 68 to 82 dB under open
    loop each armed panel
        Note over W: t = 300 ms + entry_ms - 80 ms
        W->>S: 41h dump with that panel's bit 7 cleared
        Note over S: panel comes in 80 ms later, at entry_ms
    end
    Note over W: t = 300 ms + hold_ms
    W->>S: note-offs
```

The 68 to 82 dB figure is from
[Armed entry](../reference/measured-response.md#armed-entry-timing-and-the-audition_chord-option-2026-12-13).

Details from `engine.rs`:

- The tool returns as soon as the command is queued; the timed steps run on the worker's 10 ms
  tick (`armed_tick`).
- Each clear is scheduled at the strike plus `entry_ms - 80`, capped at the hold. Clears due in
  the same tick go out as one dump (`clear_holds`).
- Every arming and clearing dump is built on `last_dump` with the live patch applied, and becomes
  the new `last_dump`.
- PANIC, or a new armed audition, first clears every hold still set in one dump and drops a
  strike not yet sent (`end_armed`), so no panel is left silent.

## Limits

- **The armed hold is not reliable on every sound.** On some panels the synth ignores the hold.
  On a loaded library preset the edit buffer the synth reports is not the one it keeps. Armed dumps are built on `last_dump`, which is seeded from that report
  ([Open questions](hardware.md#open-questions)).
- **Pitch resends need multi-channel mode.** `write_pitch` sends no resend in single-channel
  mode, where a per-channel CC does not reach its panel. It also skips the resend while a
  trajectory or MIDI file plays, since that playback owns the pitch fields.
- **Headless job results last 10 minutes.** After that the bridge no longer answers `get_job`
  for a `headless-job-` id.
- **A worker panic leaves no handover record.** The window then starts with its own name, cables
  and program slot, and adopts only the sound it reads.
