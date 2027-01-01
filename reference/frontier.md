# Frontier: what this unit might do that nobody has tried

Written 2026-12-11. Each idea names the fact it rests on, what is unknown, and the first probe.
The probes run through the app, touch only the edit buffer (never a program slot), and
run under the speaker saver.

## What we know the machine is

- Three PSU-3301 panels of 48 keys: 144 voices, each key with its own filter, envelope and
  amplifier. Pitch comes from 12 tone generators per panel, one per pitch class, each with its
  own TEMPERAMENT pot (about ±100 cents nominal, 10-bit in a 41h dump, steps of about 0.95
  cents). Octaves of a pitch class on one panel share that pot. FINE moves a whole panel about
  ±100 cents.
- The 640-byte edit-buffer image maps 43 fields per panel and 12 in the mixer. Roughly 120 bytes
  per panel are unmapped. In the Init program 2 per panel and 1 in the mixer are non-zero, and
  the synth keeps whatever it is sent (round trip of 2026-12-09).
- 41h dumps streamed at 1 to 20 a second made no clicks. Faster rates are untested.
- The keyboard sends no velocity. Whether the sound responds to MIDI velocity, pitch bend, RPNs or
  CCs outside the implemented set is untested.
- The app hears the synth (audio hub, synth input) and a voice (mic input) on one clock.

## 1. Archaeology: map what Korg did not document

The cheapest way to new sounds is finding controls nobody knows exist.

- **Unmapped bytes.** Under a held chord, set each unmapped byte of the image in turn to a few
  values (0, 1, 64, 127, 255 where the packing allows), send the dump, record 1 s, put the byte
  back. Score pitch, spectrum centroid, level and envelope against the baseline. A byte that
  moves anything is a hidden parameter. Fully automatic, about 360 bytes times 5 values times
  1.5 s, roughly 45 minutes unattended.
- **Every CC, every channel.** The same sweep over CCs 0 to 127 on channels 1 to 3 and Global,
  including the ones the implementation chart leaves out.
- **Velocity, pitch bend, RPN 0 and 1, aftertouch, program change mid-note.** One take each.
  Velocity per key would make the 144 voices individually loud or soft; pitch bend per panel
  would give wide glides without COARSE steps.
- **Limits.** Highest clean 41h rate (20, 40, 60, 100 a second), CC rate before the synth chokes,
  144 simultaneous note-ons, and the jitter of each. These set how fast any idea below can move.

## 2. The 144 voices as an additive resynthesizer

If velocity or the per-key envelope gives per-key level, the machine is a 144-partial additive
instrument with analog filters on every partial. Take any recorded sound (a voice from
corpus/voice), find its partials, place each on the nearest key and pull it into tune with that
pitch class's pot. A sung "ah" becomes a frozen analog organ chord that has the vowel's spectrum.
The listening loop then trims pots and levels until the synth's spectrum matches the source.

## 3. Rhythm from tuning alone

A pot detunes all octaves of a pitch class by the same cents, so the beat rate between two panels
doubles with each octave. One detune between LEFT and CENTER on four held C's gives beats at, for
example, 1, 2, 4 and 8 Hz: a rhythm with no sequencer, no envelope and no LFO. Twelve pitch classes
times three panel pairs give 36 independent beat clocks. A chord whose beat rates stand in the
chord's own ratios (4:5:6) makes harmony and rhythm the same number.

Planned by `hold_beat_clocks` (`crates/ps3300-core/src/beat_clocks.rs`, dry run only so far). Two
corrections from building it. The 36 clocks are not independent: on one pitch class LEFT to CENTER
and CENTER to RIGHT fix LEFT to RIGHT, so about 24 are free, and the planner refuses a third that
does not add up. The four octaves are not four rhythms: one held pair already beats at r, 2r and 3r
on its first three partials, the upper keys reinforce those bands, and the whole repeats at r. A
drift of 1 cent on one key costs 0.076 Hz at C3, not 0.15 (that is C4, or two C3 keys drifting
apart).

## 4. The synth that listens to itself

Feed the synth input, not the mic, into Sing or Voice. The chord it plays becomes the pitch it
hears next. With a small rule (follow the loudest partial, or the roughest pair), it walks
through harmony on its own: a closed loop between analog voices and their own analysis. The level
guard and a hard time limit keep it safe.

## 5. Swarm and condensation

All 144 keys held, 36 pots and three FINE controls each on their own smooth random walk, a cloud
a few semitones wide; keys outside a target chord drop out while the walks shrink onto just
intonation and the beat clocks of idea 3. Builds on play_trajectory with resolution "fine"; needs
a generator, since 60 s at 20 dumps a second is 1200 keyframes.

## 6. Unattended sound design

With the voice replay rig and the measure tools, an assistant can propose a patch, play it, measure it
against a reference, and iterate overnight, leaving a report and the best patches as presets
(never written to a slot without the player's OK).

## Order

Archaeology first: it is automatic, needs no one at the synth, and every later idea gets bigger if
it finds per-key level, pitch bend or a hidden parameter. Then 3 and 4, which need nothing new from
the hardware. Then 2, which depends on what 1 finds.
