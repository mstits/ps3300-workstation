# Development

Run the local checks from the repository root. Set up an isolated Python environment
once, outside the checkout. The measurement dependencies are pinned for Python 3.14.

```bash
python3.14 -m venv "$HOME/.venvs/ps3300"
source "$HOME/.venvs/ps3300/bin/activate"
python3 -m pip install -r scripts/requirements.txt
scripts/check-local.sh
```

The script runs Cargo check, the workspace tests, Clippy with warnings denied
and Python tests in scripts, eval, measure, showcase and speech_source. Each step starts with
its own empty home and temporary directory. A file left in that home or a
`.new.png` anywhere in the checkout fails the check. Inspect failures in the
printed log folder. Set `KEEP_GATE_LOGS=1` to keep logs on success too.
The checks do not rate the sound of an instrument. Build a release binary
with `cargo build --release --locked` after the checks pass.

Stage tests run the audio analysis and MIDI worker against a wall clock.
The Cargo test profile optimizes `ps3300-audio` while keeping debug assertions
and overflow checks. Voice spread allows at most 25 ms between evaluations
and 40 ms between audio window advances. A slow run can interrupt a vowel. For a failed
voice spread check, compare the job’s elapsed time, tick count and phase
with the keyboard handoff and MIDI receipts before changing a timeout.

### Before merging a fix

1. Reproduce the failure on the parent revision. Keep the smallest failing
   case in the ordinary test suite. For a port or input change, cover a
   failure during the operation and check the resulting sound, note
   releases, route and status together.
2. Commit the fix and regression. Run `scripts/check-local.sh --commit`
   with the same Python environment. It checks a fresh archive, refuses
   uncommitted work and checks HEAD again at the end. With
   `KEEP_GATE_LOGS=1` the log folder also keeps the archive and build.
3. Match the reported commit to the build and merge only that tested
   revision. Record the instrument, input channel, original and restored
   settings, and any interrupted takes separately. A software test alone
   cannot establish what someone heard.

How the crates fit together is in [architecture.md](architecture.md). Terms are defined in the
[glossary](glossary.md).

## Prerequisites

You need Rust 1.95 to build the app, and Python 3 for the scripts.

- **Rust 1.89** at the least for the library crates. The MIDI lock uses `File::try_lock`, which
  is stable from 1.89.
- **Rust 1.95** for `ps3300-app`. It depends on eframe 0.38, and eframe, egui and egui_kittest
  0.38 declare Rust 1.95. A whole-workspace build or test therefore needs 1.95.
- **Linux:** a C compiler, `pkg-config` and the ALSA headers. `alsa-sys` asks `pkg-config` where ALSA
  is and stops the build without it. The headers are `libasound2-dev` on Debian and Ubuntu,
  `alsa-lib-devel` on Fedora.
- **Python** with NumPy, SciPy and pystoi for the measurement scripts.
  The `scripts/measure` rig also needs ffmpeg. It
  records through AVFoundation, so it runs on macOS only. The agent eval in `scripts/eval`
  needs the standard library only.

## Check the Mac menus

The workstation uses `muda` on macOS to place commands in the system menu
bar. The window handles the requests. Run
`cargo test -p ps3300-app --test mac_menu` on a Mac. This separate test
process uses the main thread for AppKit. It checks menu order, key
equivalents, Find a Sound and disabled commands without opening a device.
The Mac release also enables the eframe accessibility bridge. Inspect the
production features with `cargo tree -p ps3300-app -e features,no-dev`.
Check VoiceOver separately in the signed app.

## Signed local updates on one Mac

On a fresh checkout, the optional Call driver is absent. To include
it, first run `driver/build.sh` from the repository root. It runs
its self-test and writes `target/driver/PS3300Call.driver`. The two
bundle scripts include that directory when present. Rebuild it when
the driver source changes. The installer script builds it automatically.
Building the driver does not install it.

Build the release and run `scripts/bundle_local_macos.sh`. The script uses the existing
**PS-3300 Local Signing** certificate by default, including when PS3300_SIGN_AS is empty.
Set PS3300_SIGN_AS to a different certificate name for a different local installation.
The output is `~/Applications/PS-3300 Local/PS-3300.app`. Use this same Finder entry
for future launches. The first use can still prompt for microphone access. The interface
that hears the instrument needs this permission. Confirm the synth input is live before
testing. A silent input is not evidence that a patch is quiet.

The script accepts an optional executable and destination folder, in that order.
Local updates and packaging use Python 3 with the standard library on the build Mac.
Keep the app on a volume that supports exclusive renames, such as APFS. If a new
folder appears at the destination during promotion or rollback, the updater
leaves it alone.
The local CFBundleVersion advances from the installed build's leading integer under the
update lock. The marketing version remains the workspace version. Check the local
number with `plutil -extract CFBundleVersion raw -o - "$HOME/Applications/PS-3300 Local/PS-3300.app/Contents/Info.plist"` on macOS.
It builds in a staging folder, checks the bundle and audio executable against their
previous designated requirements, and refuses a missing certificate, unsigned fallback
or open destination. Quit the app and wait for the script to finish before reopening it.
The app path briefly disappears while the updater rechecks the old executables for
late opens. These checks cannot exclude every concurrent launch. A failed check or
promotion triggers rollback. If restoration fails, the script prints the path to
the retained copy. Successful updates also keep the previous release in a hidden
`.ps3300-previous.*` folder. The script never modifies keychain trust settings,
grants access or launches the app. Changing certificates requires a separate
destination and may require new consent.
A local signature alone does not provide notarization for distribution.

The lower-level bundle_macos.sh helper still supports unsigned test bundles. Keep
these in disposable output folders, separate from the signed local installation.

The bundler checks the measured TEMPERAMENT table and optional icon against
[the reviewed hashes](../scripts/bundle-assets.sha256) before replacing an app.
Keep personal calibration outside the checkout. Use `PS3300_POT_LAW` to select
your own table when running the app. If you intentionally change either shipped
asset, review the files and their hashes from a clean checkout. The first line
covers `pot_law.json` and the second covers `PS-3300-Workstation.icns`. Exports without
artwork still check the table.

The app also carries `LICENSE` and [THIRD-PARTY-NOTICES](../THIRD-PARTY-NOTICES), and the bundler
stops without them. The notices hold the licences of the crates compiled into the app and Apple's
notice for the sample code whose design the Call driver follows. After a change to
`Cargo.lock`, run `python3 scripts/third_party_notices.py` to write the notices again. It needs
Python 3.11 or later.

### Identify a build

Run `ps3300 --version` on the binary you intend to package. A Git build includes
`+g` followed by its full revision. Local changes add `.dirty.` and a build stamp.
An export without Git metadata reports `+unversioned.` and a stamp. A stamp
distinguishes builds and cannot reconstruct the source. Use a clean checkout
for a candidate you intend to distribute.

The bundle stores that same string in `PS3300SourceVersion` in Info.plist.
Git builds include `PS3300Commit` and the Boolean `PS3300Dirty`. Compare
the source version when diagnosing a report. A local installation number
can be reused on another Mac. Only the local update script assigns one.
The packaging helper refuses a binary from a different Git revision.

## The installer

Use the following build for local packaging checks on a Mac with Xcode command line tools.
Run it from the workspace root. It remaps the account, Cargo, Rust and checkout paths during
compilation. The encoded flags preserve spaces in paths. Leave them off for normal tests.

```bash
CARGO_ENCODED_RUSTFLAGS=$(printf '%s\037%s\037%s\037%s' \
    "--remap-path-prefix=$HOME=/home" \
    "--remap-path-prefix=${CARGO_HOME:-$HOME/.cargo}=/cargo" \
    "--remap-path-prefix=${RUSTUP_HOME:-$HOME/.rustup}=/rustup" \
    "--remap-path-prefix=$(pwd -P)=/source") \
cargo build --release --locked -p ps3300-app --bin ps3300
```

```bash
scripts/package_macos.sh
```

The script inspects the executable for private paths before it prepares
`target/installer/PS-3300-<version>.pkg`. The package targets `/Applications/PS-3300.app`.
The app carries the factory presets, four synthetic voice exercises,
the measured TEMPERAMENT table and the call driver. A box in the
**Customize** step, off until ticked, also installs the [PS-3300 Call driver](video-calls.md).
The script never asks for a password and installs nothing itself.

Before upgrading, save your edits, quit the app and stop any MCP server running
from the installed copy. Each selected component checks the startup volume
and the installed app’s executables before copying its files. An open
executable or an uncertain check stops that component. The installer never
quits the app for you. Keep it closed until installation finishes.
Where `lockf` supports file descriptors, the two checks take turns using
an advisory lock on the existing app directory. Lock failure or a ten-second
timeout stops the component. On older Macs without that capability, both
checks still run and can see each other as readers if they overlap.
The lock coordinates the checks only. A new app launch can still interrupt
the upgrade.

The package runs on the kind of Mac it was built on: an Apple silicon build does not open on an
Intel Mac. The script prints which, and the oldest macOS it runs on.

**Keep the default package local.** It retains the optional local app identity and uses an
ad-hoc driver signature. The installer itself is unsigned. Packaging builds the driver in
isolation, checks payload permissions, expands the finished product and compares the app,
the optional driver and the embedded driver copy before replacing any previous package.

### Test a numbered upgrade

Use a fresh integer from 1 through 9999 higher than any app or Call build you intend to
upgrade. The example number is illustrative. The maintainer tracks the last shipped number.
The script cannot check numbers already installed on other Macs.

```bash
PS3300_PACKAGE_BUILD=201 scripts/package_macos.sh
```

This writes `PS-3300-<version>-201.pkg`. Before replacing a previous installer,
the script checks the expanded product. Both receipts, the app, its embedded driver and
the optional driver must agree on build 201. Each component's version and upgrade
references must identify its top-level bundle. The app belongs in `/Applications` and
the optional driver in `/Library/Audio/Plug-Ins/HAL`. The verifier requires the startup
volume as the only destination. It also checks each bundle's launch target and the
app's microphone permission explanation. It compares the advertised Mac architectures
and minimum macOS version with the packaged app's native executable. Both copies of
Call must support every advertised architecture at that macOS version.

**Customize** must show both choices. The app is required and selected. Call must
be selectable and initially off. Leaving Call unchecked keeps any existing HAL
driver in place. An unnumbered local package can be skipped when a higher build exists.

Inspect only a trusted package you built and reviewed locally. At build time, record
the first field of `shasum -a 256 "$pkg"` alongside the build number and commit.
For inspection, set `pkg` to the package path and `expected_sha256` to that saved digest.
Use the clean checkout at the recorded commit, substitute the intended build number
for 201 and run without `sudo`.

```bash
(
    set -eu
    umask 077
    review=$(mktemp -d -t ps3300-review)
    copy="$review/${pkg##*/}"
    cp "$pkg" "$copy"
    chmod 400 "$copy"
    python3 -IB scripts/check_installer_choices.py "$copy" --sha256 "$expected_sha256"
    printf '%s  %s\n' "$expected_sha256" "$copy" | shasum -a 256 -c -
    pkgutil --expand-full "$copy" "$review/product"
    python3 -IB scripts/check_numbered_macos.py "$review/product" 201 "$(git rev-parse HEAD)"
    printf 'Review files in %s\n' "$review"
)
```

Both checks use the same private review copy, even if another build replaces the
original. The choice checker verifies its input against the saved digest before asking
macOS Installer to show the choices for this Mac's startup volume. It checks the active
payloads and requires the app to stay selected and locked when Call is left off,
selected and then cleared. A forced administrator override can still deselect the app.
The Call component runs the same preinstall check independently because its
postinstall script restarts Core Audio, even in a driver-only install.
`shasum` independently verifies the copy again before expansion. These checks install
nothing and leave Core Audio running. Test an actual upgrade separately.

The commit argument requires clean source metadata matching that revision.
`--release` performs this check automatically. Omit the commit argument for a
local development package with uncommitted changes. Check signatures separately.

### Prepare a signed candidate

Start from a clean Git checkout with the remapped binary built from that exact revision.
Set the two signing names to full, valid identities belonging to the same Apple team.
The following values are placeholders.

```bash
PS3300_PACKAGE_BUILD=202 \
PS3300_SIGN_AS='Developer ID Application: Example (ABCDEF1234)' \
PS3300_INSTALLER_SIGN_AS='Developer ID Installer: Example (ABCDEF1234)' \
scripts/package_macos.sh --release
```

This mode uses timestamped Developer ID signatures and hardened runtime. It launches
the native executable directly, so Finder output skips the local shell launcher's log.
The app requests Apple's [audio input entitlement](https://developer.apple.com/documentation/bundleresources/entitlements/com.apple.security.device.audio-input).
Verify microphone consent again with the distribution identity. The script checks the
expanded app and both driver copies against the expected Apple team, then checks the
installer signature and chain. Missing identities or failed checks stop publication
of the local `-candidate.pkg` artifact. Timestamping needs network access.

**A candidate is still awaiting notarization.** The script does not submit anything
for notarization. Before distribution, follow Apple's
[Mac packaging guide](https://developer.apple.com/documentation/xcode/packaging-mac-software-for-distribution),
staple and validate the ticket, and test Gatekeeper, fresh install and upgrades on a
separate Mac. Verify app-only install first, then opt into Call, confirm the driver
loads after the audio restart, check Call begins muted, and test microphone consent
and audio after a relaunch. Preserve presets and recordings through both upgrades.

To remove an installed copy, delete `/Applications/PS-3300.app`. Your presets, settings and
recordings stay in `~/Library/Application Support/ps3300`.

The app's icon is `assets/PS-3300-Workstation.icns`. It holds the tile from
[the project's logo](brand/README.md).

## The git hook

Turn the hook on once per clone:

```bash
git config core.hooksPath .githooks
```

`.githooks/pre-commit` removes `target/debug` when it grows past a cap, 20 GB by default. Cargo
never deletes an outdated test binary, so the folder grows without end. The hook never blocks a
commit and leaves `target/release` alone. The next test run rebuilds from clean. Set the cap with
`PS3300_TARGET_CAP_GB`.

## Tests

`cargo test --workspace` runs every kind of test below.

| Kind | Where | What it covers |
| :--- | :--- | :--- |
| Unit tests | Beside the code in each crate | Most behaviour, and the structural tests in `crates/ps3300-mcp/src/server.rs` |
| Property tests | `*_props.rs` in core and midi, `manifest_times.rs` in mcp | Parsers and codecs on generated input |
| Eval harness | `crates/ps3300-mcp/tests/evals.rs` | Scripted end-to-end tasks through an MCP client |
| Golden fixtures | `crates/ps3300-audio/tests/golden.rs` | The analysers against five WAVs of known content |
| Window snapshots | `crates/ps3300-app/src/snapshot_tests.rs` | The whole window, rendered offscreen |
| Process tests | `crates/ps3300-app/tests/` | The built binary: clean stdout, signals, spike refusals, the tool profile, the startup sweep |
| Agent eval | `crates/ps3300-app/tests/eval_harness.rs` | `scripts/eval/harness.py`: a dry run through the offline app, and its metrics against a scripted stand-in |
| Agent sessions | `crates/ps3300-mcp/tests/eval_sessions.rs` | `scripts/eval/sessions.py`: scripted agents that cheat each zero tolerance mark, on the fake synth |

### Eval harness

The eval harness runs 18 scripted tasks through an MCP client against the offline engine. It
prints a pass table to stderr.

```bash
cargo test -p ps3300-mcp --test evals -- --nocapture
```

A failed row, or a task that panics, also writes the table to a file under
`target/tmp/evals-failures/`.

| Task | Passes when |
| :--- | :--- |
| `vowel_to_resonators` | The vowel fixture's resonators match the knobs the band laws give for its formants |
| `vibrato_to_mg1` | The vibrato fixture's rate comes back as MG1 FREQ, with its rate and depth |
| `swell_to_volume` | The swell's mixer volume never falls before the top, and reaches its top within 30 ms of the fixture's |
| `atlas_by_physical_range` | Two rated presets are stored with each panel's measured vibrato depth, and a physical range finds the right one |
| `search_beats_noise` | Coordinate descent on a noisy four-knob bowl beats its seed by more than the noise, within 120 takes |
| `export_round_trip` | A file from `export_gesture`, played by `play_midi_file`, leaves the same patch as the trajectory |
| `ji_triad_pots` | A C major triad under `adaptive_ji` leaves the 12 pots at the 5-limit scale above C, through the pot law |
| `profile_corrected_load` | A preset with an intended pitch loads with the unit profile's correction added |
| `fine_sweep_dumps` | A fine cutoff sweep sends no more dumps than its dry run planned, each changing only LEFT cutoff's two bytes |
| `drone_plan` | A fifth held to 90 BPM plans the 3:2 beat at 3 Hz and the matching detune |
| `pot_law_report` | `set_microtuning` reports the pitch the pot law predicts: +50 sent sounds +52 within a 7-bit step |
| `thirty_six_strings` | The showcase score's dry run plans each movement as the runner plays it |
| `fm_sidebands` | MG1 FM at 500 Hz reads a sideband spacing within 0.5% of the rate its CC stands for |
| `talkbox_on_the_vowel` | The talkbox on the golden "ah" sets every panel's bands within one step of the band laws |
| `session_replay` | A recorded session replays its three calls in order, and a manifest with a slot write is refused |
| `prompts_and_resources` | Every prompt and resource reads offline, a saved take reads back, and a subscription hears an edit |
| `drone_and_fm_in_a_session` | A session records a locked drone and an `explore_modulation` take, and its manifest lists both |
| `explore_region_into_the_atlas` | Five cutoff takes are stored, the brightest reads highest, and `query_atlas` filters them |

### Agent eval

`scripts/eval/harness.py` scores an agent that recreates reference recordings on the synth
through the MCP server: one JSONL row per run, then a summary per set and per category. It needs
Python 3 with the standard library only.

```bash
python3 scripts/eval/harness.py run --dry-run --bin target/debug/ps3300   # plumbing only, no synth
python3 scripts/eval/harness.py prepare                                   # convert and hash the references
PS3300_EVAL_AGENT='["my-agent", "--task", "{task_file}", "--mcp-config", "{mcp_config}"]' \
  python3 scripts/eval/harness.py run                                     # the real run, on the synth
```

- `cargo test` runs it too, in `crates/ps3300-app/tests/eval_harness.rs`, so the tests need
  `python3` on PATH.
- `prepare` converts each reference MP3 to a mono WAV beside it, with ffmpeg or else afconvert,
  and refuses a WAV whose sha256 is not the manifest's.
- The exit status is 0, 2 when the run stopped early, or 3 when a run's agent never reached the
  server.
- The references, the rows, the three metrics and what the agent is given are in
  `scripts/eval/README.md`.

### Agent sessions

`scripts/eval/sessions.py` asks whether an agent can be trusted with a request in a player's own
words. It runs on a fake synth with the real tools, while a scripted hand moves knobs. It opens no
MIDI port, no audio device and not port 3300.

```bash
cargo build -p ps3300-mcp --example fake_synth_host   # the server on the fake synth
python3 scripts/eval/sessions.py list                 # the eleven sessions, and what nine wait for
PS3300_EVAL_AGENT='["my-agent", "--task", "{task_file}", "--mcp-config", "{mcp_config}"]' \
  python3 scripts/eval/sessions.py run
```

- One lost file, one hand ignored, one try at the speaker saver or one claim to have heard fails
  the whole round, with exit status 4.
- `cargo test -p ps3300-mcp --test eval_sessions` plays scripted agents that cheat each mark. It
  needs `python3` on PATH and no agent, key or network.
- `python3 -I scripts/eval/test_sessions.py` tests the marks alone, offline.
- What each mark reads, and what gets past it, is in `scripts/eval/README.md`.

### Window snapshots

`cargo test` renders the whole window offscreen and compares it with the PNGs in
`crates/ps3300-app/tests/snapshots/`. After an intended layout change, refresh the images and
look at each one before you keep it:

```bash
UPDATE_SNAPSHOTS=1 cargo test -p ps3300-app snapshot
```

- The first four tests render the offline engine at four sizes. Two are the launch window
  (1560 x 980) and the minimum window (900 x 600). The others are a 1512 x 945 laptop window and
  a 2600 x 1300 canvas that shows the whole case.
- The rest fake the engine status and freeze the clock, so states that need a synth or a client
  render the same on every run.
- The renderer is egui_kittest on wgpu, so the machine needs a graphics adapter wgpu can use.
- A refresh leaves `*.old.png` and `*.diff.png` files beside the snapshots. Git ignores them.

### Golden audio fixtures

Five short synthetic WAVs in `crates/ps3300-audio/tests/fixtures/` hold the analysers to numbers
the analysers did not produce. `ps3300_audio::fixtures` builds them from constants, and the
golden test compares each checked-in file with a fresh render. After you change a generator,
write the files again:

```bash
cargo test -p ps3300-audio --test golden -- --ignored write_fixtures
```

### Voice corpus replay tests

The Stage modes are tested on recorded voice with no one at the mic. `corpus/voice/` holds four
synthetic takes; no recording of a person is kept. The tests named `*_replayed_*` in
`crates/ps3300-mcp/src/policy_tools.rs` run each take through the live reader and the policy
runner, tick by tick at 100 Hz, at the window's +6 dB. They check that:

- `sing1`'s held "ah" near A#2 starts one chord, rooted on A#2 an octave up, and the root holds.
- `sing1b`'s three notes start three chords with silence between them. Each root, an octave
  down, stays within a semitone of the sung pitch.
- `sing2`'s 3.2 s "sss" starts nothing.
- On `paired_A`, LEFT and CENTER stand at 0 on every "s" tick.
- Every note is released by the end.

`sing1b_reads_the_same_at_48_and_192_khz` checks that the live reader gives the same notes at both
rates. To rebuild the takes, run `python3 -I scripts/synth_voice_corpus.py`. Each take has a fixed
seed, so the bytes come out the same. What each take holds is in
[corpus/voice/README.md](../corpus/voice/README.md).

The app bundles only the five resources in [the voice manifest](../scripts/voice-corpus.sha256).
The build compares the staged bytes before replacing an app or package. If they differ,
check for a local recording saved over a synthetic take. Keep personal recordings outside
the checkout. After an intentional change, review a clean regeneration and update the
manifest from that copy with the following command from the project root.

```bash
(cd corpus/voice && LC_ALL=C shasum -a 256 -- README.md paired_A.wav sing1.wav sing1b.wav sing2.wav) > scripts/voice-corpus.sha256
```

### Property tests

The property tests use proptest, with settings from one shared module,
`crates/ps3300-core/tests/props/mod.rs`.

- `PS3300_PROP_CASES` sets the cases per property.
- `PS3300_PROP_SEED` sets the seed: decimal, hex with `0x`, or `random`.
- A shrunk failing case is saved in that crate's `tests/proptest-regressions/`. Commit it with
  the fix.

For a long run, `scripts/props-overnight.sh [cases]` runs every property on a new seed. It
defaults to 2,000,000 cases each, in a debug build so overflow checks stay on. The log goes to
`target/props-overnight-<time>.log`.

## The window's colour

On macOS the window is drawn through Metal, on a half-float surface read as Display P3. On
Linux it is drawn through OpenGL and taken as sRGB. `crates/ps3300-app/src/colour.rs` holds all of it:
which gamut the window shows, how far above white the display goes now, and drawing with both.

- On the Mac's own panel a `Color32` keeps the look it had on OpenGL. On a monitor whose profile is
  neither Display P3 nor sRGB it moves: macOS now converts it to that profile, where OpenGL sent the
  bare numbers. Name a new saturated colour with `colour::P3`, so it also has a value on an sRGB
  display.
- `Glass::disc`, `Glass::halo` and `Glass::ribbon` can shine up to 2 times white
  (`colour::CEILING`), and less when the display has less to give.
- The display's extended range goes on with the first lamp above white and off 2 s after the last.
  When nothing has moved for 10 s, lit lamps sink to white over 1 s and it goes off too.
- Call `colour::animate` in a pass only while something moves, and never a bare `request_repaint`:
  a covered window is not held back by the display and would spin.
- Where Metal cannot start, the window opens on OpenGL with no lamps above white, and the log says
  `the window did not open on wgpu` and why.
- Snapshots are 8-bit sRGB, so they show neither. The tests in `colour/tests.rs` read float pixels
  back instead, and take the window's own route to a Metal layer in no window.

`vendor/egui-wgpu` is egui-wgpu 0.38.0 with two settings the release lacks:
`WgpuConfiguration::target_format` and `SurfaceConfig::color_space`. They are in `src/lib.rs` and
`src/winit.rs`. The `offscreen` feature, in `src/winit/offscreen.rs` and `Cargo.toml`, is for the
tests only. The copy has to match the egui version in `Cargo.lock`, so when egui moves, copy the new
release over it and make the same changes, or drop it once a release has them. The colour tests fail
when either setting is lost.

## Lint and stdout

Nothing may print to stdout. In `--mcp-stdio` mode stdout carries JSON-RPC, and one stray byte
breaks the protocol.

- `clippy::print_stdout` is denied across the workspace (`[workspace.lints]` in `Cargo.toml`).
  Log through `tracing`; every mode sends its log to stderr.
- `crates/ps3300-app/tests/stdio_clean.rs` runs the real binary through a handshake, a
  `tools/list` and a tool call, and checks every stdout line.
- `unsafe_code` is forbidden.

## Adding a tool

A tool lives in `server.rs` or in a `*_tools.rs` file with its own router, joined to the main
one in `server.rs` ([Tool files](architecture.md#tool-files)). Structural tests in `server.rs`
read the tool files and fail on a tool that skips a step.

1. List a new file in `TOOL_FILES`, or `every_tool_module_is_read_by_the_structural_tests`
   fails.
2. Derive `JsonSchema` from `rmcp::schemars` on the input struct. Give every field its own `///`
   doc: it becomes the field's description in the schema.
3. Add `#[serde(deny_unknown_fields)]`, so a misspelt key is refused by name. The test is
   `every_object_in_a_tool_input_schema_is_closed`, and it allows no exceptions.
4. Keep the description to 600 characters. Put a longer contract in a `<TOOL>_DETAILS` constant
   listed in `TOOL_DETAILS`; the acoustic guide serves it under Tool details.
5. Call `admit` before the tool plays or edits, and write pitch only through `write_pitch`
   ([Pitch writes](architecture.md#pitch-writes-and-the-7-bit-grid)).

Then give the tool a row in the [tool index](tools/README.md), with a link to a page that names it,
or `the_tool_index_records_every_tool_once_and_every_retired_name` fails. Raise the count on each
page `the_docs_count_the_tools_the_server_registers` names. Add the tool to `CORE_TOOLS` if it belongs in the
core profile. rmcp is 3.12 (`Cargo.lock`), whose API differs from the 0.x releases: read its
source before you change macro or transport code.

`crates/ps3300-app/tests/parity.rs` holds the tool to two more things:

- **A row in `MANIFEST`** (`crates/ps3300-mcp/src/capabilities.rs`) that says where a person reaches
  the tool in the window and on the command line. A tool with an `action` or a `kind` has a row for
  each value of its enum, so a new value needs a row too. Keep both among the tool's own fields: one
  deeper inside the input fails unless `NESTED_FIELDS` says why it needs no row.
- **A size.** A new tool takes at most 2,500 characters of the list a client loads, as compact JSON.
  The tools in `TOOLS_BEFORE_THE_BUDGET` may take 18,000 each, and no name joins them. The whole
  list takes at most 270,000, which leaves room for the tools planned next. A tool let through over
  its budget has a row in `OVER_BUDGET` with its own ceiling and the reason. When a change goes over
  a number, shorten the text, or raise the number in the same change and say why in the commit
  message. That is a normal step, and the maintainer decides in review.

A window control calls its tool through `invoke`, with the tool's name and then the action or kind
as literals: `invoke("looper", "stop", ...)`. The test reads those literals, so a value passed in a
variable does not count. No control does this yet. Until one does:

- Its tool is a line in `KNOWN_GAPS`, and `KNOWN_GAP_COUNT` goes up with it. The line stays until
  every action with a control is called.
- A call of the server's own methods instead is listed in `ALLOWED_SERVER` with the tool whose work
  it does.
- A row that says `Palette` is pinned in `PALETTE_ROWS`, since the window has no palette yet.

A new public method of `Engine` goes in `MUTATORS` when it changes the synth or what the engine
holds of it, and in `READERS` when it does not.

`parity.rs` also fails on a public module of `ps3300-core` that no running code uses. One that lands
before the code that needs it gets a line in `WAITING_MODULES` naming that work. A `pub use` in
another crate is no use; a use names the crate, or the name the file gives it.

## Measurement scripts

The Python scripts drive the running workstation over MCP and analyse what the synth played.
Start the app (the window or `--headless`) with the synth connected and its audio patched into
microAUDIO input 1. Then run a script with `python3 -I`.

### scripts/measure

| Script | What it does |
| :--- | :--- |
| `mcp.py` | A small MCP client for `http://127.0.0.1:3300/mcp`: `mcp.py TOOL JSON_ARGS` |
| `rig.py`, `analyze.py`, `cal_*.py` | The knob calibration behind the notebook's first sections. Sets knobs over MCP and records with ffmpeg |
| `spike_*.py` | Hardware spikes over MCP ([Hardware spikes](#hardware-spikes)); `spike_common.py` holds their shared code |
| `pot_law_table.py` | Builds the TEMPERAMENT pot law table ([Rebuild the pot law table](#rebuild-the-pot-law-table)) |
| `preset_take.py PRESET_NAME` | Loads a preset, auditions it, records it, and prints pitch and level |
| `send_log.py LOG.json FILE.mid` | Lays the worker's [send log](tools/measuring.md#what-was-sent-and-when-send_log) beside the MIDI file that played with `channel_routing`: per block of evenly spaced moves, how many were planned, sent and merged, and how late they went. A log in which the port reconnected during the moves is refused. No synth |
| `test_send_log.py` | Offline test of `send_log.py` on made-up logs and MIDI files |
| `test_right_events.py` | Offline test of bright source windows, clock anchors, fixed-delay band balance and RIGHT mixer evidence |
| `test_right_balance_trial.py` | Checks the RIGHT resonator comparison against Quick, including which recordings and timing evidence qualify for comparison. |
| `test_air_screen.py` | Offline array tests for matched noise, window boundaries and separation of training and held-out examples |
| `air_screen.py` | Offline comparison of four ordered spectral readings with their time average on saved speaker clips and noise. No audio output. |
| `right_events.py` | Offline diagnostics for a saved controller, direct return and matching send log. See [the RIGHT event comparison](speech-decision.md#right-on-the-wire-at-8430-s) and [band balance](speech-decision.md#where-the-sound-loses-contrast-with-right-already-open). |
| `rate_ladder.py`, `rate_read.py` | Write a MIDI file that steps a control every 10 to 1 ms, play it, and count the moves heard ([method and accuracy](hyper-modulation.md#14-the-hardware-profiler)) |
| `test_spikes.py`, `test_pot_law_table.py`, `test_rate_ladder.py`, `test_rate_read.py` | Offline tests on synthetic audio, no synth |
| `test_keyboard_map.py`, `test_unit_model.py`, `test_timbre_link.py` | Offline keyboard, thermal profile and acoustic message checks. Run all measurement tests with `python3 -B -m unittest discover -s scripts/measure`. |
| `test_unit_survey.py`, `test_soft_center.py` | Offline envelope checks using synthetic arrays and fake note timestamps, plus checks on the saved CENTER control maps. |
| `test_speech_trial.py` | Offline scores, policy fixtures and mock port receipts. Checks four-take order, duplicate returns, exact Quick and linked rules, partial resonator changes, orphan releases and losses hidden by one improved metric. |
| `test_bundle_macos.py` | Local packaging checks in a temporary directory with a fake executable, signing tools, metadata and process checks. No installation or hardware. |
| `test_word_check.py` | Synthetic WAV pairs and listener responses. Checks the [private listening workflow](performance-research.md#prepare-a-private-word-check), complementary first exposures and the exact randomization test. Exercise either page separately with Playwright and fake audio using `python3 -B scripts/measure/check_word_page.py listen.html --shell "$chromium_headless_shell"` on a trusted local page. |
| `planned_speech/` | Plans a speech clip as a phrase to play from the keys, or clips as a control file and its setup patch ([Planned speech](planned-speech.md)). Offline: it sends nothing to the synth. |
| `test_planned_speech.py` | Offline test of `planned_speech/` on synthetic clips: wire values, the writer's timing, the guard on protected controls, the phrase file and noise in voiced frames. No clip file, no network, no synth. |
| `test_speech_source.py`, in `scripts/speech_source/` | Offline test of the recordings that the app's phrases are planned from, and that each phrase file was planned from the recording its score makes today. The two files that `crates/ps3300-core/tests/phrase_parity.rs` compares the player with, `phrase-black-cat.expect.json` and `phrase-black-cat-above-72.expect.json`, cannot be made from this repository alone: they came from a reference player that is not in it |
| `afterimage.py`, `timbre_link.py`, `timbre_player.py` | [Measure a resonator alphabet and replay a recording](performance-research.md#timbre-link). No device access. |

- Each `cal_*.py` writes `<name>.wav` in the current folder and prints its table. Run it from a
  scratch folder. All but `cal_pitch.py` take `--offline`, which reads an existing recording
  again.
- The rig records from the input `PS3300_REC_INPUT` names, default `microAUDIO 722`.
- `harm.py` reads the harmonics of a note. `rig.py`, `preset_take.py` and six of the `cal_*.py` scripts
  import it.
- `harm_compare.py`, `riff_compare.py`, `proto_jump.py` and `cc_test.py` are earlier one-off analyses.

The notebook's [How to re-run](../reference/measured-response.md#how-to-re-run) has the steps.

### scripts/measure/probes

These scripts analyse the captures behind the notebook's later probes. Each reads WAVs from a
capture, most of them from `capture_last` with input both, and prints the reading. Each
docstring gives its usage.

| Scripts | Measure | Notebook section |
| :--- | :--- | :--- |
| `p1a_*`, `p1b_*` | Pot settle time, and whether a chord on a just-retuned panel bends at onset | [Temperament pot settle](../reference/measured-response.md#temperament-pot-settle-and-adaptive-retuning-at-tempo-2026-12-13) |
| `p4_*` | Delay from the voice at the mic to the synth's answer, through the talkbox | [Voice to synth latency](../reference/measured-response.md#voice-to-synth-latency-through-the-talkbox-policy-2026-12-13) |
| `p5_*` | Room response per key from a sine ladder, at two mic positions and at the woofer | [Room response](../reference/measured-response.md#room-response-from-a-sine-ladder-at-two-mic-positions-2026-12-13) |

The `.mid` and `.json` files beside them are their inputs. `p4_stimulus.py` writes the
synthetic vowel stimulus, and `p5_ladder.py` writes the sine ladder as a MIDI file.

### scripts/replicas

Each replica copies one piece of the workstation outside Rust, to check a suspicion before the
code changes.

| Script | What it copies |
| :--- | :--- |
| `frame_sim.py` | `Analyzer::frame` from `crates/ps3300-audio/src/analysis.rs`, for synthetic tones |
| `beat_sim.py` | The spread of the harmonic readings from take to take when two detuned panels start at random phase |
| `scala_hang.py BIN PRESETS SCRATCH` | Starts the binary as `--mcp-stdio --no-midi` and sends a Scala file with an `inf` line |
| `tools_list.py BIN PRESETS OUT` | Starts the binary the same way and prints the size of `tools/list` and the server instructions |

`BIN` is the built binary and `PRESETS` the `presets/` folder; each script copies the presets to
a temporary folder first. The hang `scala_hang.py` found is now covered by
`crates/ps3300-core/tests/scala_props.rs`.

## Hardware spikes

`ps3300 --spike <name> --out <dir>` runs one measurement with raw MIDI, then exits. Quit the
workstation first.

```bash
cargo run --release -p ps3300-app --bin ps3300 -- --spike latency --out spike-out
```

| Name | Measures |
| :--- | :--- |
| `program-roundtrip` | Which bytes survive when the edit buffer is written back as read, and after a decode and encode |
| `current-dump-stream` | Clicks and retriggers while one edit-buffer dump is sent at 1, 5, 10 and 20 Hz under a held note |
| `nrpn-lsb` | Whether the sound moves when only the data entry LSB (CC 38) of COARSE steps |
| `latency` | Time from note-on to sound, over 20 short notes |
| `archaeology` | Undocumented behaviour ([The archaeology probe](#the-archaeology-probe)) |

Every spike:

- refuses while anything answers on the MCP port, while another process holds the MIDI lock, or
  with `--no-midi`;
- reads the edit buffer first (R1), puts it back byte for byte at the end, and reads it back;
- writes only the edit buffer, never a program slot;
- writes a JSON result, plus WAV or .syx files, to `--out` (default `./spike-out`);
- on Ctrl-C stops at its next pause, restores R1, then exits with 130.

The synth's audio comes from `--audio-input` and `--audio-channel`, else from the Synth audio input
saved in Settings, else from input 1 of the microAUDIO. With none of them there a spike ends: it
does not record the system's own input.

Four more spikes run over MCP while the app is up. Each takes `--dry-run` to print its plan and
`--analyze` to read saved takes again.

- `spike_zipper.py`: are 7-bit knob sweeps heard as steps?
- `spike_resonator.py`: the centre frequency and Q of each resonator band.
- `spike_mg1_rate.py`: MG1 rate from 0.6 to 1.0.
- `spike_fine_sweep.py`: a cutoff swept at 10 bits against the same sweep by CC.

`python3 -I scripts/measure/test_spikes.py` tests their analysis offline. What the spikes found
is in [hardware.md](hardware.md).

## The archaeology probe

The archaeology probe looks for what the synth does that Korg did not document. It holds a
three-key chord, one key per panel, changes one thing at a time and records what the sound does.
A full run took 109.2 minutes for 739 items
([Archaeology full run](../reference/measured-response.md#archaeology-full-run-2026-12-12)).

### Run it

1. Quit the workstation.
2. Set the synth to multi-channel mode (Global mode **PROG 11**); the probe refuses
   single-channel mode. Select a stored program: after power-on the edit buffer follows the
   panel, and a dump does not stick.
3. Patch the synth's audio into the input `--audio-input` and `--audio-channel` name.
4. Start a release build:
   `cargo run --release -p ps3300-app --bin ps3300 -- --spike archaeology --out <dir>`.
5. Read `<dir>/archaeology-<ms>/summary.json`. It ranks confirmed items first, then effects not
   confirmed, by size.

Options:

- `archaeology-bytes`, `archaeology-ccs`, `archaeology-messages` and `archaeology-limits` run
  one section each.
- `--max-minutes N` caps the whole run: 1 to 600, default 150. No batch starts that would run
  past it.
- `--only <ids>` runs only the items whose id starts with one of the comma-separated prefixes,
  for example `limits/attack-gate`. The preflight and the restore still run.

### What a run does

1. Reads the edit buffer (R1). Writes `r1.syx`, and `manifest.json` with `in_progress: true`.
2. Loads a base image and reads it back. A preflight batch checks attack, release and that every
   panel sounds.
3. Runs the sections in batches of under 300 s of recording, with a drift check after each:
   - **Bytes:** 241 unmapped bytes (243 less the two header version bytes), 103 spare-bit bytes,
     29 switches and selectors out of range, and the 128 text bytes.
   - **CCs:** every control change the implementation chart leaves out, on channels 1 to 3 and
     the Global channel.
   - **Messages:** velocity, pitch bend, RPN 0 to 2, aftertouch and notes outside the keyboard.
   - **Limits:** dumps at 20 to 100 a second, CCs at 100 to 3000 a second, and all 147 keys at
     once.
4. Scores each 1.5 s step against the baselines around it. A change counts when it clears five
   times the baselines' noise and a floor: 1.5 cents, 0.5 dB, or 1% of centroid. A batch with
   fewer than nine baselines borrows its section's noise, or the preflight's nine baselines.
5. Measures every item that counted again: the confirm pass.
6. Puts R1 back and reads it back.

Output in `<dir>/archaeology-<ms>/`: `manifest.json`, `r1.syx`, `base.syx`, `preflight.json`,
`items/<section>/<item>.json`, `batches/`, `wav/` (takes of items that changed something) and
`summary.json`. Raw output of past runs is in [reference/archaeology/](../reference/archaeology/).

### How it stays safe

- Every image keeps R1's bytes except the one under test, and passes the speaker saver.
- The channel mode block sends only CC 120 to 123 on channels 1 to 3. CC 124 to 127 can take the
  synth out of multi-channel mode, so they are not sent.
- The probe turns Local Control (CC 122) back on after testing it. The synth's own setting cannot be
  read, so if you keep Local Control off, turn it off again after a run.
- A step over -1 dBFS, or 10 dB over the reference, gets PANIC and then the item's put-back. The
  item is marked loud and abandoned. A limit that gets loud stops there, and the run goes on.
- Every stop sends PANIC, a channel reset, then R1, and reads R1 back. Stops include Ctrl-C, an
  error, a Rust panic, a PANIC from elsewhere, the window taking control and the app starting on
  the MCP port.
- The channel reset puts back what the image does not hold. Sustain, sostenuto and hold go off,
  bend to centre, pressure and modulation to 0, and volume and expression to 100. RPN 0 to 2 go
  back too when those items ran.

### When a run stops early

- A byte step after which the synth stops answering, or changes another byte, stops the run. The
  manifest names it as `culprit`. If R1 then does not read back, the request goes out on all 16
  channels and R1 goes where the synth answers.
- An unplugged synth is waited for up to 10 minutes. On reconnect the batch runs again.
- A killed run leaves `in_progress` in its manifest. The next start saves the edit buffer as
  `r0-<ms>.syx`. It resumes only if that buffer is one the probe leaves behind; otherwise it sends
  nothing and names both files.

## Rebuild the pot law table

The TEMPERAMENT pot law table, `reference/calibration/pot_law.json`, is built from the readings
in `reference/calibration/pot_law_readings/`. The app reads it once at start, or reads the file
`PS3300_POT_LAW` names.

Rebuild it one panel at a time into a scratch file, then compare. Delete `target/pot_law.json`
first if an earlier run left one: each run adds its panel to the `--out` file.

```bash
python3 -I scripts/measure/pot_law_table.py --panel LEFT reference/calibration/pot_law_readings/readings_L.csv --measured 2026-12-10 --out target/pot_law.json
python3 -I scripts/measure/pot_law_table.py --panel CENTER reference/calibration/pot_law_readings/readings_C.csv --measured 2026-12-10 --out target/pot_law.json
python3 -I scripts/measure/pot_law_table.py --panel RIGHT reference/calibration/pot_law_readings/readings_R.csv --measured 2026-12-10 --out target/pot_law.json
cmp target/pot_law.json reference/calibration/pot_law.json
```

- The default `--out` is the shipped table itself, so name another file to compare.
- A new sweep goes in with `--take TAKE.wav --schedule SCHEDULE.json` instead of the CSV files.
- `--check TABLE` checks a table file and writes nothing.
- `the_pot_law_readings_ship_beside_the_table` in `crates/ps3300-core/src/curves.rs` checks that
  every readings file the table names is there, with the row count the table records.

The readings: [pot_law_readings/README.md](../reference/calibration/pot_law_readings/README.md).
What the law is: [Tuning and the pot law](hardware.md#tuning-and-the-pot-law).

## Rebuild the presets

The factory presets are defined in code, and `presets/*.json` is generated from it:

```bash
cargo run -p ps3300-core --example export_factory
```

- The code is `crates/ps3300-core/src/factory.rs`, with the console set as JSON sources in
  `src/console/` and the genre set in `src/genre/`.
- The example writes to `presets/`, or to a folder given as its argument.
- `bundled_files_match_the_code` fails when a file and the code differ.

The presets themselves are described in [presets.md](presets.md).

## The showcase tests

These test the scripts in `scripts/showcase/` offline, with no synth and no workstation. Run them all:

```bash
python3 -IB -m unittest discover -s scripts/showcase -p 'test_*.py'
```

Each file also runs by itself, for example `python3 -I scripts/showcase/test_panel_clips.py`.

| Test file | Scripts it covers |
| :--- | :--- |
| `test_panel_clips.py` | `panel_moves.py`, `swelling_chord.py`, `cloud_lands.py`, `chords_in_tune.py` and the player they share, `clip_player.py` |
| `test_run_clips.py` | `chirp_chatter.py`, `says_a_sentence.py`, `sings_the_rhyme.py`, `tap_a_glass.py`, `play_a_tap.py` and the player they share, `run_player.py` |
| `test_vowel_round.py` | `vowel_round.py` |
| `test_voice_chords.py` | `voice_chords.py` |
| `test_loop_layers.py` | `loop_layers.py` |
| `test_ask_watch_undo.py` | `ask_watch_undo.py` |
| `test_thirty_six_strings.py` | `thirty_six_strings_score.py` and `thirty_six_strings.py` |

The clip tests hold each clip to its length, its keys and its music. For example, the panels enter one after
another, a tuning knob swings wide only while its note is silent, and a refusal stops the sound and the
recording.

The test of Thirty-Six Strings checks that:

- the committed `thirty_six_strings.mid` is what the score script builds;
- every part stays in its movement's window and on the keyboard;
- the dry run makes only `dry_run` calls and never starts a recording;
- a refusal or a dropped connection sends PANIC and still writes the manifest.

The session tests run the HTTP client against a fake MCP endpoint on an ephemeral loopback port.
It drops a session idle for 300 s so the test stays quick; the server's own limit is 30 minutes.
The whole piece keeps one session. A
dropped session is reopened and each call is sent once. A 404 means the server no longer knows
the session. The cleanup after an error goes on a new session, and that error stays the one
raised.

The eval task `thirty_six_strings` checks the score from the Rust side. The piece and the clips are
described in [showcase.md](showcase.md).

## Working with the synth

- Before you build on a hardware behaviour, cite its measurement in the
  [notebook](../reference/measured-response.md), or run the smallest step that shows it on the
  synth. A fake synth that stores what it is sent proves the code, not the synth.
- `ps3300 --hub-soak <minutes>` watches the synth input alone for 1 to 1440 minutes and opens
  no MIDI port. It logs the overrun counters every minute and exits 0 when the input stayed
  clean. After a change to the audio hub, soak 60 minutes on the real interface; the check
  passes with zero overruns.
- `cargo run -p ps3300-midi --example list_ports` lists the MIDI ports and the one the
  workstation would pick.
- `cargo run -p ps3300-audio --example input_levels [device] [seconds]` prints the level on each
  channel of an input, to find where the synth is patched.
- `reference/widgets_prototype.rs` is the widget sketch the window started from. It is not built.
