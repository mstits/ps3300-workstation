<h1 align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/brand/lockup-dark.svg">
    <img src="docs/brand/lockup-light.svg" alt="PS-3300 Workstation" width="560">
  </picture>
</h1>

<p align="center"><strong>A voice under every key.</strong></p>

The Korg PS-3300 FS has more knobs than you have hands. PS-3300 Workstation is a free desktop app that
turns them together over USB, plays the keys and listens to what comes out. With it the synth can say a
sentence, hold a chord under your voice or ring much like the glass you just tapped.

*A preview, measured on one instrument. Not made or endorsed by Korg.*

Sing one note, and the synth holds a chord on it. Record a tap on a glass, and play it up and down the
keys. Record a hum, and the glass follows its line. Each of those sounds is the instrument itself: the
app moves the knobs and plays the keys, and there is no synthesizer inside it. Where a clip on this page
has any other sound in it, the line under it says so.

**[Hear it](docs/audio/README.md)** (twelve short recordings of the synth, nothing to install) · **[Build it](#install)** · **[Your first five minutes](docs/first-five-minutes.md)**

![The app while a gesture plays: LEFT, CENTER and RIGHT are outlined, keys are lit on the drawn keyboard, and two patch cords cross the panels](crates/ps3300-app/tests/snapshots/workstation_voice_field.png)

*A gesture playing on all three panels. The two cords are a drawing: this sound needs them, and
[you plug them in](docs/gui.md#patch-bay).*

<!-- CLIPS. Each clip is a silent .gif under 10 MB in docs/media, with a link to the .mp4 that has the
sound. Each block ends in an empty comment. Clip 6 is still hidden in a comment: to show it, take the
opening mark and its words off the front of the block's first line.
To let a clip play on the page with sound, upload its .mp4 (H.264, under 10 MB) as a GitHub attachment
and put the address alone in a paragraph in place of the picture. -->

![The front panel during one gesture: knobs and switches move on LEFT, CENTER and RIGHT, and keys light up on the drawn keyboard](docs/media/clip-01-whole-panel.gif)

*Ten seconds of one gesture: knobs, selectors and switches on all three panels move, and the window
draws each one. The synth plays it all. [Hear it](docs/media/clip-01-whole-panel.mp4).*

<!-- -->

- **What is new?** Knobs on all three panels move at once, up to 100 times a second. That is fast enough
  to say a sentence, follow your singing or retune a panel between two chords.
- **What do I need?** The synth, a USB cable and a computer. There is no download yet, so you build the
  app yourself. Speaking, playing a glass and looping also need an audio input with the synth plugged
  into it. Singing needs a microphone. All but looping need the synth in
  [multi-channel mode](#install), where its own keyboard plays LEFT alone. An assistant, a chat program
  that can work the app for you, is optional.
- **Can it hurt my synth or my speakers?** It can get loud, and it changes the sound you are on. Start
  quietly, and store a sound you want to keep. A speaker saver is on at every launch, a red PANIC button
  stops the app's playing, and the app never writes over a stored program without saving the old one
  first. [What these cannot catch](#keep-your-speakers-and-your-sounds-safe).

## What can I do that I could not do before?

The PS-3300 FS is three synthesizer panels and a mixer, played from one keyboard. The panels are called
LEFT, CENTER and RIGHT here, and each has its own tuning knob for each of the twelve notes.

### Move the whole panel in one gesture

One gesture can move knobs on all three panels together, the 36 tuning knobs included, with changes
going out up to 100 times a second. You watch the drawn knobs turn, and one Undo takes the whole gesture
back. To see one, open **Preset** and choose a row that starts with **Play**. To make a small one,
[teach one dial](docs/find-a-sound.md#teach-a-dial).

![A few low notes grow into a wide chord as three panels enter one after another and their filters open](docs/media/clip-02-swelling-chord.gif)

*Three panels enter one after another and open into one chord, from one call. The moves are the same
every time. [Hear it](docs/media/clip-02-swelling-chord.mp4).*

<!-- -->

### Make it speak

Mark up to 4 seconds of a recording of someone speaking. The app plans the sentence for the synth, and
then you hold a key and [the synth says it](docs/player-guide.md#keys-or-words) at that pitch.
Oscillators, filters and noise make every word, and the recording is never played. It sounds like a
machine with a throat, and some words are hard to catch.

![The front panel while the synth says a sentence: the key that is held is lit on the drawn keyboard](docs/media/clip-05-says-a-sentence.gif)

*"The black cat slept on the chair", said four times by the synth: as spoken, on one note, with a larger
body, and as spoken again. Nobody's voice is mixed in.
[Hear it](docs/media/clip-05-says-a-sentence.mp4).*

<!-- -->

<!-- clip 6, only once it has been heard on the synth and the words can be made out: ### Give the words a tune

Lay [a tune over a saved sentence](docs/tools/voice-and-stage.md#move-a-saved-sentence-or-a-played-sound)
and the synth sings the words. The tune bends the pitch and leaves the vowels where they are.

![The front panel while the synth sings a rhyme: the pitch knobs step from note to note](docs/media/clip-06-sings-the-rhyme.gif)

*The rhyme "Row, row, row your boat". No voice is mixed in. [Hear it](docs/media/clip-06-sings-the-rhyme.mp4).*

<!-- -->

![LEFT, CENTER and RIGHT enter one after another, each moving its own resonators](docs/media/clip-07-the-round.gif)

*Three panels sing a round, each its own line. They sing vowels, and no words.
[Hear it](docs/media/clip-07-the-round.mp4).*

<!-- -->

### Play it with your voice

Open **Talk / Stage**, press **SING** and sing one note.
[The synth holds a major chord on it](docs/tools/voice-and-stage.md#sing-mode), tuned pure, one note of it
on each panel. Bend the note, and the chord bends with you. No microphone? Press a key instead.

![The Stage page in Sing mode: C4 is held, a voice is heard, and the chord on it is marked on a dial](crates/ps3300-app/tests/snapshots/play_once_recording.png)

![The front panel while a voice plays chords: the notes of each chord light up on the drawn keyboard](docs/media/clip-08-voice-plays-chords.gif)

*A computer-made voice sings three notes, and the synth answers each with a chord that follows its
slides. The voice is a take that comes with the source, and nobody sang it. The chords are the
instrument. [Hear it](docs/media/clip-08-voice-plays-chords.mp4).*

<!-- -->

### Put every chord in tune

Before each chord of a MIDI file, the app
[tunes a silent panel](docs/tools/playing.md#just-intonation-tuning-adaptive_ji) to pure intervals and
plays the chord there, so no sounding note bends. When all three panels are still sounding it
compromises, and lists the chords where it did.

There is no button for this yet. After each start,
[allow the file's folder](docs/clients.md#let-a-client-open-a-reference-file) in Settings. Then an
assistant or [a typed command](docs/command-line.md) can
[calibrate the tuning](docs/tools/measuring.md#tune-the-panels) and play the file.

![Tuning knobs turning on a silent panel just before each new chord](docs/media/clip-12-every-chord-in-tune.gif)

*Nine chords in ten seconds. Watch the tuning knobs of the panel that is about to play.
[Hear it](docs/media/clip-12-every-chord-in-tune.mp4).*

<!-- -->

![The front panel while a cloud of notes settles into a chord: many keys are lit across the drawn keyboard](docs/media/clip-03-cloud-lands.gif)

*Every key at once, adrift, and then five notes left in tune. The 36 tuning knobs are the rows under the
three panels, and 15 of them sound the last chord. [Hear it](docs/media/clip-03-cloud-lands.mp4).*

<!-- -->

### Play a glass

Record a tap on a glass, or any short sound. The app
[finds up to three ways](docs/find-a-sound.md#play-a-recording-from-the-keys) for the synth to play it,
and you play the one you like across the keyboard. It comes near the glass and is not the same. Add
[a breath and a hum of your own](docs/find-a-sound.md#make-it-breathe), and the glass follows your line.

![A short tap becomes a little tune, and the last note goes on and rises](docs/media/clip-09-play-a-tap.gif)

*One tap, a tune made of it, and a last one that goes on as a breath. The synth made the tap too: no
glass was recorded for this clip. [Hear it](docs/media/clip-09-play-a-tap.mp4).*

<!-- -->

### Play along with yourself

In **Talk / Stage**, press **LOOP**, play a part, press **CLOSE LOOP** and
[add layers](docs/tools/voice-and-stage.md#the-looper), up to eight in a loop of up to a minute. The loop
comes out of the computer and not the synth, so run both into the same mixer or headphones.

![The front panel while a loop is built: the keys of a bass, of chords and of a run light up, one part after another](docs/media/clip-10-build-a-loop.gif)

*A bass, chords and a run, each recorded as a layer while it is played, and a tune over all three. The
synth plays each part once, and the computer repeats it.
[Hear it](docs/media/clip-10-build-a-loop.mp4).*

<!-- -->

Press **CHIRP** in place of **SING** and hold a key, and
[a creature talks back](docs/tools/voice-and-stage.md#robot-and-chirp) in beeps and whistles. Play faster
and it gets more excited.

![The front panel while Chirp talks: the key that is held is lit on the drawn keyboard](docs/media/clip-04-chirp-chatter.gif)

*Five keys, high and low, from calm to wild. [Hear it](docs/media/clip-04-chirp-chatter.mp4).*

<!-- -->

### Ask for a sound, and keep the last word

Connect an assistant and ask for something darker. The change shows in the window, and **Undo** takes it
back. Touch a knob in the window and
[the assistant loses control](docs/control-and-safety.md#the-window-always-wins), and that knob stays
yours for ten seconds. A knob you turn on the synth itself does not stop what the assistant is playing.
PANIC does.

![Knobs jump at each request, then return to where they were](docs/media/clip-11-ask-watch-undo.gif)

*Darker, more of a vowel, wider, and then three undos. A script sends these calls, the same ones an
assistant makes. [Hear it](docs/media/clip-11-ask-watch-undo.mp4).*

<!-- -->

## What if I have no synth?

You can turn the drawn knobs, plan patch cords and save presets, all in silence: there is no simulated
synth inside. To hear the real one, play the [recordings](docs/audio/README.md).

## Install

Requires Rust 1.89 or newer for the library crates and 1.95 or newer to build the app.
Rust is the free toolkit that turns this source into a program.
[Install it](https://doc.rust-lang.org/book/ch01-01-installation.html) first. A Mac also needs Apple's
command line tools (`xcode-select --install`). Linux needs a C compiler, `pkg-config` and the ALSA
headers: `libasound2-dev` on Debian and Ubuntu, `alsa-lib-devel` on Fedora. The app was measured on
one Apple silicon Mac. No run with the synth on Linux is on record, and it does not build on Windows yet.

```bash
git clone https://github.com/mstits/ps3300-workstation.git
cd ps3300-workstation
cargo build --locked --release
```

**Connect the synth.** Join it to the computer by USB. Keep your headphones or speakers on the synth,
turned low, and run its output to your audio interface as well.

**Start the app.** On the command line it is called `ps3300`.

```bash
./target/release/ps3300
```

**Set the synth to multi-channel mode.** Singing, sentences, the glass and the tuned chords need it. It
also changes how the synth plays without the app: **its own keyboard plays LEFT alone**, where in the
factory setting a key plays all three panels. If the top of the window already reads `Multi-channel`
without `not confirmed`, skip these steps, because they would turn it off.

1. Store the sound you are on if you want to keep it. Switching off loses it.
2. Switch the synth off. Hold **PANEL** and switch it on.
3. Press **PROG 11** once, then **PROG 16** to save. The same steps turn it back.
4. Close the app and start it again. The top of the window should now read `Multi-channel`. If it adds
   `not confirmed`, press **Settings** and **Detect again**.

**Check the sound.** The first time, **Set up** opens by itself. If macOS asks to use the microphone, allow
it: it counts the synth's input as one. Choose the input the synth is plugged into and press **Check the
sound**. The app plays three short notes and says which panels it heard. Then take
[the first five minutes](docs/first-five-minutes.md), or see
[Troubleshooting](docs/getting-started.md#troubleshooting).

## Keep your speakers and your sounds safe

- **PANIC** stops everything the app is playing. With the USB cable out it cannot reach the synth, so
  know where the volume knob is.
- **The speaker saver** holds a panel's volume down while its filter peak and its resonators are both
  high. It reads knobs, so it cannot know what a patch cord does.
- **The level guard** sends PANIC when the synth stays too loud at the app's audio input. It cannot hear
  your room: with that input turned down, your speakers can be loud and it will not act. With no audio
  input open, nothing is watching.
- **Your stored programs.** After the app writes over one, the window can
  [put the old one back](docs/control-and-safety.md#restore-a-recent-write) until you disconnect the synth
  or quit. After that the saved copy is still on disk, but the window cannot load it.
- **The open port.** The app listens at `127.0.0.1:3300`, which only this computer can reach. It has no
  password, on purpose: any program on the computer can play the synth and change the sound you are on.
  None can write over a stored program, record your microphone or follow it live that way until you
  allow each of these in Settings. On a computer you share, quit the app when you are done.

More in [Control and safety](docs/control-and-safety.md).

## Connect an assistant

The MCP server offers 67 tools: play a chord, change a sound, measure it, tune the panels, plan the
patch cords. Any program that speaks the Model Context Protocol (MCP) can use them by starting
`ps3300 --mcp-stdio`, with the full path to your copy of `ps3300`. Turning off the speaker saver, changing
the app's audio inputs and plugging in a cord stay yours. Writing over a stored program waits for your yes
in Settings. [Set it up](docs/clients.md).

## How fast is it, and how well in tune?

Three figures, all from one PS-3300 FS. Yours may differ.

| What was measured | Result |
| :--- | :--- |
| Time from sending a note to the start of its sound | [8.2 ms on average over 20 notes](reference/measured-response.md#phase-0-hardware-spikes-2026-12-09), the audio input's own delay included |
| Tuning after one calibration | [35 of 36 keys within 1 cent](reference/measured-response.md#tuning-calibration-2026-12-09). Before it, the panels sat 10 to 12 cents flat on average |
| Chords retuned to pure intervals | [167 of 168 intervals beat slower than once in two seconds](reference/measured-response.md#exit-criteria-at-the-end-of-the-night-2026-12-10), over seven runs at 4', each right after a calibration |

Those seven runs came after the last rounding fix.
[Earlier that day](reference/measured-response.md#reruns-after-the-mornings-fixes-2026-12-10) runs got as
few as 14 of 24. A run in equal temperament got 1 of 24. Method and
dates are in the [lab notebook](reference/measured-response.md).

## What is not done yet

- You cannot type a sentence and hear it. Speech starts from a recording.
- There is no installer, and it does not build on Windows.
- The app cannot see your patch cords.

## Something went wrong?

Open an issue. Say what you pressed, what you expected and what happened first. Add the output of
`./target/release/ps3300 --version`, your system and the log from the terminal, without the names and
folders you want to keep private. For a security problem, follow [SECURITY.md](SECURITY.md) instead.

## Come and play

**Do you own a PS-3300 FS?** You have what this project needs most: a second instrument. Let it warm up
for 45 minutes, then [run the tuning check](docs/tools/measuring.md#tune-the-panels) through an assistant
or [a typed command](docs/command-line.md). It plays twelve notes on each panel. Open an issue that says
how far yours is from the figures above.

**Made a sound you want to show off?** Save it as a preset, which is one file, and put it in an issue
with a line on how to play it.

**No synth?** Try the build on Linux, help it build on Windows, or mend the sentence in a guide that made
you stop.

Start with [CONTRIBUTING.md](CONTRIBUTING.md) and [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md).

## Where to read more

| If you want to | Read |
| :--- | :--- |
| Play | [Player guide](docs/player-guide.md), [Find a Sound](docs/find-a-sound.md) |
| Perform and record | [Voice and Stage](docs/tools/voice-and-stage.md), [Recording](docs/recording-guide.md) |
| Look something up | [The window](docs/gui.md), [Glossary](docs/glossary.md), [Presets](docs/presets.md) |
| Drive it from a program | [Tools](docs/tools/README.md), [The command line](docs/command-line.md) |
| Know the instrument | [Hardware](docs/hardware.md), [Hardware findings](docs/hardware-findings.md) |
| Work on the code | [Architecture](docs/architecture.md), [Development](docs/development.md), [Ideas](docs/ideas.md) |

## Licence and names

[MIT](LICENSE). Copyright (c) 2026 Matthew Stits.

Not made or endorsed by Korg. "Korg" and "PS-3300 FS" only say what the app works with.

The app builds on work by other people. [THIRD-PARTY-NOTICES](THIRD-PARTY-NOTICES) holds their licences,
and [Credits](docs/credits.md) says what was used for what. Three to name here:

- [VocalSet 1.2](https://doi.org/10.5281/zenodo.1442513), by Wilkins, Seetharaman, Wahl and Pardo,
  [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/). Changed: sung notes became the synth settings
  of Match's vowel table, and spoken excerpts steered four of the recordings.
- [GTSinger](https://github.com/GTSinger/GTSinger) ([paper](https://arxiv.org/abs/2409.13832)), by Yu Zhang,
  Changhao Pan, Wenxiang Guo and 15 others,
  [CC BY-NC-SA 4.0](https://creativecommons.org/licenses/by-nc-sa/4.0/), which does not allow commercial
  use. Some numbers in the code were set or fitted on its recordings: how head voice, fry, breathiness and
  unvoiced sounds are told apart, where a voice stands on its note, and the range of Match's three bands.
  [Credits](docs/credits.md#gtsinger) names each one. The MIT licence covers the code; no recording and no
  excerpt of GTSinger is in the tree; as far as GTSinger's licence reaches those numbers, they are offered
  under its terms.
- egui-wgpu 0.38.0, in `vendor/egui-wgpu`, used under Apache 2.0. Changed: two settings added, and one
  feature for tests.
