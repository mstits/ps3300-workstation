# Showcase: one long piece and twelve short clips

Scripts in `scripts/showcase/` play the synth through the workstation, so that you can film or record it:

- [Thirty-Six Strings](#thirty-six-strings), a 15-minute piece.
- [Twelve clips](#twelve-clips-of-ten-seconds) of about ten seconds, one idea each.

Each script talks to the app at `127.0.0.1:3300/mcp`, the way an assistant does. All of it is original
material but for "Row, Row, Row Your Boat", whose tune was printed in the 1880s.

## Twelve clips of ten seconds

| Script | What it plays | Open in the window first |
| :--- | :--- | :--- |
| `panel_moves.py` | Ten seconds in D. The panels take turns, then play together, and the knobs, selectors and switches that shape the sound move in one call | The front panel |
| `swelling_chord.py` | Three panels enter one after another and open into a wide C major chord with an added 9th | The front panel |
| `cloud_lands.py` | All 49 keys on all three panels, out of tune, then five notes of them that come into tune | **Stage**, with **DISPLAY** at **RINGS** |
| `chirp_chatter.py` | Five keys on Chirp, from calm to wild. Its phrases are made as they play, so no two takes are alike | **Stage** |
| `says_a_sentence.py` | The synth says "the black cat slept on the chair" four times: as spoken, on one note, with a larger body, and as spoken again | The front panel or **Voice Field** |
| `sings_the_rhyme.py` | The synth sings "Row, row, row your boat", words and all, once through | The front panel or **Voice Field** |
| `tap_a_glass.py` | One short tap becomes an instrument: the tap, a tune of taps, and one that goes on as a breath | The front panel |
| `vowel_round.py` | The three panels sing "Row, Row, Row Your Boat" as a round, on its vowels and with no words | **Vowels** |
| `voice_chords.py` | A generated voice sings three notes, and Sing mode answers each with a tuned chord | **Stage** |
| `loop_layers.py` | A bass, chords and a run, each recorded as a layer of the loop, then a tune over them | **Stage**, on **PATCH**, with **DISPLAY** at **LOOP** |
| `ask_watch_undo.py` | Three changes to the sound while a waltz plays, then three undos | The front panel |
| `chords_in_tune.py` | Nine chords on eight roots, each tuned on a silent panel before it sounds | The front panel |

Run one like this:

```bash
python3 -I scripts/showcase/panel_moves.py --dry-run
python3 -I scripts/showcase/panel_moves.py --name panel_moves_take1
```

| Option | What it does |
| :--- | :--- |
| `--dry-run` | Ask the app what each call would do. Nothing plays and nothing is written. Only the calls that have a dry run are made |
| `--name` | Also record it with `record_session`, under this new name: letters, digits, `-` and `_` only |
| `--print` | Print the calls as JSON and connect to nothing |
| `--as` | `tap_a_glass.py` only: the name its sounds are kept under. Default `Synth glass` |

Before you play one:

1. Start the app with the synth connected in multi-channel MIDI mode, and turn your speakers down.
2. Turn the Stage mode off and stop whatever else plays. A clip does not start while a Stage mode, a
   gesture, a MIDI file or another job is on. It says what is on, and that goes on playing.
3. Open the view in the table, then leave the window alone. A touch there takes control back and stops
   the clip.
4. Run [`calibrate_tuning`](tools/measuring.md#tune-the-panels) before `panel_moves.py`,
   `cloud_lands.py`, `says_a_sentence.py`, `sings_the_rhyme.py`, `vowel_round.py` and `chords_in_tune.py`.
5. Mute Call before `says_a_sentence.py`, `sings_the_rhyme.py` and `tap_a_glass.py`.
6. Plug the synth into the app's audio input before `loop_layers.py` and `tap_a_glass.py`. Save a loop you
   want to keep before `loop_layers.py`, because it clears the loop.

`loop_layers.py` always records, with or without `--name`.

### How a clip ends

| What happened | What the script does |
| :--- | :--- |
| The clip is over | Your sound comes back |
| The app refuses it before its first sound | What plays goes on. No PANIC is sent |
| You touch the window, or another program takes control | The clip stops and sends no PANIC, because you may be playing |
| You press a key on the synth during the ten seconds of `chirp_chatter.py`, `says_a_sentence.py`, `sings_the_rhyme.py` or `tap_a_glass.py` | The clip stops and your sound comes back. No PANIC is sent |
| Ctrl-C, a lost connection or another error while it sounds | It sends PANIC. If your sound is not back after that, press **Back to your sound** in the window |

If PANIC comes from somewhere else, the sound stops. `chirp_chatter.py`, `says_a_sentence.py`,
`sings_the_rhyme.py`, `tap_a_glass.py` and `voice_chords.py` then end with an error. The others do not
notice, and end as if the clip had played.

### The tap

The synth makes the tap of `tap_a_glass.py`, so call it a tap and not a glass. The first time, before the
ten seconds, the script plays it, puts your sound back and has the app fit the tap to the synth. That
takes a few seconds. The fitted sounds stay in the app's list, and the next run starts from them. If
somebody stops the tap, nothing is kept under the name, and the script says who stopped it.

To use a recording of a real tap, put the WAV in a folder of its own. In the window open **Settings > Files
and assistants > Input folder…**, choose that folder and press **Allow input folder**. It stays allowed until the
app closes. Then run `play_a_tap.py`, which needs a name in `--as` and has no `--print`:

```bash
python3 -I scripts/showcase/play_a_tap.py /full/path/TAP.wav --as "My glass"
```

The recording itself is never played. The ten seconds after it are those of `tap_a_glass.py`.

### Say what is heard

Every sound is the synth, with two exceptions. In `loop_layers.py` the computer repeats the layers. The
voice of `voice_chords.py` is a take that [comes with the source](../corpus/voice/README.md), made by a
script: if you lay it beside the chords, call it a generated voice. `ask_watch_undo.py` sends the calls an
assistant would, and no assistant takes part. The swelling chord makes the same moves each time, and the
instrument need not sound the same each time.

The clips have been tested offline, [without a synth](development.md#the-showcase-tests). No take of them
is published yet.

## Thirty-Six Strings

Thirty-Six Strings is a 15-minute piece of original material that shows the PS-3300 holding just
intonation across its three panels. A script builds the score, plays it through the workstation
and records it with `record_session`, so every take has a manifest. No recording is published yet.

## Run the piece

```bash
python3 -I scripts/showcase/thirty_six_strings.py --dry-run
python3 -I scripts/showcase/thirty_six_strings.py --name thirty_six_strings_take1
```

The first command plays and records nothing. It calls only the `dry_run` forms of
`set_microtuning`, `play_midi_file` and `hold_beating_drone`. It prints the timeline, each plan,
the sound the piece asks of the governor, and the tolerances.

Before either command:

1. Start the app and leave its window open. The script talks to it at `127.0.0.1:3300/mcp`.
2. Let the app read the score. In the window open **Settings > Files and assistants > Input folder…**, choose the
   folder `scripts/showcase` of your copy of the source and press **Allow input folder**. Do it again after
   each start of the app. Without it the app refuses the MIDI file.

Before a real run, also:

1. Connect the synth and put it in multi-channel MIDI mode ([Getting started](getting-started.md)).
2. Set a sustained patch on all three panels with no MG on pitch. Put LEFT at CENTER's footage.
3. Run `calibrate_tuning` right before the take ([Measuring](tools/measuring.md#tune-the-panels)).

A real run stops before the first note if the synth is not connected or not in multi-channel mode. It
also asks the app first whether it would play the score, and stops there if the folder is not allowed.

| Option | What it does |
| :--- | :--- |
| `--dry-run` | Call only the dry runs and print the plan |
| `--name` | The `record_session` name. Default `thirty_six_strings_` and the UTC date and time |
| `--smf` | The score file. Default `scripts/showcase/thirty_six_strings.mid`, built if missing |

## The score

The score is a Standard MIDI File built from lists in Python, with the standard library only. It
needs no download and builds the same bytes every time.

```bash
python3 -I scripts/showcase/thirty_six_strings_score.py
```

It writes `scripts/showcase/thirty_six_strings.mid` at 60 BPM, so one beat is one second. After
the tempo track, track 1 is the glide chord, track 2 the progression and track 3 the melody.

## The three movements

| Time | Movement | What plays |
| :--- | :--- | :--- |
| 0:00 | I Glide | A chord, C3 G3 C4 E4 G4 Bb4, on all three panels. `set_microtuning` steps all 36 pots from 12-TET to 7-limit JI on C, in 24 calibrated steps 5.5 s apart. The last lands at 2:12, so the just chord sounds for 14 s before the chord ends at 2:26 |
| 2:30 | II Rotation | 60 chords, 7 s apart, through `play_midi_file` with `tuning: adaptive_ji` and `ji_limit: 7`. Each chord plays on a silent panel tuned first to just ratios above its bass |
| 9:30 | III Pulse | All 36 pots go back to 7-limit JI on C. From 9:31 `hold_beating_drone` holds C3 on RIGHT and C4 on CENTER, and trims CENTER's FINE so the pair beats at 60 BPM. From 11:00 LEFT plays a melody over the pair |

The tools, one page each: [Playing](tools/playing.md), [Beats](tools/beats.md),
[Patches and presets](tools/patches-and-presets.md) for `set_microtuning`, and
[Sessions](tools/sessions.md) for `record_session`. Terms such as JI, pot and footage are defined
in the [glossary](glossary.md).

## Why the panels are split this way

The piece wants two things, and each takes panels:

- A beat-locked pair needs two panels. FINE moves every note of a panel, so the servo trims one
  panel against another.
- The rotating tuning needs two: one sounds while another retunes in silence.

Three panels cannot do both at once. So movement II has all three panels, and it ends when the pair
starts. In movement III the free panel plays a line in one fixed tuning, which a melody over a
tonic drone needs anyway. A single panel cannot rotate: retuning it would bend its own sounding
notes.

Three details make this work:

- `hold_beating_drone` keeps holding while a MIDI file plays only on the panel it leaves free. The
  melody goes to LEFT with `groups`.
- `set_microtuning` takes `custom_cents` with `use_calibration`, so each glide step is calibrated.
- The melody stays at C5 and above, an octave over the pair's upper note. With LEFT at CENTER's
  footage, no melody partial reaches the band where the drone reads the beat.

## If something goes wrong

On a refusal, a dropped connection, a timeout or Ctrl-C, the script sends PANIC and stops the
recording on a new session, so the manifest still lands. Then it raises the error that stopped
the piece.

## Results

The piece has played start to end on the synth and written a manifest. The lab notebook holds the
measurements of that run and of movement II's plan under the shipped pot law table:

- [Evening runs](../reference/measured-response.md#evening-runs-2026-12-10): the full run.
- [Table-mode JI on the wide table](../reference/measured-response.md#table-mode-ji-on-the-wide-table-2026-12-10):
  movement II's dry run.

## Limits

Running it:

- No recording is published.
- A real run needs the synth. The script refuses to play without it.
- Nothing in the piece recalibrates, because a calibration sounds. Under the pot law table each
  key's offset drifts by up to about 1 cent over minutes, so calibrate right before each take.

Reading the plan:

- Each dry run reads the patch as it is now, not as the steps before it would leave it.
- Movement II's predicted beats are a floor, not a measurement. On the synth every chord of the
  full run beat faster than predicted. See [Playing](tools/playing.md#limits).
- The tolerances the dry run prints come from the pot step, the pot law and FINE's step:
  [Tuning and the pot law](hardware.md#tuning-and-the-pot-law).

## Sources

- The score, the runner and their tests: `scripts/showcase/`. How to run the tests:
  [Development](development.md).
- Synth behaviour: [Hardware](hardware.md).
