# PS-3300 Workstation: the guide

**A voice under every key.** PS-3300 Workstation is a window, a set of tools and a lab notebook for
the Korg PS-3300 FS, a synthesizer with three panels and 49 keys. Your computer moves the knobs. Every
sound comes from the synth.

This is a preview, measured on one instrument. It is not made or endorsed by Korg.

## If you want to play

Read these in order.

1. [Hear it](audio/README.md): twelve recordings of the instrument. You need no synth and nothing
   installed.
2. [Getting started](getting-started.md): build the app, connect the synth, check the sound.
3. [The first five minutes](first-five-minutes.md): play a sentence from the keys, with no knowledge
   of synthesizers.
4. [Player guide](player-guide.md): characters, words, movements and recordings.
5. [Find a Sound](find-a-sound.md): change one dial at a time and hear what it did.
6. [Record the PS-3300](recording-guide.md): keep what you played.

Any word you do not know is in the [glossary](glossary.md).

**Something wrong?** [Troubleshooting](getting-started.md#troubleshooting) goes by what you see.
**A sound that will not stop?** Press PANIC: [Control and safety](control-and-safety.md).

### On stage or in a call

- [Before a session](before-a-session.md): a short rehearsal, and how far to trust each part.
- [Eight voices for Stage](voice-designs.md): what to play and say with each one.
- [Playing the synth into a video call](video-calls.md): routing, and a private check first.
- [Pulse on Stage](pulse.md): two notes that beat against each other as a slow rhythm.

### Look something up

- [The window](gui.md): every part of it.
- [Presets](presets.md): the 74 factory presets, and your own.
- [Sound Lab](sound-lab.md): sketch, compare and measure sounds.
- [Tuning drift since power-on](drift-and-reconciliation.md): a check about every ten minutes.
- [Showcase](showcase.md): a 15-minute piece and twelve ten second clips that scripts play.

## If you build things

Read these in order.

1. [Hardware findings](hardware-findings.md): what the synth was measured to do, in short. Start
   here if you read only one.
2. [PS-3300 hardware](hardware.md): the current values, each linked to its run.
3. [Architecture](architecture.md): six crates, one process that drives the synth, one 100 Hz worker.
4. [Control and safety](control-and-safety.md): who may play, what stops a sound, who can connect.
5. [Tools](tools/README.md): the 67 tools a program can call, and [connecting a client](clients.md).
6. [Development](development.md): build, test, package, add a tool.
7. [The lab notebook](../reference/measured-response.md): every run, with its method, date and numbers.

### Also for engineers

| Page | What it holds |
| :--- | :--- |
| [The command line](command-line.md) | Every tool from a shell |
| [Resources and prompts](resources-and-prompts.md) | What the server offers to read |
| [Planned speech](planned-speech.md) | How a recording becomes a phrase the three panels can say |
| [MCP tools by source file](mcp-tools.md) | The same tools as the index, with the file each lives in |
| [Ideas](ideas.md) | Six ideas for the instrument, and how far each got |
| [Hyper-modulation](hyper-modulation.md) | A design study for faster control. Most of it is a proposal |
| [Voice corpus](../corpus/voice/README.md) | The four synthetic voices the tests replay |

### Lab records

Long, dated, and written for someone repeating the work. They keep the numbers of the builds they
were measured on.

- [Clearer speech](speech-decision.md)
- [A vowel across three panels](performance-research.md)
- [The second half of Find a Sound](find-a-sound.md#hardware-evidence-december-24)

## Terms

[MIT licence](../LICENSE). [Credits](credits.md) name the voice recordings, figures and code by others, and the
terms of the recordings here.
