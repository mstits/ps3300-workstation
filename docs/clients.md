# Connect an MCP client

Start your client with the `ps3300` binary and the argument `--mcp-stdio`. It works with the
window open or closed.

Build first and set up the synth: [Getting started](getting-started.md).

## Let a client open a reference file

1. Put only the files you want to share in a dedicated folder.
2. Open **Settings > Files and assistants > Input folder…**.
3. On macOS, click **Choose folder…**. To type or paste a path, press **Shift-Command-G**
   inside the picker. On other platforms, enter the full path in Settings.
4. Selecting a folder leaves access off. Review the path and choose **Allow input folder**.
   If the path points somewhere else, check the actual destination before choosing
   **Allow resolved folder**.
5. Choose **Remove input access** to stop new requests. To switch folders, remove
   access first, then choose and approve the new folder. Quitting the app also
   removes access. Each launch starts with no folder approved.

The folder and its subfolders are shared with every local MCP client connected to
this app. You can use an ordinary unmarked WAV from this folder as a `replay_voice`
reference with both microphone permissions off. A WAV marked as a microphone
recording still requires **Allow saved takes**, even in the shared folder.

Removing access stops a pending `replay_voice` request from starting, even if you
approve the same folder again. To stop playback that has already started, use
`cancel_job` with the job ID returned by `replay_voice`.

Use full paths to avoid ambiguity. An input folder is separate from the folders used for saving.
To use a different preset library, change **Presets folder** in the window. A client cannot move
or reset that setting.

## Microphone access

The local MCP port can reach the workstation's open microphone and recordings.
Open **Settings > Files and assistants > Microphone access** in the app.
Both permissions start off at launch. Each requires a separate confirmation
and applies to every local client connected to this process.

A program that is not the window follows the live microphone in a voice policy only while
**Microphone access for local assistants** is on, with **Allow recording**. Without it the policy plays from
the keys. A policy that only a voice moves, or that uses **Vocoder**, is refused, and such a run stops when
you withdraw the permission.

- **Allow recording** lets clients save live mic audio with `capture_voice`,
  `capture_last` (including up to the previous minute) and `record_session`.
  A take or a drone on an input that the call names needs it too, unless that
  is the synth's input. A call that names none reads the synth's input, or is
  refused when none is open. It never reads the Mac's own input.
  A client cannot select either input with `set_settings`, nor the output
  **Vocoder** is heard on. Choose them in the window. A client can still
  perform with a saved voice.
- **Allow saved takes** lets clients list and retrieve microphone recordings
  through the takes resource and render them. Older WAVs in the app's
  recordings folder without source information need this permission too.

Assigning **Synth** and **Mic** to the same device and channel makes
that synth input private too. This includes its rewind and the recording
of it saved by `replay_voice`. A live vocoder stem or a loop containing
microphone audio also needs **Allow recording**, even if you omit the mic
track. Starting playback of a saved voice does not change an existing
vocoder's source. A replay with a separate synth channel can still run.

**Clear** drops the loop layers. A new synth-only loop can then be exported
with `looper` → `save`. Session recording includes the loop track, whose
rewind survives Clear. Once that track carries private audio, clients need
**Allow recording** for sessions for the rest of that looper's lifetime.
Restarting the app starts a fresh looper and resets both permissions.

Use the matching **Stop** button to withdraw either grant. Files already
returned to a client stay with that client. The Stage mic track switch
controls your own recordings. It grants neither permission. Call has its
own mute. Check your audio routing before enabling a client. A synth input
can carry speech, and software running under your account may be able
to read files directly.

## Stored programs

Open **Settings > Files and assistants > Stored programs** and choose
**Allow program writes**, then **Confirm program writes**, to let clients
overwrite a stored program with `write_program_slot`. It is off at each
launch and applies to every local client until you choose **Stop program
writes** or quit. A client cannot turn it on. With no window open, the tool
is always refused.

## stdio or HTTP

Use the `ps3300` executable from the same installation as the open window.
The stdio bridge checks the window's version before forwarding a request.
If it reports different builds, point the client at that installation's
`Contents/MacOS/ps3300` and restart the client. A mismatch blocks forwarding
and does not start another MIDI engine. The version in `/health`, MCP
`serverInfo.version` and `get_synth_status_and_patch` identifies the compiled source.

Pick stdio unless your client only speaks HTTP. Either way, while the window is open, a client's
edits reach the window's patch and its knobs move.

| | stdio | HTTP |
| :--- | :--- | :--- |
| How the client connects | It starts `ps3300 --mcp-stdio` | It connects to `http://127.0.0.1:3300/mcp` |
| What must run first | Nothing | The window, or `ps3300 --headless` |
| With the window open | Forwards every request to the window | Talks to the window directly |
| With no window | Starts its own engine and drives the synth | Has nothing to reach |

## Configs

Each config below starts the binary with `--mcp-stdio`. Replace `/ABSOLUTE/PATH/TO` with the
folder you cloned into.

### Claude Desktop

`~/Library/Application Support/Claude/claude_desktop_config.json` on macOS:

```json
{
  "mcpServers": {
    "ps3300": {
      "command": "/ABSOLUTE/PATH/TO/ps3300-workstation/target/release/ps3300",
      "args": ["--mcp-stdio"]
    }
  }
}
```

### Claude Code

`.mcp.json` in the project folder:

```json
{
  "mcpServers": {
    "ps3300": {
      "type": "stdio",
      "command": "/ABSOLUTE/PATH/TO/ps3300-workstation/target/release/ps3300",
      "args": ["--mcp-stdio"]
    }
  }
}
```

Or from the command line:

```bash
claude mcp add ps3300 -- /ABSOLUTE/PATH/TO/ps3300-workstation/target/release/ps3300 --mcp-stdio
```

Over HTTP, with the window or `--headless` running:

```bash
claude mcp add --transport http ps3300 http://127.0.0.1:3300/mcp
```

### Gemini CLI

`~/.gemini/settings.json`:

```json
{
  "mcpServers": {
    "ps3300": {
      "command": "/ABSOLUTE/PATH/TO/ps3300-workstation/target/release/ps3300",
      "args": ["--mcp-stdio"]
    }
  }
}
```

Over HTTP, replace the entry with `{ "httpUrl": "http://127.0.0.1:3300/mcp" }`.

### Codex CLI

`~/.codex/config.toml`:

```toml
[mcp_servers.ps3300]
command = "/ABSOLUTE/PATH/TO/ps3300-workstation/target/release/ps3300"
args = ["--mcp-stdio"]
```

### MCP Inspector

Use it to call a tool by hand and read the raw result:

```bash
npx @modelcontextprotocol/inspector /ABSOLUTE/PATH/TO/ps3300-workstation/target/release/ps3300 --mcp-stdio
```

## Fewer tools: the core profile

Add `--tools core` to list 15 tools instead of every one. They cover control, the status and the patch,
undo, a chord, the stop, jobs, `measure`, `listen` and the presets. The list is in the
[tool index](tools/README.md).

```json
"args": ["--mcp-stdio", "--tools", "core"]
```

`PS3300_TOOLS=core` in the server's environment does the same. `--tools` wins over it.

- A stdio bridge applies its own profile, even when it forwards to a window started with
  another. That holds for its tool calls and its prompts alike.
- An HTTP client gets the profile the window or `--headless` started with.

What a hidden tool's call gets: [The core profile](tools/README.md#the-core-profile).

## What the stdio bridge does

The bridge sends your client's requests to the window when one runs, and runs its own engine
when none does. Only one of them drives the synth at a time.

### With the window open

- Every tool call, resource read, prompt and live patch subscription goes to the window.
- Each call carries an idempotency key. Only a lost connection is retried, with the same key, so
  no call runs twice. A client may send its own key in `_meta["ps3300/idempotency_key"]`.
- A tool call waits up to 35 minutes: the governor's 30 minutes of sound in an hour, plus 5. A
  call that runs out is answered as possibly run in the window. It is not sent again or run here.
- If the window's MIDI worker is down, only the stops and reads go through:
  `stop_trajectory_and_panic`, `cancel_job`, `get_job`, `get_synth_status_and_patch` and
  `release_control`. Every other call is refused with the worker's reason.
- A window that answers `/health` but not the MCP handshake is refused, not replaced. It holds
  the synth.

### With no window

- The first request starts the bridge's own engine, which opens the MIDI port. It also opens the
  synth's audio input, unless `--no-midi` or `--no-audio-hub` is given.
- If another process holds the synth, any call other than a stop or a read waits up to 1 s for
  it. The call is then refused, naming the process that holds the synth.
- The client closing stdin ends the session, and the bridge's engine with it. A session recording
  still running there is stopped first, so its files are closed and its manifest is written. A
  `run_policy` run still going is stopped with PANIC, which puts the sound from before it back.
- A signal (Ctrl-C, a closed terminal, a plain `kill`) sends PANIC and then ends the session the
  same way, recording included. A second signal exits at once: the synth is still released, but a
  recording keeps only what its files hold up to their last second.

### When the window starts or quits

- A window that starts while the bridge's engine holds the synth runs offline at first.
- At the bridge's next request the window takes over, unless the bridge's engine is still running
  a call, a [job](glossary.md#job) or a session recording. Until then that engine keeps
  answering.
- Once the window takes over, the bridge's engine stops, so only one process holds MIDI.
- A job that finished on the bridge's engine keeps its result in the bridge for 10 minutes. Its id
  starts with `headless-job-`, and the bridge answers `get_job` for it.
- If the window quits, the next request finds no window and starts the bridge's own engine.
- If the window is closed and opened again, the bridge connects to the new one. A key your client
  sent to the first window is refused there, since that call may have run already. A stop or a read
  always goes through.

## HTTP

The window and `--headless` serve MCP at `http://127.0.0.1:3300/mcp`, or on the port `--port`
names.

- The server listens on `127.0.0.1` only. A browser page from another origin is
  refused, and so is a request whose Host is not `localhost`, `127.0.0.1` or `[::1]`, on every
  address the server answers, `/health` included.
- There is no password or token, on purpose. Any program on this Mac can connect, including one
  run by another user logged in to it. If you share the Mac, quit the app when you are done.
- `ps3300` runs as you and refuses to start as root, in every mode, so do not use `sudo`. Only
  [the call driver](video-calls.md) needs an administrator, and you run that command yourself.
- Each HTTP session holds [control](glossary.md#control) on its own. One session plays at a time.
- A session that sends nothing for 30 minutes is dropped. The server then answers its id with
  404, and the client needs a new session.
- At most 256 sessions are open at once. A new client past that takes the place of the session that
  has gone longest without a request, whose id is then answered 404. A session with a request or an
  event stream open is never closed for this. If all 256 have one, the new client is refused with
  status 503. The log says which happened.
- It serves MCP protocols 2024-11-05 to 2025-11-25, the ones that open with `initialize` and keep a
  session. A request on 2026-07-28 is refused and the refusal lists the protocols served: it has no
  session, so it could not hold control and the window could not stop what it started. The log
  carries a warning. A client that also knows an older protocol can go on with that one.
- A client that knows only 2026-07-28 connects through `--mcp-stdio`, which serves every protocol
  above and keeps one session with the window for it.
- `/health` answers with the service name, the version, the connection, the MIDI worker's state and
  `window`, an id that is new each time the server starts. The stdio bridge reads it to find the
  window, and to tell a window opened again from the one it knew.

## Logs

Stdout carries only JSON-RPC. Every log line goes to stderr. Set `RUST_LOG=debug` in the server's
environment for more. Where stderr shows up depends on the client.

## Limits

- A client may stop waiting on a long call before the bridge does. Run long takes with
  `start_job` and poll `get_job`.
- A call the bridge gave up on may still have run in the window. Read the status before you send
  it again.
- Each client owns its config file's location, and it can change between client versions.
- HTTP reaches only a server on the same machine.

## Sources

- [Runtime flow](architecture.md#runtime-flow): the bridge, control and the governor.
- [Control and safety](control-and-safety.md): control, jobs and the governor's budget.
