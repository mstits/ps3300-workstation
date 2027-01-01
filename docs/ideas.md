# Ideas

Six ideas for what this unit could do beyond editing a patch. One is done, four are built as tools
and have run on the synth, and one is open. Each rests on a hardware fact in [hardware.md](hardware.md).

| Idea | Status | Start from |
| :--- | :--- | :--- |
| [1. Map what Korg did not document](#1-map-what-korg-did-not-document) | done | [Attack bit 7 hold](hardware.md#attack-bit-7-hold) |
| [2. The voices as an additive resynthesizer](#2-the-voices-as-an-additive-resynthesizer) | open | `play_spectrum`, [tools/playing.md](tools/playing.md) |
| [3. Rhythm from tuning alone](#3-rhythm-from-tuning-alone) | built as a tool | `hold_beat_clocks`, [tools/beats.md](tools/beats.md) |
| [4. The synth that listens to itself](#4-the-synth-that-listens-to-itself) | built, run on the synth | [tools/voice-and-stage.md](tools/voice-and-stage.md) |
| [5. Swarm and condensation](#5-swarm-and-condensation) | built as a tool | `run_swarm`, [tools/playing.md](tools/playing.md) |
| [6. Unattended sound design](#6-unattended-sound-design) | built as a tool | `search_patch`, [tools/search-and-atlas.md](tools/search-and-atlas.md) |

## 1. Map what Korg did not document

**Done.** The archaeology probe ran in full and found one new control: the
[attack bit 7 hold](hardware.md#attack-bit-7-hold).

The probe holds a three-key chord, one key per panel, and changes one thing at a time. It sets
each unmapped byte and spare bit of the [edit buffer](glossary.md#edit-buffer), sends each CC the
implementation chart leaves out, and plays other messages. Anything that moves a reading is
measured again. It touches only the edit buffer, never a program slot, and every image it sends
passes the [speaker saver](glossary.md#speaker-saver).

What it found:

- Bit 7 of each panel's EM ATTACK high byte holds a struck key silent until it is cleared.
- An unmapped byte, offset 24 of the LEFT block, lowers LEFT by 2.0 dB at any nonzero value. The
  same byte on CENTER and RIGHT does nothing.
- CC 120 and CC 123 on channel 1 silence LEFT, and CC 64 lengthens its release.
- Velocity, pitch bend, aftertouch and notes off the keyboard move nothing.
- Dumps up to 100 a second stay clean. With all 147 keys held, each of the 36 lowest-octave keys
  read as sounding.

[Archaeology full run, 2026-12-12](../reference/measured-response.md#archaeology-full-run-2026-12-12).
Raw data: [reference/archaeology/](../reference/archaeology/). To run the probe:
[development.md](development.md). What the probe did not cover is under [Limits](#limits).

## 2. The voices as an additive resynthesizer

**Open.** It needs a level for each key, and none has been found.

The idea: take a recorded sound, find its partials, place each on the nearest key, and pull it into
tune with that pitch class's TEMPERAMENT pot. A listening loop then trims pots and levels until the
synth's spectrum matches the source. With a level per key, the three panels would form an additive
instrument with an analogue filter on every partial.

- The synth ignores velocity, and the archaeology probe found no other per-key level.
- One pot tunes every octave of its pitch class on a panel, so two partials of one class on one
  panel cannot be tuned apart. Three panels give three tunings per class.
- `play_spectrum` already plays partials 1 to 16 of a harmonic series on one panel, tuned through
  the [pot law](glossary.md#pot-law), every partial at one level.

Next: find a per-key level. The hold bit and the mixer act on a whole panel.

## 3. Rhythm from tuning alone

**Built as a tool.** `hold_beat_clocks` plans beat clocks; `hold_beating_drone` holds one live.

A pot moves every octave of its pitch class by the same cents, so the [beat](glossary.md#beat) between
one key on two panels doubles with each octave up. Held keys become clocks: rhythm with no
sequencer, envelope or LFO. A chord whose beat rates stand in its own ratios (4:5:6) makes harmony
and rhythm the same numbers.

- `hold_beat_clocks` plans and sends nothing: a call must pass `dry_run: true`.
- `hold_beating_drone` holds one beating pair and trims FINE with a servo to keep its rate.
- Clocks on one pitch class are not independent. LEFT to CENTER and CENTER to RIGHT fix LEFT to
  RIGHT, so the planner refuses a third clock that does not add up.
- A held pair also beats on its higher partials, at whole multiples of its rate.
- A hold within 1 BPM wants a FINE step under about 0.5 BPM: hold at 8', or on a coincident
  partial near 65 Hz. [Night runs, 2026-12-10](../reference/measured-response.md#night-runs-2026-12-10)

Next: hold several clocks live at once, with the pots sent by dump.

## 4. The synth that listens to itself

**Built, 2026-12-15, and run on the synth, 2026-12-19.** A rule that only follows comes to rest on
one note. One that answers hard, or one with a motion whose speed the heard pitch sets, keeps moving.
[The runs](../reference/measured-response.md#the-synth-hearing-itself-and-the-swarm-2026-12-19)

The idea: feed the synth's own output into Sing or Voice mode in place of the mic. The chord it
plays becomes the pitch it hears next. With a small rule, such as following the loudest partial or
the roughest pair, it walks through harmony on its own.

The code is there: five [policy](glossary.md#policy) inputs read the hub's synth input through the same
analysis the mic gets: `synth_level_dbfs`, `synth_pitch_midi`, `synth_pitch_hz`,
`synth_band_dbfs` (with its own `band_hz`, allocated into a synth band list kept apart from the
mic's) and `synth_hf_centroid_hz`. A synth has no formants and no articulation, so there is no
formant, unvoiced or consonant input for it. `run_policy` refuses a synth-reading policy until a
synth input is open, `update_policy` refuses to swap one into a run started without it, and a
rule that reads the synth closes a loop, since it hears what it is playing. The level guard,
the speaker saver and the run's own length cap that loop. The inputs are in
[tools/voice-and-stage.md](tools/voice-and-stage.md) and the `run_policy` tool details.

Next: a chord whose panels hear each other.

## 5. Swarm and condensation

**Built as a tool, 2026-12-16:** `run_swarm`. On the synth, 2026-12-19, every note of the chord it
ended on sat 1.3 to 4.1 cents over its landing.
[The runs](../reference/measured-response.md#the-synth-hearing-itself-and-the-swarm-2026-12-19)

`SwarmWalk` in ps3300-core writes the walks. It walks every panel's 12
TEMPERAMENT pots and its FINE control in one seeded pass, each pitch class a
share of the spread at a time, so the walks stay slow and continue across
legs. A leg before halfway holds every key; from halfway on it holds only the
chord's pitch classes. The chord's classes condense onto the offsets in
`landing`, the just intonation, while the rest walks back to equal
temperament, and the spread narrows from three hundred cents to the jitter
left at the end. Each leg is one trajectory of `LEG_MS`, so a minute of walk
chains into as many as asked.

The idea: hold every key, and put the 36 pots and three FINE controls on slow random walks, a cloud
a few semitones wide. Then drop the keys outside a target chord while the walks shrink onto just
intonation and the beat clocks of idea 3.

- `play_trajectory` with fine resolution already streams FINE and each panel's 12 pots as 10-bit
  dumps.
- A [trajectory](glossary.md#trajectory) lists its keyframes one by one and lasts at most 60 s, so a long
  walk needs a generator that writes and chains them.
- Inside the shipped pot table a pot sounds from about -35 to +37 cents. A cloud several semitones
  wide has to move FINE or COARSE too. [Tuning and the pot law](hardware.md#tuning-and-the-pot-law)

Next: the beat clocks of idea 3 under the chord it lands on.

## 6. Unattended sound design

**Built as a tool.** `search_patch` proposes patches, plays and measures each against a reference,
and keeps the better one, with nobody at the synth.

- It searches 1 to 8 knobs as a [job](glossary.md#job). A candidate is kept only when it and a
  confirming take each beat the incumbent by more than the measured noise.
- One search runs at most 120 takes and 10 minutes, and leaves the synth on the best patch.
- With strategy `agent`, `search_propose` lets an [assistant](glossary.md#assistant) choose the candidates. The
  atlas tools, `rate_sound` and `query_atlas`, keep and find the sounds worth keeping.
- The [governor](glossary.md#governor) caps takes and sound time for every session together, so the loop
  cannot play all night. Its default budget holds one search near 60 takes.
- `write_program_slot` writes a slot only once the person has turned on **Allow program writes** in the
  window, and only when its `confirm` repeats the slot label.

Next: a driver that chains searches inside the governor's budget and saves each winner with
`save_preset`.

## What to try next

The archaeology ran first because it needed no one at the synth and could change every later idea.
It found no per-key level, so idea 2 waits. Next is the live hold of several beat clocks (idea 3's next step).

## Limits

- The archaeology probe did not run its RPN items. They need a pitch-bend range to read, and pitch
  bend moved nothing.
- The probe refuses program changes, so a program change under a held note was not tried.
- Every status above is as the code stands. Idea 2 has no code behind it yet. Ideas 4 and 5
  ran on one unit, with one chord and one seed for the swarm.

## Sources

- [hardware.md](hardware.md) for every hardware figure, each linked to the lab notebook.
- [reference/measured-response.md](../reference/measured-response.md), the lab notebook.
