# Getting started

This page takes you from a fresh download of the source to one measured note on the synth.
You can [hear the instrument first](audio/README.md) without building anything.

New to synthesizers? Once the synth is set up, take [the first five minutes](first-five-minutes.md).
Already connected? Go to the [player guide](player-guide.md) or
[record your first WAV](recording-guide.md). The window works without an
MCP client.

## What you need

- A Korg PS-3300 FS, connected over USB. [No synth yet?](#no-synth-yet)
- An audio interface with the synth's output patched into one input. The app looks for
  a Korg microAUDIO by default.
- Rust 1.95 or newer, from [rustup.rs](https://rustup.rs). `rustc --version` shows what you have.
- On a Mac, Apple's command line tools. They hold the compiler and linker that Rust calls. If
  `xcode-select -p` prints no folder, run `xcode-select --install`.
- On Linux, a C compiler, `pkg-config`, which the build uses to find ALSA, and the ALSA headers:
  `libasound2-dev` on Debian and Ubuntu, `alsa-lib-devel` on Fedora.
- For assistant control, [an MCP client](clients.md). You can add one later.

### Systems tried

This is a preview, developed and measured with one PS-3300 FS on one Apple silicon Mac. An Intel Mac and
older versions of macOS have not been tried. Only the optional [Call driver](video-calls.md) is built for
both kinds of Mac, from macOS 11 on. The source
has build steps for Linux, and these pages hold no record of a run with the synth there. It does not
build on Windows yet.

### No synth yet?

You can still build the app and look around. Start it with its MIDI ports closed:

```bash
./target/release/ps3300 --no-midi
```

- [Sketch a sound in Sound Lab](sound-lab.md#one-idea-three-ways), compare ideas and save one as a
  preset.
- Turn the knobs on the front panel and load the presets. They change the drawing and make no
  sound: every sound comes from the synth itself.
- [Hear twelve recordings](audio/README.md) of the instrument.

When you connect a synth later, the window reads the sound the synth has at that moment. Save your
sketch as a preset first, then load it.

## 1. Build

```bash
git clone https://github.com/mstits/ps3300-workstation.git
cd ps3300-workstation
cargo build --locked --release
```

The program you build is named `ps3300`, at `target/release/ps3300`. That is all you need: go on to
[step 2](#2-set-up-the-synth), or read on to make a Mac app.

### Make a Mac app

This makes an app you can open from Finder or the Dock.
For the editor alone, run the bundle command. If you want to carry
the optional Call driver inside the app, run `driver/build.sh` first.
It builds and tests the driver and prints installation instructions.
Building and bundling leave the system audio setup alone.

```bash
scripts/bundle_macos.sh
```

This makes `target/release/PS-3300.app`. Opened
from Finder, the app has no terminal, so it writes its log to
`~/Library/Application Support/ps3300/logs/ps3300.log`. Drag it to the Dock, and run the script
again after each build. Where it is made, the app uses this checkout's `presets` folder. Moved
anywhere else, it uses the presets inside it, copied to
`~/Library/Application Support/ps3300/presets`: [Your own presets](presets.md#your-own-presets).

macOS can ask again for microphone permission when the app's signing
identity changes. For a local signing identity, inspect the script and
create a certificate for this Mac before bundling the app.

```bash
scripts/make_signing_cert.sh
```

`scripts/bundle_macos.sh` then signs the app with it.

To give the app to someone, make an installer: [Development](development.md#the-installer).

The same binary also runs any tool from a shell: [The command line](command-line.md).

## 2. Set up the synth

1. Connect the PS-3300 FS to the computer over USB.
2. [Turn on multi-channel mode](#turn-on-multi-channel-mode), once. The workstation detects the mode
   each time it connects and logs `MIDI mode detected`.
3. Check the Global MIDI channel: power on holding **SHIFT** to open MIDI channel setting mode.
   The workstation assumes channel 1. If yours differs, set it in the window's
   [Settings](#settings), or start it with `--global-channel <N>` for one run.

How detection works: [Connecting to the synth](architecture.md#connecting-to-the-synth).

### Turn on multi-channel mode

Everything that gives each panel its own notes needs [multi-channel mode](glossary.md#midi-mode):
the sentences and sounds you play from the keys, and every call that names one `panel`. In
single-channel mode those are refused. The mode also changes how the synth plays without the
workstation: its own keyboard then plays LEFT alone, and MIDI channels 1, 2 and 3 play one panel
each. Switching the synth off loses a sound that is not stored, so store yours first.

1. Switch the synth off.
2. Hold **PANEL** and switch the synth on.
3. Press **PROG 11**.
4. Press **PROG 16** to save.
5. Restart the workstation so it detects the mode.

PROG 11 switches the setting each time, so the same steps turn it off again.

## 3. Patch the audio

The workstation measures the synth by recording its output.

1. Connect a cable from the synth's main audio output to input 1 of the audio interface.
2. [Open the app](#4-start-the-workstation). The first time, **Set up** is in front. Later, press
   **Settings** and then **Set up**. Beside **Synth audio input** choose the interface and the input
   the cable goes to.
3. Press **Check the sound** in the same row and leave the keys and knobs alone for about ten seconds. The
   app plays three short notes, one on each panel, and says which it heard. It changes nothing.
4. Nothing heard? Look at what it names, in its order. If the synth may be in another input of the
   interface, choose the next channel and press **Check the sound** again.

Each [take](glossary.md#take) records the input chosen there. For one run you can name another with
`--audio-input <NAME>` and `--audio-channel <N>`.

Set the input gain so a held note sits well above the noise and never reaches full scale. A take
that is [too quiet or clipped](#a-take-is-refused-as-too-quiet-or-clipped) is refused.

## 4. Start the workstation

From the folder you built in:

```bash
./target/release/ps3300
```

This opens the window and serves MCP at `http://127.0.0.1:3300/mcp`. If you made a Mac app, open
that instead. Run one copy at a time.

Check that it found the synth:

- The toolbar's connection light is green and the MIDI mode no longer says `not confirmed`.
- Or ask the server: `curl http://127.0.0.1:3300/health`. The answer names the service,
  `ps3300-workstation`, and the connection `state`: `connected`, `disconnected` or
  `single_channel_warning`.

At every connect the workstation sends a Device Inquiry. `get_synth_status_and_patch` returns
the synth's reply under `capabilities`: its identity, firmware bytes and MIDI mode.

### Install or update from a package

If you made an installer, or got one from someone you trust, do this on a Mac.

1. Save your edits and quit PS-3300. Stop any MCP server running from
   the installed app. Open the `.pkg` and keep the workstation and server
   closed until installation finishes. If the installer cannot confirm the
   installed copy is idle, close any tools still using it and try again.
   For ordinary playing, leave **PS-3300 Call audio driver** unchecked.
   To send audio to a call, leave the call first and select the driver under
   **Customize**. Installing it briefly interrupts all Mac audio. Leaving it
   unchecked keeps any existing driver. Use the [private call check](video-calls.md#routing)
   before unmuting.
2. In Finder, press **Shift-Command-G**, enter `/Applications/PS-3300.app`
   and open it. The installer leaves a separate copy in
   `~/Applications/PS-3300 Local/` alone. An old Dock shortcut may still
   open that copy. Run only one copy at a time.
3. Choose **PS-3300 → About PS-3300**. For a numbered package, compare
   the build with the number after the version in its filename. If two
   copies show the same version, check the installed build in Terminal with
   `plutil -extract CFBundleVersion raw -o - /Applications/PS-3300.app/Contents/Info.plist`.

### Run modes

| Command | What runs |
| :--- | :--- |
| `ps3300` | The window, the engine and MCP over HTTP |
| `ps3300 --headless` | The engine and MCP over HTTP, no window. Ctrl-C sends PANIC and exits. |
| `ps3300 --mcp-stdio` | MCP on stdin and stdout, for a client that starts the process |
| `ps3300 --spike <NAME>` | One hardware probe, then exit. See [Development](development.md). |
| `ps3300 --hub-soak <MINUTES>` | Watches the synth's audio input for lost audio, then exits |

## 5. Connect a client

Point your MCP client at the binary with the argument `--mcp-stdio`, or at
`http://127.0.0.1:3300/mcp`. [Connect an MCP client](clients.md) has a config for each client.

## 6. Measure one note

Ask the client:

> Load the Pure Filtered Sine preset and measure middle C.

Or make the two calls yourself. First `load_preset`, which loads a filtered triangle on the left
panel:

```json
{"name": "Pure Filtered Sine"}
```

Then `measure`, which plays C4, records it and reads it:

```json
{"notes": [{"midi": 60}]}
```

The result lists each note under `notes`, with its reading under `measured`:

- `verdict` is `ok` when the note sounded at the expected pitch.
- `cents_off` is how far it sat from that pitch.
- `level_dbfs` is the held level.
- `harmonics_db` gives harmonics 2 to 8 against the fundamental.

Other verdicts are `no_signal`, `too_short` and `wrong_note`. Every field and option:
[Measuring](tools/measuring.md).

The first call that plays takes [control](glossary.md#control) of the synth for your client.

## Settings

The window keeps its settings in `<data dir>/ps3300/settings.json`. At the first launch, with no
file there, the window opens [Set up](gui.md#set-up) by itself, and closing it writes the file; after that
the **Settings** button beside PANIC, or **Cmd+,**, opens the settings. Each change saves as you make it.
**Done** and the window’s close button wait for the last edit to save. If a save fails,
the window stays open. Correct the problem and choose **Retry save**, or choose
**Revert unsaved edits** to return to the last saved values. If the first file could
not be created and you made no edits, **Close without saving** leaves setup for next time.

An assistant reads the settings with `get_settings`
and changes the MIDI port, Global channel, MIDI mode, echo cancelling, Sing chords, Sing pitch, Sing key, Sing meter, Talkbox panels, Chirp's character, Vocoder's character and call output with
`set_settings`. Use the window to choose the presets folder, the audio inputs and where Vocoder and the loop are heard. `list_audio_inputs` names the input devices to choose from, with their levels.

| Setting | When a change applies |
| :--- | :--- |
| MIDI port | now: the workstation reconnects |
| Global channel | now: notes still sounding are released on the old channel first |
| Multi-channel MIDI: read from the synth, on or off | next launch. **Detect again** reconnects and reads it now. |
| Synth audio input and channel | now, with a level meter |
| Microphone and channel | now, with a level meter |
| Echo cancelling: a preset, or amount, longest echo and learning by hand | now, in a running mode too |
| Sing chords: Steady or Quick | now, in a Sing running from the window too |
| Sing pitch: as sung, or corrected to the note | now, in a Sing running from the window too |
| Sing key: no key, a major or minor key, or auto (found from what you sing) | now, in a Sing running from the window too |
| Sing meter: off, or 2, 3, 4 or 6 beats a bar at a tempo; the downbeat sings louder | now, in a Sing running from the window too; off by default |
| Talkbox panels: 1, 2 or 3 panels play the keys you hold (multi-channel synth) | now, in a Talkbox running from the window too |
| Sloppy: on or off, and its amount from 0 to 100%, on the Talkbox panels row | now, in a mode running from the window too |
| Chirp character (`stage_character`): `chirp`, Bright, Low, Bramble, or one `learn_character` made. The factory policy `chirp_voice` performs it too. Set by Stage's CHARACTER or `set_settings`; the Settings window has no row for it | now, in a Chirp running from the window too, with a new phrase. A name with no character is refused; one whose file goes later plays as `chirp` |
| Vocoder and loop output: the one macOS uses, or one you pick, and how late it is heard | now, in a running Vocoder or loop too |
| Call output: on or off, output device, voice mix, level ([video calls](video-calls.md)) | now; off by default |
| Presets folder | Only the window can select or reset this folder. Both the window and assistants use it immediately. |
| Assistant port | next launch |
| Assistant tools: all or core | next launch |
| Disk budget | next launch; `PS3300_DISK_BUDGET_MB` wins when set |
| Save folders | next launch; `PS3300_SAVE_DIRS` wins when set |

The speaker saver is never saved: it is on at every launch. A device that does not open leaves
the input as it was and the window says why; the saved value is tried again at the next launch.
A key in the file this version does not know, or a value out of range, is left out and named in
the log, and the rest loads.

A flag in the table below that stands for a setting wins over it for that run only, and the file
is not changed. With no flag and no file, each setting has the default the table gives.

## Flags and environment variables

Every flag and environment variable the workstation reads is in this table. `--tools` wins over
`PS3300_TOOLS`, which wins over the saved Assistant tools. The last five rows are read only by tests
and drills.

| Flag or variable | Default | What it does |
| :--- | :--- | :--- |
| `--mcp-stdio` | off | Serve MCP on stdin and stdout. Forwards to a window that answers on `--port`, else runs its own engine. |
| `--headless` | off | Run the engine and HTTP MCP with no window. Not with `--mcp-stdio`. |
| `--port <N>` | the saved Assistant port, else `3300` | Port of the HTTP MCP server, `http://127.0.0.1:<N>/mcp`. `--mcp-stdio` looks for the window here. |
| `--tools <PROFILE>` | `PS3300_TOOLS`, else the saved Assistant tools, else `all` | `core` lists the 15 tools of the [core profile](glossary.md#core-profile); `all` lists every tool. |
| `--midi-port <NAME>` | the saved MIDI port, else a port named `PS-3300` or `PS3300` | Use the MIDI port whose name is or contains NAME, case ignored. |
| `--no-midi` | off | Keep this process's MIDI ports closed. The window can still edit patches locally. |
| `--global-channel <1-16>` | the saved Global channel, else `1` | The synth's Global MIDI channel. |
| `--single-channel` | the saved Multi-channel MIDI, else read from the synth | Assume single-channel mode until detection reads the synth. |
| `--presets-dir <DIR>` | the saved Presets folder, else the nearest `presets/` at or above the working folder, else at or above the binary, else an installed app's own copy | The preset library. Saved presets go here. |
| `--audio-input <NAME>` | the saved Synth audio input, else `microAUDIO` | The input the synth is patched into, by name or part of it. The window and `--headless` open it at launch, or [once it is there](control-and-safety.md#when-an-input-is-missing). |
| `--audio-channel <N>` | the saved channel, else `1` | Channel of that input, 1 to 64. |
| `--mic-input <NAME>` | the saved Microphone, else none | A microphone the window and `--headless` also keep open. |
| `--mic-channel <N>` | the saved channel, else `1` | Channel of the microphone, 1 to 64. Needs `--mic-input`. |
| `--no-audio-hub` | off | Skip the synth input and saved microphone at launch. The window and `--headless` still honor `--mic-input`. A client has to name the input it measures on, and needs [Allow recording](clients.md#microphone-access) in the window to open it. |
| `--hub-soak <MINUTES>` | off | Watch the synth input for 1 to 1440 minutes, log its counters each minute, and exit 0 when no audio was lost. Opens no MIDI port. |
| `--spike <NAME>` | off | Run one hardware probe and exit. Refused while anything answers on `--port` or another process holds the synth. |
| `--out <DIR>` | `spike-out` | Where a spike writes its results. Needs `--spike`. |
| `--max-minutes <MINUTES>` | `150` | Time limit for the archaeology probe, 1 to 600. Needs `--spike`. |
| `--only <IDS>` | every item | Run only the archaeology items whose id starts with one of these, comma separated. Needs `--spike`. |
| `--help`, `--version` | | Print the help or the version, then exit. |
| `PS3300_TOOLS` | `all` | The tool profile when `--tools` is not given: `core` or `all`. Blank counts as unset. |
| `PS3300_SAVE_DIRS` | the saved Save folders, else none | More folders a tool may save under by absolute path, separated as in `PATH`. Set, even empty, it wins over the saved folders for that run. |
| `PS3300_DISK_BUDGET_MB` | the saved Disk budget, else `2048` (2 GiB) | What recordings, search logs and slot backups may hold together, in MiB. Wins over the saved budget for that run. |
| `PS3300_SWEEP` | report only | `remove` lets the startup sweep delete the oldest files over the budget. Anything else only logs them. |
| `PS3300_POT_LAW` | the bundled table in a macOS app, or `reference/calibration/pot_law.json` in the checkout containing `target/release/ps3300` | The TEMPERAMENT [pot law](glossary.md#pot-law) table. The built-in curve applies if the file is missing. Set an explicit path if you move the release binary outside the checkout. |
| `PS3300_LOG` | `info` | Log filter for the window. The window ignores a shell's `RUST_LOG` setting. |
| `RUST_LOG` | `info` | Log filter for headless and stdio runs. Command line subcommands default to `warn`. Logs go to stderr. |
| `HOME`, `APPDATA`, `XDG_DATA_HOME` | set by the system | Where the data folder is. See [Where files go](#where-files-go). |
| `PS3300_PROP_CASES`, `PS3300_PROP_SEED` | each test's own | Property tests: cases per property, and the seed (decimal, `0x` hex or `random`). |
| `SPEED_PATHS`, `SPEED_RATES` | every path and rate | The analysis timing harness: which paths and sample rates to time, comma separated. |
| `GESTURE_BAND_TAKES` | unset | Saved takes for an ignored test of gesture band levels. |
| `PS3300_SIGNAL_DRILL_NO_SPIKE_LISTENER`, `PS3300_SIGNAL_DRILL_WAIT_MS` | unset | Process tests of the hidden `signal-drill` spike. |
| `PS3300_TEST_HOLD_MIDI_LOCK`, `PS3300_TEST_ENGINE_MIDI_LOCK`, `PS3300_TEST_HOLD_MIDI_PORT`, `PS3300_TEST_HOTPLUG_PORT`, `PS3300_APP_TEST_HOLD_MIDI_LOCK` | unset | Set by a test in a child process it starts. Leave them unset. |

Every serving mode runs the startup sweep before it serves. What the sweep keeps, and the save
rules: [Control and safety](control-and-safety.md).

## Where files go

The workstation keeps its files in `<data dir>/ps3300/`. Other pages write paths that way.

| System | `<data dir>` |
| :--- | :--- |
| macOS | `~/Library/Application Support` |
| Linux and others | `$XDG_DATA_HOME` when it is an absolute path, else `~/.local/share` |

Inside `<data dir>/ps3300/`:

| Path | What it holds |
| :--- | :--- |
| `recordings/` | WAV takes from `save_wav`, `capture_last` and `capture_voice`, and a take's [send log](tools/measuring.md#what-was-sent-and-when-send_log), `<name>_sends.json` |
| `recordings/sessions/<name>/` | A `record_session` recording and its manifest |
| `search/` | `search_patch` trial logs |
| `backups/` | Program slot backups, `<slot>-<unix ms>.syx`, saved before a slot is overwritten |
| `profiles/` | One [unit profile](glossary.md#unit-profile) per synth, and its drift log |
| `exports/` | MIDI files from `export_gesture` |
| `atlas/` | The [atlas](glossary.md#atlas): `rate_sound` ratings and `explore_region` points |
| `characters/` | One file per character `learn_character` made: [Learn a character from recordings](tools/voice-and-stage.md#learn-a-character-from-recordings) |
| `phrases/` | Phrases to play from the keys, `<name>.phrase.json`: [Planned speech](planned-speech.md#play-a-phrase-from-the-keys) |
| `expressions/` | Movements taken from a sound, `<name>.expression.json`: [Play a movement](tools/voice-and-stage.md#play-a-movement) |
| `performances/` | What you kept to open again, `<name>.performance.json`, and the MIDI file and the text file of settings you exported with it: [Performances](tools/voice-and-stage.md#performances) |
| `voice_profiles/` | What the app learned of your voice at each microphone input, and no sound: [It learns your voice as you use it](tools/voice-and-stage.md#it-learns-your-voice-as-you-use-it) |
| `midi.lock` | The lock that lets one process drive the synth at a time |
| `settings.json` | The window's [Settings](#settings) |

Presets you save go to the preset library (`--presets-dir`), not here. The rules a save path
must pass are in [Control and safety](control-and-safety.md#files-and-folders).

## Troubleshooting

Each heading is what you see. The text under it gives the cause and the fix.

### The synth is not found

The connection light is amber. The on-screen keys stay silent. A measurement
that needs to play notes fails with `the synth is not connected`.

If you started with `--no-midi`, restart without that flag. Otherwise, check the USB connection.

1. Run `cargo run -p ps3300-midi --example list_ports`. It lists every MIDI port and marks the
   ones the workstation would use.
2. If the synth is not listed, the computer does not see it. Check the USB cable and that the
   synth is on.
3. If it is listed under another name, pick it in the toolbar or start with
   `--midi-port <NAME>`.

The workstation scans for ports every 2 s, so a synth switched on later is found without a
restart.

### Another process holds the synth

The window's title reads `offline: the synth is held by` and names the process. Only one process
drives the synth. Quit the other one: another window, a `--headless` run, or a client's
`--mcp-stdio`. This one takes the synth once the other lets go.

### MCP is off

The window's title reads `MCP off` and gives the reason. Port 3300 is taken, by another
workstation or by something else. The window then runs without its HTTP server. Quit the other
one, or start this one with `--port <N>` and point clients at that port.

### The port is open but MIDI mode stays unverified

Open **Settings** and look under **Multi-channel MIDI**. The USB port can open even
when the instrument has sent nothing back. Sound arriving at an audio input is a
separate check.

- **Output only** means the app could not open the matching MIDI input. Check that
  the PS-3300's **SOUND** output and **KBD/KNOB** input are both available. The
  **MIDI OUT** and **MIDI IN** pair serves the DIN sockets.
- **No identity or edit buffer reply** means the app could not confirm the instrument
  or its settings. Leave the synth on, reseat its USB data cable and try a direct
  connection without the hub. If the port vanishes, wait for it to reappear.
- **PS-3300 reported Global channel** gives the channel at the last inquiry. If
  it differs, check the instrument and select the matching **Global channel**.
  The app does not change channels automatically.
- **PS-3300 identified** means an identity reply arrived. If the edit buffer still
  does not arrive, check that the instrument is ready to play and the channel matches.

Before retrying, save edits you want to keep and release the keys. **Detect again**
stops notes, reopens the current port selection (including Auto) and reads the
current sound. A temporary toolbar selection stays in effect. Your saved port
preference is unchanged. If you reconnect a cable between scans, the port name
may never disappear. Use **Detect again** and wait for fresh confirmation before
testing speech or editing individual panels.

### Knobs do nothing, but presets load

The synth may be in the other [MIDI mode](glossary.md#midi-mode). It ignores panel edits sent in the
other mode's form. Preset loads use SysEx, which works in both modes.

Look at the MIDI mode label in the toolbar. If it says `not confirmed`, follow the
checks above. A flashing red light with `Multi-channel MIDI setting does not match`
means the workstation saw messages in the other mode's form after connecting.
Save your edits, release the keys and choose **Detect again** in **Settings**.

### A take is refused as too quiet or clipped

The error starts with `preflight:` and ends with `Nothing was measured.` It names the input and
says which way to turn the gain.

1. Too quiet: turn up the input gain for that input. Check the cable and the panel's mixer
   volume.
2. Clipped: turn the input gain down, or the panel's mixer volume.
3. Still refused: check that the take records the synth's input. Press **Check the sound** in
   **Settings**, **Set up**. If it hears nothing, choose another input or channel under
   **Synth audio input** and check again.

If you have the source, `cargo run -p ps3300-audio --example input_levels microAUDIO` prints the
level of each channel, up to 8, while you hold a key. Name your interface in place of `microAUDIO`.

`the recorder on <device> is not writing` means the input delivered too little audio before the
first note. Check that the device is connected and delivering sound.

The levels each check uses are in [Refused takes](control-and-safety.md#refused-takes).

### I drew a cable and nothing changed

Open **Show cords**. The colored lines are a plan. Plug a physical
cord between the listed jacks on the PS-3300. Only then tick
**I plugged it in**. USB cannot connect or detect those jacks.

For pitch or cutoff, check that the destination modulation is on
and its EXT amount is above zero. **Cords** in the toolbar only
changes the drawing's opacity. If you want movement without a cord,
try the [built-in modulation paths](gui.md#patch-bay).

### The keys seem dead

You play the synth's own keyboard in [Stage Mode](gui.md#stage-mode) and the mode does not answer,
or you hear nothing. Look at the [keys' row](gui.md#keys-on-stage) at the left first: the notes you hold
stand there in orange once the presses reach the app.

The notes are there, and the sound is plain or missing:

1. The page reads `STOPPED`, or shows the patch's name in place of the mode's once you have pressed
   DISMISS, and the words with it say why. A trajectory or a MIDI file that starts stops the running mode, because it rewrites the
   sound every tick. The keys then play the patch as it stands. The words name what started: they
   begin `Weird stopped: the policy stopped: trajectory`, then its name.
   In the window, **Macros > Play Cluster to Chord** and a preset that carries a trajectory start one, and the
   log says which in a line that begins `window started trajectory`. Pick the mode again.
2. The line under them reads `it waits for your voice`. An assistant runs a policy of its own whose
   volumes only a voice opens. Pick a mode in Stage Mode: every one of them sounds from the keys alone.
3. The line reads `CHECK SYNTH AUDIO INPUT AND CABLE`. The panels are open but the
   selected audio input is quiet. Check the synth input device and channel in **Settings**.
   Trace the audio cable from the synth to that channel on your interface. Keep the
   listening level low while checking the connection. Then try one key again.

The line does not change when you press a key, so the press did not reach the app:

1. The log has a line that begins `no MIDI input goes with the output`. A port picked by name
   with no input beside it sends to the synth, and no key or knob move comes back. Pick
   **Auto (PS-3300)** in the toolbar.
2. A key held through PANIC, a port change or a reconnect reads as let go until you press it
   again. The log names the keys, in a line that says they `are forgotten` and why, and so does
   `keyboard_notes_seen.forgotten` in `get_synth_status_and_patch`.

### A call says the person at the workstation took control

Using the window ends a client's [control](glossary.md#control). The client's next call is
refused once with this message. Nothing was played or changed. Call `acquire_control` to take
control back.

## Limits

- Measuring needs the synth connected and its output in an audio input. Offline, tools that play
  notes and measure them refuse.
- One process drives the synth at a time. A second one stays offline until the first releases MIDI.
- Detection needs the synth to answer edit-buffer requests on the Global channel. With no answer,
  the workstation keeps the mode its flags give.
- The default pot law table is the copy inside the macOS app or, for a plain binary, the one in the
  source tree it was built from. With neither, the workstation plans with the built-in curve. The
  startup log says which.

### Which input a measurement records

- With no `input_device`, the open **Synth audio input**, on the channel chosen for it in Settings
  or by `--audio-channel`. With none open the call is refused, and nothing is opened in its place.
- With `input_device`, that input. A device named with no `input_channel` is read on the synth's
  channel when the synth is on that device, else on channel 1.
- Another channel of the synth's interface needs `input_device` too: it can carry a microphone.
- A client needs [Allow recording](clients.md#microphone-access) before the workstation opens
  a separate input or records a microphone or a channel shared with it.

## Sources

- [MIDI modes](hardware.md#midi-modes): what each mode accepts.
- [Connecting to the synth](architecture.md#connecting-to-the-synth): the mode probe.
- [Control and safety](control-and-safety.md): control, the governor, save rules and the disk
  budget.
