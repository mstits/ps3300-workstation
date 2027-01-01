# The command line

Everything an MCP client can do, you can do from a shell: `ps3300 call <tool>` runs any tool and
prints its answer as JSON. Short forms cover the everyday ones: `ps3300 panic`, `ps3300 status`,
`ps3300 load <preset>`, `ps3300 play <notes>`.

The examples assume `ps3300` is on your PATH. After `cargo build --release` it is
`target/release/ps3300`.

## Where a call goes

When the window is open, a call goes to it: the window owns the synth, and you see the change
there. With no window, the call starts the engine inside the command for as long as the call
runs, the way `--mcp-stdio` does, and stops it before the command ends.

Some tools answer as soon as the sound starts, such as `play`, `audition_chord`,
`play_trajectory`, `play_midi_file`, `play_spectrum` and `play_factory_gesture`. With the window
open, the window schedules MIDI and the command returns at once. With no window, the command
schedules MIDI itself, prints the answer and waits for the final release. Sound requires a
connected PS-3300. The command reports the remaining time on stderr. A window you open
meanwhile takes the synth once the command has ended.

Options such as `--port`, `--no-midi` and `--presets-dir` go before the subcommand:

```bash
ps3300 --no-midi status
```

`--no-midi` keeps the command's own MIDI ports closed. A call forwarded to a running
window uses that window's MIDI connection. `--port` selects the window's port (default 3300).
`--mcp-stdio` and `--headless` start modes of their own and are refused with a subcommand.

## Subcommands

| Command | What it does | Example |
|---|---|---|
| `call <tool> [json]` | Runs one tool with its arguments as a JSON object | `ps3300 call apply_semantic_patch '{"patch_name": "Darker", "patch": {"panel_1": {"cutoff": 0.3}}}'` |
| `call <tool> -` | Reads the arguments from stdin | `echo '{"name": "Pure Filtered Sine"}' \| ps3300 call load_preset -` |
| `call <tool> @file` | Reads the arguments from a file | `ps3300 call play_trajectory @sweep.json` |
| `call <tool> ... --wait` | Follows a job the window runs to its end (see Jobs) | `ps3300 call run_policy @policy.json --wait` |
| `tools` | Lists every tool with the first sentence of its description | `ps3300 tools` |
| `read <uri>` | Reads one resource | `ps3300 read ps3300://live/patch` |

The arguments are the ones the tool takes from any MCP client: the [tool index](tools/README.md) lists
each tool, and `ps3300 tools` names them.

## Short forms

Each is a fixed call to one tool.

| Command | The call it makes | Example |
|---|---|---|
| `panic` | `stop_trajectory_and_panic`: all notes off, and any trajectory or MIDI file stopped | `ps3300 panic` |
| `status` | `get_synth_status_and_patch`: the synth's state and the live patch | `ps3300 status` |
| `load <preset>` | `load_preset` with the name; quotes are not needed | `ps3300 load Pure Filtered Sine` |
| `play <notes>` | `audition_chord`: the notes together for 2 s, then their release; MIDI numbers or names, C4 being middle C (60) | `ps3300 play C4 E4 G4` |
| `undo [n]` | `undo_or_redo`: the last edit, or the last n, 1 to 20 | `ps3300 undo 3` |
| `jobs` | `get_job` with no id: each job running, and each that ended in the last 10 minutes | `ps3300 jobs` |
| `job <id>` | `get_job` for one job | `ps3300 job job-3` |
| `job <id> --cancel` | `cancel_job`: stops it through PANIC, or [lets a policy's run end itself](control-and-safety.md#jobs) | `ps3300 job job-3 --cancel` |

Note names take any number of `#` or `b`: `F#3`, `Bb4`.

## What it prints

The answer goes to stdout as JSON: indented when you read it in a terminal, one line when it goes
into a pipe or a file, so `ps3300 status | jq .connection` works. A resource written as text,
such as the acoustic guide, prints as text.

Everything else goes to stderr: refusals, errors, notes about jobs, and the log. The log shows
warnings only; `RUST_LOG=info ps3300 status` shows more.

## Exit codes

| Code | Meaning |
|---|---|
| 0 | The tool answered, and a job the call followed ended done |
| 1 | The tool refused or failed, a job the call followed ended another way, or no answer came. The reason is on stderr |
| 2 | The command itself was wrong: a tool no one serves, arguments that are not a JSON object, a file that cannot be read, or a subcommand given with a mode of its own. Nothing was sent |
| 128 + n | A signal stopped it: 130 for Ctrl-C (SIGINT), 143 for SIGTERM, 129 for SIGHUP |

## Jobs

Some tools start a job and answer at once with its id: `start_job`, `search_patch`, `search_chain`,
`run_swarm`, `verify_cords`, `hold_beating_drone`, `explore_region`, `run_policy`, `replay_voice`
and `replay_session`.

- When the window runs the job, the call prints that first answer and returns. The job goes on in
  the window: `ps3300 job <id>` reads it and `ps3300 job <id> --cancel` stops it. With `--wait`,
  the call asks after the job every quarter second until it ends and prints how it ended.
  Each command is a session of its own, and [only the one that started a job](control-and-safety.md#jobs)
  reads where its files are. Use `--wait` when you need their paths.
- With no window, the job runs inside the command and would end with it, so the call always waits
  for the job's end and prints it, as with `--wait`.

A job that ends any way other than done exits with 1.

## Ctrl-C

Ctrl-C (or SIGTERM, or SIGHUP) stops the call cleanly, whether it is waiting for an answer, a
job or a performance scheduled by the command:

1. The job the call follows, or else a job running inside the command, gets `cancel_job`.
2. The synth gets PANIC: all notes off.
3. The command closes, stopping the engine it started, and exits with 128 plus the signal's
   number: 130 for Ctrl-C.

Both go to wherever the call went, the window or the engine inside the command. Each step waits
at most 10 s for its answer, and stderr says how each went. A second Ctrl-C while that runs ends
the command at once, after sending PANIC from every engine inside it.

Ctrl-C does not stop a job the window started for the call when its id had not yet come back.
The PANIC still stops its notes, and `ps3300 jobs` shows it.

## The app bundle on macOS

`scripts/bundle_macos.sh` makes `PS-3300.app`, so the window opens from Finder or the Dock without
a terminal. See [Getting started](getting-started.md#1-build). `scripts/package_macos.sh` puts it in an
installer: [Development](development.md#the-installer). An installed app's command line is
`/Applications/PS-3300.app/Contents/MacOS/ps3300`.
