# Listen: what a change did

`listen` puts a sound into figures over time. Give it one sound and it says what is there. Give it
the sound from before a change too and it says what the change did, octave by octave, and when in
the note. It plays nothing, writes nothing and needs no [control](../glossary.md#control).

It gives figures and no judgement: it does not say that a sound is good, and it returns no picture.

## Describe one sound

```json
{"sound": {"input": "synth", "seconds": 5}}
```

A side is a saved take or a stretch of the last minute. For an external WAV, use
its full path in the [input folder approved for this launch](../clients.md#let-a-client-open-a-reference-file).
Save folders grant no read access. Each saved microphone or unclassified take in
`sound`, `before` or `repeats` requires [Allow saved takes](../clients.md#microphone-access).

| Field | With | What it does |
| :--- | :--- | :--- |
| `take` | | A take id from `ps3300://takes` or a `.wav` path under `recordings/` or the approved input folder |
| `input` | | `synth` or `mic`: what that input heard in the last 60 s |
| `start_s` | `take` | Where to start reading, seconds into the file. Default 0 |
| `ago_s` | `input` | How many seconds ago the stretch began. Default `seconds`, so that it ends now |
| `seconds` | both | How much to read, 0.1 to 60. Default: a take to its end, an input 10 |

The answer gives the level, the peak, where the sound starts, the note if one is held, and the
level in each octave from 31.5 Hz to 8 kHz, for the whole and for every 0.25 s. The lowest octave,
22 to 45 Hz, holds the fundamentals of the notes C1 to F1. Silence is read like any other sound.

The start is the first moment that stands over the noise at the head of the recording. How much
silence comes before the sound, or how long the sound lasts, does not move it. What leads in is
taken for noise when it lies at least 20 dB under the loudest, or 30 dB when the recording opens on
digital silence. Anything nearer counts as sound, so a very noisy recording reads as already
sounding.

## Compare with the sound before

```json
{"sound": {"input": "synth", "seconds": 5}, "before": {"take": "pad-before"}}
```

Play the same notes for both. Every figure is `sound` minus `before`. The two are lined up on their
onsets, so a silence before one of them makes no difference.

The input keeps 60 s and no more. If you may need longer than that to make the change, save the
before with [`capture_last`](measuring.md#keep-what-you-just-heard) and give it as a take. A stretch
that is gone is refused, and the refusal names the oldest second still held.

The answer has three parts: one sentence, the figures as JSON, and the files read. The figures:

| Field | What it holds |
| :--- | :--- |
| `octaves` | For each octave, its level in both and the change twice: `as_recorded`, and `level_matched` with the two brought to one level first. The second is the change of tone |
| `level`, `peak_db` | The change of the whole sound's level and of its peak |
| `moves_in_one_and_not_the_other` | Each time an octave rose or fell by more than 6 dB in one sound and stayed in the other: when, how far, and in which. A note that comes in late shows here. At most 12, the largest; `smaller_moves_left_out` counts the rest |
| `steps` | The change every 0.25 s from the onset, for the whole and for each octave |
| `notes` | The held note on both sides and its cents, or `notes not checked` when either side is a chord, a line or unclear |
| `warnings` | Names the affected sound, before or repeat for possible clipping, a stopped input, a take cut at 60 s, invalid samples or channels that cancel. The sentence points here when there are warnings |

If a sample in the selected stretch reaches −0.5 dBFS or higher, `listen` warns of possible
clipping and still returns the figures. For multichannel files it checks the first eight channels
individually as well as the mix. A normalized file can also reach this level. Clipping can add
harmonics, so check the input gain and repeat the recording before attributing a brighter sound
to the patch.

A move has a start, `at_s` from the onset, and an end, `until_s`, when it takes more than two
steps. It goes on until the octave turns back by more than 6 dB, so a slow fade is one move and
small beating on it does not cut it up. When the other sound goes part of the way too, the move is
marked `more_than_in_the_other` and `db` is how much further it went.

A sound turned down reads as one level change and no change of tone. An octave marked `at_least`
is too quiet to compare on one side, so the change is that much or more. An octave is too quiet
when it lies more than 45 dB under its own sound, or is lost in the noise heard before the onset.
When both sides are, or when the noise on one side is louder than what the other side holds, it is
not compared. Octaves past the file's top frequency are left out, and `octaves_left_out` names
them. A change of the whole level that no octave shows is said as that: it lies under 22 Hz or
over 11 kHz.

Two sides that each hold one note, more than half a semitone apart, are refused with both named.
Their octaves would show the notes and not the change. Whole octaves apart they are compared, and
the sentence says so: a panel an octave down under the same key reads that way, and so does
another key.

The two are compared for as long as both last. When one recording is longer than the other by more
than half a second, and by more than a tenth, the sentence gives both lengths and how much was
compared.

If a side was already sounding at its first sample, its start is not known. The two may then be
different parts of a note, one of them further into its decay, and the sentence opens with that.
The octaves are still compared, but no times are given.

## Is it more than wobble?

Play the same patch twice and the two takes differ. `listen` knows by how much only if you give it
such takes:

```json
{"sound": {"take": "pad-after"}, "before": {"take": "pad-before"}, "repeats": ["pad-before-2", "pad-before-3"]}
```

- `repeats` are takes of the before patch, played again unchanged with the same notes, at most 8.
  They are read over the before's `start_s` and `seconds`. One that is already sounding at its
  first sample where the before is not, or the other way round, is refused: it would hold two parts
  of the note against each other and call the difference wobble.
- Each change then has a `wobble_db`: the largest minus the smallest of that figure over the before
  and its repeats.
- A change is `outside the wobble` when it passes `wobble_db` by a margin: 2.5 dB with one repeat,
  shared among more (1.25 dB with two, 0.5 dB with five). A few takes show less than all the patch
  moves by. The margin is a choice and not a measurement of your patch. Anything else is
  `not told apart`.
- A move is `not told apart` when a repeat makes it too: in the same octave, the same way, within
  0.5 s, and at least three quarters as far. A patch that makes such a move at a different time in
  each take is therefore still named; more repeats make that less likely.
- Without repeats the answer says `one take, wobble unknown`. No stored figure stands in, since
  one patch can hold still where another beats slowly.

## Limits

- Levels are RMS in dBFS with no weighting for the ear. Two sounds at one RMS level can still
  differ in loudness.
- An octave's edges cross over a third of an octave, so a few cents of drift on a note at an edge
  does not read as a change of tone. A change close to an edge shows partly in both octaves.
- The steps are 0.25 s, and a time is right to one step. The start of a slow rise is the step in
  which the octave can first be heard. A comparison leaves out a step that ends within 0.1 s of the
  end of the recording, because the cut there reads as a click.
- A sound that starts at once spreads for a moment into the octaves beside its own. An octave heard
  only during such a start later in the sound, and at least 15 dB under it, is taken for that and
  not listed.
- A second key on an overtone of the first, such as the twelfth above it, reads as one held note.
- A stereo file is read as the mean of its channels.
- It does not name hum, noise or beating.
