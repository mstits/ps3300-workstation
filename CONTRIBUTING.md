# Contributing to PS-3300 Workstation

You are welcome here if you own a Korg PS-3300 FS, write Rust, or found a sentence in the docs that
made no sense. You can work on the code and docs without the synth. If you have one, your
measurements matter: so far every hardware figure comes from a single instrument.

For anything bigger than a small fix, open an issue first. By sending a change you agree to share it
under the [MIT licence](LICENSE).

## Build and run

You need Rust 1.95 or newer. Linux also needs the
[ALSA headers](docs/development.md#prerequisites).

```bash
cargo build --locked --release
./target/release/ps3300
```

**With the synth**, follow [Getting started](docs/getting-started.md) for the USB, MIDI mode and
audio set-up.

**Without it**, start with `./target/release/ps3300 --no-midi`. You can make and edit patches, but
you won't hear them: the synth makes the sound, not the app.

## Check your change

Run these from the top of the repository:

```bash
cargo check --workspace
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

All three must finish with zero warnings. Fix the cause before you reach for an `allow`. The tests
need `python3` on your PATH and a graphics adapter for the window pictures, but no synth.

`scripts/check-local.sh` runs all three and the Python tests, once you have set up a
[Python environment](docs/development.md). Nothing runs on GitHub.

### If you changed the window

The tests compare the window with saved pictures. Renew them, then look at each one before you
commit it:

```bash
UPDATE_SNAPSHOTS=1 cargo test -p ps3300-app snapshot
```

## House rules

- **Print nothing to stdout.** With `--mcp-stdio`, stdout carries the protocol, and one stray byte
  breaks it. Log through `tracing`, which goes to stderr.
- **One program owns the MIDI port.** Two would send the synth conflicting settings. Go through the
  engine; don't open a second connection.
- **Keep the MIDI limits.** The engine sends at most 35 messages per 10 ms, skips values the synth
  already has and ignores its own echoes. This keeps a busy patch from flooding the synth.
- **Don't weaken the speaker saver or the level guard.** They protect someone's speakers and ears.
- **See a test fail first.** Run it once without your fix. If it still passes, it isn't testing the
  fix.
- **Bring a measurement for a hardware claim.** The tests use a fake synth. It can show that the code
  is right, not that a real PS-3300 FS behaves that way.

[Development](docs/development.md) covers the rest, including how to add a tool.
[Architecture](docs/architecture.md) shows how the crates fit together.

## Report what your synth does

Use the **Hardware finding** form. A good report says:

- the setting you changed, on which panel (LEFT, CENTER or RIGHT), and what you left alone
- the notes you played, and how long the synth had been on
- how you measured it, and the numbers with their units
- how many times you repeated it, and how far the results spread

A result that disagrees with [our figures](docs/hardware.md) is just as useful as one that agrees.

## Propose a sound

Open an **Idea** issue. Attach the preset file you saved from the app, and say what to play and what
to listen for. List any patch cords, because USB can't plug them in.

Give it a name of its own, not one that points to an artist, film, game or brand. If you matched it
to a recording, say which, but don't attach the recording unless you have the right to share it.

Factory presets are generated from code, so a pull request changes the code and not only the file:
[Rebuild the presets](docs/development.md#rebuild-the-presets).

## What will be declined

- **GitHub Actions, workflow files and status badges.** Checks here are local.
- **A password or token on the local server.** Leaving it out is
  [a decision](SECURITY.md), not an oversight.
- **A way for a connected program to turn off the speaker saver.** Only a person at the window can.
- **Korg's logo or lettering in the project's marks, icons or pages.** The one exception is the app's
  drawing of the instrument's panels, which shows them as they are, the maker's lettering included.
  Korg did not make or endorse this project.
- **Recordings, samples or other files you don't have the right to share.**

The [code of conduct](CODE_OF_CONDUCT.md) is short. If you're stuck, see [Support](SUPPORT.md).
