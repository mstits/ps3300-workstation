# Changelog

## 0.1.0 (unreleased)

The first public preview of PS-3300 Workstation, a desktop app and MCP server for the Korg
PS-3300 FS. It was measured on one instrument, and it is not made or endorsed by Korg.

### Added

- **The panel on screen.** Edit all three panels and the mixer, with undo. Plan patch cords, which
  you then plug in by hand.
- **Presets.** Start from a factory preset or save your own. A stored program is backed up before it is
  overwritten.
- **Tuning.** Measure and correct the synth's tuning, or use just intonation, meantone or a Scala
  file.
- **Gestures.** Play gestures, harmonic series and MIDI files that retune the synth as they go.
- **Voice.** Sing or talk into a microphone and the synth answers, in eight Stage modes. Sing holds a
  tuned chord on your note, and Robot says your words on a flat one.
- **Chirp.** A mode that answers a held key in beeps and whistles. It comes with four
  characters, Chirp, Bright, Low and Bramble, and can learn another from your own WAV files.
- **Sentences.** The synth speaks sentences planned from a recording, from the keys, and a tune you hum
  or write can bend them.
- **A sound under the keys.** Record a tap on a glass or any short sound, choose one of up to three ways
  to play it, and add a breath of your own.
- **Loops and recordings.** Layer what you play, and save it as WAV files.
- **Measuring.** Read a note's pitch, level and harmonics, compare a sound with a recording, and
  search for a closer match.
- **Assistants.** Connect an MCP client to the synth's tools, or run any of them from a shell. The person
  at the window can always take over.
- **Safety.** A PANIC button, a speaker saver, a level guard, and a limit on how much connected
  programs can play.
- **Call audio.** An optional macOS driver that sends the synth into a video call.
- **Showcase.** Scripts that play a 15-minute piece and twelve ten second clips, to film or record.
- **Notices.** `THIRD-PARTY-NOTICES` holds the licences of the work by others that the app builds on.

### Known limits

- Your synth may differ from the one measured. Calibrate it before you trust a tuning.
- The synth makes the sound, not the app. Without it you can edit patches, but not hear them.
- Speech is experimental, and the words are not always clear. It can't be made from typed text.
- A connected program writes over a program stored in the synth only once you allow it in the window.
  The switch is off at every launch, and with no window open no program can write one.
