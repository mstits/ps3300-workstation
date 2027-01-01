# Voice and Stage

Sing or speak into a mic and the synth answers. You can record a voice take and turn it into a
patch or a played line, or run a live [policy](../glossary.md#policy) that moves knobs from the
voice every 10 ms.

| Tool | What it does |
| :--- | :--- |
| `capture_voice` | Records a hum or a sung line and reads its notes, vibrato and formants |
| `voice_to_patch` | Turns a take into a sparse patch, with a reason per field |
| `voice_to_trajectory` | Turns a sung line into a [trajectory](../glossary.md#trajectory) that plays it |
| `voice_to_gesture` | Turns a vocal gesture into a one-key trajectory, keeps [how it moved](#play-a-movement) (`save_expression`), or makes a short sound (`play_from_a_key`) or up to 4 s of speech (`say_from_a_key`) playable from the keys |
| `run_policy` | Runs a policy as a [job](../glossary.md#job): Vocoder, the talkbox, Match, Voice, Sing, Robot, Chirp, Weird, [`chirp_voice`](#talk-and-it-answers) or your own |
| `update_policy` | Swaps the rules of a running policy, or [pushes](#push-a-mode) the mode it runs |
| `replay_voice` | Runs a [Stage mode](../glossary.md#stage-mode), or `chirp_voice`, on a recorded voice instead of the mic |
| `learn_character` | Makes a [character](#learn-a-character-from-recordings) from recordings, for a policy to perform on held keys, or [scores recordings](#score-recordings-against-a-character) against one |
| `looper` | Repeats what was played, in [layers](#the-looper) |

Every tool here reads the audio hub's mic input. Open one at launch with `--mic-input <name>`
(and `--mic-channel <n>`) or choose one in Settings. Most modes also run
[without one](#the-key-voice), from the synth's keys. None of these tools is in
the [core profile](../glossary.md#core-profile) (`--tools core`). See [Getting started](../getting-started.md) for the flags.

## Record a voice take

`capture_voice` counts down on the window's banner, then records you and reads the take.

```json
{"seconds": 6, "render": true}
```

This records 6 s from the mic after a 3 s countdown. It returns:

- `saved_wav`, the path of the take
- each note: start, end, nearest key, cents off, level, onset rise, release, vibrato
- formants F1 to F3, the spectral centroid and the tilt
- `peak_dbfs` and a check that the input was writing
- with `render: true`, a spectrogram with f0, F1 and F2 drawn over it

SING NOW shows only once the recorder is seen writing. An input that does not write is refused
before anyone is asked to sing.

Choose the microphone in Settings and grant [recording access](../clients.md#microphone-access)
before trying a live mic. Options include `input` (`"mic"` or `"synth"`),
`seconds` (0.5 to 30, default 6), `countdown_s` (0 to 5, default 3) and `save_wav`. The take is
mono 32-bit float. The default file is `<data dir>/ps3300/recordings/voice/voice-<unix ms>.wav`;
a relative `save_wav` lands under `recordings/` too.

`capture_voice` plays nothing and needs no [control](../glossary.md#control). It still asks a
person to sing, so it is refused while another session has control or another recording runs.

## Turn a take into sound

For external WAVs, [approve an input folder](../clients.md#let-a-client-open-a-reference-file)
for this launch and use full paths. Save folders grant no read access. Reading a saved
microphone take or an unclassified WAV in `recordings/` also requires
[Allow saved takes](../clients.md#microphone-access), separate from **Allow recording**.

Each of the three tools reads a WAV (`wav`), usually `capture_voice`'s `saved_wav`. Each takes
`from_s` and `to_s` to read part of it (at most 60 s) and `render` for a spectrogram.

### voice_to_patch

```json
{"wav": "/path/to/voice-take.wav", "panels": [1, 2, 3]}
```

It returns a sparse patch and a reason per field, read through the measured
[knob laws](../hardware.md#knob-laws):

- [footage](../glossary.md#footage) from the sung register, FINE from the take's tuning
- cutoff from the spectral centroid
- resonators 1 to 3 from F1 to F3
- attack, sustain and release from the notes
- MG1 rate and vibrato depth from the sung vibrato

Nothing is applied. Pass `patch` to `apply_semantic_patch`. With `"mode": "articulation_only"` it
leaves the sound alone and returns vibrato and swell as `play_midi_file` `note_automation` entries
for the track named in `track`.

### voice_to_trajectory

```json
{"wav": "/path/to/voice-take.wav", "panel": 1, "harmony": [{"panel": 2, "semitones": -5}], "play": true}
```

Each sung note becomes a key on one [panel](../glossary.md#panel). The pitch inside and between
notes rides that panel's FINE and COARSE, so scoops, slides and vibrato come through. FINE moves
about 1.6 cents a step and COARSE about 0.11 semitone.

- `harmony`: parts on the other panels, each at a fixed interval (-24 to 24 semitones)
- `bend_harmony` (default true): harmony panels follow the melody's bends
- `play` (default false): `true` starts it now; `false` returns the spec for `play_trajectory`

Playing needs multi-channel [MIDI mode](../glossary.md#midi-mode), control, and room under the
[governor](../glossary.md#governor).

### voice_to_gesture

```json
{"wav": "/path/to/vwoom.wav", "key": 48, "max_volume": 0.8, "play": true}
```

It turns a vocal gesture ("vvvwooOOM") into a trajectory that holds one key:

- loudness drives each chosen panel's mixer volume
- F1 to F3 drive resonators 1 to 3
- the spectral centroid drives the cutoff

`key` is 48 to 96 (default the take's median note). `max_volume` is the volume at the take's
loudest moment, 0.35 to 0.95 (default 0.8). Fewer than three `panels` needs multi-channel mode to
play.

With `play_from_a_key` it makes any short sound (a tap, a call, a machine; 0.05 to 4 s) into
something to play from the keys. It plays nothing itself:

```json
{"wav": "/path/to/glass.wav", "play_from_a_key": {"name": "Glass", "leave": [3]}}
```

It keeps four phrases, and lists the first three with the nearest first:

- `Glass struck`: the sound's strongest pitches, one a panel, each dying away at its own speed
- `Glass breathed`: noise through moving resonators on CENTER and RIGHT, over a low hum on LEFT
  where the sound has one
- `Glass voiced`: one pitch on LEFT and CENTER, with moving resonators and cutoff
- `Glass still`: the one steady tone colour Find a Sound fits, to compare with

Play one with `run_policy`: `{"policy": {"name": "Glass", "phrase": {"name": "Glass struck"}}}`. The
answer gives `home_key` for each of the three, the key that plays the recording's own pitch. `still`
is not tuned to the recording, so it has none. A held key goes round the middle of the sound, and
letting go plays its end. A sound that dies away by itself, a slow bell too, rings to its end however
short the press. If the recording stops before the sound has died away, the ring stops there. Stopped
while it rings, it falls silent at once. Your own sound comes back as soon as LEFT's note is closed.

With a calibration of all three panels at most 3 hours old, each tone is put in tune for the key that
plays it. `tuning` in the answer of `run_policy` says so, or why it is not. What stays in is under
[In tune](../planned-speech.md#play-a-phrase-from-the-keys).

`predicted_error_db` is worked out from measured levels of the panels and is not a recording of the
synth. `leave` keeps panels shut. A name already in use is refused. The recording is not needed to
play them.

With `texture` it also keeps `Glass woven`, one sound out of two: the tap's strike, and then a
texture for as long as the key is down.

```json
{"wav": "/path/to/glass.wav", "play_from_a_key": {"name": "Glass", "texture": "breath"}}
```

If `Glass struck` is there already, give the same recording again as above. `Glass struck` is woven
as you heard it, and the rest of the set stays as it is.

`"breath"` comes with the app. Or give the path of a WAV of 0.05 to 4 s that goes on, such as a
machine. LEFT and CENTER strike the tap's two strongest pitches, and then both stand 14 dB under the
louder one's strike. RIGHT plays the texture's noise, 10 dB under the strike at its loudest. Another
key moves the pitches and leaves the noise where it is. It takes all three panels, so it does not go
with `leave`.

- Tap a key: the whole strike plays, however short the press, and then the texture's end.
- Hold a key: the texture goes on until you let go.
- To strike again, let go before the next key. A key pressed over a held one only moves the pitches.

This one `run_policy` call plays the whole of it from a key: the tap strikes, the breath goes on, and
a hum moves the tap's pitches:

```json
{"policy": {"name": "Glass", "phrase": {"name": "Glass woven"},
            "gesture": {"expression": "Rising hum", "lanes": ["pitch"]}}}
```

`Rising hum` comes with the app. To use your own hum, keep it with `save_expression` as below, and put
its name in place of `Rising hum`. The pitches follow it for about 7 semitones up or down from its
first note. Where a line goes further, both stop there together.

A person does all of this in the window: [Make it breathe](../find-a-sound.md#make-it-breathe).

With `say_from_a_key` it learns up to 4 s of speech as a sentence the synth says from a key. It plays
nothing itself:

```json
{"wav": "/path/to/hello.wav", "from_s": 0.4, "to_s": 2.5, "say_from_a_key": {"name": "Hello", "says": "hello there"}}
```

This takes seconds, so the answer is a `job_id`. `get_job` says what it is doing and how far it is
(`live.doing`, and `live.done` from 0 to 1). At the end its result has the `run_policy` call that says
the sentence and `home_key`, the key nearest the recording's own pitch. `cancel_job` ends it: nothing is
kept, and what sounds goes on, as this job sends no panic. Other jobs and policies run beside it. One
sentence is learned at a time, in the window or here. A name already in use is refused, and the
recording is not needed again. A recording with its peaks cut off is refused, and so is one where a
single channel has them. Name another channel with `wav_channel` then.

`save_expression` also keeps how the take moves, under the name you give:

```json
{"wav": "/path/to/hum.wav", "save_expression": "My hum"}
```

A name in use is refused, in capitals or not, so what you kept before stays as it was. Give the new
one another name.

The file holds no sound and does not say what the recording is called, only what kind it is, such as a
take from the microphone. It is a small JSON in the app's `expressions` folder, one line of numbers a
part, and you can change it by hand. [Play a movement](#play-a-movement) puts it on any sound.

## Play a movement

A policy with a `gesture` plays how a sound moved on the sound that is on the synth. No recording
plays, and it needs no rules and no microphone:

```json
{"policy": {"name": "hummed", "gesture": {"expression": "Rising hum", "lanes": ["pitch", "accent"], "depth": 0.5}}}
```

Hold a key. The key starts the movement from its top and gives the pitch, and the movement bends it.
A key pressed over a held one keeps the place. After the last key it goes on for as long as the
sound rings, then waits at its top. Two movements come with the app: `Rising hum`, a hum of three
rising notes, and `Breathe`, a slow swell that goes round until you let go.

To change the sound and start a movement in one call, or to leave a panel out of it, use
[`follow`](patches-and-presets.md#keep-follow-and-leave-in-one-call) in `apply_semantic_patch`.

| Part (`lanes`) | What of the take | What it moves |
| :--- | :--- | :--- |
| `rhythm` | when it was struck | strikes the held keys again on CENTER and RIGHT |
| `accent` | how loud it was from moment to moment | each panel's volume, down from where it stands |
| `brightness` | how bright against its own middle | CUTOFF, in octaves on the key held |
| `pitch` | how far it went from its first note | COARSE and FINE |
| `decay` | how fast it died away after each strike | each panel's volume, if `accent` is not taken |

- `lanes`: the parts to take (default all it has)
- `panels`: 1 to 3 (default all). CENTER and RIGHT play the held keys too. LEFT is the synth's own
  keyboard's, so an onset is heard there in the volume alone
- `depth`: 0 to 1 (default 1). 1 moves as far as the take did. 0 leaves the sound as it is
- `speed`: 0.25 to 4 (default 1)
- `reverse`: `true` plays the shape backwards
- `start`: `key` (default) or `free`, which runs without a key
- `loop`: `true` goes round and round (default as the expression says, and `true` for `free`)

`expression` may also be written out in place of a name:

```json
{"frame_s": 0.5, "lanes": {"level_db": [-12, 0, -6, -60], "pitch_st": [0, 0, 5, 7], "strikes": [0, 0.5, 1]}}
```

`frame_s` is the time from one value to the next. `level_db` is 0 at the loudest moment and -60 for
silence, `brightness_oct` is in octaves and `pitch_st` in semitones. `strikes` are in seconds, at least
0.05 s apart, and `decay_s` is the time to fall by 60 dB. Played so fast that strikes come closer than
that, some are left out.

A dry run's plan has `gesture.seconds` and `gesture.strikes_again.at_s`, the time a run takes and when
it strikes at your speed and in your direction, `gesture.moves`, the movement in its own units at your depth, and
`gesture.controls`: for each control where it stands and its lowest, highest and mean value, 0 to
127, on the sound there is now. `out_of_reach` is the share of the time the movement asks for more
than the control can give. A panel's tuning goes 7.9 semitones either way, and the panels bend
together so that they stay in tune with each other. Where one is tuned so far up or down that the
pitch goes less far than asked, `held_back` says how far it goes and which panel it is.

`update_policy` moves `depth`, `speed` and `reverse` as it plays, with `"gesture": {"depth": 0.3}`
and the job's id. Swap in a policy whose gesture differs only in its `lanes` and the movement goes on
from where it is, with those parts. The movement goes around the sound there is: load another, or change CUTOFF, the
tuning or a volume with `apply_semantic_patch`, and it goes on around the new place. A knob, a key or
a preset in the window ends it, as it ends
[whatever an assistant started](../control-and-safety.md#the-window-always-wins).
A knob on the synth is often missed while the movement moves that same control: the app takes what
comes back within 40 ms of its own write for an echo. The volume knobs are heard.
[Your volumes](#the-mixer-while-a-run-plays) stay the most it reaches, and everything it
moved goes back when the run ends.

### Move a saved sentence or a played sound

Give the policy a `phrase` as well, and the gesture moves all of that phrase. This plays your hum's
melody on a tapped glass, from whichever key you press:

```json
{"policy": {"name": "humming glass", "phrase": {"name": "Glass struck"}, "gesture": {"expression": "My hum"}}}
```

- `pitch` bends every panel that has a pitch, `accent` and `decay` move all three volumes, and
  `brightness` moves the low-pass of LEFT and CENTER. The vowels of a sentence stay where they are
- The movement starts each time the phrase starts, and goes on while the sound rings after the key
- `rhythm` starts the phrase again under the key you hold. Chosen while the phrase is silent, it
  starts nothing until you press a key
- A phrase that is longer than its movement goes on as it was made. So does one whose movement you
  take off or change while it sounds: the old one goes out in 0.15 s
- Leave out `panels`: the phrase is one voice on three panels

A panel's tuning goes 7.9 semitones either way. A sentence has a melody of its own on top of which the
hum lands, and past the limit the pitch stays there, all panels together. Set the phrase's `pitch` to
0 to say it on one note and leave the melody to the hum:
`"phrase": {"name": "Black cat", "set": {"pitch": 0}}`.

## Run a live policy

`run_policy` reads the mic, the synth's own keyboard and the clock every 10 ms, and moves patch
fields by its rules. A run that a program starts follows the live mic only while
[Microphone access for local assistants](../clients.md#microphone-access) is on. Without it the run plays
from the keys. A policy that only a voice moves, or that uses Vocoder, is refused, and such a run stops
when the permission is withdrawn.

Start from a factory policy written out:

```json
{"factory": "talkbox", "dry_run": true}
```

A dry run returns the policy as JSON with its plan: its outputs, their rates and the most CCs one
tick sends. It plays nothing and takes no control. Edit it, then run it:

```json
{
  "policy": {
    "name": "brightness",
    "rules": [{
      "id": "level_to_cutoff",
      "input": "voice_level_dbfs",
      "smoothing_ms": 30,
      "map": {"kind": "linear", "from": [-50, -20], "to": [0.2, 0.8]},
      "target": {"field": "cutoff", "panels": [1, 2, 3]}
    }]
  },
  "duration_s": 60
}
```

This opens the filter on all three panels as you get louder. A run lasts `duration_s`, 1 to 600 s
(default 120). The whole length counts against the governor as sound when it starts.

### Inputs

| Input | Reads | Unit |
| :--- | :--- | :--- |
| `voice_f1_hz`, `voice_f2_hz`, `voice_f3_hz` | Formants of the voice. With `sung_notes`, absent from F sharp 4 up, so a rule on them keeps the vowel read lower down ([Onsets and vowels](#onsets-and-vowels)) | Hz |
| `voice_upper_peak_hz` | Strongest line from 1100 Hz up to 2500 Hz in the last 40 ms of pitched voice. Absent below the gate or when that line is at least 40 dB below the strongest line in the analysis. Available on high notes too. | Hz |
| `voice_level_dbfs` | Mic level over the newest 20 ms | dBFS |
| `voice_pitch_midi`, `voice_pitch_hz` | Sung pitch | MIDI note, Hz |
| `voice_pitch_off_cents` | How far you sing from the note `sung_notes` has sounding, sharp is positive. Put it on `fine_cents` and the synth bends with you ([example](#bend-with-the-voice)) | cents |
| `voice_chord_off_cents` | `voice_pitch_off_cents`, read as 0 while an ornament holds the chord (`sung_notes.ornament_ms`), so the panels on it stay on the chord's note while LEFT carries the trill or run | cents |
| `voice_note_ms` | How long the last note `sung_notes` sounded lasted, from your onset to your last sung reading. Absent until a note has stopped, then held until the next one stops. Map it onto `em_attack` and `em_release` and short notes play short | ms |
| `voice_attack_ms` | `voice_note_ms`, or 0 when a consonant burst ("d", "t", "k", "s") comes in the 150 ms before the note. Before the note it reads 0 once your onset begins, and it holds what it read at the note's start until the note stops. Map it onto `em_attack` and a note begun on a consonant starts at once ([Onsets and vowels](#onsets-and-vowels)) | ms |
| `voice_vibrato_cents` | How far your pitch swings on the note `sung_notes` has sounding, peak to peak over the last 300 ms. A vibrato reads its full swing, a straight tone the tracker's jitter. Absent until the note has sounded 300 ms | cents |
| `voice_straight_ms` | How long you have sung the note sounding straight: since it started or moved, or since your pitch last swung more than 60 cents over 300 ms. Falls to 0 on the tick a vibrato starts or the note moves | ms |
| `voice_wobble_cents` | Your vibrato on its own: your newest pitch on the note sounding less its mean over that 300 ms window. 0 on a straight tone (60 cents peak to peak or under), on a slide (fewer than three crossings of the mean in the window), on a ragged reading such as a breathy voice gives (one sine at 4 to 8 Hz explains under 70% of the window's motion; whole from 90%), and with no note sounding; whole from 100 cents peak to peak. Put it on `fine_cents` and keys you play take your vibrato and nothing else | cents |
| `voice_tempo_bpm` | The tempo of your line: 60 s over the median time between your last four note onsets, a move within a line counting as one. Absent until four notes have started | bpm |
| `voice_gap_ms` | The silence before the note sounding, 0 for a move within a line. While no note sounds, the silence so far, so it climbs through a breath or the end of a phrase | ms |
| `voice_ring_ms` | `voice_note_ms` counted at most two beats of `voice_tempo_bpm`, so a held note in a fast line reads short. Map it onto `em_release` | ms |
| `voice_level_held_dbfs` | `voice_level_dbfs`, held at your last sung reading when a note of 250 ms or more lets go, until the first sung panel's `em_release` has run out or your next note starts. Map it onto `ch_volume` and the chord ends on its release, not on your voice's fall | dBFS |
| `voice_level_line_dbfs` | `voice_level_held_dbfs` lifted by the shape of your line: 6 dB for a note reached by a leap of a major third or more from the last note you held 150 ms, and 3 dB for a note above that one. The lift lasts while the note sounds and its release runs ([The line](#the-line)) | dBFS |
| `voice_level_held_own_db` | `voice_level_held_dbfs` against your own loud level: 0 at it, negative under. Your loud level is the 95th percentile of the levels read while a note sounds this run, and never under the note gate plus 18 dB. Learned as you sing, so it fits your voice and the mic's gain ([Loudness](#loudness)) | dB |
| `voice_level_line_own_db` | `voice_level_held_own_db` lifted by your line as `voice_level_line_dbfs` is. The whole lift from 18 dB under your loud level down, less nearer it, none at it ([Loudness](#loudness)) | dB |
| `voice_level_own_db` | `voice_level_dbfs` against your own loud level: 0 at it, negative under, not held. The loud level is the one above, with a floor that comes down 12 dB as the run hears 1 to 3 s of notes. Where the mic falls within 6 dB of the room's own noise, learned from the ticks with no voice, each dB counts as four, so a map on it shuts between phrases. Needs `sung_notes`; a switch or a duck may read it ([Your own level](#your-own-level)) | dB |
| `voice_band_own_db` | `voice_band_dbfs` against the same loud level and the same noise. Needs `band_hz` and `sung_notes` | dB |
| `voice_consonant_own_db` | `voice_consonant_dbfs` against the same loud level and the same noise. Needs `sung_notes`; a switch or a duck may read it | dB |
| `voice_sung_note` | The note `sung_notes` has sounding, as you sing it: your pitch rounded, before any transpose. It holds through a vibrato, and a pitch read an octave off does not move it. Absent with no note sounding | MIDI note |
| `voice_sung_register` | Where that note sits in the range this run has sung: 0 at the 5th percentile of the notes started, 1 at the 95th, over at least an octave. Learned as you sing, so it fits any voice ([Register](#register)). Absent with no note sounding | 0 to 1 |
| `voice_bright_db` | How much brighter your voice runs at the level you sing now than at your usual level: the slope of your upper harmonics (2 to 5 kHz over the whole) against your level, learned within each note Sing plays this run, times your level less your mean. Learned as you sing, so it fits your voice and no sensitivity moves it ([Dynamics](#dynamics)). Absent until your first sung reading | dB |
| `voice_breathiness` | How breathy you sound against your own singing this run: your breath (`voice_air_db`) less its median, over its interquartile range, plus the cepstral peak of your harmonics' median less its reading now, over its interquartile range. 0 is your usual; breathy singing reads higher. Learned as you sing, so it fits your voice and your mic ([Breathy, belt and fry](#breathy-belt-and-fry)). Absent with no pitch and for your first 100 sung readings | interquartile ranges |
| `voice_match` | The settings nearest your voice's spectrum ([Match](#match)). On `reso_1` to `reso_3` and `cutoff` it takes map `follow` with no scale; on `ch_volume` a linear map from your level against your own loudest, dB, and `sung_notes`. A switch or a duck may not read it | knob |
| `voice_head` | How far you sound toward falsetto or head voice at the pitch you sing: the cepstral peak, the spectral tilt and H1-A1, each against the line it follows in your pitch, weighted and added. The line starts from 23 recorded singers' plain singing and becomes yours as you sing, so a take opened in falsetto reads as falsetto. 0 is plain singing; falsetto reads higher, belt lower. A switch may read it ([Head voice, falsetto and fry](#head-voice-falsetto-and-fry)). Away from a pitch it holds for 200 ms, then reads 0 | standard deviations |
| `voice_fry` | How deep in fry you sound. The separate pulses of a creaky voice read 8 when they come 12 ms or more apart, pitch or no pitch; from 9 ms apart they read how far your pitch is under C3, 8 at most. 0 with no separate pulses, however low the note. A switch may read it. Away from a pitch and pulses it reads 0 after 50 ms | semitones |
| `voice_band_dbfs` | Level of the rule's `band_hz` (20 to 24000 Hz) | dBFS |
| `voice_hf_centroid_hz` | Power-weighted mean frequency from 2 to 10 kHz | Hz |
| `voice_hf_balance_db` | Power from 5 to 7.9 kHz relative to 3 to 5 kHz. Positive values favor the upper band. Works on unpitched sounds such as “s” and “sh”. Absent below the gate or when either band is unavailable. | dB |
| `voice_unvoiced` | 1 for an "s", "sh" or "f" (no pitch, half the power above 2 kHz, and spread as noise there, so a bright vowel whose pitch is missed does not count), else 0 | 0 or 1 |
| `voice_consonant_dbfs` | Power above 2.5 kHz times that band's share of the power from 50 Hz up. Over the gate it counts only an unvoiced reading (no pitch, half or more of the power above 2 kHz); any other reads the floor, so a loud vowel never passes for an "s" | dBFS |
| `voice_air_db` | Breath in the voice: the power from 5 to 10 kHz less the power from 2 to 5 kHz. Higher when you sing breathy, and on "oo" more than "ee". Absent with no pitch, so an "s" gives none | dB |
| `keys_held`, `key_lowest`, `key_highest` | Keys held on the synth's keyboard | keys, MIDI note |
| `key_held_s` | How long the newest key still down has been held, on the run's own clock. 0 on the tick it goes down and 0 with no key. When you let the newest of two go, it reads the older one's time | s |
| `key_interval_semitones` | The step from the key you pressed before to the key you pressed last: positive up, negative down, -127 to 127. 0 until two keys have been pressed and 0 for one key struck twice; it keeps its value after you let go. Keys that go down on one tick (a chord) count from the lowest up | semitones |
| `key_rate_hz` | How fast you press keys: the presses of the last 2 s over 2 s, so it moves in steps of 0.5 and reads 0 once no key has gone down for 2 s. Each key of a chord is a press; letting go is not | presses per second |
| `time_s` | Seconds since the run started | s |
| `synth_level_dbfs` | The synth's own output, over the newest 20 ms | dBFS |
| `synth_pitch_midi`, `synth_pitch_hz` | The synth output's loudest partial | MIDI note, Hz |
| `synth_band_dbfs` | Level of the rule's `band_hz` in the synth's own output | dBFS |
| `synth_hf_centroid_hz` | Power-weighted mean frequency from 2 to 10 kHz of the synth's output | Hz |

Formants and pitch read as absent under the policy's `voice_gate_dbfs` (-100 to 0, default -50).
The synth's keyboard sends on channel 1 at velocity 64 whatever the touch.

The `synth_` inputs read the hub's synth input, which is what the synth itself is playing, through
the same analysis and with the same gate. A synth has no formants and no
articulation, so there is no formant, unvoiced or consonant input for it. A rule that reads the
synth hears what the policy itself is playing, which closes a loop: keep such a rule small, and
the level guard, the speaker saver and the run's own length cap what it can do. A synth-reading
rule needs the hub's synth input open, which `--audio-input` at launch gives.

### Rules

Each rule reads one input and writes one field on one or more panels.

- `smoothing_ms`: one-pole smoothing, 0 to 5000 ms (default 20). Frequencies smooth in octaves.
- `map`: `linear` maps an input range onto an output range, in knob units or, with
  `"unit": "physical"`, in the field's own unit. `follow` puts a Hz input onto a Hz field, such as
  a formant onto a resonator band, times `scale` (0.125 to 8).
  For a formant that jumps briefly to a different harmonic, try
  `"map": {"kind":"median_follow","scale":1}` on that rule alone. It takes
  the middle of the latest three valid readings of `voice_f1_hz`, `voice_f2_hz`,
  `voice_f3_hz` or `voice_upper_peak_hz` before smoothing. The first reading fills the history.
  A step from a steady vowel takes one extra reading, usually 10 ms, before
  smoothing and the output rate limit. This can also hide a real brief change.
  A missing reading, an inactive rule or a gap over 100 ms clears the history.
  The ordinary smoothing and send limits still apply.
- `hysteresis_steps`: a new CC goes out only after this many 7-bit steps, 1 to 16 (default 1).
- `max_rate_hz`: most CCs a second per output, 1 to 100 (default 50).
- `range`, `when` and `duck`: hold the value inside a range, act only while a switch is on or
  off, and scale the value down by a second input.

A `duck` reads a second input over `from`: whole at `from[0]`, down to the range's low end at
`from[1]`. Its gain falls within `attack_ms` (default 5) and climbs back over `release_ms`
(default 35).

A policy also holds:

- `setup`: a sparse patch applied once at the start. It goes back with the rest as the run ends, so it
  makes no undo step
- `switches`: up to three, each turning a patch and up to 16 keys on and off at two thresholds. With
  `release_ms` the keys stop first and the patch goes back that much later. A rule may write a
  field of the patch only if its `when` rests it while the switch is on: the switch then puts
  back what the rule left.
  A notes-only switch can use `quiet_ms` to wait for continuous quiet
  before releasing its keys. For example, Stronger speech uses
  `quiet_ms: 35` and `hold_ms: 0`. A brief dip leaves the keys down.
  After release the next onset can start them again immediately.
  The default is zero and the maximum is 2,000 ms. A missing input,
  a reading above the lower threshold or a gap of 15 ms or more
  between reads restarts the count. If a microphone sample clock is
  available, the interval must elapse on both clocks. Reading the
  same buffer twice adds no new evidence of quiet.
  Keep `release_ms` at zero and omit the patch
  when using this option. A character's performance switch has its
  own release behavior and cannot use this option.
- `character`: a built-in voice or one learned from recordings, performed on one panel while a key is held or,
  with its `when`, while a switch is on ([Robot and Chirp](#robot-and-chirp)). The switch a character
  performs by keeps its keys down through its `release_ms`
- `key_voice`: held keys read as the voice while none is heard ([The key voice](#the-key-voice))
- `mirror_keys`: the keys you hold also sound on CENTER or RIGHT. Past the 32 notes a policy may
  sound at once, these are left out first
- `held_notes`: keys held for the whole run, from 20 ms in, each on the keyboard (48 to 96), as a
  switch's keys are
- `sung_notes` and `panel_detune_cents`: what Sing mode is built from. `sung_notes` with no
  `voices` plays nothing and only listens, so the inputs read from sung notes work with keys
  played by hand, as in the talkbox and Voice mode

What a policy may write:

- A rule moves continuous fields only: not a switch, a selector or the TEMPERAMENT pots.
- Each field on each panel takes one rule. Two rules may share it only when one acts while a switch
  is on and the other while the same switch is off.
- A switch's patch sets panel fields, switches and selectors included, but not the mixer or the
  TEMPERAMENT pots.

### The mixer while a run plays

The mixer is yours. Turn CH-1, CH-2 or CH-3 VOLUME, in the window or on the synth, and that is the
most the run may reach on that panel:

- **A swell keeps its shape.** The run's own movement is scaled in dB on the channel's measured level
  law, as under a fader after the synth: it is not cut off at the top, and it does not get deeper.
- **A volume you have not turned since the sound was loaded limits nothing.** The mode then plays at
  its own full loudness, even on a sound whose channel is stored at 0. From the moment you turn that
  knob, it limits. Turn it to 0 and that panel is silent.
- **A saved sentence is one voice on three panels.** The lowest of the volumes you have set holds all
  three down by as many dB, so its sounds keep their balance, and one at 0 silences the whole
  sentence. The window, `silent` under `phrase` in `get_job`, and the log say so.
- **A panel you switch off stays off.** No mode switches it on again. A mode that plays it says
  so, as `CENTER is silent: CHANNEL 2 is switched off on the mixer. Switch it on to hear it`: a notice
  in the window, `panels_off` in `get_job`, and a line in the log. A panel the sound came with off is
  switched on by a mode whose setup needs it.
- **Your setting stays.** It is there after a stop, a PANIC, another mode, a swapped policy and a
  reconnect, and it limits the next mode too. A sound or program you load brings its own volumes, and
  those limit nothing until you turn them.
- **Undo takes a turn back whole.** If it was the only turn of that knob, the volume limits nothing
  again. Undoing a load brings back the sound with what you had set on it.
- **WRITE, presets and scenes store your own sound**, without what the mode moves at that moment.
- **Undo and Redo go through your own sounds.** Nothing the mode moves is in a step, and a run makes no
  step, so Redo still holds after it what it held before.
- **A/B waits.** It is refused until the mode stops.
- **The speaker saver comes last.** It may hold the level lower still, and leaves your setting alone.

`get_synth_status_and_patch` gives each channel under `mixer_under_run`, and `get_job` under `mixer`:

| Field | Meaning |
| :--- | :--- |
| `set` | The volume as set, 0 to 127 |
| `level` | The volume the run holds now, as the synth is sent it |
| `limits` | Whether `set` is the most the run may reach |
| `on` | Whether the channel is on |

An assistant's edit of a volume during a run is a setting too, but not for 10 s after
[you touched that knob](../control-and-safety.md#the-knob-you-touched) in the window. A volume knob
turned on the synth while its cable was out during a run is not seen: the setting from before goes
back to it. If the synth connects for the first time while a run plays, its own volumes become the
settings, but for a knob you have turned in the window.

### How a run stops

A run stops at the first of these:

- its length runs out
- `cancel_job` or PANIC
- the window takes control
- the [speaker saver](../glossary.md#speaker-saver) is turned off
- the mic stops, for a policy [the keys do not suffice for](#the-key-voice)
- a trajectory or MIDI file starts
- Call is opened, for a [saved sentence or sound](../planned-speech.md#play-a-phrase-from-the-keys)

The result of a run with a sentence has `timing`: how much of it left the app late, as on a busy Mac.

A playback rewrites the sound every tick, so `run_policy` is refused while one plays.
A run that one stopped names it in its `stopped` text, as `trajectory <name> started`, and the log has a line for the start.

At stop the app releases the run’s notes and requests the previous CC
values. Edits made by someone else take precedence. The app uses
[your mixer settings](#the-mixer-while-a-run-plays). Loading a sound
replaces the restoration target. The result’s `restored` lists which
fields were put back or kept in the app, and its `between_midi_steps`
says how the values the synth held between two MIDI steps came back:
`exact`, `rounded` (by at most 4 of 1023) or `not known`.

`cancel_job` ends a run without a PANIC, so the 10-bit return goes out.
Release the keys before switching modes. Stage waits for the
return to finish. A held key, another player, a changed destination or
PANIC can prevent it. Some controls may then be rounded to MIDI steps
even when their displayed CCs look unchanged. Releasing a key later
does not trigger a delayed write. Before relying on exact values, check
the edit buffer on the same connection.

The result also gives the CCs sent per output and the latency from input sample to CC sent (the
mic's sample when the policy reads it, else the synth input's). Its `wait_to_send` is the part a CC
spent written and waiting for the MIDI tick. A run ticks just ahead of that tick, so the wait is
about the same at every start.
`get_job` shows the inputs and CCs live.

### Follow a character while someone plays

Call `get_job` with no arguments. Find the running `run_policy` job
and its owner. Read `live.character` there, or pass that `job_id` to
`get_job`. No request for control is needed. The same summary appears
in the jobs list in `get_synth_status_and_patch`.

The runner publishes every 25 ticks. Use `live.ticks` to recognize a
new reading. The screen can already be showing a later tick when the
reply arrives. The summary describes what the controller chose. Use
the synth input for a question about what came out of the speakers.

| Field under `live.character` | What to read |
| --- | --- |
| `name`, `panel` | The character actually loaded, including a fallback, and its panel numbered from 1. |
| `playing`, `key`, `held_keys` | An active phrase can include rests. A pitch held on the keyboard and screen counts once. A switch can supply the character's key with zero keys held. |
| `steering`, `energy_input` | Speed includes the intervals played. Chord size uses one through three distinct keys. A custom input uses `input`. Its name appears only while it conducts. With no fresh reading the keys can take over, `held` retains a previous energy and `none` leaves the draw unsteered. |
| `energy`, `push` | The smoothed energy from 0 to 1 before Push and the eased Chirp Push amount. Energy is null without a performer or steering. Push is null where the policy has no Chirp Push. |
| `hold_phrase` | True means adding lower notes under a held highest note keeps the phrase going. Read this separately from the energy source. |
| `phrases`, `syllables` | Count of phrase starts in this job and syllable starts in the current phrase. Compare syllable counts only across readings with the same job ID and phrase count. A new key or character can restart a phrase. |

An idle character stays named with `playing` false and a null key and
syllable count. A policy without a character omits the block. A stop
or cancellation request retires the reading even while cleanup runs.
The final report, when present, is under `result.content.character`.

### Follow Voice spread

Ask the player to select **Vocoder**, open **Voices**
and check [Voice spread](../voice-designs.md#widen-a-held-vowel).
With the player's job ID, read `get_job` and look under
`live.voice_spread`. Reading needs no control. The field appears
only when a running policy reports the gesture. It clears on
replacement until the new policy reports, and on stop or cancellation.

| `phase` | What happened |
| --- | --- |
| `waiting` | The runner needs a pitched, voiced sound above the gate. |
| `holding` | The pitch is steady. The first 180 ms keep the voices together. |
| `opening`, `open` | The target rises over 120 ms, then holds at 7 cents per side. |
| `brief`, `pause` | The voiced part ended before spreading, or after spreading began. |
| `pitch_changed`, `new_attack` | The pitch moved, or a key change or handoff restarted the hold. |
| `missing`, `stale` | The reader lacked a level, or a pitched window stopped advancing. |
| `interrupted` | The policy or audio clock left a gap or went backwards. |

`held_ms` counts the shorter of the elapsed hold and the advancing
audio. A repeated window adds nothing. `target_cents` is the requested
magnitude on each side of LEFT before smoothing, rate limits, bends
and Push. The FINE settings can still be catching up. Only the
synth input can tell you what pitch sounded.

Read `live.ticks`, `live.updates` and `live.inputs` with the gesture.
A report every 25 ticks can miss a short opening. Stage also follows
the voice meter every five ticks. If an assistant sees a closed
target twice, it cannot rule out movement in between.

### The key voice

A held key can say what a voice would. With `key_voice` in a policy, a key down and no voice over the
gate, the key stands in for the voice's level, formants, bands, sung pitch and brightness, and every
rule goes on as it does under a voice. Talkbox, Match, Voice, Sing and Robot carry one, so each plays
from the keys alone, as itself. With no key and no voice they are silent.

| You | The key voice |
| :--- | :--- |
| Press a key | A mouth opens from "oo" or "ee" to an open vowel in 90 ms. The next press takes another vowel, so a line of notes talks |
| Hold it | The mouth stays 0.8 s on a vowel and moves to the next over 0.7 s |
| Let go of the last key | It closes over 120 ms. A vowel still opening opens first, so a short tap is heard |
| Play fast, or leap | It speaks louder. When presses come close together the mouth opens faster and closes less between them, so quick notes stay as loud as held ones |
| Press several keys | The newest key is the note. Keys that go down within 50 ms are one press, and its note is the lowest, the chord's bass |
| Let go of a chord | It keeps its note while any of its keys is down, whichever finger lifts first. The note goes back to an older press 50 ms after the newer one's last key |
| Sing or speak over it | Your voice leads once it is loud enough to open the volumes for 40 ms, with a fade of 100 ms. The keys take over again 0.6 s after you stop, or after 0.15 s for a new press or when the sound lasted under 0.2 s, as a cough does |

A sound too faint to open the volumes leaves the keys speaking. So does the synth itself in the mic: a
pitch the panels sound now, or did in the last second, counts as a voice only when it is louder than
the synth has been there. SCALE, COARSE, FINE and the TEMPERAMENT pots are counted in. A voice that
sings the synth's own note no louder than the synth is taken for the synth, and one that starts with a
key press leads about 0.3 s later. On headphones, with the synth's own output on the synth audio input,
neither holds.

The synth's keyboard sends velocity 64 for every press, so how hard you strike cannot be heard.
[Sloppy](#sloppy) makes the presses late, longer or shorter, and more or less open.

`key_voice` has two fields, both optional. `{}` turns it on:

- `level_db`: how much louder than your own loud level the keys speak at their loudest, -24 to 24
  (default 0). The window sets it so that SENSITIVITY leaves the keys as loud as they were.
- `consonants`: the share of presses that begin with an "s" or "sh", 0 to 1 (default 0; a third in
  Voice mode). The first press of a run and one after a note shorter than 0.2 s never do, so a short
  note is all tone

A policy with a `key_voice` also needs `sung_notes`. The vowels are Peterson and Barney's means for 33
men (1952). The opening, closing and phrase times are measured on recorded takes, and the rest are
design choices. None of it has been judged on the synth.

**Without a mic.** A policy whose keys suffice starts with no mic open, goes on when the mic stops and
takes up a mic that delivers. These are the five above, `chirp`, `chirp_voice` and `weird`, and a
policy of your own with a `key_voice`, a `character` or a volume opened by a key input. The result,
`get_job` and the window say why there is no mic, in `mic_missing`, and so does `update_policy` when the
new policy reads a voice and no mic is open. Vocoder, and a policy that only a voice moves, are refused
without one. In the window Chirp respects **Microphone → Off**. It plays
from the keys until you choose **SET UP → OPEN MIC** or select an input.
Other modes that can play from the keys start while the mic opens.
After an input failure the next mode can continue on keys. Vocoder retries the microphone.

### Swap a running policy

`update_policy` changes the rules at the next tick:

```json
{
  "job_id": "<run_policy's job id>",
  "policy": {
    "name": "brightness",
    "rules": [{
      "id": "level_to_cutoff",
      "input": "voice_level_dbfs",
      "smoothing_ms": 30,
      "map": {"kind": "linear", "from": [-56, -26], "to": [0.2, 0.8]},
      "target": {"field": "cutoff", "panels": [1, 2, 3]}
    }]
  }
}
```

This moves the level map 6 dB down for a quieter mic. A rule with the same `id` and input keeps
its smoothed value and its last CCs, so the swap moves nothing by itself. A new `setup` goes back
with the rest as the run ends, and makes no undo step. The run keeps its length. A
[saved sentence](../planned-speech.md#play-a-phrase-from-the-keys) is swapped for another sentence
only, and not while it is ending. A policy that only a voice moves is refused while the
run has no mic, and one that reads the synth's own output when the run was started
without a synth input.

### Push a mode

On Stage, run a mode from the window, select the normal face and close SET UP.
The **HOLD + SLIDE** strip beside the title names the effect. Press near the left for a little,
slide right for more, then release. With the strip focused, hold Space for full effect.
While you hold it, it reads **PUSH** and a percentage, which is the requested gesture amount.
It does not measure loudness or acoustic depth.
Release, focus loss and leaving Stage remove the window request. The mode itself can continue.
The strip is absent in PATCH, alternative displays and assistant-owned modes. It never starts a mode.
Some modes add notes. Check routing and monitor level before performing.

The window also offers [False Witness](../voice-designs.md#turn-a-fifth-from-minor-to-major)
under **PATCH → Set up**. With a fifth held on LEFT, the strip fades between
the minor third on CENTER and the major third on RIGHT. The window
owns this run. A custom policy named `false_witness` gets only the
rules it declares. The name grants no notes or gesture.

For your own running policy, `update_policy` accepts `push` from 0 to 1, alone or beside a new policy.

```json
{"job_id": "<run_policy's job id>", "push": 1.0}
```

| Mode | You hear it | What moves |
| :--- | :--- | :--- |
| No mode | unavailable | PATCH has no running mode and sends no push |
| Chirp, `chirp_voice` | wilder | MG1 INT on LEFT and the volumes of CENTER and RIGHT; on Chirp's own phrases, their speed and how far each syllable is thrown |
| Weird | weirder | the speed and the reach of every moving knob, and MG1 INT and AMP MOD on every panel |
| Vocoder | more voices | FINE on CENTER and RIGHT, then up to three more notes for each of the four lowest held |
| Robot | more metallic | AMP MOD and MG1 INT on CENTER, from the MG1 that already beats there |
| Talkbox | stronger vowels | RESONANCE INT and the first two resonators on every panel |
| Sing | fuller chord | the volumes of CENTER and RIGHT, then an octave of each chord note |
| Voice | more hiss | the volume of RIGHT, which is noise, under the whole voice |
| Match | deeper | every resonator, CUT OFF and the balance of the panels, matched to your voice from a longer throat, then the octave under each note |

How far a full push goes, read off this unit's [measured curves](../../reference/measured-response.md)
over a scripted voice, then keys. None of it has been heard on the synth.

| Mode | Without | At a full push |
| :--- | :--- | :--- |
| Chirp, a voice | LEFT's pitch swings 42 cents either way; CENTER at -37 dB, RIGHT at -39 | 762 cents; -13 and -7 dB |
| Weird | AMP MOD at 0.13, 0.13 and 0.30; pitch by MG1 45, 4 and 292 cents | 0.47, 0.48 and 0.59; 499, 494 and 931 cents |
| Vocoder | Three panels on one sung note, CENTER and RIGHT 6 cents off it | Six notes, 24 cents off |
| Robot | AMP MOD at 0.5, no pitch modulation | 1.0, and 504 cents either way at 70 Hz |
| Talkbox | RESONANCE INT 0.85; "ee" at 265 and 2319 Hz | 1.0; 209 and 2829 Hz |
| Sing | CENTER at -16 dB, RIGHT at -13 | -10 and -6 dB, and a second note on each panel |
| Voice | RIGHT at -56 dB between the consonants | -27 dB |
| Match | | The settings' own model moves 4.5 dB on average over five vowels, as far from each other as before |

- The gesture writes live parameters without saving a scene or a hardware program. The mode
  still controls its own fields. The push layer tracks observed knob changes for release.
  Set a channel volume by hand to limit that channel during the gesture.
- The software smooths requests with a 50 ms time constant. Added notes come in
  one at a time, at 0.2, 0.45 and 0.7.
- A mode's own dial adds to it: **CHOIR** and **STRANGE** move as ever and stay when the push ends.
- Runner tests check the speaker saver, up to 35 distinct CC fields per tick and the
  32-note cap. These bounds do not establish physical response or wire timing.
- The octave under a note is left out where the synth has no key for it, under C3. Match, sung low,
  then has the longer throat alone.
- The window's push comes before `update_policy`'s. It ends when the window lets go or says nothing
  for 1.5 s. `update_policy`'s is held until it gives another, and kept over a swap. Both end with the
  run, whatever ends it.
- `update_policy` refuses a `push` outside 0 to 1, and one on a policy of your own, which has none.

## The factory talkbox

Play the keyboard and sing: the voice shapes the synth's sound. `{"factory": "talkbox"}`. With no
voice each key you press says a syllable ([The key voice](#the-key-voice)).

What it does:

1. Sets RESONANCE INT to 0.85 on every panel.
2. Follows F1, F2 and F3 onto resonator bands 1 to 3 of all three panels, smoothed over 8 ms.
3. Maps your level against your own loudest (`voice_level_own_db`, -24 to 0 dB) onto each panel's
   volume from 0 to 0.79, smoothed over 5 ms. LEFT and CENTER duck to 0 under an "s" or "sh", as
   in Sing and Voice mode.
4. Plays the keys you hold on all three panels. On a multi-channel synth the keyboard plays LEFT
   alone, so Talkbox copies the keys to CENTER and RIGHT; **Talkbox panels** (1 to 3, in Stage
   Mode as PANELS while Talkbox runs, in Settings, or `set_settings` with `talkbox_panels`)
   makes it LEFT alone or LEFT and CENTER. On a single-channel synth the keyboard already plays
   every panel, it copies nothing, and it is the one factory policy that does not need
   multi-channel mode. With one panel, the register move on CENTER and the breath move on RIGHT
   fall on panels that play nothing.
5. Listens to your voice as sung notes, with Sing's gate and timing, and plays none of them
   (`sung_notes` with no voices). The notes are what the next three rules read.
6. Opens the cutoff on all three panels as far as your own voice brightens at the level you sing
   now (`voice_bright_db`), on Sing's map: -8 to +8 dB takes the cutoff from 0.36 to 0.72.
7. Carries your vibrato onto FINE on all three panels (`voice_wobble_cents`). A straight tone, a
   slide, a breathy tone and your intonation leave the keys at their own pitch.
8. Sets RESONANCE INT on LEFT and CENTER from the highest key you hold: 0.7 at the bottom of the
   keyboard (C3, key 48), 0.95 at its top (C7, key 96). On RIGHT it falls from 0.85 toward 0.5 as
   your voice turns breathier than your own singing (`voice_breathiness`, Sing's map).
9. Turns RIGHT's own keys to a hiss on an "s" or "sh" (switch `hiss`, on
   `voice_consonant_own_db`: on at -40 dB, off at -44, let go after 40 ms). While it is on,
   RIGHT plays the keys you hold as noise: MG1 pink noise at 1.0 into their pitch at 0.25 on a
   sawtooth at 2', the cutoff open, RESONANCE INT at 1.0, its volume on the consonant level up to
   0.3 and its resonators on the HF centroid, as Sing's and Voice mode's hiss do. LEFT and CENTER keep the vowel and duck. When it lets
   go, RIGHT's own patch comes back. It adds no notes, so a single-channel synth still serves.

The window's Talkbox has the same maps at its starting sensitivity, +6 dB, with the gate at -54
dBFS. Moving the slider moves both. See [From the window](#from-the-window).

### Your own level

Talkbox and Voice mode read how loud you are against yourself, so no mic, gain or room needs a map
of its own. Before 2026-12-18 the maps were fixed in dBFS.

- **Your loud level** is the 95th percentile of the levels read while a note sounds this run. It
  starts as if you were on the SM7dB and comes down to a quieter voice or mic over your first 3 s of
  notes.
- **The room's noise** is the median level over about 5 s of readings without pitch or hiss.
  After it recognizes a voice, the tracker leaves out up to three missing readings.
  Any gap of 40 ms or longer ends this protection. This keeps brief gaps inside a loud vowel
  from raising the noise estimate and cutting off the next soft syllable.
  From 6 dB over the median down, the reading falls four dB for each one,
  so breath and room noise between phrases leave the volumes shut. Until it has heard a room, the
  voice gate stands in for it.
- **A room louder than the voice gate** opens nothing by itself. While no voice is heard, the foot of
  the level map stands 3 dB over the level 95% of the room's ticks stay under. A voice is three
  readings close together that hold a pitch or are an "s", and it counts until 0.2 s after the last.
  The gate itself does not move, so a quiet voice is still read.
- **A volume that falls to 0 reaches 0.** It used to park at CC 1 through a silence.

Replayed at the window's +6 dB over 17 live takes, 180 spoken and 270 sung GTSinger clips and 551
VocalSet clips, as share of ticks ([measured](../../reference/measured-response.md#talkbox-and-voice-mode-your-own-level-2026-12-18)):

| What | Takes | Talkbox before | Talkbox now | Voice before | Voice now |
| :--- | :--- | :--- | :--- | :--- | :--- |
| A volume open over 150 ms from any voice | Live | 0.41 | 0.07 | 0.11 | 0.04 |
| | GTSinger spoken | 0.33 | 0.04 | 0.15 | 0.02 |
| | GTSinger sung | 0.39 | 0.04 | 0.31 | 0.03 |
| The same with the mic 12 dB hotter | Live | 0.84 | 0.17 | 0.49 | 0.10 |
| LEFT at its top in the first 3 s of voice | GTSinger sung | 0.95 | 0.22 | 0.82 | 0.17 |

What the room's top added, over the 41 recordings of a mic on this machine, no key held (2026-12-23).
Rooms in them run up to -34 dBFS at the median, against the gate of -54:

| What | Talkbox before | Talkbox now | Voice before | Voice now |
| :--- | :--- | :--- | :--- | :--- |
| A volume open over 0.4 s from any voice, share of 487 s | 0.196 | 0.011 | 0.026 | 0.002 |
| The same with the mic 12 dB hotter, share of 303 s | 0.552 | 0.018 | not run | not run |
| Voiced stretches of 0.1 s or more that open a volume, of 1000 | 975 | 971 | 903 | 899 |
| How much later they open, 95th percentile | | 30 ms | | 30 ms |

### Expression

What the talkbox takes from a singer, item by item. The keys play the notes and the voice shapes
them, so what is about pitch and notes stays with the keys.

| Item | Talkbox | How, or why not |
| :--- | :--- | :--- |
| Pitch | does not apply | The keys set the pitch. The voice's pitch is read only to find its notes. |
| Intonation | does not apply | Singing sharp or flat leaves the keys alone: the vibrato rule takes out your own centre. |
| Key | does not apply | You choose the notes on the keyboard. |
| Range | added here | From the keys: the highest key held sets LEFT's and CENTER's RESONANCE INT, 0.7 at key 48 to 0.95 at key 96. Nothing is learned: the keyboard is the range. |
| Tessitura | added here | With range: the same map over the whole keyboard. |
| Intervals | does not apply | The keys play them. |
| Melody | does not apply | The keys play it. |
| Tempo | does not apply | No rule needs it: the volume follows your voice, so the sound stops when you do. |
| Rhythm | already there | The volume follows your level over 5 ms, so your rhythm is the sound's. |
| Phrasing | already there | The same: a breath or a phrase's end silences the keys. |
| Meter | does not apply | Not read in any mode. |
| Registers | added here | Head voice or falsetto turns LEFT's and CENTER's wave to triangle, a purer, less resonant tone, and chest gives it back. Fry turns on a growl, LEFT's AMP MOD from MG1 at 40 Hz, depth 0.5 and the triangle wave set by the switch. Breathy singing flattens RIGHT's vowel and also reads as head voice. Belt reads as chest, and its loudness brightens the cutoff. Mixed voice plays between the two: the cutoff darkens by how far you are toward falsetto ([Head voice, falsetto and fry](#head-voice-falsetto-and-fry)). |
| Timbre | already there, and added here | Your formants set the resonators; your own brightening now opens the cutoff. |
| Resonance and placement | already there | F1 to F3 set resonator bands 1 to 3 on every panel. |
| Breath | added here | `voice_breathiness` on RIGHT's RESONANCE INT, 0.85 at 0.5 or under to 0.5 at 2. |
| Dynamics | already there, and added here | Your level sets each volume; your own brightening sets the cutoff. |
| Vibrato against straight | added here | Your vibrato on FINE; a straight tone leaves the keys straight. |
| Diction | already there, and added here | Vowels reach the resonators. An "s" or "sh" turns RIGHT's own keys to a hiss while it lasts (item 9) and ducks LEFT and CENTER, so a consonant is heard as noise in place of the tone. Whether a "t" or "k" turns it on is not measured; one that does not sounds as the keys' tone at its level. |
| Vowel modification | already there | The resonators follow your formants in Hz, so a vowel opened as you climb is heard opened. |
| Articulation, onset and release | already there | The volume follows your level, so your attack and release are the sound's, about 30 ms later on the synth. |
| Ornamentation | does not apply | A sung trill or turn moves notes; the keys hold theirs. |

What the replay shows. VocalSet's clips (20 trained singers) replayed offline through the
window's Talkbox at +6 dB with one key held, read while a sung note sounds (2026-12-17):

| Rule | Clips | What moved |
| :--- | :--- | :--- |
| Vibrato | 260 vibrato, 361 straight-tone, 20 spoken | FINE swung 173 cents peak to peak at the clip median for women and 142 for men on vibrato; 3 and 17 on straight tones (66 and 75 at their 90th percentile); 16 and 28 on speech |
| Brightness | 99 swells, 200 standard long tones | The cutoff crossed 37 (women) and 38 (men) of its 45 CC on a swell at the clip median, from the 10th to the 90th percentile of the clip; a forte or pianissimo long tone 15 to 19. The slope learned on a swell, 0.59 and 0.75 dB per dB |
| Breath | 197 of the 200 breathy (3 sounded too little), 200 standard long tones | Breathy clips read -8.4 dB (women) and -10.5 (men) at the clip median against -17.8 and -21.9 on standard long tones. The map starts at 0 dB, so RIGHT moved off rest on few clips: 83 CC at the breathy women's 10th percentile, 108 (rest) elsewhere |

The hiss, replayed the same way with C4, E4 and G4 held (2026-12-18), on Sing's fixed thresholds,
which it read until it took your own level; these counts have not been rerun since. The clips
carry no consonant labels, so the lyrics' turns are a count, not a check of each "s":

| Clips | Turned on | How often |
| :--- | :--- | :--- |
| VocalSet vowels, Standard scales and arpeggios | 4 of 792 clips | 0.03 times a minute of sound: one each on an /a/, an /e/ and an /i/ clip and one on a 76 s scale with no vowel given, none on /o/ or /u/. Sing's hiss turned on 87 of these clips before the reader's flatness check |
| VocalSet vowels, Straight Tone | 6 of 301 | 0.15 a minute |
| VocalSet vowels, Breathy | 3 of 200 | 0.17 a minute |
| VocalSet songs, sung (Caro Mio Ben, Dona Nobis Pacem, Row Your Boat) | 60 of 60 | A clip median of 8, 6 and 5 times; 18 a minute |
| VocalSet Row Your Boat, spoken | 20 of 20 | A clip median of 6; 38 a minute |
| GTSinger English, sung | 2035 of 2065 | 44 a minute |
| GTSinger English, the same lyrics spoken | 2037 of 2065 | 78 a minute |

On your own level, against word times read by a speech recogniser on 290 clips (no phone labels are
at hand), the hiss turned on at 96% of 189 spoken words that begin with an "s", "sh", "ch" or "j" sound (97% before) and
in 15% of 555 words with none (16%); sung, 89% of 65 (89%) and 16% of 275 (20%). VocalSet's 20
spoken clips went the other way: 30% of 171 words with none, 24% before.

The breath map is Sing's, set for the SM7dB, where one voice's plain singing read a median of
-5.6 dB. VocalSet's recordings read lower, so the map hardly acts on them. Sung into the SM7dB it
has not been tried.

### Limits

- Formants are per panel, so every key of a chord shares one vowel.
- Talkbox and Voice mode keep your patch's PEAK and set RESONANCE INT high. While both stand
  at CC 96 or over on all three panels, the [speaker saver](../glossary.md#speaker-saver) holds
  each volume to CC 88. The run report counts it as `speaker_saver_caps`.
- Your loud level is learned from notes sung over the note gate, so a mic 12 dB quieter than the
  one the gate suits still shuts out soft singing: raise SENSITIVITY for it.
- A hot mic's room opens the Talkbox now and then early in a run: with the recordings 12 dB hotter,
  on 0.04 of the silent ticks of the first 3 s (0.47 before the room's top was read). A room
  hiss with half its power above 2 kHz reads as an "s", not as the room.
- Weak speech in a loud room, with a pitch on only a reading or two, is taken for the room.
- The quieter volumes are checked on recordings only, not on the synth.
- The formants are the reader's, frame by frame. Two trackers with continuity were tried and did
  not beat them ([measured](../../reference/measured-response.md#talkbox-and-voice-mode-your-own-level-2026-12-18)).
- On the synth, the volume answers the voice about 30 ms later. A vowel change reaches the
  resonators 46 to 54 ms later and is fully there after about a quarter of a second
  ([measured](../../reference/measured-response.md#voice-to-synth-latency-through-the-talkbox-policy-2026-12-13)).
- A mic that hears the synth follows the synth's own chord. [Echo cancelling](#echo-cancelling)
  takes most of it out; headphones are still better.
- It now owns the cutoff and FINE on all three panels and RESONANCE INT, so a patch's own cutoff
  and FINE detune give way to the voice. The cutoff waits for your first sung reading, and FINE
  goes to 0 cents on the first tick. See [how a run stops](#how-a-run-stops).
- The breath map hardly moves on VocalSet's recordings. How the vibrato, the brightness and the
  register sound on the synth is not measured.
- The hiss on a held chord is not measured on the synth. Voice mode's hiss keys (84 to 95 at 4')
  and Sing's (85 to 96 at 8') showed that MG1 pink noise into the pitch makes keys a hiss, that
  RESONANCE INT 1.0 rings the resonators on an "s", and that a volume of 0.3 sits under the
  sound. Here it rests on two things they did not show: that the noise works on the player's
  chord played at 2', and that SCALE, the waveform and the pitch modulation change notes already
  sounding, since those hisses start their keys with the patch. A chord low on the keyboard may
  hiss darker than an "s".
- With **Talkbox panels** at 1 or 2 on a multi-channel synth, RIGHT plays no keys and the hiss is
  silent.
- RIGHT's own patch comes back when the hiss lets go; what it had of the cutoff and RESONANCE INT
  comes back with it, and the brightness and breath take over again from their next reading.
- The head and fry switches are read from recorded singers. Breathy singing can turn the head switch
  on, and fry is caught where its pulses stand apart ([Head voice, falsetto and fry](#head-voice-falsetto-and-fry)).

## Match

Sing or speak, with keys or without: the synth takes your voice's whole spectrum, and with no key
held it plays your note too. `{"factory": "match"}`. With no voice the keys move it
([The key voice](#the-key-voice)): the spectrum it matches is then the key's vowel.

The talkbox follows three formants and gives every panel the same three. Match treats the three
panels as one instrument of nine resonators, three filters and three volumes. Every 10 ms it finds
the settings whose sound is nearest your voice, from a model of this synth fitted to recordings of it.

What it does:

1. Sets its own sound on all three panels while it runs: a sawtooth at 8', RESONANCE INT 1.0, PEAK
   and EXPAND 0, no filter or pitch modulation, and an envelope that opens at once and holds. The
   model was fitted on this sound. Release the keys [before stopping Match](#how-a-run-stops)
   so Stage can return the fine settings.
2. Reads your voice as 28 levels from 200 Hz to 7 kHz, each averaged over one harmonic's spacing, so
   it hears the shape of your mouth and not the note you sing.
3. Solves RESONATOR 1 to 3, CUTOFF and the volume of each panel together. The resonators and cutoffs
   hold through an "s", a breath or a silence.
4. Sets the loudest panel's volume from your level against [your own loudest](#your-own-level), as
   the talkbox does, and the other two under it.
5. Plays the note you sing on all three panels, at your pitch, and bends with you on FINE.
6. Puts the keys first. Press one and the keys play instead, at once, with only your vibrato on
   FINE. Half a second after you let go of the last one, your voice plays again.
7. Keeps three things from the talkbox: your vibrato on FINE, the hiss on RIGHT for an "s" or "sh",
   and the growl on LEFT for vocal fry.

How near it gets, as the rms difference in dB between your spectrum and the synth's
([measured](../../reference/measured-response.md#match-the-voices-spectrum-2026-12-18)):

| Heard at the synth's output | Match | Talkbox |
| :--- | :--- | :--- |
| Solved settings played on C3, the same sawtooth under both | 3.6 | 6.8 |
| Live from recorded voices, C3 held, Talkbox on the patch that was up | 4.6 | 7.8 |
| Live, C3, G3 and E4 held | 5.4 | not measured |

- The sound trails your voice by about 50 ms.
- Low keys match best: they have more harmonics for the resonators to shape.
- In a replay of 42 recorded takes with no key held, the note it chose, with its bend, stood within
  50 cents of a pitch sung in the last 50 ms on 98% of the time it sounded.
- In a policy of your own, `sung_notes.keys_first_ms` puts the keys first in the same way, with the
  time the voice waits after the last key, 0 to 5000 ms.

## Voice mode

Play keys and speak or sing: the panels split the voice into vowels and consonants.
`{"factory": "voice"}`. With no voice each key says a syllable, and one press in three after a note of
0.2 s or longer begins with an "s" or "sh" on RIGHT ([The key voice](#the-key-voice)).

What it does:

1. LEFT and CENTER become a two-band vocoder on the synth's own sound. LEFT follows the voice's
   250 to 900 Hz band and CENTER its 900 to 3000 Hz band. Their resonators sit on F1 and F2, at
   0.85, 1.0 and 1.18 times the formant.
2. Keys you hold on the keyboard also sound on CENTER.
3. RIGHT holds a hiss for the whole run (keys 84 to 95 on pink noise), silent until an "s" or
   "sh" opens it. Its resonators follow the consonant's brightness: knob 0.72 for an "sh", 0.92
   for an "s".
4. LEFT and CENTER duck as RIGHT opens, so an "s" replaces the tone instead of layering over it.
5. Nothing switches, so nothing chatters. Each panel's volume moves through a continuous map.
6. Takes the talkbox's expression on the two tone panels, LEFT and CENTER: the cutoff follows your
   own brightening, FINE carries your vibrato, the highest key held sets LEFT's RESONANCE INT
   (0.7 at key 48 to 0.95 at key 96), and a breathy voice takes CENTER's from 0.85 toward 0.5. It
   listens to your voice as sung notes for these, as the talkbox does, and plays none of them.
   RIGHT stays the hiss.

The maps at the window's +6 dB, against your own loud level ([Your own level](#your-own-level)). At
0 dB, where `{"factory": "voice"}` runs, each sits 6 dB higher:

| Panel | Reads | Map | Volume |
| :--- | :--- | :--- | :--- |
| LEFT | 250 to 900 Hz band | -23 to -1 dB | 0 to 0.79 |
| CENTER | 900 to 3000 Hz band | -34 to -10 dB | 0 to 0.79 |
| RIGHT | Consonant level | -44 to -20 dB | 0 to 0.3 |

The duck on LEFT and CENTER reads the consonant level: whole at -40 dB, 0 at -36 dB, with a
5 ms attack and a 25 ms release.

At the start the setup sets RIGHT once to the hiss: sawtooth at 4', cutoff 1.0 and RESONANCE INT
1.0. MG1 runs pink noise at rate 1.0 into the pitch at 0.25, and the volume starts at 0.

### Expression

Voice mode is spoken as often as sung, and the keys play the notes, so it takes what the talkbox
takes. Where it differs from [the talkbox's table](#expression):

| Item | Voice mode | How, or why not |
| :--- | :--- | :--- |
| Range, tessitura | added here | The highest key held sets LEFT's RESONANCE INT, 0.7 at key 48 to 0.95 at key 96. |
| Breath | added here | `voice_breathiness` on CENTER's RESONANCE INT, 0.85 at 0.5 or under to 0.5 at 2. RIGHT is noise already. |
| Registers | added here | Head voice or falsetto turns LEFT's wave to triangle; CENTER, which also sounds the keys you hold, keeps its wave. Fry turns on LEFT's growl as in the talkbox. RIGHT is noise already. |
| Timbre, dynamics | already there, and added here | Each band's level sets its panel's volume; your own brightening sets LEFT's and CENTER's cutoff. |
| Vibrato against straight | added here | Your vibrato on LEFT's and CENTER's FINE. |
| Diction | already there | Vowels on LEFT and CENTER, an "s" or "sh" on RIGHT's hiss, with the tone ducked under it. |
| Articulation, onset and release | already there | Each volume follows its band over 5 ms, and RIGHT the consonant level over 5 ms. |

Every other item reads as the talkbox's row. The rules are the talkbox's on the same sung notes,
and the first VocalSet replay read the same figures on LEFT in both modes, so the talkbox's
replay table holds here too, with CENTER in RIGHT's place for the breath.

### Limits

- It needs multi-channel mode.
- The maps were set on recorded voices against their own loud level, and the hiss ceiling on a live
  take on a MacBook's own microphone
  ([measured](../../reference/measured-response.md#voice-mode-the-hiss-against-the-vowels-2026-12-17)).
  How loud the hiss sits against the vowels also depends on the patch you play. The band edges, the formant spread and the brightness range are design guesses. A voice, mic or room
  unlike those may leave a panel silent or always open: move its map with `dry_run` and
  `update_policy`.
- On the old fixed maps at 0 dB a held "ah" fell under LEFT's floor and faded within about 0.4 s,
  which is why the window starts at +6 dB. `run_policy`'s factory runs at 0 dB, 6 dB less open.
- A held "s" reads past the top of the brightness range, so every "s" sits at the top knob.
- It moves LEFT's and CENTER's cutoff and FINE. At stop, the app requests the previous values
  for controls you left alone. The restore report gives CC readings. For exact tuning, check the instrument's
  edit buffer after the notes end. See [what can prevent a 10-bit FINE return](../performance-research.md#fine-after-a-voice-replay).
  Speech can move FINE. VocalSet's 20 spoken clips swung it 16 cents
  (women) and 28 (men) peak to peak at the median, 48 and 72 at the 90th percentile.
- On the synth, every fricative in spoken words opened RIGHT, 30 to 65 ms after the voice. A "k"
  opened it briefly in 2 of 3 rounds
  ([measured](../../reference/measured-response.md#voice-mode-on-hardware-2026-12-11)).

## Sing mode

Sing a melody, or press its notes: each note you hold plays a just major triad at your pitch.
`{"factory": "sing"}`. With no voice the newest key is the sung note, so one key sounds its chord, and
KEY, METER and SLOPPY act on it as they do on a sung note ([The key voice](#the-key-voice)). A key
moves the chord at once under either CHORDS setting, so from the keys CHORDS only sets how soon the
chord ends. LEFT already has the key itself from the keyboard, and the run plays the rest of the chord.

What it does:

1. Plays the root on LEFT, the fifth on CENTER and the major third an octave up on RIGHT.
2. Detunes every pot on CENTER by +1.955 [cents](../glossary.md#cents) and on RIGHT by -13.686
   for the run. So the triad is pure ([JI](../glossary.md#ji)) in any key: 3/2 and 5/2 over the
   root.
3. Starts a note once the pitch holds within half a semitone for 20 ms over the note gate.
4. Moves to a new chord when the pitch stands 70 cents from the key for 80 ms, or 100 ms for a
   leap of 11 semitones or more, and the median of the pitch over the last 200 ms has left the key
   too. A vibrato of +/-100 cents keeps its chord. The new chord sounds before the old one stops.
   On a note you hold off the key, the 70 cents count from your own pitch, up to 20 cents off
   ([Notes between two keys](#notes-between-two-keys)).
5. Stops the chord 150 ms after you stop, so a consonant inside a line does not restart it. An "s"
   or a pitch at the tracker's 65 Hz floor starts nothing.

Your voice shapes the chord while it sounds:

| You | The synth |
| :--- | :--- |
| Vibrato, slides, singing sharp or flat | FINE bends every panel with you, up to a semitone either way; [corrected](#as-sung-or-corrected), only your vibrato does |
| A trill, a fast run, a melisma | the chord holds and LEFT alone bends with you ([Trills, runs and melisma](#trills-runs-and-melisma)) |
| Vowels | your formants set the resonators, a little apart on each panel. From F sharp 4 up they keep the vowel you sang lower down ([Onsets and vowels](#onsets-and-vowels)) |
| A note begun on "d", "t", "k" or "s" | LEFT and CENTER start at once ([Onsets and vowels](#onsets-and-vowels)) |
| Soft | LEFT alone: one line |
| Louder | LEFT rises, CENTER and RIGHT swell in, all three reaching their tops at your own loudest ([Loudness](#loudness)), and the cutoff opens as far as your own voice brightens ([Dynamics](#dynamics)) |
| A leap, or a rising line | CENTER and RIGHT swell in further ([The line](#the-line)) |
| A bright or hard tone (2 to 5 kHz) | more PEAK on LEFT |
| High in your range, or low | LEFT's and CENTER's vowel rings more open, or darker ([Register](#register)) |
| Breathy | the third on RIGHT loses its vowel ([breathy, belt and fry](#breathy-belt-and-fry)) |
| Head voice or falsetto | LEFT and CENTER go to the triangle wave, purer and less resonant, until you sing in chest again ([Head voice, falsetto and fry](#head-voice-falsetto-and-fry)) |
| Vocal fry | LEFT growls: AMP MOD from MG1 at 40 Hz |

Those times are the **Steady** chords, the default. **Quick** moves and stops a chord in 40 ms, and
chases slides and a wide vibrato ([A wide vibrato on a held note](#a-wide-vibrato-on-a-held-note)).
Choose with CHORDS in Stage Mode while Sing runs, with **Sing chords** in Settings, or with
`set_settings`:

```json
{"sing_chords": "quick"}
```

A Sing running from the window takes the change at once, one an assistant started at its next start.
On two live takes of one voice, Quick started or moved 6.1 and 3.4 chords per second of sound and
Steady 2.8 and 1.2.

### As sung or corrected

By default the chord sounds where you sing: it bends with your slides, and a note you sing sharp or
flat sounds sharp or flat. Set the pitch to **Corrected** and each note sounds in tune. A slide then
steps from note to note, and your vibrato still comes through. With a [key](#chords-in-a-key) set,
the notes are the key's own; with none, the nearest of the twelve.

A note you press comes in from 40 cents under its pitch over 120 ms, sooner when you play fast, as a
singer slides up into a note. Corrected takes that out: the note starts on its pitch. Both figures are
design choices, not measured.

Choose with PITCH in Stage Mode while Sing runs, with **Sing pitch** in Settings, or with
`set_settings`:

```json
{"sing_pitch": "corrected"}
```

A Sing running from the window takes the change at once, one an assistant started at its next start. In
a policy of your own it is `sung_notes.pitch`, `sung` or `corrected`. Through a
[trill or run](#trills-runs-and-melisma) LEFT steps to the notes you sing within a semitone of the
chord held, and CENTER and RIGHT stay on it.

### Chords in a key

With no key, every note you sing plays the same major chord. Give Sing the song's key and each note
plays the chord that fits it. In C major:

| You sing | C | D | E | F | G | A | B |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| Chord | C major | D minor | E minor | F major | G major | A minor | G major |

Set it with KEY in Stage Mode while Sing runs, with **Sing key** in Settings, or with
`set_settings`:

```json
{"sing_key": {"tonic": "A", "scale": "minor"}}
```

- `scale` is `major`, `minor` (the natural minor), `auto` or `off`. A running Sing takes a new key
  as it does a new chord setting.
- A note outside the key bends the chord next to it, up to a semitone. It does not start one of its
  own.
- Each chord is pure: FINE adds the difference between a major and a minor third to the bend.
- In a policy of your own, `sung_notes.key` does the same for voices 4 and 7 semitones up, with or
  without an octave added.
- A major or minor key stays until you change it. With `auto`, Sing finds it.

### Auto key

```json
{"sing_key": {"scale": "auto"}}
```

With KEY on **Auto**, Sing finds the key from what you have sung so far:

1. As each note ends, its length goes to the pitch class of its middle reading. The reading is
   your voice, not the chord Sing played, so a wrong key cannot hide the notes against it.
2. The note is rounded against your own tuning, not A440: the running centre of where your notes
   sit between semitones, over the last 20 s of singing. A singer with nothing to tune to can sit
   a quarter tone off; VocalSet's song takes sit up to 47 cents off, where a note rounded to A440
   lands on either semitone.
3. That tally is scored against all 24 major and minor keys with Temperley's profiles, counted
   from the Kostka and Payne harmony corpus (major .748 .060 .488 .082 .670 .460 .096 .715 .104
   .366 .057 .400, minor .712 .084 .474 .618 .049 .460 .105 .747 .404 .067 .133 .330, tonic first,
   as music21 gives them).
4. The lowest settled note adds to that score: the lowest of the last 30 notes held 0.3 s or more
   adds 0.2 to the two keys it is the tonic of, and 0.1 to the two it is the fifth of (a tune that
   dips to the dominant below its tonic). This is what tells D major from F sharp minor, or C
   major from A minor, when the notes alone fit both.
5. Until 10 notes have ended, Sing plays as with no key.
6. A key is taken once it has led the next best by 0.05 for 3 note ends in a row, and is also
   best over the last 8 s of singing. The tally fades over 60 s of singing, not through silence.
7. The key changes only as a note ends, so a chord never changes under a held note.

KEY shows `found: D minor`, or `found: none yet`. `get_settings` gives it as
`sing_key_found_now`, and `get_job` and the run's report as `sing_key_found` and `sung.key_found`,
with the note count it was found at in `sung.key_found_after_notes`.

Without the 8 s check, a line moving from C major to E major passed through E minor, which fits the
blend of both. With it, the key goes straight from one to the other.

How well it does, replayed offline through the live reader and Sing at +6 dB (2026-12-18), each
take a run of its own. "Before" is with Krumhansl and Kessler's probe-tone profiles and half the
weights in step 4. The truth here is the written key, moved by where the take's notes line up
with the score; takes that do not line up are left out. Settings were chosen on the odd-numbered
singers, so the even-numbered ones are the check:

| VocalSet, key right at the end | Odd, before | Odd, after | Even, before | Even, after |
| :--- | ---: | ---: | ---: | ---: |
| Songs (52 and 45 takes) | 40 | 49 | 36 | 40 |
| Scales, right of those where a key was named | 100 of 194 | 134 of 193 | 80 of 134 | 96 of 127 |
| Arpeggios, the same | 75 of 92 | 49 of 58 | 37 of 49 | 35 of 39 |

Against the song labels as written, 74 before and 85 after, of 119. Part of the gain comes from
[steadier notes](#notes-between-two-keys). A single arpeggio or scale take often ends before 10
notes have, so many name no key, and more of them now that fewer false moves count as notes.

Two other profiles in an offline copy of the finder: Aarden's, from folk songs, did a little better on songs (43 of 45 at best against 41) and much worse on scales and
arpeggios (98 of 195 at best against 118); Albrecht and Shanahan's matched Temperley's on scales and
trailed on songs (39 of 45). The notes were already weighted by length; its square root gave no
clear gain.

The tables below were measured earlier the same day with Krumhansl and Kessler's profiles and the
smaller weights, before and after steps 2 and 4 were added, and were not run again.

**VocalSet's songs**, one take at a time (118 takes). The truth is the key each take was sung in:
the labelled key, moved by up to 2 semitones where that puts at least 15% more of the sung time
inside the major scale (19 takes, 13 of them a semitone flat). One take labelled Caro Mio Ben,
`f3_caro_straight`, sings the same notes as female3's Dona Nobis Pacem and counts as F major.

| Song | Key | Takes | Ended right, before | After | Notes to find it (median, after) | Keyed time in the right key, before / after |
| :--- | :--- | :---: | :---: | :---: | :---: | :---: |
| Row, Row, Row Your Boat | C major | 40 | 31 | 31 | 12 | 69% / 76% |
| Dona Nobis Pacem | F major | 39 | 21 | 24 | 15 | 42% / 46% |
| Caro Mio Ben | D major | 39 | 23 | 26 | 17 | 42% / 48% |
| All | | 118 | 75 | 81 | 12 | 47% / 53% |

Against the labels as written, 62 before and 69 after. The minor key on the third degree (F sharp
minor for D major, A minor for F major) was 29 of the 43 misses before and is 23 of 37 after. The
cue weights were chosen on the odd-numbered singers; on the even-numbered ones alone the count went
from 33 to 37 of 53.

**Melodies in minor keys.** VocalSet has none, so these are synthesized: a pulse voice through the
vowel formants of ah, ee and oo, each note scattered up to 20 cents off, scooped into from below,
with 25 to 65 cent vibrato at 5 to 6.5 Hz, legato within a phrase (a repeated note parted by 70
ms) and 0.5 s between phrases, sung twice through. Each is sung in all 12 keys in a low and a high
register, 24 runs.

| Melody | Kind | Ended right, before | After |
| :--- | :--- | :---: | :---: |
| Beethoven, Für Elise, opening | minor with the leading tone and its D sharp | 19 | 22 |
| Mozart, Symphony 40, opening theme | harmonic minor | 0 | 0 |
| Korobeiniki | natural minor | 19 | 20 |
| Greensleeves | minor, raised sixth and seventh | 24 | 24 |
| God Rest Ye Merry Gentlemen, after the carol | natural minor | 23 | 24 |
| Four written for this test | natural and harmonic, two with the dominant below the tonic | 96 | 96 |
| All minor | | 181 of 216 | 186 of 216 |
| Ode to Joy, Twinkle Twinkle, one written for this test | major | 61 of 72 | 72 of 72 |

The median note count to find the key is 12 after, in both modes. The Mozart theme in G minor ends
on C minor in 15 runs and B flat major in 9: it circles D, C and E flat and its phrases end on C
and B flat, and as a bare line either is a fair reading. Ode to Joy, before, ended on the minor key
on its third in 11 of 24.

**Scales and arpeggios**, each singer's takes of one key and speed played back to back (159 runs,
the same sung-key truth): arpeggios end right in 54 of 81 before and after, scales in 48 of 78
before and 43 after. Scales change key often in both versions (21 of 78 runs flip one way or the
other); fast scales hold few notes long enough to count as settled.

Cues tried and left out, measured in an offline copy of the finder fed the notes the runner heard:

- The note before each rest (phrase ends) made Caro Mio Ben worse, 23 to 21 of 39 at its lightest
  weight: its phrases end on F sharp and A, not D.
- The first note of each phrase took Ode to Joy from 13 to 1 of 24.
- The raised seventh as evidence for a minor key took the songs from 75 to 70 of 118.
- Time outside a key's scale counted against it helped the synthetic melodies and cost Row, Row,
  Row Your Boat 31 to 27 of 40.

Still wrong: female3's Dona Nobis Pacem, straight and with vibrato, reads A minor and D minor after
the change (no key and F major before). Her low C reads as D flat, so the lowest note gives no help.

- The labels are what the singers were asked for, not always what they sang: female5, male3, male9
  and male11 sing Caro Mio Ben in D flat, male8 in C, male6 Row, Row, Row Your Boat in D flat.
- In fast runs Sing starts some notes on the slides between written ones: on female1's fast C major
  scale it started C sharp, D sharp, F sharp and B flat, and the finder hears those notes too.

The note gate is -42 dBFS at 0 dB sensitivity and -48 dBFS at the window's +6 dB.

The sound it starts from:

- all three panels at 8', cutoff 0.38, PEAK 0.1
- LEFT and CENTER on sawtooth, RIGHT on PWM with MG2 at 0.03
- CENTER 3 cents up and RIGHT 3 down on FINE, for a slow chorus
- an "ah" on every panel's resonators, at RESONANCE INT 0.85

### "S", "sh" and breath

An "s" or "sh" turns RIGHT into a hiss for as long as it lasts, with LEFT and CENTER silent under
it. The third comes back with the voice. The hiss follows the brightness of the sound, so "sh" is
darker than "s", and its level, so a breath between phrases is heard softly if most of its power
is above 2 kHz.

On the synth, a replayed "s" read 5.2 to 5.3 kHz at its centre and 5 to 8 dB under the chord. It
came as soon as Voice's does on the same file
([measured](../../reference/measured-response.md#sing-mode-an-s-borrows-right-2026-12-17)).

A held note has no breath in it: all three panels are playing the chord.

### Short and smooth notes

Sing short, detached notes and LEFT and CENTER play them short: they start at once and stop on
their shortest release. Hold or join your notes and they swell in and ring on into the next, as
before. Each note takes its shape from how long the one before it lasted, under 250 ms short and
over 600 ms held, so a run of short notes is played short from its second note. A note that ends
short stops short itself. RIGHT keeps its swell, but always stops on the short release, so the
third never carries a short note on; the ring of a held note is LEFT's and CENTER's.

On the synth (2026-12-18, one panel at a time, one reading each), LEFT fell 40 dB in 90 ms at
release 0.2 and 140 ms at 0.0; the 40 ms in the design is not reached.

### Onsets and vowels

If the app misses an entire pitch confirmation window, it listens
again before starting a note or changing pitch. The current note
keeps sounding while the new pitch settles. A gap by itself does
not release the note. A zero wait still responds immediately once
setup is complete.

**A consonant starts the note at once.** Begin a note on "d", "t", "k" or "s" and LEFT and CENTER
start it with no swell, as a short note does. Begin it on a vowel or a breath and it takes the
shape of the note before. Sing reads a burst: in the 150 ms before the note, a moment whose
consonant reading stands within 12 dB of its own level, and no more than 30 dB under your voice
as the note starts, so a quiet room's hiss is not one. The burst reads its own consonant level,
floored only where a pitch is found, so a "d" with most of its power low still counts; the
hiss reads `voice_consonant_dbfs`, which floors that too, so a burst never borrows RIGHT. The
attack goes out once your onset begins, 20 ms or more before the note-on (30 ms at the median),
and holds until the note stops. LEFT and CENTER read it as `voice_attack_ms`.

Measured on VocalSet, read through the live reader and Sing at +6 dB on 2026-12-17, the first
note of each clip:

| Begun on | Started at once |
| :--- | :--- |
| "Dona" (/d/), sung | 14 of 20 |
| "Caro" (/k/), sung | 7 of 20 |
| "Row" (/r/), sung or spoken | 0 of 40 |
| A bare vowel (scales, arpeggios, long tones) | 58 of 1090 |
| A breathy onset | 26 of 197 |

The later notes from silence inside those songs, begun on words, started at once on 54 of 73,
71 of 127 and 37 of 64. On GTSinger's English songs (three singers, no phoneme labels), 565 of
2057 first notes and 3199 of 5009 later ones started at once when sung, and 499 of 2062 and
3814 of 6515 when the same lyrics were spoken.

What does not separate: how fast the level rises (every kind ran 20 to 79 ms at its 10th
percentile, 171 to 377 ms at its 90th, from 30 dB under the note's peak to 6 dB under), so a
hard glottal onset reads like a soft one; and a breathy onset reads as breath once the note
sounds, which the [breath](#breathy-belt-and-fry) already follows. VocalSet labels no glottal
onsets.

**High notes keep their vowel.** From F sharp 4 (MIDI 66, 370 Hz) up, the resonators hold the
vowel you sang lower down. Up there a voice's harmonics stand too far apart for the formant
reading to find the vowel between them, and it reads a harmonic. On VocalSet's slow scales,
arpeggios and straight tones (14592 notes), the five vowels' F1 read a median of 704 to 709 Hz
from MIDI 76 to 79 (women, a 740 Hz root). How often LEFT's resonators told the vowel (the
nearest of the five as the other singers sang them under MIDI 64):

| Notes | Before | Held from F sharp 4 |
| :--- | :--- | :--- |
| Men, MIDI 44 to 55 | 0.78 | 0.78 |
| Men, MIDI 68 to 71 | 0.44 | 0.68 |
| Men, MIDI 72 to 79 (104 notes) | 0.38 | 0.70 |
| Women, MIDI 56 to 63 | 0.77 | 0.77 |
| Women, MIDI 68 to 71 | 0.43 | 0.60 |
| Women, MIDI 72 to 75 | 0.34 | 0.61 |
| Women, MIDI 76 to 79 (550 notes) | 0.22 | 0.62 |

Chance is 0.2. A hold from MIDI 64 or 68 told fewer apart. A line that starts high holds the
vowel of the last line sung lower, or the setup's "ah" if none was.

To check it on the synth (not done yet): run Sing from the window at +6 dB, multi-channel, and
sing "da, da, da" then "ah, ah, ah" on one note, each syllable short and apart.
`capture_last` with input both, then `compare_gesture` on LEFT alone: the "da" notes should rise
faster than the "ah" notes (attack 0.2 measured a 10 ms rise; 0 itself is not measured).
Then sing an "ee" scale from C4 up to A4 and back: LEFT's three resonators from the run report
or a dump should stand still from F sharp 4 up.

### Trills, runs and melisma

Sing a trill, a fast run or a melisma and the chord holds while LEFT carries the line. A move that
comes within 200 ms of your last one is an ornament: the chord stays where it is until you stand
200 ms on one note, then takes that note. The move that shows the ornament still moves the chord,
so a trill holds on the note it turns back to and a run holds on its third note. Through the
ornament LEFT's FINE follows your voice against the note held, and CENTER and RIGHT stay on it.
FINE ends at 100 cents, so a semitone trill sounds in full on LEFT and a whole-tone trill reaches
half its width.

Why hold and not follow: at a fast scale's 170 to 180 ms a note, a chord that moves on every note
comes 80 ms into each one, nearly half of it late.

Measured on VocalSet, 20 trained singers, replayed offline through the live pitch reader and Sing
at +6 dB. Chord moves per second of sound:

| Clips | Steady before | Steady now | Quick before | Quick now |
| :--- | ---: | ---: | ---: | ---: |
| Trill, 95 | 1.92 | 1.59 | 7.59 | 1.98 |
| Trillo, 100 | 0.80 | 0.77 | 5.00 | 2.16 |
| Lip trill scales, 101 | 2.39 | 2.32 | 3.37 | 3.01 |
| Lip trill arpeggios, 101 | 1.60 | 1.58 | 2.86 | 2.50 |
| Fast scales, 391 | 4.06 | 2.58 | 6.69 | 2.39 |
| Fast arpeggios, 389 | 3.41 | 2.85 | 6.44 | 3.07 |
| Slow scales, 392 | 1.98 | 1.93 | 5.57 | 2.60 |
| Slow arpeggios, 400 | 1.84 | 1.70 | 6.81 | 2.31 |
| Long tones, 200 | 0.93 | 0.82 | 5.49 | 1.59 |

Chords started from silence are the same in every group: the hold only changes moves inside a
line. Quick gains most, since most of its extra moves were a vibrato carried back and forth across
the half-way point between two keys: in the slow scales its moves back to the note before the last
fell from 10465 to 2439.

What it costs: a long note at the end of a fast line waits for the chord. On notes of 400 ms or
more (the offline tracker's), the chord reached the note's own root a median of 200 ms in on the
fast scales, against 110 before, and sat on it for 80.8% of the note after its first 300 ms,
against 85.3%. On the slow scales nothing changed: 100 ms in both, 81.3% against 81.8%. With
Quick the slow scales' long notes reached their chord a median of 70 ms in, against 60.

Limits:

- Steady's trills fell only from 1.92 to 1.59. The ornament is read from the moves Steady makes,
  and a trill's upper note often stands under its 80 ms: Steady's trill chords lasted a median of
  220 ms (110 to 490 at the quartiles), so about half its moves come further apart than 200 ms.
  Counting the short swings as moves too, with the chord holding where it stood, took the trills
  to 1.09, but held the slow scales' long notes back to a median of 240 ms, so it was left out.
- Trillo is a pulse repeated on one note, not two notes, and Lip trill is a lip buzz through a
  scale. Neither is an ornament in pitch, and neither changes much.
- `sung_notes.ornament_ms` sets the time in a policy of your own, 0 to 500 ms, and 0 moves the
  chord on every note as before. `voice_chord_off_cents` is the input CENTER's and RIGHT's bends
  read ([Inputs](#inputs)).

### A wide vibrato on a held note

A held note with a wide vibrato keeps its chord. Steady moves the chord only once the median of
your pitch over the last 200 ms, about one vibrato cycle, has left the key as well as the pitch
itself. A vibrato's peaks pass 70 cents; its middle stays on the note. A real step moves the
middle within about half the window, so a run still moves on every note: in the tests a whole-tone
step moves the chord 90 ms in, against 80 before.

Why: on the synth on 2026-12-18, three messa di voce clips (m2, m5, f2) made 9 notes and 134 chord
moves, and five long tones (m2, f3) 18 notes and 78 moves. A vibrato of +/-80 to 99 cents centred
off the key passes 70 cents for longer than 80 ms on each peak. The same files replayed offline
through Sing at +6 dB, Steady, chord moves:

| Clips | Notes | Before | Now | Per note, before | Per note, now |
| :--- | ---: | ---: | ---: | ---: | ---: |
| Messa di voce, m2 m5 f2 | 9 | 44 | 22 | 4.9 | 2.4 |
| Long tones, m2 f3 | 17 | 38 | 26 | 2.2 | 1.5 |
| Trills, trillos, fast scales, m3 f6 | 10 | 65 | 56 | | |

The two fast scales still moved on every note with ornaments off (15 and 16 moves, against 17 and
16 before); with the 200 ms ornament hold on, as Sing runs, they moved 7 and 6 times and LEFT
carried the rest.

Over VocalSet, 20 trained singers, Steady, chord moves per second of sound:

| Clips | Before | Now |
| :--- | ---: | ---: |
| Long tones, 200 | 0.79 | 0.55 |
| Trill, 95 | 1.56 | 1.25 |
| Trillo, 100 | 0.74 | 0.66 |
| Slow scales, 392 | 1.93 | 1.81 |
| Slow arpeggios, 400 | 1.70 | 1.43 |
| Fast scales, 391 | 2.58 | 2.70 |
| Fast arpeggios, 389 | 2.80 | 2.75 |

These "before" figures are after the live consonant reading changed to count only unvoiced
readings, so they differ a little from the table above.

What it costs: on notes of 400 ms or more the chord reaches the note's own root a median of 110 ms
in on the slow scales and arpeggios, against 100, and on the slow scales it reaches it at all on
3872 of them against 3955 (2% fewer). On the fast scales it comes sooner, 170 ms against 200,
since fewer moves go back and forth.

Limits:

- The messa di voce clips still move 2.4 times a note. What is left is pitch that drifts across the
  half-way point between two keys as the note swells (m2 sat between B2 and C3), a vibrato slower
  than the window (f2 swung +/-100 cents at about 4.5 Hz, a 220 ms cycle) and the tracker reading
  an octave off in a few ticks. Asking the median to stand 80 cents from the key took the messa di
  voce clips to 18 moves and 90 cents to 15, but the slow scales then reached their chord on 6% and
  11% fewer long notes, so both were left out. A 260 ms window was mixed: 20 moves on the long
  tones against 26, but 24 on the messa di voce against 22.
- **Quick** judges each reading alone, as before: it chases slides and vibrato both, and still
  moves a chord 40 ms after the pitch leaves it. A 100 ms window, short enough to keep it quick,
  took the messa di voce clips only from 59 moves to 53.
- `sung_notes.centre_ms` sets the window in a policy of your own, 0 to 500 ms, and 0 judges each
  reading alone.

### Notes between two keys

With nothing to tune to, a singer can hold a note near the middle of two piano keys. A small vibrato
or a slow drift then passed 70 cents on one side, and the chord traded back and forth between the two.
Sing now learns where you stand on each note, the median of that note's own readings over the last
2 s, and counts the 70 cents from there, up to 20 cents off the key. It takes hold once the note has
stood 0.1 s and adds no wait: the move to a new note still comes a median of 80 ms in. The bend
carries what is left: the share of singing where LEFT sounds more than a semitone from the voice went
from 7.2% to 7.3% on GTSinger, 6.2% to 6.3% on slow scales and 35.7% to 36.9% on fast ones. Quick
does not use it, since it judges each reading alone.

Measured on every tick of VocalSet (20 singers) and GTSinger English (3) through the live reader and
Sing, Steady at +6 dB, 2026-12-18. The setting was chosen on the odd-numbered VocalSet singers and
one GTSinger singer; these are the others. The notes sung come from the score for VocalSet's
scales, arpeggios and songs, and from an offline note tracker for GTSinger. "Extra moves" are chord
moves after the chord has reached the note, per note. F counts a chord's strike right within 150 ms
and a semitone of the sung note:

| Singers not used to choose it | Extra moves, before | After | F, before | After | Steps followed, before | After |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: |
| VocalSet slow scales and arpeggios (7404 notes) | 0.31 | 0.21 | 0.732 | 0.763 | 88% | 85% |
| VocalSet with vibrato (1507) | 0.39 | 0.27 | 0.653 | 0.697 | 80% | 78% |
| VocalSet long tones (732) | 0.66 | 0.47 | 0.535 | 0.574 | 77% | 74% |
| VocalSet fast scales and arpeggios (2938) | 0.06 | 0.06 | 0.660 | 0.648 | 41% | 40% |
| GTSinger, sung (10497) | 0.24 | 0.19 | 0.740 | 0.757 | 81% | 80% |

What it costs: a small semitone step sung off the key is missed a little more often, as the table
shows. On one singer's live takes it changed little: 0.13 extra moves a note to 0.11, F 0.477 to 0.489,
against an offline tracker and not a score.

By the 50 ms and 50 cent rule note trackers are usually scored by, Sing reads only 0.06 to 0.21 on
the same groups: its chord comes 80 ms in by design.

Most of what is still off is that wait. Over the same takes the chord root stood more than a semitone
from the voice on 16% of GTSinger's singing. On 15 of those 16 points the voice had been at its
pitch for under 100 ms, 1 was a held ornament and the rest was under 1.

Tried and left out, on the singers the setting was chosen on (mean F over five groups in
an offline copy of the rule, 0.649 before, 0.673 as shipped):

- A note model in the manner of Mauch and Dixon's pYIN and Tony (a hidden Markov model with attack
  and stable states a third of a semitone apart, run forward with 0 to 20 ms of delay): 0.600 at best
  of 60 settings. It is 20 to 30 ms quicker at the median and follows fewer steps.
- The own pitch counted up to 30 cents off: 0.679, but 1 to 2 points fewer steps followed.
- A vibrato's peaks past the 70 cents left out of the singer's own pitch: 0.666, and a vibrato of
  +/-100 cents centred 40 cents sharp moved its chord again.
- A change of chord as soon as the 200 ms middle stands 70 to 90 cents off: more extra moves.

### Straight tone and vibrato

Sing a note straight and after half a second the chord takes on a slow, shallow vibrato of its own:
MG1 triangle into pitch on LEFT and CENTER, at 4.0 and 4.8 Hz, so the two drift against each other
like an ensemble. The depth is the smallest step each pot makes, SG MG1 INTENSITY step 1 on LEFT
and step 2 on CENTER (CENTER's step 1 does nothing); it cannot go shallower. On the synth, one
panel at a time at C3 on 2026-12-18, those steps read 20 and 13 cents peak to peak, about +/-10
and +/-6.5, with the tracker reading 3 at rest. The 2026-12-08 table read them at +/-4 and +/-3
on F5 and B4; the two readings are not yet reconciled. It is all there by 0.7 s. Start a vibrato of your
own, or move to another note, and it goes on that tick: the chord then follows your vibrato through
the bend instead. RIGHT has none, since its MG1 is the hiss's noise.

"Straight" means your pitch swings 60 cents or less peak to peak over 300 ms. The line comes from
VocalSet, 20 trained singers, replayed offline through the live pitch reader and Sing:

| | Women | Men |
| :--- | :--- | :--- |
| Vibrato, rate (median) | 5.4 Hz | 5.4 Hz |
| Vibrato, depth (10th / median / 90th percentile) | +/-78 / 99 / 123 cents | +/-49 / 80 / 110 cents |
| Straight long tone, swing (median) | 24 cents | 36 cents |
| Straight long tones that take on the chord's vibrato | 98% | 85% |
| Vibrato clips that take it on | 0 of 119 | 2 of 140 |

Straight arpeggios take it on in about half their clips and straight scales in 13 to 17%, since
fewer of their notes last 0.7 s. On held notes built like the voice corpus, a vibrato of +/-30 cents or more keeps it off and
one of +/-25 or less reads as straight.

On the four live Sing takes of 2026-12-17, replayed offline, the pitch swung a median of 78 to 145
cents peak to peak, and the chord's own vibrato was on for 2.4 s in all over 27 to 44 s of sound
per take. Sung that way it rarely shows; it is for a held, straight note.

### Phrasing and tempo

Hold a note and stop, and the chord rings on after you: its volume stays where your voice left it
and it fades on its own release. The longer the note, the longer the ring, up to 650 ms after a
note of 1.2 s or more. Sing quickly and Sing keeps it tight: a note counts as at most two beats of
your line's tempo, so after a run 300 ms apart a held note rings only as long as a 600 ms note
does. A note under 250 ms is not held, so short notes still stop with you. Start the next note
and the chord follows your voice again from that note's start.

An "s" still cuts LEFT and CENTER. The ring is LEFT's release; CENTER's ends with it, and RIGHT's
volume follows the same held level.

### Register

Where a note sits in your own range sets how strongly LEFT and CENTER ring their vowel. At the
bottom of the range RESONANCE INT is 0.7, at the top 0.95, and in a straight line between, gliding
over about 120 ms when the note changes. High notes ring more open and low ones darker. RIGHT's
is left to the hiss and the [breath](#breathy-belt-and-fry).

Sing learns your range as you sing. It reads `voice_sung_register`: where the note it is playing
sits between the 5th and the 95th percentile of the notes this run has started. The range is at
least an octave wide, so the first note of a run sits in the middle and the ends settle once you
have sung across your range. Each run starts with no range; a change of sensitivity while Sing
runs keeps the one learned. It reads the note Sing is playing, not your raw pitch: on a live take
of 2026-12-17 the raw pitch stood more than 3 semitones from the note sounding on 655 of 2666
ticks, read offline. On 320 of them the reading itself was more than 9 semitones off, an octave
misread; 291 came within 200 ms of a new note.

No fixed range fits every voice. The VocalSet Standard scales and arpeggios (20 trained singers,
in C and F major), replayed offline through Sing on 2026-12-17, started notes over these spans, as
MIDI notes from the 5th to the 95th percentile:

| Voice | Singers | Span |
| :--- | :--- | :--- |
| Soprano | f1, f2, f3, f4, f6, f7, f9 | 60 to 75, 77 or 78 |
| Mezzo-soprano | f5, f8 | 60 to 77 |
| Countertenor | m9 | 54 to 74 |
| Tenor | m2, m3, m7, m11 | 47 or 48 to 65 or 67 |
| Baritone | m1, m5, m6 | 47 or 49 to 65 or 66 |
| Bass-baritone | m10 | 47 to 68 |
| Bass | m4, m8 | 47 to 66, 41 to 60 |

The spans are those of the exercises, not each singer's whole range. A fixed range of A2 to G
sharp 4 (45 to 68) left the sopranos at a median of CC 120 of 89 to 121 as each note ended, and
the bass m8 at 97. With the range learned, every singer's notes ended between CC 89 to 91 at the
5th percentile and 117 to 120 at the 95th, each one run over all of that singer's files.

Where the other figures come from:

- The boost RESONANCE INT gives was measured at +2 dB at 0.5, +9 at 0.75, +13 at 0.9 and +15 at
  1.0. 0.7 and 0.95 sit between those points and are not measured.
- How far the change reads on the synth's output is not measured yet. The probe for it: hold one
  key through Sing's setup at RESONANCE INT 0.7 and then 0.95, capture each with `capture_last`,
  and read the resonator bands with `measure`. The expected result is the bands of the "ah"
  standing higher against the rest of the spectrum at 0.95.

In a policy of your own with `sung_notes`:

```json
{
  "id": "register",
  "input": "voice_sung_register",
  "smoothing_ms": 120,
  "map": {"kind": "linear", "from": [0, 1], "to": [0.7, 0.95]},
  "target": {"field": "reso_intensity", "panels": [1, 2]}
}
```

### Dynamics

A singer's crescendo gets brighter as well as louder, and by how much is their own. Sing learns
it as you sing and opens the cutoff on every panel by that much, not by a fixed map from your
level.

It reads `voice_bright_db`. Over the notes you sing, Sing fits how the weight of your upper
harmonics (the power from 2 to 5 kHz over the power from 50 Hz to 10 kHz) climbs with your level,
at a steady note. It then reads how much brighter your voice runs at the level you sing now than
at your mean level. At -8 dB the cutoff is 0.36 and at +8 dB it is 0.72, the range the old level
map had, gliding over 40 ms. A voice toward falsetto reads up to 8 dB darker
([Head voice, falsetto and fry](#head-voice-falsetto-and-fry)). Your volume follows your level against your own loudest
([Loudness](#loudness)).

What it does:

- A voice that brightens steeply as it swells sweeps the whole cutoff range. One that keeps its
  tone even as it swells moves it a little.
- The fit starts at 0.77 dB per dB, the median of VocalSet's swells, and moves to yours as you
  sing across a range of levels: a second of readings 5 dB either side of your mean weighs as much
  as the start. A voice held at one level keeps 0.77.
- The cutoff sits on your mean level, not on the mic's gain. A change of sensitivity while Sing
  runs keeps what it learned. Each run starts afresh.
- A louder high note is not read as brighter. Singers get louder as they climb, and their upper
  harmonics thin out as the pitch rises, so the fit reads the slope within each note Sing plays
  and pools the notes. The register rule already colours high notes.
- The run report gives what it learned: `sung.bright_slope_db_per_db` and `sung.bright_readings`.

What VocalSet shows (20 trained singers, read on 2026-12-17 offline through the live reader,
every reading voiced and within 40 dB of its swell's peak):

| Take | Men | Women |
| :--- | :--- | :--- |
| Messa di voce, slope of each swell, dB per dB (10th, 50th, 90th percentile) | 0.36, 0.82, 1.50 (158 swells) | 0.22, 0.70, 1.38 (111 swells) |
| The same swells, weight at 20 dB under the peak level, against the peak | -13.6 dB | -10.7 dB |
| Forte against pianissimo long tone, same vowel: level, weight | +9.6 dB, +10.5 dB (55 pairs) | +9.0 dB, +9.7 dB (45 pairs) |
| The same pairs, weight for each semitone higher at one level | -0.41 dB | -0.62 dB |

263 of the 269 swells got brighter as they got louder. The women's curve stays between -10 and
-12 dB from 30 to 15 dB under the peak and climbs in the top 10 (-7.4 at 10 dB under). The men's
climbs from 30 dB under (-21.0) the whole way. Swelling and fading read the same: at one level
the fading half stood +1.2 dB (men) and +0.2 dB (women) over the swelling half at the median,
with the 10th to 90th percentile running from -5 to +6. So Sing has no slow bloom on top: the
brightness follows the level as it goes.

Fitted across notes on the level alone, the women's forte and pianissimo pairs read 0.20 dB per
dB, where the forte stood 9.7 dB brighter for 9.0 dB of level. Nor does a note's own brightness
follow a line in the pitch: f2's swells on "a" sit at -23.2, -18.5 and -23.1 dB on C4, C5 and
F sharp 5, so a fit with the pitch as a straight-line term read her slope at 0.19 where her three
notes' own came to 0.38. The first version of this fit did that, and on the synth f2 and m5 read
the floor (2026-12-18). Read within each note, as now:

Replayed offline through Sing at the window's +6 dB, each a run of its own:

| Takes | Slope learned (10th, 50th, 90th) | At the floor | Forte cutoff over pianissimo, CC (median) |
| :--- | :--- | :--- | :--- |
| Messa di voce, men (55) | 0.48, 0.75, 1.12 | 2 | |
| Messa di voce, women (44) | 0.42, 0.68, 0.90 | 1 | |
| Pianissimo then forte, men (55) | 0.47, 0.80, 1.39 | 2 | +13, brighter in 52 of 54 |
| Pianissimo then forte, women (45) | 0.31, 0.60, 0.94 | 4 | +5, brighter in 32 of 45 |

With the straight-line pitch term the messa di voce runs had 2 men and 7 women at the floor.
Some takes sit there on their own: m5's swells on C4 and F4 rise 0.18 and 0.16 dB per dB, are
brightest 10 to 15 dB under their loudest and darker above it, so that singer's "a" reads 0.30 either way.

The slope never goes under 0.3, VocalSet's 10th percentile, so the cutoff follows your level at
least gently. Four live takes of one voice on the SM7dB (2026-12-17, sung melodies, not swells) all
learned that floor: their upper harmonics did not rise with their level, the 2 to 5 kHz band
standing near -60 dBFS whether the voice read -44 or -24. On them LEFT's cutoff stayed between
CC 50 and 76 at the 5th and 95th percentile on three takes and ran 55 to 96 on one, where the
level map ran 46 to 91.
Whether that is the voice, the mic's proximity effect or the room is not known.

Where the other figures come from: the prior's weight (a second of readings 5 dB either side), the
16 dB span and the ceiling of 2 dB per dB are design values. How the cutoff reads on the synth's
output is not measured: see [Limits of Sing mode](#limits-of-sing-mode).

In a policy of your own with `sung_notes`:

```json
{
  "id": "bright",
  "input": "voice_bright_db",
  "smoothing_ms": 40,
  "map": {"kind": "linear", "from": [-8, 8], "to": [0.36, 0.72]},
  "target": {"field": "cutoff", "panels": [1, 2]}
}
```

### Loudness

Swell from pianissimo to forte and the chord swells with you, from LEFT alone to all three panels
at their tops. Sing learns how loud you sing and puts your own loudest at the top of each volume,
so the middle of a swell sits under it, whatever the mic's gain.

LEFT reads `voice_level_held_own_db` and CENTER and RIGHT read `voice_level_line_own_db`: your
level against your loud level, the 95th percentile of the levels Sing has read while a note
sounds this run.

- LEFT opens 24 dB under your loud level and reaches CC 100 at it.
- CENTER and RIGHT swell in from 18 dB under to 0.68 (CC 86).
- Your loud level never sits lower than the note gate plus 18 dB (-30 dBFS at the window's +6 dB),
  so soft singing on its own stays under the tops, as it did before.
- SENSITIVITY moves that floor, not the 24 and 18 dB above: singing 6 dB softer with the slider 6 dB
  higher plays the same volumes. Once your loud level stands over the floor, more sensitivity makes
  you no louder. It still raises LEFT's PEAK, which reads your 2 to 5 kHz band in dBFS, so LEFT gets
  brighter until that map is at its top.
- A change of sensitivity while Sing runs keeps what it learned. Each run starts afresh.
- The run report gives your loud level as `sung.loud_level_dbfs`.

The speaker saver still caps each volume (100, or 88 with all three panels hot) after the map.

Before, the volumes read your level on fixed maps: LEFT full at -38 dBFS and CENTER at -30 at the
window's +6 dB. VocalSet's trained voices and a close mic sing louder than that most of the time,
so pianissimo to forte hardly moved the level.

What VocalSet shows. Replayed offline through Sing at the window's +6 dB, one run per clip, read on
2026-12-18. "At the top" counts sounding time with LEFT at CC 86 or more (the saver's 88 with all
three hot) and CENTER at 84 or more. Medians, with the 10th and 90th percentiles:

| Clips | Fixed maps | Own loud level |
| :--- | :--- | :--- |
| Messa di voce (99), LEFT at the top | 0.8 (0.6 to 0.9) | 0.4 (0.3 to 0.5) |
| Messa di voce, CENTER at the top | 0.6 (0.4 to 0.7) | 0.3 (0.2 to 0.3) |
| Messa di voce, each clip sung twice, second time, LEFT and CENTER at the top | 0.78, 0.62 | 0.18, 0.11 |
| Messa di voce (269 swells), quiet tenth to loud tenth, LEFT, CC | 61 (0 to 90) | 79 (50 to 99) |
| The same, CENTER, CC | 47 (5 to 79) | 68 (37 to 86) |
| Pianissimo then forte (99), forte over pianissimo, LEFT and CENTER, CC | +1, +1 | +14, +11 |
| Forte then pianissimo (100), the same | 0, +1 | +59, +51 |
| Straight arpeggios and scales, slow forte and piano arpeggios (80), LEFT and CENTER at the top | 0.94, 0.57 | 0.34, 0.15 |
| Four live takes of one voice on the SM7dB, LEFT and CENTER at the top | 0.8, 0.5 | 0.2, 0.1 |

A single messa di voce is all Sing has heard of that singer, so the first swell climbs with what
it learns; sung a second time, the loud level is settled and the volumes reach their tops only at
the loudest. Sung pianissimo first, the pianissimo is the loudest Sing has heard yet: CENTER read
69 against the forte's 81 that followed, where forte first left the pianissimo at 28.

Why these settings. The 95th percentile and the 24 and 18 dB spans are design values. VocalSet's
messa di voce clips stand 14 dB between their median and their 95th percentile sounding level
(8.5 to 22 at the 10th and 90th percentile). The line's
lift tapers to none at your loud level ([The line](#the-line)): with the whole lift everywhere, a
leap up's 9 dB held CENTER at its top for 0.5 of the messa di voce, against 0.3 tapered.

In a policy of your own with `sung_notes`:

```json
{
  "id": "lead",
  "input": "voice_level_held_own_db",
  "smoothing_ms": 5,
  "map": {"kind": "linear", "from": [-24, 0], "to": [0, 0.787]},
  "target": {"field": "ch_volume", "panels": [1]}
}
```

### The line

Sing a leap and the whole chord opens for that note. Climb and it opens a little more with each
note up, so the top of a rising phrase is the fullest chord in it. Step down and CENTER and RIGHT
go back to your level.

CENTER's and RIGHT's volumes read `voice_level_line_own_db`: your level against your loud level
([Loudness](#loudness)), raised by the line's shape:

- A note reached by a leap of a major third or more: 6 dB higher on their map, a third of its
  range.
- A note above the one before it: 3 dB higher. A leap up gets both, 9 dB.
- A step down, a repeated note and the first note of a run: no change.

The whole lift applies from 18 dB under your loud level down. Nearer it the lift shrinks in step,
to none at your loud level: 9 dB under, a leap up gets 4.5 dB. So a leap opens the quiet part of a
swell, and only your loudest reaches the top.

Each note is measured from the last note you held 150 ms or longer. A leap sung with a scoop
passes through a note on the way; that note is too short to count, so the note you land on is
measured from where you left. LEFT, the lead, follows your level alone. The lift lasts while the
note sounds and while its chord rings out, and the run report gives the last step as
`sung.line_step_semitones`.

In a key the steps are the ones you sing, not the ones the chords snap to. In C major, C to E flat
is a minor third, a rise and not a leap, though its chord plays on D; C down to B flat is a whole
tone. Before 2026-12-18 the steps were counted between the snapped notes, and the synth read
C3 to B flat 2 as -1. VocalSet sings in its labelled keys, so there the change is small: replayed
in each clip's key (C or F major), slow scales read a leap for 0.06 of their time either way and
fast arpeggios 0.69 against 0.67. With no key nothing changes.

What VocalSet shows. Its scales are steps and its arpeggios leaps of a third to a fourth, each up
and back down. Replayed offline through Sing at the window's +6 dB, one run per clip, read on
2026-12-17 from this input as built:

| Clips | Sounding time | Read as a leap | Mean lift | Direction right |
| :--- | :---: | :---: | :---: | :---: |
| Slow scales (392) | 4074 s | 0.04 | 1.6 dB | 0.93 |
| Fast scales (391) | 1316 s | 0.17 | 2.4 dB | 0.92 |
| Slow arpeggios (400) | 2621 s | 0.48 | 4.3 dB | 0.88 |
| Fast arpeggios (389) | 717 s | 0.70 | 5.4 dB | 0.89 |
| Songs, straight tone (60) | 1233 s | 0.20 to 0.29 | 2.3 to 2.8 dB | |
| Songs, vibrato (58) | 1250 s | 0.17 to 0.24 | 2.1 to 2.9 dB | |

"Direction right" is the share of sounding time where a note's step up or down matched the side of
the clip's top note it fell on (the offline tracker's highest). Songs are Caro mio ben, Dona nobis
pacem and Row, row, row your boat; the ranges run over the three.

Why these settings. Measured from the last note of any length, a scooped leap lands as a leap and
then a semitone step, and slow arpeggios read a leap of a major third or more for only 0.34 of
their time (0.37 measured from notes held 100 ms). A fast scale's notes run 140 to 240 ms between
the quartiles, so at 150 ms some are passed over and their steps read as leaps: 0.17, against 0.07
when measured from notes held 100 ms. From
a minor third, slow scales read a leap for 0.15 of their time and fast ones 0.41: a scale's sharp
or flat step reads as a leap. The 6 dB and 3 dB are design values, not set by ear on the synth
yet.

In a policy of your own with `sung_notes`:

```json
{
  "id": "bloom_2",
  "input": "voice_level_line_own_db",
  "smoothing_ms": 60,
  "map": {"kind": "linear", "from": [-18, 0], "to": [0, 0.68]},
  "target": {"field": "ch_volume", "panels": [2]}
}
```

### Meter

Tell Sing the meter and the tempo, and a note that starts on the downbeat sings louder. It is off
until you set it:

```json
{"sing_meter": {"beats": 3, "bpm": 120}}
```

Set it with METER in Stage Mode while Sing runs, with **Sing meter** in Settings, or with
`set_settings`. Beats a bar are 2, 3, 4 or 6, or 0 for off; the tempo is the beat's, 40 to 300 bpm.
Give six-eight as 6 at the eighth note's tempo.

How it counts:

- The first note you sing is beat 1, so start on a downbeat.
- A note that starts or moves within a tenth of a beat of the grid takes that beat, and the grid
  moves 0.3 of the way toward it, so a singer who drags or rushes a little stays on it.
- A note that starts between beats takes no beat and no accent. The grid keeps its place.
- The tempo is the one you give: Sing does not follow yours.

The accent rides on `voice_level_line_dbfs` with the line's own lift: 3 dB on the downbeat, and
1.5 dB on the middle beat of four (beat 3) or six (beat 4). CENTER and RIGHT bloom with it; LEFT
does not. The 3 dB and 1.5 dB are design values, not set by ear on the synth. The run report gives
`sung.meter` as the beats, the tempo, the beat of the note sounding, and how many note starts and
moves took a beat out of how many were counted. In a large window Stage shows the beat under METER.

Why the meter is yours to give. From the onsets of each song (scoops left out) Sing looked for the
beat and asked whether it repeated every two or every three. Dona nobis pacem is in three and read
as three in 15 of 39 takes; Caro mio ben read as two in 33 of 39. The offline tracker's onsets did
no better, Dona nobis pacem reading three in 8 to 12 of 39.

Which tempo. Four sources were tried offline on VocalSet's three songs, by the share of note starts
within a tenth of a beat (by chance, 0.20): the voice's own `voice_tempo_bpm` at its fourth note,
0.19 to 0.22; a tap-in from the first notes, 0.24 to 0.26; the song's median tempo, 0.18 to 0.22;
and each take's own tempo, given, 0.22 to 0.27. A grid fitted after the fact, the best any fixed
tempo and phase could do, reached only 0.42 to 0.50. Each take's own tempo given was the best
source that does not lean on the voice keeping time, so the tempo is a setting.

What VocalSet shows with it, replayed through Sing as built, 118 sung excerpts at the window's
+6 dB, read on 2026-12-18. The first note of each take is left out, since it is beat 1 by
definition:

| Song (meter, takes) | Tempo given | Starts on a beat | Starts on the downbeat | Starts and moves on a beat |
| :--- | :--- | :---: | :---: | :---: |
| Caro mio ben (4, 39) | each take's own | 0.22 | 0.10 | 0.23 |
| Dona nobis pacem (3, 39) | each take's own | 0.26 | 0.12 | 0.29 |
| Row, row, row your boat (6, 40) | each take's own | 0.28 | 0.05 | 0.24 |
| Caro mio ben | the song's median, 111 bpm | 0.20 | 0.05 | 0.21 |
| Dona nobis pacem | the song's median, 135 bpm | 0.22 | 0.05 | 0.19 |
| Row, row, row your boat | the song's median, 214 bpm | 0.24 | 0.06 | 0.20 |

By chance a start lands on a beat 0.20 of the time and on the downbeat 0.20 over the beats a bar
(0.05 in four, 0.07 in three, 0.03 in six). With each take's own tempo the beat and the downbeat
come a little above chance; with the median tempo, at chance. These takes are free in time, and
Sing hears a repeated syllable on one pitch ("row, row, row") as one note, so its starts are not
the song's beats. Sing to a click or a steady count and the accent follows the bar; sing freely and
it lands where it falls.

### Breathy, belt and fry

Sing breathy and the third on RIGHT loses its vowel: its RESONANCE INT falls from 0.85 toward 0.5,
which takes its formants from between 9 and 13 dB of boost down to 2. Sing plainly again and it comes back.
It reads `voice_breathiness` smoothed over 150 ms: at 0.5 or under nothing moves, at 2 RIGHT is
all the way down. While RIGHT hisses on an "s" the breath leaves it alone. For your first 100 sung
readings (about a second of notes) it reads nothing and RIGHT stays where the setup put it.

`voice_breathiness` reads you against yourself. It takes two readings of each sung tick:

- the breath, `voice_air_db`: the power from 5 to 10 kHz less that from 2 to 5 kHz;
- the cepstral peak prominence: how far the harmonics stand above the noise between them, read
  over the spectrum up to 8 kHz at the pitch you sing. Breath fills the gaps and it falls.

Each is read against its own median over your sung notes this run, in units of its own
interquartile range, and the two are added. A dark mic, or a voice whose breath reading sits low
throughout, still moves RIGHT, because only the change from your usual counts. The two readings
cover each other. Through the live reader, breathy against plain, per tick (AUC, 1 is perfect, 0.5
chance, 2026-12-17). The last column learns the medians as the run goes, each singer's phrases in
one run, and smooths over 150 ms as the rule does:

| Singers | Breath alone | Cepstral peak alone | Both, as Sing reads them |
| :--- | :--- | :--- | :--- |
| GTSinger English, 3 singers | 0.632, 0.629, 0.889 | 0.716, 0.782, 0.882 | 0.709, 0.771, 0.961 |
| VocalSet women, 9 singers | 0.628 to 0.961 | 0.785 to 0.976 | 0.816 to 0.981 |
| VocalSet men, 11 singers | 0.727 to 0.986 | 0.481 to 0.903 | 0.720 to 0.986 |

Replayed through Sing, each singer's phrases in one run, RIGHT's RESONANCE INT read a mean CC of
96 to 99 on GTSinger's breathy phrases against 104 to 107 on their plain ones, and 67 to 94 against
101 to 106 on VocalSet's (108 is at rest, 64 all the way down).

What it costs. A reading against your own moves on whatever is breathier than your usual, so a
plain take moves RIGHT a little where its vowels or notes read breathier than the rest: on
GTSinger's plain phrases RIGHT stood at rest on 78% of the ticks, on VocalSet's on 50%, and under
CC 100 on 7% and 16%. A run sung breathy from its first note learns breathy as your usual and
moves little until you sing plainly.

What the breath map leaves to others. Of the styles in VocalSet's 20 trained singers, read through
the live reader's readings of 2026-12-17, only breathy singing stood apart from plain singing in
every singer:

| Style | What it reads as | Holds? |
| :--- | :--- | :--- |
| Breathy | `voice_air_db` 9 to 14 dB over standard, loud, soft, straight and belted singing, in every singer | yes |
| Belt | brighter than soft, straight or breathy singing in every singer, but only 1 to 4 dB over loud singing | no: Sing already brightens loud singing, and belt reads as chest |
| Fry | an unsteady pitch in women; men's loud singing reads nearly as unsteady | not by how steady the pitch is; by its separate pulses ([Head voice, falsetto and fry](#head-voice-falsetto-and-fry)) |
| Inhaled | a little breathy | through the breath rule |

The full figures are in
[the measured record](../../reference/measured-response.md#sing-mode-register-and-timbre-on-vocalset-2026-12-17-offline).

The vowel moves the breath reading too: "oo" reads 4 to 13 dB above "eh". The map has not met a
breathy take sung into the mic in use. If RIGHT flattens on plain singing, or never on breathy
singing, move the map with `dry_run` and `update_policy`.

### Head voice, falsetto and fry

Flip into falsetto or head voice and LEFT and CENTER go from the sawtooth to the triangle wave: a
purer tone with less for the resonators to ring on. Drop back into chest and the sawtooth returns.
Sing in fry and LEFT growls: its AMP MOD turns on, from MG1 at 40 Hz. Talkbox does the same on
LEFT and CENTER, voice mode on LEFT alone.

| You sing | Reads as | The synth |
| :--- | :--- | :--- |
| Chest, or belt | under 1.15 on `voice_head` | the patch as it is. Belt's loudness brightens the cutoff ([Dynamics](#dynamics)) |
| Falsetto or head voice | `voice_head` 1.15 or over | the head switch: SG WAVE FORM triangle on LEFT and CENTER |
| Mixed voice | between plain and 1.15 on `voice_head` | the cutoff darkens by how far you are toward falsetto; the head switch is mostly off |
| Breathy | `voice_breathiness`, and often `voice_head` too | the breath map, with the head switch on about 30 to 40% of the time |
| Vocal fry | `voice_fry` 5 semitones or more | the fry switch: LEFT's AMP MOD on, MG1 at 40 Hz |

Both are switches, each with a 100 ms hold. The head switch reads `voice_head` smoothed over
500 ms and turns off at 0.25; the fry switch reads `voice_fry` smoothed over 400 ms and turns off at
half a semitone. Each puts back what it set when it turns off. In Sing the growl's AM depth (0.5) is set once
at the start and waits for AMP MOD; MG1 on LEFT also runs the straight-tone vibrato, so while the
growl is on that vibrato runs at 40 Hz too. Talkbox and voice mode set the depth and MG1's
triangle in the switch, so the patch you play keeps its own until you fry.

How the readings work. Head voice is read from three things the reader takes on every pitched tick,
none of them moved by the mic's gain:

- the cepstral peak, as the breath does: falsetto's harmonics stand less clear of the noise;
- the spectral tilt: how fast your harmonics fall away, dB an octave. Falsetto's fall faster;
- H1-A1: your first harmonic over the one nearest the first formant. Air leaking through the folds
  raises it, so a high reading counts against head voice and toward breath.

Each is fitted as a line against your pitch and read as how far it sits off that line, in its own
standard deviations, so a high note sung in chest reads as chest even though high notes read more
like falsetto. The first time a mic is used, the line starts from 20 s of plain singing by 23
recorded singers, so a take you open in falsetto reads as falsetto from its first note; as you
sing, your own singing takes the line over.

The readings depend on the mic and the room as well as on your voice. So each live run keeps what it heard,
named by the mic input, in `voice_profiles/` under the app's data folder, and the next run on that
input starts from it once it holds 5 s of singing. It keeps the newest 5 minutes. This is
cepstral mean and variance normalization, as speech recognition does it. The run's report says
which it started from (`sung.voicing_started_from`). A replay starts from the recorded singers
every time, so its results repeat. To start over, delete that input's file.

#### A gate that knows the room

A mode's gate is a fixed level less SENSITIVITY, and a loud room would open it by itself. So every
live run learns how loud its room is. It goes by the last 4 s in which no key was down and nothing had
a pitch, and starts from what the microphone heard in the 4 s before the run. A sound without a pitch
is let through when it is over the mode's gate and either 4 dB over the room's loud moments or 19 dB
over its quiet ones, whichever is lower. Those two figures are design choices. A sound with a pitch
that lasts 30 ms needs only the mode's own gate. The room lifts the gate by 24 dB at most, and a quiet
room does not lift it. A mic that comes in the middle of a run starts the room afresh. A replayed take
is read with the fixed gate alone.

HEARD in Stage goes by the same gate, so it does not stand for a sound the mode takes for the room.
Nor does it stand for the synth: while the keys speak, a sound over the gate that is
[taken for the synth](#the-key-voice) does not light it.

#### It learns your voice as you use it

There is no calibration step. While Sing, voice mode, Talkbox or Match runs, it learns these in the
background and keeps them in the same file, saved every 10 s and when the run ends:

- **Your level on this mic.** The gates are fixed levels, so a quiet voice or a low mic gain used to
  play nothing. After 3 s of voice the mode reads the mic louder by as many dB as your loud singing
  needs to reach -24 dBFS, 24 at most. It changes only between notes, and only when you are 6 dB or
  more off. It never lifts the room's noise to the gate, and never turns a loud voice down.
- **Your loud and soft, your range, how you brighten as you get louder, and your breath.** Each is
  read against your own usual, and the next run starts from them.

Newer singing outweighs older: each count halves at 60 s of voice or 200 notes, and the level fades
over 30 s of voice. So a second singer or a moved mic takes over as it is heard. The file holds counts, never audio. The
mode learns nothing while the synth may be in the mic: while it sounds and for 1 s after, unless
echo cancelling finds it 15 dB or more under your voice.

MICROPHONE, under SET UP in Stage, says "Learning your voice" until the level is known, then "Set to your
voice" with the dB it adds. The report gives it as `input_trim_db`.

Replayed offline over 43 recorded takes, each looped to 30 s or more (2026-12-18), as the share of
the sung time that sounded:

| Takes | Mode | Fixed gates | First run | Next run |
| :--- | :--- | :---: | :---: | :---: |
| As recorded | Sing | 97% | 97% | 97% |
| 20 dB quieter | Sing | 72% | 90% | 96% |
| As recorded | Talkbox | 86% | 86% | 85% |
| 20 dB quieter | Talkbox | 68% | 78% | 85% |

A take of an empty room stayed silent in every one of these runs of Sing.

A file from before this holds only the register lines. It still loads, and the rest is learned. A file kept by a version
that read the crest factor is not used: the log says so, the run starts from the recorded singers,
and the next save replaces it.

The move between chest and head voice is not all or nothing. `voice_head`, smoothed over 500 ms,
also darkens `voice_bright_db` by up to 8 dB as it goes from 0 to 1.15, so the cutoff closes a
little for mixed voice and further for falsetto, in all three modes.

Fry is read from its pulses. In a creaky voice the folds snap shut slowly enough for the throat to
fall quiet between one pulse and the next, where a sung note's pulses run together. Over the newest
100 ms the reader looks for peaks in your level, from 100 to 1500 Hz, that fall away by 3 dB or
more, come evenly and sound alike. Pulses 12 ms or more apart (83 a second or fewer) read as full
fry, whether or not a pitch is found. Pulses from 9 ms apart count by how many semitones your pitch
is under C3, 8 at most, and the switch turns on at 5, which is G2. A low note with no separate
pulses does not growl: it can be a bass singing cleanly, or the synth in your mic.

Both read only your singing: a pitched reading more than 10 dB under your loud level (the 90th
percentile of the levels you sing at, never under the voice gate plus 12 dB) counts for neither.
Pulses 12 ms or more apart are the exception, read to 20 dB under, since fry is sung softly.
Between phrases the reader still finds a low pitch in what the mic hears; on one singer's C major take
replayed through Sing, the growl was on for 69% of the gaps. A quiet tick reads `voice_head` and
`voice_fry` 0, so both let go between phrases. Before head voice did too, it stayed on through 97%
of the quiet after a held note. Quiet or not, a tick with no reading of its own holds the last one
first, `voice_head` for 200 ms and `voice_fry` for 50 ms, then reads 0.

What it holds, replayed offline through Sing over 5,817 recorded takes, each its own run
(2026-12-18). "First run" is a mic Sing has never heard; "your voice known" starts from up to 12 of
the singer's other takes, as your second run on a mic does. Only Sing was replayed; the readings
and switches are the same code in Talkbox and voice mode.

| Singers | You sing | Head switch on, first run | Head switch on, your voice known | Fry switch on |
| :--- | :--- | :--- | :--- | :--- |
| GTSinger English, 3 singers | Falsetto | 45% | 61% | 0% |
| | Mixed voice | 3% | 15% | 0% |
| | The same phrases plain | 1% | 4% | 0% |
| VocalSet, 20 singers | Fry | 16% | 23% | 20% |
| | Straight and belted | 1 to 11% | 1 to 15% | 0% |
| | Pianissimo | 21% | 30% | 0% |
| | Breathy | 31% | 44% | 0% |

Those are the ticks within 15 dB of each take's loud level. The recorded fry is labelled by the
file, and much of each file is clean singing at a normal pitch, so 20% is not the share of fry
caught. The full table is in
[the lab notebook](../../reference/measured-response.md#registers-pulses-a-known-voice-and-mixed-voice-2026-12-18-offline).

What it costs:

- Breathy singing still turns the head switch on some of the time. Breath and falsetto both leave
  the vocal folds apart for more of each cycle.
- Mixed voice has no mark of its own in the readings. It sits between plain singing and falsetto,
  nearer plain, and the synth plays it there.
- The head switch is slow to let go. In the gaps of GTSinger's falsetto it was on 38% of the time,
  against 17% before.
- Soft singing turns it on a little more than it did, 11% against 8%.
- Creak laid over a sung note, as VocalSet often sings it, is not caught: its pulses do not stand
  apart. A bass whose clean notes pulse 9 ms or more apart (A2 and under) can still growl.
- Falsetto sung more than 10 dB under your loud level is not read, nor fry more than 20 dB under.
- Belt is not a register here: it reads as chest, with loud singing's brightness.
- A mic's first run starts from studio recordings until your own singing takes the line over.
  A profile built while you sang mostly in falsetto makes falsetto your usual on that input; delete its file to start over.

On the synth, not yet checked by ear:

- SG WAVE FORM triangle is this unit's purest wave (h2 13.4 dB and h3 32.8 dB under h1,
  [measured](../../reference/measured-response.md#morning-hardware-checks-2026-12-10)). Whether
  the step from sawtooth to triangle sounds like a register change and not a click.
- AMP MOD from MG1 on LEFT: depth 0.5 gave an AM index of 0.38 at 128 Hz
  ([measured](../../reference/measured-response.md#mg1-on-lefts-pitch-sweep-speed-fm-depth-per-step-and-am-against-fm)).
  MG1 at 40 Hz lies between the measured 32.5 Hz (0.6) and 57 Hz (0.65) on the rate curve. Whether
  it growls or only buzzes, and whether 40 Hz suits a low voice.
- That each switch puts the wave, AMP MOD and MG1 rate back as they were when it turns off.

### Bend with the voice

Sing does this already. In a policy of your own with `sung_notes`, add this rule and the chord
bends with your vibrato and slides:

```json
{
  "id": "bend",
  "input": "voice_pitch_off_cents",
  "smoothing_ms": 10,
  "max_rate_hz": 100,
  "map": {"kind": "linear", "from": [-100, 100], "to": [-100, 100]},
  "target": {"field": "fine_cents", "panels": [1, 2, 3]}
}
```

A new chord starts with its own bend. A pitch the tracker reads an octave off still bends the chord
as you sing it. The reading is absent more than 150 cents from the note, so a
leap does not drag the old chord along. On the same two live takes the chord stood a median of 57
and 38 cents from the voice without the rule, and 7 and 3 with it, read offline.

### Limits of Sing mode

Setup:

- It needs multi-channel mode.
- Under the measured pot law table the detune goes by [41h dump](../glossary.md#41h-dump), so it
  needs the synth's [edit buffer](../glossary.md#edit-buffer) read when it connected.
  [At stop](#how-a-run-stops), the app requests the earlier tuning for pots Sing still owns.
  If it cannot send the dump, values may return at 7 bits. Check the edit buffer before saving.
  See [Tuning and the pot law](../hardware.md#tuning-and-the-pot-law).
- Above G sharp 4 (MIDI 68) the chord plays an octave under you, so that its third stays on the
  keyboard.

Registers:

- Head voice and fry are read from GTSinger and VocalSet, not from the SM7dB. Breathy singing
  can read as head voice, mixed voice plays a little darker than chest, belt reads as chest, and fry
  is caught where its pulses stand apart.

Dynamics:

- The brightness is learned from VocalSet and four live takes, read offline. How far the cutoff
  moves on the synth's own output for a swell sung into the SM7dB is not measured yet.
- A mic close up adds bass as you lean in, which reads as a darker voice: sing at one distance
  while Sing learns.

Loudness:

- Your loud level is learned as you sing, so the first loud phrase of a run plays near the top
  until Sing has heard you louder. A pianissimo sung first in a run plays near a forte sung after
  it ([Loudness](#loudness) has the figures).
- The loud level counts the whole run, so it moves slowly: a run that starts loud and then stays
  soft keeps the soft singing low until the soft part is most of what Sing has heard.
- How far a swell moves the synth's own output level, through the speaker saver, is not measured
  yet: the figures are the volume CCs, read offline.

The line:

- Leaps and direction are read from VocalSet offline. How far a leap's 6 dB opens CENTER and
  RIGHT on the synth's own output is not measured yet, nor whether the lift sounds right.
- A run of fast notes under 150 ms is measured from the last longer note, so a fast scale reads
  a leap for 0.17 of its time.

The meter:

- Sing does not find the meter or follow your tempo: you give both, and the first note is beat 1.
- On VocalSet's freely sung songs the note starts landed on a beat 0.22 to 0.28 of the time with
  each take's own tempo given, against 0.20 by chance.
- How loud the downbeat's 3 dB sounds on the synth's own output is not measured yet.

Onsets and vowels:

- The consonant burst and the vowel hold are measured on VocalSet (and the burst on GTSinger),
  read offline. A burst
  sung into the SM7dB, and the attack on the synth's own output, are not measured yet.
- "Caro" started at once on 7 of 20: a soft "k" often reads as no burst.

Timing:

- The onset figures come from the pitch tracker on four recorded takes of one voice, read
  offline.
- From voice to note-on takes the tracker's first pitch (8 ms at the 90th percentile) plus the
  20 ms onset.
- The lowest sung C2 sits at the tracker's floor and is not taken.

## Robot and Chirp

Robot follows your voice. Chirp also works with just a key. Each uses its own
sound while it runs. Release the keys [before switching modes](#how-a-run-stops).
If Stage shows **CHECK PATCH**, verify the fine settings before saving.

There are also two [keyboard characters](../voice-designs.md#play-the-two-characters).
Select **Bright** for high staccato groups or **Low** for long,
deep bends. Both use C6 (84) as their home key. Use `set_settings` with
`{"stage_character":"Bright"}` before starting the factory Chirp policy,
or choose **Character** on Stage.

**Robot** (`{"factory": "robot"}`) says your words as a machine would. It is [Match](#match), so the words
keep your voice's spectrum, with everything human taken out of the pitch:

- The note stays flat through the rise and fall of speech. It steps once your voice has left it by
  more than 2 semitones for 200 ms, so a sung melody that moves by whole tones can stay on one note.
  Hold a key to choose the note yourself.
- Nothing bends: no vibrato and no slide.
- LEFT sounds an octave under the note. CENTER and RIGHT stand 9 cents either side of it.
- CENTER's loudness beats at 70 Hz, which adds a metallic edge.
- Holding a chord leaves more headroom on all three mixer channels. Two keys reduce
  the matched levels by about 3 dB and three by about 4.8 dB before knob rounding.
  The levels ease back after release. This assumes separate notes add in power.
  Peaks can still trip the guard. Lower TOTAL VOLUME before trying again if that happens.

With no voice a held key speaks in its place ([The key voice](#the-key-voice)).

**Chirp** (`{"factory": "chirp"}`) keeps none of the words. It whistles, chirps and screams, and your
mouth and pitch steer it. It needs multi-channel mode.

| You | Chirp |
| :--- | :--- |
| "oo" to "ee" | LEFT's whistle climbs 14 semitones, so a vowel is a pitch and "ow" or "ee-yah" a swoop |
| Open or close your jaw | CENTER's whistle falls or climbs, against LEFT's |
| Raise your pitch | Every whistle goes up with you |
| Get louder | CENTER comes in, then a two-tone siren on RIGHT, and LEFT shakes into a scream |
| "s" or "sh" | A run of falling chirps |
| Hold a key, with no voice | LEFT talks by itself for as long as the key is down: phrases of chirps, glides, warbles, beeps and falls, never the same twice |
| Hold a higher or lower key | It talks higher or lower. F#6 (key 90) is the register it was written for |
| Press another key | A new phrase starts in Speed. In Chord size, a lower note under the held top note keeps the phrase going. |
| Play faster | It gets more agitated: it talks more of the time, louder, with wider swoops and more buzz, and its rests shorten |
| Leap between two keys | A short lift on top of that, gone in a few seconds |
| Hold one key and stop playing | It settles within a few seconds and talks as learned, with nothing leaned on |

The keys come first: while one is held, and for half a second after, the voice plays nothing.

**How the keys talk.** Chirp's keys perform a *character*. The built-in one is an original machine
voice: the script `scripts/chirp_score.py` writes it from shapes and a seed, and no recording went
into it. It has 154 syllables (chirps, drops, glides, warbles, beeps, falls and rasps) in 16
phrases. Each syllable is a row of pitch, level, brightness and buzz, 100 a second. A character keeps every
syllable whole, and which kind of syllable followed which. To perform it draws the next kind from
what followed the last two, then a syllable of that kind, so each phrase moves the way the
written ones do and no two are alike. Of the syllables of that kind, the ones that begin near the
pitch the last one ended on come up more often, and so do the ones that go back to where the
syllable before that ended, so the voice trills more and leaps about less.
Your key sounds LEFT. The factory Chirp policy also mirrors the held key
to CENTER in multi-channel mode and releases that note when you lift the key.
The character moves LEFT's SCALE switch and COARSE for the
pitch, the wave form and CUTOFF for the brightness, MG1 at audio rate for the buzz, and the mixer
for the level and the rests. The wave form stays for a whole syllable: the one, of triangle,
sawtooth and pulse, that leaves the fewest of its moments too dull or too bright at that pitch. At
one mixer setting a sawtooth is some 3.5 dB louder than a triangle and a high pulse can be 8 dB
quieter, so the mixer takes that out and a change of wave form is not heard as a jump in level.
[Sloppy](#sloppy) sets how far each syllable strays from the ones the character holds. In a policy of your own it is
`"character": {"name": "chirp", "panel": 1}`.

**The buzz has a limit.** MG1 puts lines on both sides of the tone, and past a depth that shrinks as
the pitch rises they stand as tall as the tone and the pitch is lost. The engine stops at that
depth: CC 25 at 659 Hz, 16 at 1 kHz, 7 at 2 kHz and 4 at 4 kHz, and CC 13 for everything under
650 Hz. The buzziest syllables of a learned character therefore come out less buzzy than its
recordings and stay on pitch. The limit comes from a model of the synth's own takes and has not been played yet
([how](../../reference/measured-response.md#the-modulation-capped-by-the-pitch-2026-12-22)).
Up to that limit each wave form gets the depth that buzzes as asked on it, since a pulse buzzes far
more than a triangle at one depth. Those depths come from the same model, checked against one take
of the synth ([the figures](../../reference/measured-response.md#buzz-by-wave-form-2026-12-22)).

**The home key.** SCALE and COARSE reach 50 semitones, and the key you hold says which 50. Each
character has a home key, the one where it sounds at the pitch it was written or recorded at, and every other
key moves it by its distance from there. The home key is chosen when the character loads: of the
keyboard's 49 keys, the one on which the knobs miss the least of the character's pitch. Chirp's
character spans 44.6 semitones. On key 90 the knobs reach every frame of it. On key 84 they miss
2.8% of its frames by more than 2 semitones. A character the knobs reach whole on key 84
stays on 84. The job's report gives it as `character.home_key`. These figures are worked out from
the knob tables
([how](../../reference/measured-response.md#a-home-key-for-each-character-2026-12-22)).

Which character Chirp performs is a setting, `stage_character`, `chirp` until you change it. Pick
another in Stage with **CHARACTER** while Chirp runs, or with `set_settings` and `{"stage_character": "whale"}`. The list is
`chirp`, Bright, Low and Bramble, and then every character
[`learn_character`](#learn-a-character-from-recordings) has made.

- Chirp from the window, `run_policy` with `factory` `chirp` and `replay_voice` with it all perform
  the character the setting names. So does the factory [`chirp_voice`](#talk-and-it-answers).
- A pick in the window swaps policies between ticks. The next syllable starts a new phrase in
  the new character. If a file disappears or returns during a phrase, the window waits until
  the last key comes up. The header names the current character and the line below the notes
  names the next one. A Chirp an assistant started keeps its character until its next run.
- `set_settings` refuses a name with no character and lists the ones there are.
- When the saved character's file has been removed, Chirp plays `chirp`, the log says why, and
  `get_settings` shows it under `stage_character_now` as `plays` and `fell_back_because`. The
  setting stays as it was.
- A [scene](#scenes) keeps the character.

How you play steers it through one number, its *energy*, from 0 (calm) to 1 (agitated). Every
syllable has an energy of its own, worked out from what the character already holds: how loud it
is, how far its pitch travels, how much it buzzes and how short the rest before it was, each as the
syllable's standing among all of them, averaged. With an energy set, the kinds of syllable that may come
next keep their learned chances, leaned toward the kinds near that energy, and the syllable of that
kind is picked the same way. A kind that never followed in the character's phrases still never follows. Rests
last twice as long at energy 0, as learned at 0.5 and half as long at 1. The lean is whole at 0 and
at 1 and nothing at 0.5, so at 0.5 the character talks as learned: the same draw as with no energy
at all. Between two phrases it rests 0.35 to 0.7 s.

On Chirp the keys set the energy. One held key is 0.5. Playing raises it with the number of
presses a second, to 1 at 4 a second. A leap between two presses adds up to 0.4, for an octave or
more, and that dies away in about a second. The energy follows all of this smoothly, rising in
about half a second and falling in about a second and a half, so nothing jumps. The job's report
gives it as `character.energy`.

| In the engine, with nothing sent to the synth | Energy 0 | 0.5 | 1 |
| :--- | :--- | :--- | :--- |
| Share of the time it sounds | 36% | 59% | 74% |
| Mean level under the loudest | -12.4 dB | -7.4 dB | -4.9 dB |
| Pitch travel inside a syllable | 0.56 semitones | 4.21 | 6.80 |
| Buzz, 0 to 1 | 0.03 | 0.06 | 0.12 |

Each figure is the mean of ten 30 s performances of the built-in `chirp`. Over 200 performances it
sounds as much of the time at 0.5 as with no energy at all, 61 to 62%, so 0.5 is the learned manner.
These are the engine's own counts: nobody has measured this character on the synth yet. Every size
here (the 4 presses a second, the factor of two on the rests, how hard the draw leans) is a design choice that has not been judged by ear.

In a policy of your own, a character is steered only when you ask:
`"character": {"name": "chirp", "panel": 1, "steer": "keys"}`. Without `steer`, or with
`"steer": "none"`, it talks as learned, as before. `energy_input` lets something else
conduct in place of the keys whenever it reads, for example your voice's level:
`"energy_input": {"input": "voice_level_dbfs", "from": [-40, 0]}`, where `from` gives the readings
that mean energy 0 and energy 1. It takes any input a single tick can read: a level, a pitch, a key
input or `time_s`, and with `sung_notes` your level or your consonant level against your own
(`voice_level_own_db`, `voice_consonant_own_db`). It does not take a band or a sung-note input. A
level reads all the time with a mic open, so the keys would never steer. Give the `energy_input` a
`when` of its own, such as `{"switch": "voice", "on": true}`, and it conducts only while that
switch is on. [Talk and it answers](#talk-and-it-answers) has a character that a switch makes
perform, and one whose register an input lifts.

**Chord size.** For the [Stage gesture](../voice-designs.md#play-the-spaces-between-chirps),
use both fields below in your policy’s `character` object.

```json
{
  "name": "Bright",
  "panel": 1,
  "energy_input": {"input": "keys_held", "from": [1, 3]},
  "hold_phrase": true
}
```

With `hold_phrase` on, hold C6 and add A5 and F5. In `get_job` check
that `held_keys` rises while `key` stays at 84 and `phrases` stays
put. Press D6 and check for a new phrase at 86. After releasing all
keys, the next press also starts a new phrase. The first hand press
takes over from a switch even if they play the same pitch. Omit
`hold_phrase` to keep the original restart on each press.

In multi-channel Chirp, strike C6 twice on the physical
keyboard with the screen keys up. Compare `live.character.phrases`
before and after the repeat. The count can advance while `key` stays
at 84. The app can detect one full release and new press of the same
held key between controller reads. It ignores duplicate note-ons,
overlapping holds and taps that already ended. With `hold_phrase` on,
repeating A5 under a sustained C6 keeps the phrase going. Check the
reported count rather than counting key changes in successive polls.

Each distinct key counts once. The character eases toward calm on one
key, half energy on two and full energy on three or more. A window's
gesture choice stays local to that session. An assistant starting
factory Chirp still gets the usual playing speed and interval response.

**Recite.** A character can also play its phrases as they were written or recorded, in place of improvising:
`"character": {"name": "chirp", "panel": 1, "recite": true}`. The syllables then come in their
own order, each one whole, with the rests inside a phrase as they stand.

- A held key runs through the phrases one by one, and after the last comes the first.
- By default each key going down starts the next phrase, with a key still held or after every key was let
  go, so tapping keys steps through them. A key pressed in the rest before a phrase
  starts that phrase.
- For `chirp` a phrase is one of its 16 written phrases, of 7 to 13 syllables. A character
  `learn_character` made starts a phrase at each rest of 300 ms or more and at each new file.
- The rest between two phrases is 0.35 to 0.69 s. A recording's own silences there are not
  kept.
- [Sloppy](#sloppy) still stretches and transposes each syllable. The energy has no draw to lean
  on, so it only moves the rests.
- The job's report gives `character.recite` as `{"phrase": 3, "phrases": 16}`: the phrase it is
  in, or the one the next key starts.
- Another character begins at its first phrase.
- `run_policy`, `update_policy` and `replay_voice` refuse `recite` for a character whose file
  does not hold its phrases' order. The refusal says which class is counted wrong and is in
  the log. The built-in `chirp` and every learned character hold the order.

Recite is a policy field for now: Chirp from the window improvises.

Before this, each key fired one swoop on COARSE. Those reached 5 to 7 semitones at 58 to 103
semitones a second on the synth
([measured](../../reference/measured-response.md#weird-2026-12-18)); the [strike](#key-strikes) that
made them is still a rule field, and Weird's keys use it.

Played on the synth from recorded voices, Robot held its pitch still 71% of the time against Match's 26% and
followed the mouth nearly as well. Under a voice Chirp's whistle ran from 1196 to 2827 Hz, 10th to 90th percentile
([measured](../../reference/measured-response.md#robot-and-chirp-2026-12-18)).

### Talk and it answers

`chirp_voice` (`{"factory": "chirp_voice"}`) turns Chirp around. Chirp makes whistles out of your
voice. Here your voice only starts the character and steers it, and the character Chirp's keys
perform does the talking: talk and it answers in its own language, with no key held. It needs
multi-channel mode.

| You | It |
| :--- | :--- |
| Talk | LEFT performs the character for as long as you do, on its home key (F#6, key 90, for `chirp`), its own register |
| Start again after a silence | A new phrase starts |
| Pause between two words | The phrase goes on and the key stays down, if the pause is shorter than about a quarter of a second |
| Stop | It stops about 0.3 s after you: LEFT closes, its fields go back and the key is let go |
| Talk louder | It gets more agitated, as faster playing makes it in Chirp |
| Talk higher or lower | It talks higher or lower, by up to an octave |
| "s" or "sh" | The run of falling chirps on RIGHT, as in Chirp |
| Hold a key | The keys perform it as in Chirp, and they come first |

Nothing follows your mouth: there is no whistle on your vowels, no siren and no scream, and CENTER
rests. The character is the one `stage_character` names, as for Chirp. The window has
no button for it: start it with `run_policy`, or try it on a recording with
[`replay_voice`](#test-a-mode-on-a-recorded-voice).

How it is built. Every number here is a design choice that has not been judged on the synth:

- A switch, `voice`, reads your level against your own loud level (`voice_level_own_db`). It
  turns on at -24 dB and holds the character's home key on LEFT. Once your level is down to -30 dB it waits 250 ms
  (`release_ms`) and turns off. That wait carries a phrase through any shorter pause, and it is
  how long the character talks on after you stop. A longer pause ends the phrase, and your next
  word starts a new one. Its `hold_ms` is 0: the release already keeps it on for 250 ms at the
  least, and a hold would only delay the release.
- The character's `when` names that switch, so it performs while the switch is on.
- Its `energy_input` reads the same level: 12 dB under your loud level is energy 0 and the loud
  level is energy 1. It carries the same `when`, so with no voice the keys steer as in Chirp.
- Its `lift_input` reads `voice_sung_register`, where your note sits in the range this run has
  heard from you: the bottom lowers the character 12 semitones, the middle leaves it where it is
  and the top lifts it 12.
- RIGHT keeps Chirp's rule for falling chirps and its switch. None of Chirp's other rules is here, and the
  sung notes are only listened to, for the loud level and the register.

Those levels are for a sensitivity of +6 dB, where the window starts. `run_policy` builds the
factory there, and `replay_voice` at its `sensitivity_db`: each dB more moves every level down by
one.

In the engine, with nothing sent to the synth:

- When a voice steps from a room at -90 dBFS to -10 dBFS, the key goes down on the voice's second
  tick. A voice of one tick starts nothing.
- When it steps back, the run ends 26 ticks later, with the key let go on that tick. That held
  for a voice of 2 ticks and for one of 300.
- A voice that came back after 150 ms went on in the phrase it was in. One that came back after
  500 ms started another.
- The policy states 13 CCs a tick at the most, and no tick of these runs sent more.
- Replayed through the live reader, the corpus take `paired_A` put the key down at 6.04 s with its
  first "ah", kept it down through all seven "ah" and "sss" pairs as one phrase, and let it go at
  22.26 s, 0.28 s after the last "s" reading. Each "sss" chirped on RIGHT. An "s" is loud enough
  to count as the voice, so LEFT talks through it.

What has not been tried:

- It has not been played on the synth.
- None of the four corpus takes is speech. `voice_sung_register` reads only while `sung_notes`
  hears a note, so how often the lift moves on talk is not known.
- With speakers in the room the character's own sound reaches the mic.
  [Echo cancelling](#echo-cancelling) takes the synth out of what the run reads and is on by
  default. Whether what is left holds the switch on after you stop is not known.
- How long the pauses in talk run against the 250 ms wait has not been measured, so how often a
  sentence breaks into phrases is not known.

In a policy of your own, `when` on a `character` makes a switch perform it. These are the parts of
`chirp_voice` that do it, and a dry run of the factory writes out the rest:

```json
{
  "switches": [{
    "id": "voice", "input": "voice_level_own_db", "on_at": -24, "off_at": -30,
    "hold_ms": 0, "release_ms": 250, "notes": {"panel": 1}
  }],
  "character": {
    "name": "chirp", "panel": 1, "steer": "keys",
    "when": {"switch": "voice", "on": true},
    "energy_input": {"input": "voice_level_own_db", "from": [-12, 0], "when": {"switch": "voice", "on": true}},
    "lift_input": {"input": "voice_sung_register", "from": [0, 1], "semitones": [-12, 12]}
  }
}
```

- The switch must hold `notes` on the character's panel, and `on` must be true. The character
  sends no note: the switch's keys sound it, and the highest of them is the key it reads for its
  register. Leave `keys` out, as above, and the switch holds the character's home key. A `when`
  whose switch holds no note on that panel is refused, and the refusal says so. A dry run's plan
  names the switch and the key as `character_by_switch`.
- The switch turning on starts a new phrase, as a key going down does.
- This switch keeps its keys down until it turns off, its `release_ms` included, so a pause
  shorter than that goes on in the same phrase with the note still sounding.
  Other switches normally stop their keys when the value falls.
  A notes-only switch can wait for `quiet_ms` below its lower threshold.
- Held keys come first. A key pressed while the switch performs starts a new phrase on that key,
  and the switch's keys on the panel rest, so the key alone sounds. When the last key is let go
  with the switch still on, the phrase goes on, on the switch's key, which starts again one tick
  later. The switch turning on or off while a key is held changes nothing. On CENTER or RIGHT a
  held key sounds the panel only through `mirror_keys`, as with no switch.
- With neither a key nor the switch, the run ends as it does on the keys: the panel's volume goes
  to 0 and the fields it moved go back.
- The switch's key is let go when the switch turns off, and however the policy stops: at its
  length, on `cancel_job` or PANIC, when the window takes control, when the speaker saver is
  turned off, or when a playback starts. When the mic stops, the switch turns off as it does when
  you stop talking, and the policy goes on from its keys. `update_policy`
  with a policy that no longer holds the key lets it go at the next tick. One that keeps the
  switch and changes the character starts a new phrase. The key stays, or moves to the new
  character's home key when the switch lists none.

`lift_input` moves the register by an input. `semitones` gives what is added at the two ends of
`from`, each -24 to 24, on a straight line between them and held outside them. The lift is added
to each syllable as it is drawn, before the syllable is kept inside the character's own range, so
the character talks higher or lower on the same key. It holds its last reading while the input
reads nothing, and each new phrase starts from 0. It takes what `energy_input` takes, and
`voice_sung_register`, which needs `sung_notes`. The job's report gives the lift as
`character.lift_semitones`, and how many times the switch started the character as
`character.runs_by_switch`.

### Learn a character from recordings

`learn_character` turns recordings into a character you can play from the keys.
The [file permissions](#turn-a-take-into-sound) apply to both `files` and `fit`.

```json
{"name": "whale", "files": ["whale/call-1.wav", "whale/call-2.wav"], "description": "Humpback calls."}
```

| Field | What it is |
| :--- | :--- |
| `name` | The name it is kept under: 1 to 24 of a to z, 0 to 9, `-` and `_`. A learned character of that name is replaced. `chirp` is refused. With `fit` it is the character to score against, built in or learned |
| `files` | 1 to 64 WAV files. Relative names are checked in `recordings/`, then the approved input folder, then `corpus/voice`. The `.wav` extension is optional. Use an absolute path to choose between matches. |
| `description` | Optional, a sentence of at most 400 characters. Left out, it says how many recordings and seconds were read |
| `list` | `true` lists every character, built in and learned, and learns nothing. Give it alone |
| `fit` | 1 to 64 WAV files, named as `files` names them, to [score against the character](#score-recordings-against-a-character) `name`. Nothing is learned or saved. Refused with `files`, `description` or `list` |

Each file is read every 10 ms, in a 23 ms window:

| Read | How |
| :--- | :--- |
| Pitch | The strongest peak from 200 Hz to 6 kHz. It moves down to a third or a half of that when a peak there holds at least 0.3 of its amplitude and that lower pitch shows its own overtone, so a loud overtone is not taken for the pitch |
| Level | dB under the file's loudest frame |
| Brightness | Octaves from the pitch up to the centre of the spectrum, up to 12 kHz |
| Buzz | The share of the power that is not within 4% (at least 65 Hz) of a harmonic of the pitch |
| Sounding | Within 26 dB of the loudest frame |

Brightness and buzz count only what lies from the pitch up (less that same 4% or 65 Hz), since the
voice can play nothing under its own tone
([what that changed](../../reference/measured-response.md#brightness-and-buzz-read-from-the-pitch-up-2026-12-22)).
A character learned before 2026-12-22's change to this rule keeps its old readings until you learn
it again under the same name.

A syllable is a stretch of sounding frames with no pitch step over 2.5 semitones. Each one is
classed by its length (under 50 ms, under 110 ms, under 260 ms, or longer), its shape (level,
rising, falling or a wobble) and its register (under 1 kHz, under 2 kHz, or over). A rest of
300 ms or more, or a new file, starts a phrase. The character keeps every syllable whole, and for
each one which class followed the two before it.

The result gives `seconds_read`, `syllables`, `phrases`, `classes`, `contexts`, the pitch range
`range_st` (semitones from 1 kHz) and `saved`, the file it wrote: `characters/<name>.json` in the
[data folder](../getting-started.md#where-files-go). One 12.5 s take of the synth playing a character
read as 238 syllables in 35 classes, with 145 contexts.

After learning, pick it in Stage: start Chirp and choose it under **CHARACTER**, where it is listed
with its syllable count within a second. An assistant sets the same thing with `set_settings` and
`{"stage_character": "whale"}`, which the result repeats under `chirp_plays_it_with`. From then on
[Chirp](#robot-and-chirp) performs it.

In a policy of your own, name it:

```json
"character": {"name": "whale", "panel": 1}
```

It plays as the built-in one does, on one panel's knobs with a key held, and stays inside the pitch
range of its recordings. A run reads the file when it starts, so a character learned again under
the same name changes the next run.

- The files need at least 20 syllables between them, a few seconds of a lively voice. Less is
  refused, and more gives more to improvise from.
- A file's sample rate has to be over 12 kHz. Under 24 kHz, brightness and buzz are read only up
  to half the rate.
- What comes out is the recording's movement, not its sound: its pitch, rhythm, level, brightness
  and buzz on a triangle, sawtooth or pulse. Speech keeps its melody and loses its words.
- SCALE and COARSE reach 50 semitones. A character is put on the [home key](#robot-and-chirp) where
  that reach covers the most of its pitch, and a voice that spans more is held at the edge it
  goes over. Another key does not bring that back: it moves the whole performance, and the reach
  with it.
- Whether a new character sounds like its
  recordings is for the ear and for a take compared with them. One has been compared, a bird:
  with nothing steering, its takes read within 0.03 of the recording's share of time sounding and
  17 Hz of its median pitch
  ([measured](../../reference/measured-response.md#the-learned-character-with-timbre-on-one-held-key-2026-12-22)).
  None has been judged by ear.
- `learn_character` reads files only. It plays nothing and needs no control.

### Score recordings against a character

With `fit` in place of `files`, `learn_character` scores recordings against a character and saves
nothing. It answers one question: do the syllables of these recordings stand in an order the
character's order predicts?

```json
{"name": "whale", "fit": ["whale/call-3.wav", "whale/call-4.wav"]}
```

Each file is read and cut into syllables as above. The score, `bits_per_syllable`, is the mean
number of bits the character's order needs to say each syllable's class after the two before it.
Lower is a likelier order, and 5.6 bits is a guess among the 48 classes. The figure means little
alone, so it comes with two baselines, each from 1000 shuffles of the recording itself, the same
on every run:

| Baseline | What is shuffled | What a gap to it shows |
| :--- | :--- | :--- |
| Syllables | The recording's syllables, one by one, with its phrase lengths kept | The syllables stand in an order the character predicts, between sounds or inside them |
| Sounds | The recording's whole sounds, with the syllables inside each left in order. A sound is a run of syllables with no rest between them | The sounds stand in an order the character predicts |

Judge a performance by the sounds. One sweep is cut into several syllables, and those pieces
follow one another in an order of their own whoever made the sweep. A take of random movement on
the synth read 4.3 standard deviations under its syllable shuffles and level with its sound
shuffles.

The result has `overall`, all the files together, and `files`, a row each. A file is scored alone,
so its row reads the same whatever else is in the call.

| Field | What it is |
| :--- | :--- |
| `seconds`, `syllables`, `sounds`, `phrases` | What was read |
| `bits_per_syllable` | The score of the order as recorded |
| `shuffled_mean`, `shuffled_sd` | The mean and standard deviation of the syllable shuffles |
| `gap_bits`, `gap_sd` | That mean less the score, in bits and in standard deviations. `gap_sd` is null when every order reads the same |
| `shuffles_at_or_under` | How many of the 1000 shuffles read as few bits as the recording |
| `sound_shuffled_mean`, `sound_shuffled_sd`, `sound_gap_bits`, `sound_gap_sd`, `sound_shuffles_at_or_under` | The same against the sound shuffles. `sound_gap_sd` is null when every order of the sounds reads the same, as with one sound |
| `known_share` | The share of syllables whose class the character holds. A character's own recordings read 1 |
| `reading` | The result in plain sentences: the syllable shuffles first, then the sound shuffles |

A gap of 3 standard deviations or more reads as the character's order, 2 to 3 as a weak sign, and
less as none.

What it gave on takes of the synth, under an earlier character's order that is no longer in the app,
with SD for standard deviations
([measured](../../reference/measured-response.md#how-well-a-recording-keeps-a-characters-order-2026-12-22)):

| Recordings | Syllables in sounds | Gap to syllable shuffles | Gap to sound shuffles |
| :--- | :--- | :--- | :--- |
| Three 12 s takes of that character through the app | 817 in 56 | 0.317 bits, 8.9 SD | 0.052 bits, 4.0 SD |
| Four 12.5 s takes drawn from its order by the scripts that came before the engine | 1089 in 25 | 0.279 bits, 7.6 SD | none: 0.8 SD over |
| Three 12.5 s takes of random movement | 321 in 27 | 0.136 bits, 2.0 SD | none: 0.9 SD over |

- It reads the order of syllable classes as the reader cuts them. It says nothing of timbre or
  level, and nothing of who made the order.
- A short take holds too few sounds. Performances drawn on paper needed 30 s before every one of
  20 read 3 standard deviations under its sound shuffles; at 10 s, 6 of 19 did. Score several
  takes in one call and read `overall`.
- No take of random movement has been made through the app, so the 4.0 has no control made the
  same way. The three random takes in the table hold 27 sounds against its 56.
- A character's own source recordings read lower than new ones would, because their order was
  counted into it. Score recordings it was not learned from.
- The lines at 2 and 3 standard deviations are conventions, not fitted.
- The call reads every file before it answers, and reading is nearly all of its time. Nine 12.5 s
  takes at 192 kHz took 4 s to read and 0.12 s to score in a build at opt-level 1; the whole call
  took 128 s in an unoptimized build.

## Weird

**Weird** (`{"factory": "weird"}`) makes noises no hand could play: nine knobs on every panel move at
once, up to 100 times a second each. It uses its own sound while it runs. Release the keys
[before stopping Weird](#how-a-run-stops) and check the fine settings before saving.

| You | Weird |
| :--- | :--- |
| Hold keys | It plays them, with or without a voice, and they ring on a little when let go |
| Sing or speak with no key held | It plays the note you sing |
| Get louder | Every knob swings wider |
| Open your mouth, or go from "oo" to "ee" | Cutoff, pitch, waveform width and the modulation move faster |
| Play higher keys | The resonators and the pitch modulation move faster |
| Press a key | The filter snaps open and falls back in a quarter second, and the pitch is thrown that key's own way |
| "s" or "sh" | CENTER and RIGHT turn to noise |

The knobs that move are the cutoff, the three resonators, COARSE, MG1's rate (up to audio rate), its
depth into the pitch and into the loudness, and the pulse width. A policy of your own can move any knob
this way: give a rule a `motion`.

| `motion` field | What it sets |
| :--- | :--- |
| `shape` | `sine`, `steps` (a new random value each cycle), `glide` (the same, gliding), `chop` (all the way up or down) or `chaos` (the Lorenz attractor) |
| `rate_hz` | Cycles a second, at rest and driven in full, 0.01 to 50 |
| `depth` | How far it swings either side of the rule's value, at rest and driven in full: 1 is half the rule's range |
| `rate_by`, `depth_by` | An input that drives the rate or the depth, with the values for rest and full |
| `seed` | Which random path it takes; the same seed moves the same way every time |

The synth follows a volume swinging 16 times a second nearly in full and one at 40 about a third of the
way, with 26 other knobs moving or none. The cutoff and COARSE follow about as well: nearly whole at 8
swings a second, a third to a half at 40
([measured](../../reference/measured-response.md#weird-2026-12-18)).

For a knob that only moves, map `time_s` to the middle of its range at both ends, give the `range`, and
set `max_rate_hz` to 100 and `smoothing_ms` to 0.

### Key strikes

A rule can also carry a `strike`: a one-shot move added to its value each time a key goes down on the
synth's keyboard. It is how Weird answers a key. A key still held fires nothing more; a second
key pressed while the first is held fires again.

| `strike` field | What it sets |
| :--- | :--- |
| `shape` | `fall` (jumps up and falls back), `rise` (jumps down and rises back), `blip` (up and back once), `wobble` (three swings, each smaller) or `any` |
| `ms` | How long it lasts, 20 to 5000 |
| `depth` | How far it reaches from the rule's value: 1 is half the rule's range |
| `seed` | Which set of shapes the keys pick from under `any` |

Under `any` the key picks the shape, its size (0.4 to 1 of `depth`) and its length (half to one and a
half of `ms`), and each panel of the rule gets its own. The same key makes the same move every time,
so the keyboard is a set of gestures. A strike acts while its rule does: put it on a rule that reads
`time_s`, or on one a switch on `keys_held` turns on.

### Sloppy

Sloppy makes a mode less exact. It has one amount, for every mode at once: **SLOPPY**
in Stage Mode, where 0 reads OFF, **Sloppy** on the Talkbox panels row in Settings,
`set_settings` with `{"sloppy": {"on": true, "amount_pct": 50, "seed": 0}}`, or `sloppy` in a policy
of your own.

| While it is on, at 100% | At most |
| :--- | :--- |
| A key's strike starts late | 40 ms |
| A strike is bigger or smaller | Half its size |
| A strike is longer or shorter | 0.6 octave of its length, about 1.5 times |
| Each knob a rule writes wanders about its value | 6% of half the rule's range, a new aim every 2.5 s |
| Each syllable of a character (Chirp's keys) is longer or shorter | 40% of its length |
| Each syllable of a character is higher or lower | 3.2 semitones |
| A press in the [key voice](#the-key-voice) starts late | 40 ms |
| It opens faster or slower | 0.6 octave of its length, about 1.5 times |
| It opens further or less far | Half its size, never past your loudest |

At a lower amount each is that share of it. The mixer's volumes never wander, so the levels and the
speaker saver stay exact. Everything comes from `seed`: the same playing with the same seed makes the
same moves. Off, or on at 0, every mode plays as it did before. A mode running from the window takes a
change at once. A [scene](#scenes) keeps it, on or off with its amount and seed, and changing to the
scene puts it back; a scene saved before scenes kept it leaves it as it stands. These sizes are design
choices and have not been judged on the synth.

## Vocoder

Try the [Cyberpunk voices](../voice-designs.md#speak-through-the-instrument)
in Stage. Those shortcuts select Synth only and Fine articulation.
The synth input supplies the carrier, including for articulation.

**Vocoder** (`{"factory": "vocoder"}`) is the mode for words. The other modes shape the synth with its
own nine resonators, which carry vowels and lose speech. Here the synth holds one bright, steady
sound, and software lays your voice on it: its level in 48 bands from 90 Hz to 12 kHz, and your own
consonants from about 3 kHz up.

| You | Vocoder |
| :--- | :--- |
| Hold keys | The chord says your words |
| Speak or sing with no key held | It plays the note you sing and bends with you |
| Pause between words | The processed voice goes quiet. The synth can hold its current note for one second so the next word starts at once. |
| Release the last key | The keyboard keeps priority for half a second. The carrier can resume with a current voiced reading. Silence leaves the keys up. |
| Get quieter or louder | A loud word always comes out at about the same level |

A speech recognizer read 82% and 78% of the words in two recorded takes played through it on the
synth, and none from Voice, Talkbox or Sing on the first of them. In the recordings the words are 6
to 12 ms behind the voice. A laptop's own speakers add about 45 ms ([measured](../../reference/measured-response.md#words-through-the-synth-2026-12-19)).

The words are made in the computer, so they do not come out of the synth's own speakers, which play
the plain chord. You hear them in three places:

- on this computer or on the synth interface when `hear_vocoder` is on. Stage shows the local monitor
  beside **OUTPUT**. The preferred device is **Vocoder and loop output** in Settings (`vocoder_output`), which only the window sets.
  **FALLBACK** names the system output that took over. **OPEN FAILED** names a failed attempt.
  Headphones are best, and a laptop's own speakers are too quiet to matter. If your words come round
  again from loud speakers, turn them down or move the microphone away.
  [Echo cancelling](#echo-cancelling) does not touch the words here: the synth sings your note, so it
  would take some of your voice out too;
- on a call when the [call output](../video-calls.md) is running and unmuted with the Vocoder routed to it
- in a recording: start [Record](../gui.md#record) after Vocoder and the take has a `vocoder.wav`.
  A [recorded voice](#keep-what-it-made) played through Vocoder saves one too.

`get_settings` includes `stage_vocoder.monitor` even with Call muted.
`requested` is the last named selection the local watcher checked. A null selection
can mean system default or no request. `target` is the resolved device, even if
opening it failed. `active` requires a recent callback. It can be null while the
effect itself is running. Check `state` and `problem` before suggesting a change.
A callback alone cannot tell you whether the path carried sound. Read
`call_output_now.private` separately. Querying these fields leaves the routes alone.

A pending local output opens muted. It can play only if
the same Vocoder run still owns the current selection. Turning local
monitoring off, changing the device or stopping the run silences further
output from the old callback. Returning to a previous choice requires
a fresh route check. A matching live stream can be reused after that
check. Audio already queued by the device can still finish.
Local monitoring and Call have separate controls.

It needs the synth's audio input as well as the microphone.

### Characters

Pick who says your words with **CHARACTER** in Stage, or with `set_settings`:

```json
{"vocoder_character": "giant"}
```

| Character | What the synth plays | The mouth |
| :--- | :--- | :--- |
| Clear | One bright sound on your note or keys | Yours |
| Giant | The same, an octave under | A bigger throat: your vowels 20% lower in frequency |
| Small | The same, an octave over, with LEFT quietly on your own note to keep the words clear | A smaller one: your vowels 12% higher |
| Whisper | Noise, with no pitch | Yours |
| Machine | [Robot](#robot-and-chirp)'s notes: they step and never bend, with a metallic edge | Yours |
| Choir | Your note, the fifth and the octave, a panel each | Yours |
| Storm | [Weird](#weird)'s moving knobs | Yours |

All seven can be understood. On the same two takes the recognizer read 94% and 78% from Machine, 84%
and 89% from Choir, and least from Giant, 74% and 68%.

A running Vocoder takes a new character at once, without starting again. Release the keys
[before stopping Vocoder](#how-a-run-stops) so Stage can return the fine settings.

### The six dials

Each character is a setting of the same six dials. In Stage, turn them to make a voice of
your own. A running Vocoder follows as you drag.

| Dial | Range | What it does |
| :--- | :--- | :--- |
| WORDS | 0 to 100 | How clearly the words come. Lower, your consonants fade and the sounds run together |
| SIZE | -100 to 100 | The throat: a giant's at -100, a child's at 100. Past halfway either way the synth also goes an octave under or over |
| MACHINE | 0 to 100 | Less bend, notes that step, a metallic edge. From 50, an octave under on LEFT |
| CHOIR | 0 to 100 | A wider unison. From 50, the fifth and the octave |
| BREATH | 0 to 100 | Hoarse, then a whisper with no pitch |
| STRANGE | 0 to 100 | How far [Weird](#weird) moves the synth's own knobs |

The dials mix: a giant machine is two of them moved. Breath, Strange and Machine's metallic edge all
use MG1. Of Breath and Strange, the higher one has it. Machine takes CENTER's when it is the highest
of the three.

**VOICES** in Stage opens a window with the rest:

- **Voice spread** starts a syllable with the same FINE setting on all three panels.
  [Hold a steady vowel](../voice-designs.md#widen-a-held-vowel) to ease CENTER up and
  RIGHT down relative to LEFT. Turn it off to use the fixed spread from the dials.
  An assistant can [watch the target](#follow-voice-spread) through `get_job`.
- **BLEND WITH** moves every dial together toward another voice. Pick the voice, then say how far.
  At 50% the other voice takes over the Voice spread switch.
- **KEEP AS** keeps the voice under a name. It then sits beside the seven there, and **Forget** drops it.
  The settings file holds up to 24 voices, with names of up to 24 characters.

An assistant can [compare the current controls with a Stage shortcut](../voice-designs.md#ask-an-assistant-what-would-change)
silently using `get_settings` with `{"preview_voice":"Chrome Choir"}`.
Look under `stage_vocoder.preview.changes` for the controls that would move.

To change the dials, assistants use `set_settings`. This example makes a giant machine and keeps it.

```json
{"voice": {"start_from": "giant", "machine": 60, "save_as": "Steel Giant"}}
```

`voice` also takes `voice_spread` (true or false), `blend_with` and `blend_pct`, each dial by name, `sounds_like` and `sounds_like_pct`
([below](#sound-like-a-recording)), and `forget`. What is left out stays
as it is. A name that is not there, or a dial outside its range, is refused and nothing changes.

### Sound like a recording

Give Vocoder a recording of a voice and your words take on its tone: dark or bright,
boxy or thin.

1. Press **VOICES**, then **Like a recording**, and choose a WAV, or drop one on the window.
2. A seventh dial, **RECORDING**, says how much of that tone to take on. 0 is your own.
3. **KEEP AS** offers the file's name. Keep it, and the tone is part of that voice from then on.

The recording should be one person speaking or singing, with no music under them. It needs 5 seconds of
voice, and 15 or more reads truer. Only the first five minutes are read. The settings keep 48 numbers,
not the recording, so you can move or delete the file afterwards.

It carries the tone and not the person. Your pitch, accent and timing stay yours. Use it beside the
other dials: a recording's tone on a giant, or at half strength. Clicking a character goes back to your
own tone.

Vocoder compares the recording with your voice as it hears it, so your microphone's own color is taken
out as well. It knows your voice better the longer you talk: half the change is there after a second of
speech. After three seconds it also reads whether their throat is longer or shorter than yours, and
moves your vowels that way when the two averages show it clearly. Between a man and a woman it moved
them the right way in 6 pairs of 10 and left them alone in most of the rest, so use SIZE when you want
more. No band moves more than 12 dB, and the words stay as loud as they were.

For `sounds_like`, assistants can name a WAV in `recordings/` or the approved input
folder. The app checks `recordings/` first for a relative name.
The same [file permissions](#turn-a-take-into-sound) apply.

```json
{"voice": {"sounds_like": "grandpa.wav", "sounds_like_pct": 80, "save_as": "Grandpa"}}
```

An empty `sounds_like` goes back to your own tone.

### The mouth in a policy

A policy of your own gets the same software with `"vocoder": true`, and another mouth with
`vocoder_voice`:

| `vocoder_voice` field | What it sets |
| :--- | :--- |
| `formant` | Where your vowels land, as a ratio, 0.5 to 2: 0.8 is Giant, 1.12 is Small |
| `consonants` | How much of your own sound over about 3 kHz goes through, 0 to 1 |
| `smear_ms` | How long each band takes to fall, 0 to 1000 ms. Long ones run the words together |
| `like` | A recording's `tone`, 48 bands in dB under the loudest, and `pct`, how much of it. `dry_run` after `sounds_like` shows one |

## A character of your own

To make a character of your own, call `run_policy` with one of these and `dry_run`, change what it
returns, and [try it on a recorded voice](#test-a-mode-on-a-recorded-voice).

## From the window

Stage Mode in the window runs the same eight modes from the buttons over its keyboard: VOCODER, CHIRP,
WEIRD, TALKBOX, VOICE, MATCH, ROBOT and SING. PATCH, the first, is no mode and stops the one that runs. The ninth factory policy, [`chirp_voice`](#talk-and-it-answers), has
no button. The SENSITIVITY knob runs from -12 to +12 dB and starts at +6 dB. Raising it moves every
level map, the note gate and the voice gate down by that much, for a quieter mic or softer
singing. Sing's volumes move with the note gate instead of their maps ([Loudness](#loudness)). Every mode also learns the mic's gain as you sing ([It learns your voice](#it-learns-your-voice-as-you-use-it)).

- Choosing a mode takes control and starts the mode as a job that `get_job` lists.
- If MIDI is still connecting when a mode tries to play, the job stops.
  Wait for the connection to settle and choose the mode again. This keeps
  the first chord from sounding after you have already switched to PATCH.
- The run is not charged to the governor.
- While it runs, every [assistant](../glossary.md#assistant)'s call that plays or edits is refused, and so
  are `run_policy` and `acquire_control`. Read-only calls still work.
- Every mode but Vocoder starts and goes on with [no mic](#the-key-voice). Stage reads NO MICROPHONE
  and says why until one delivers.
- It runs until you stop it, for hours if you like. It ends on PATCH or another mode, on PANIC, when
  the saver is turned off, when the mic stops under Vocoder, when the level guard stops it, or when a
  trajectory or MIDI file starts ([every way it ends](../control-and-safety.md#a-stage-run-from-the-window)). When
  neither you nor a PANIC ended it, Stage reads STOPPED and says why until you press **DISMISS** or
  PATCH, or play a key.
- With no synth connected the mode waits and starts when the synth connects. An ordinary
  disconnect can put the mode back into this wait. Leaving Stage ends the wait.
  If the guard could not send or confirm All Notes Off, turn down the volume, reconnect,
  press PANIC and choose the mode again.

The controls themselves are on [the GUI page](../gui.md#stage-mode).

## Scenes

A scene is a whole sound under one name: every knob, the mode, SENSITIVITY, Vocoder's voice, Sing's
chords, pitch, key and meter, Talkbox's panels, [Sloppy](#sloppy) and Chirp's
[character](#robot-and-chirp). One press brings all of it back.

1. In Stage Mode, set up a sound and pick a mode.
2. Press **SET UP**, type a name under SCENES (on the page SCENES in a small window) and press **SAVE**.
   A scene with that name is saved over.
3. Press a scene there to change to it. With more than eight, the scene that is on or just chosen
   stands there with those round it, and **SET LIST** has them all.

- Saving while a mode runs keeps the patch under it, not the knobs the mode is moving.
- A change stops the running mode, or the [performance](#performances) or [movement](#play-a-movement)
  you have playing, waits until its knobs are back, loads the patch and starts the scene's mode. Undo
  takes the patch back in one step. An assistant's change stops nothing of yours, and is refused.
- A pedal's or an assistant's next and previous stop at the ends of the set.
- A scene saved before scenes kept Sloppy has none: changing to it leaves Sloppy as it stands. Save it
  again to keep the one that is set. The same holds for Chirp's character.
- Cords are not on MIDI. When a scene's cords differ from the last one's, re-plug them by hand.
- The set holds up to 64 scenes, in `scenes.json` beside the settings.

Assistants use the `scenes` tool, with the window open:

```json
{"action": "save", "name": "Verse"}
{"action": "recall", "name": "Verse"}
{"action": "next"}
```

The set list is yours:

- While a mode you started runs, an assistant can only list the scenes. Its change of scene, save, rename,
  move, forget, pedal binding or clock setting is refused, and the refusal says to ask again once the
  mode has ended.
- A request the assistant sent just before you chose the mode is refused too: the window looks again when
  it takes it. The same holds while you change scene.
- An assistant whose own change of scene started the mode may go on.
- A knob, a key or Undo gives up an assistant's change of scene that is still waiting for the beat, or
  whose mode has not started. The notice says so, and the assistant is told how far it had got.
- A save or an edit takes no control. It is refused while another assistant has it, and once you took
  control from this one, until it calls `acquire_control`.

### Pedals and knobs

Any MIDI controller plugged into the computer works, apart from the synth's own keys and knobs. Open
**SET LIST** under SET UP, press **Learn** beside an action, and use the pedal, pad or knob.

| A press can | A knob can turn |
| :--- | :--- |
| Change to one scene, the next or the previous | SENSITIVITY |
| Turn the mode off | Each of Vocoder's [six dials](#the-six-dials) |
| Start or stop Record | The [loop's](#the-looper) level |
| The loop's button, and its stop, undo, redo and clear | |
| PANIC | |

- A press is a note, a program change, or a controller reaching 64 or more. Letting go does nothing.
- A knob sets its dial straight to where the knob points. The middle of SIZE is 0.
- One control does one thing: teaching it a second action takes it off the first.
- Controllers work while the window is hidden. One plugged in later is found within a second or so.

### Follow a MIDI clock

Send a MIDI clock to the computer from a drum machine or a DAW and Stage follows it. **Follow it**
in the Set list turns that off.

- Sing's [meter](#meter), when it is on, takes the clock's tempo.
- The moves that repeat in a mode, such as Weird's, keep to its beats and to halves and doubles of
  them.
- **Scenes change** picks when a press takes effect: **At once**, on the **Next beat** or on the
  **Next bar**. With no clock running a scene changes at once.
- The [looper](#the-looper) keeps to it by the same choice.
- The tempo shows as CLOCK in SET UP, under THE RUN. A clock silent for half a second counts as stopped.

## Performances

A performance is one file that plays again after the app was closed. It holds every knob, the cords
to plug, the mode or sentence that plays the keys, with its dials where you left them, and the
tuning it was made under. A sentence, a character or a movement of your own is copied into it, so the
file needs nothing else.

In the window, open **Start here**, choose **Play**, type a name and press **Keep this performance**.
[The first five minutes](../first-five-minutes.md) goes through it once.

Assistants use the `performances` tool:

```json
{"action": "save", "name": "Tonight"}
{"action": "open", "name": "Tonight", "dry_run": true}
{"action": "open", "name": "Tonight", "tuning": "fitted", "duration_s": 60}
{"action": "export", "name": "Tonight"}
```

- `save` keeps what plays now, or what played last if it was stopped. Once another sound is loaded,
  that sound is kept alone. A name in use gets a number.
- Analog speech and False Witness are temporary, and `save` refuses them. `sound_only` keeps the
  sound under them.
- `open` says what is missing here: cords to plug, another synth, another tuning. It is refused only
  when the performance cannot play, or when it holds a sentence and Call is open, or no Synth audio
  input is there to keep the level safe. The refusal says what to do.
- An assistant's `open` leaves the pots of a panel you keep, or have just touched, where they are.
- After the synth was measured again, `as_saved` leaves the pitch knobs where they were and `fitted`
  moves FINE and the TEMPERAMENT pots so the keys sound the pitch they had. `dry_run` says how far
  apart the two are, in cents.
- A sentence or a kept sound sets COARSE and FINE itself, so the cents that
  [put it in tune](../planned-speech.md#play-a-phrase-from-the-keys) are in the file. `as_saved` plays
  it with those, whatever today's calibration is, and `fitted` adds what FINE has moved by.
- One kept with no calibration to go by has no such cents. Once all three panels have one at most 3
  hours old, it is put in tune like a sentence you start by itself, with `as_saved` and `fitted`
  alike. A scale on its TEMPERAMENT pots then counts as an error. Until then it plays as it was kept.
- The TEMPERAMENT pots go back to their exact place when the app uses a measured
  [pot law](../glossary.md#pot-law). Every other knob goes back to the nearest of its 128 steps.
- A performance that came from a recording of yours keeps the path of its WAV: a sound found by it in
  Find a Sound, or a sentence or a movement read from it since the app was started. The recording is
  not copied. If it is gone, `open` says so and the performance plays without it. Once you take a found
  sound back or change most of what it set, a new performance does not name the recording. Look at
  `take` in the file before you give the file away. The manifest of a
  [recorded session](sessions.md#record-a-session) can hold the path too, in the arguments of a call
  that named the WAV.
- `export` writes a MIDI file of one held key and a text file that says how to set the synth, dial by
  dial. They are called "Tonight (export)", with a number from the second export on. Neither holds
  sound: for a WAV, [record](../recording-guide.md) the synth.
- The files are in `performances/` in the app data directory, and nothing is read or written outside
  that folder.

## The looper

Play something, and the looper repeats it while you play over it. It records what the synth's audio
input hears, or Vocoder's words while Vocoder runs.

In Stage Mode, one button does most of it, the first at the top of the page. It acts as you press, not
as you let go, and says what it does next:

| It reads | A press |
| :--- | :--- |
| **LOOP** | Starts recording |
| **CLOSE LOOP** | Ends the loop there and plays it round |
| **ADD LAYER** | Records what you play next on top |
| **END LAYER** | Stops recording the layer. The loop plays on |
| **PLAY LOOP** | Plays a stopped loop from its beginning |

Below the button you can see how far round the loop is. **STOP LOOP** above **SET UP**
silences the loop and keeps its layers. Stopping during the first quarter second of
the first layer discards that layer. Under **SET UP**, **UNDO** takes the newest layer
away. **REDO**, **CLEAR**, **KEEP** and **LEVEL** are there too. Set **DISPLAY** to
**LOOP** to see a ring for each layer, marked where it sounds within
40 dB of its own peak, and the layer being recorded in red.

- A loop lasts 0.25 to 60 s and holds up to 8 layers. A layer can run over the loop's end as often
  as you like.
- It plays on through a change of mode, scene or patch. PANIC stops it and keeps it.
- With a [MIDI clock](#follow-a-midi-clock) followed and scenes set to change on the beat or bar,
  the first layer starts and closes on the nearest one. After that the loop keeps its own time, so a
  clock that changes tempo leaves it behind.
- **KEEP** writes each layer and `loop.wav`, all of them together, in a folder named for the
  time under `recordings/loops` in the app data folder.
- A [recording](../gui.md#record) has the loop as a track of its own, and a [call](../video-calls.md)
  hears it on top of the synth.

### Hear the loop in time

Clear the loop first. Choose the output you want to
measure. If a named output is missing, timing waits for you to choose
another. Ordinary loop playback can still use the computer's default.

The synth sounds from its own speakers. The loop plays on this computer's output, the one picked as
**Vocoder and loop output** in Settings. Run both into the same mixer or headphones if you can.

A computer's output is heard later than it says, so a loop can land behind what you play on top. The
looper reads ahead to make up for it, once it knows by how much:

1. Select a live microphone in Settings. If Microphone is Off, timing
   asks you to select an input. A saved voice replay cannot measure the
   delay. Put the microphone near the speaker or hold the headphones
   against the microphone.
2. In Settings, press **Time it** beside **Heard late by**. Six soft clicks play.
3. The delay found is kept for that output. You can also type one, 0 to 250 ms.

Use **Cancel timing**, close Settings or press PANIC to stop. An assistant
can cancel its own `looper` request. Only one measurement can run.
Starting or stopping the loop, taking control from the assistant, switching
inputs or losing the output ends the attempt. A delay you edit during
the measurement takes priority. A failed measurement leaves the saved
delays alone. A click that has already left the speakers cannot be recalled.

Assistants use the `looper` tool:

```json
{"action": "press"}
{"action": "undo"}
{"action": "level", "level_db": -6}
{"action": "save", "name": "verse_loop"}
{"action": "time_output"}
```

Every action but `status` and `save` needs control of the synth. A loop an assistant started plays on when
you use the window, and that assistant may still `stop` it, until someone else presses the button: see
[The window always wins](../control-and-safety.md#the-window-always-wins).

## Echo cancelling

With the synth on speakers, the microphone hears it, and a voice mode follows the synth along with
you. Echo cancelling compares the mic with the synth audio input, learns the path between them and
takes the synth out. It works in every live run that reads the mic, and is on by default.

Set it in Stage Mode, in Settings, or with `set_settings`:

```json
{"echo_cancel": {"preset": "big_room"}}
```

| Key | Values |
| :--- | :--- |
| `preset` | `auto` (the default), `headphones` (off), `desk_speakers`, `big_room`, `custom` |
| `amount_pct` | custom: how much of the synth to take out, 0 to 100 |
| `longest_ms` | custom: the longest echo followed, 50 to 400 |
| `learning` | custom: `slow`, `normal` or `fast` |

One of the last three without a `preset` switches to custom. `auto` starts when the synth reaches
12 dB under the rest of the mic and stops at 14.5 dB under it. `get_job` and the run's report give
`echo`: `against_voice_db`, the synth in the mic against everything else, and `removing_pct`.

On one recording beside speakers, a held "ee" read right 24% of the time as recorded and 75% with
echo cancelling on ([measured](../../reference/measured-response.md#echo-cancelling-on-the-recorded-takes-2026-12-17-offline)).
On headphones it read 99% right. Played live on speakers, it moved "oo" from a false 2446 Hz to
937 Hz and "ee" from 90% to 94% right
([measured](../../reference/measured-response.md#echo-cancelling-played-live-on-speakers-2026-12-17)).

- It needs the synth audio input open, and a few seconds of playing to learn the room.
- A perfectly steady tone on the synth's own pitch, such as a test tone, is taken for the synth.
- `replay_voice` reads its file as it was recorded.

## Test a mode on a recorded voice

`replay_voice` runs a Stage mode on a WAV instead of the mic, in real time, with nobody singing.

```json
{"file": "sing1b", "factory": "sing"}
```

The hub's mic input is swapped for one fed from the file at the file's own rate. The mode runs as
a `run_policy` job for the file's length plus 1 s, at `sensitivity_db` (-12 to 12, default +6)
as the window runs it. `factory` also takes
[`chirp_voice`](#talk-and-it-answers), which the window does not run, at the same sensitivity.

At the end of a replay, even after cancellation or PANIC, the hub checks whether that replay
still holds the mic input. If so, the hub restores the original mic or clears the input if no mic
was open. If you selected a new mic during replay, it stays selected.

`file` can name a bundled voice such as `sing1b` or a WAV. For relative names,
replay checks `corpus/voice` first, then `recordings/`, then the approved input folder.
Include `.wav` on paths. Replaying a session microphone track such as
`sessions/<name>/mic.wav` requires [Allow saved takes](#turn-a-take-into-sound).

Give `policy` in place of `factory` to try a policy of your own: `run_policy` with
`dry_run` writes a mode out, ready to change.
`hold_keys` (MIDI keys 48 to 96, the only ones the synth sounds, at most 16) holds keys for the run
as if pressed on the synth's keyboard: LEFT plays them, a mode that mirrors the keyboard copies
them, and the key inputs read them as held. Talkbox and Voice play the keys held, so this is how
they run with nobody at the synth.
The keys are released with the run's other notes however it ends.

A replay reads the take alone, so what sounds is the mode's answer to it and the volumes shut in its
pauses. On the stage the [key voice](#the-key-voice) speaks there from the keys held; `keys_speak`
true lets it speak in the replay too. The result's `replay` says which.

The corpus holds four synthetic takes. No recording of a person is kept in the repo.

| Take | What it holds |
| :--- | :--- |
| `sing1` | One held "ah" near A#2 |
| `sing1b` | Three notes a little over 1 s apart, the last sliding up to C3 |
| `sing2` | A swoop over about an octave, an "sss" for 3.2 s, then "ah" near B2 |
| `paired_A` | "ah" near C3 then "sss", seven times |

Each is 48 kHz, 16-bit mono, 25 s long. Its [README](../../corpus/voice/README.md) says how they
were built.

The same checks apply as for `run_policy`. A replay also cannot start while analog speech
reserves the mic for private use or another replay holds the mic input.
The job adds `replay` to the `run_policy` report with the file's name, its rate and length, and
what happened to the mic. The [paths of the files](../control-and-safety.md#jobs) `save_wav` wrote are
for the session that started the replay.

If notes change between repeats of a custom `sung_notes` policy, try
[comparing pitch decisions on the same file](../speech-decision.md#compare-pitch-decisions-on-the-same-file).
The experimental `pitch_grid` option is off by default and affects replay only.

For an experimental comparison on a 48 kHz file, add `"pitch_fall": true`
alongside `"pitch_grid": true`. This option defaults to off. Use chromatic
`sung_notes` with `change_cents` 150, `change_ms` 20, `centre_ms` 0 and
`ornament_ms` 0. Once the tracker has held a key for 80 ms, a falling pitch can
trigger a move after 10 or 15 ms away from that key. The 20 ms estimate
must agree with the pitch tracker while the 30 ms window shows weaker
periodicity. The newest pitch observation and current frame must still
support the move. A passing pitch can become a note. Compare the complete
note order and `read_timing.pitch_grid.early_falls` against a grid replay
with the option off. Both replays play the connected instrument.

### Find where a note went missing

Add `note_trace_ms` to a `replay_voice` request when you know roughly
where a note disappeared. For example, start at 1800 to see the reads
from 1.8 seconds up to 2.3 seconds. Choose a whole number of milliseconds
inside the file and a policy that reads the voice. Omit it for an ordinary
replay. **The replay still plays the whole take on the connected synth.**
The trace itself saves no audio. For a silent developer check use the
[fake MIDI procedure](../performance-research.md#trace-a-replay-without-the-instrument).

In the finished `get_job` report, open `result.content.note_trace.reads`.
Follow one row from left to right through the decision. For a note
outside those 500 ms, find its read number in `note_trace.other_note_reads`.
That list keeps timing, keys and worker receipts for up to 256 additional
note events. It omits reads with no note changes. The pitch and voice
details below belong to the selected window.

| Question | What to check |
| --- | --- |
| Where am I in the take? | Divide `sample` by `sample_rate` for seconds. This is the latest input sample, counting from zero. A window starting at zero can include pre-roll with a null sample. A window near the end can reach the silent tail. |
| Did the singer give the mode a usable pitch? | `pitch_midi` is the input estimate. For sung notes, `pending_us` counts time waiting to start. Compare `spread_semitones` with `spread_limit_semitones` once `wait_met` is true. The time check allows 1 ms of slack against `required_us`. |
| Did it keep the old key? | During a break, compare `gap_us` since the last accepted reading with `release_us`. The release row retains the gap. `sung_key` is the singer's key before transposition. `keys` gives the intended LEFT, CENTER and RIGHT keys after the decision. |
| Did it ask for a new note? | Look for a positive velocity in `notes`. Zero releases a key. An empty list is normal for a held key. `write` describes admission of the whole batch, including control changes. A stop can leave a decision with a refused write. |
| Did MIDI take it? | Each note has its own `dispatch`. For a port attempt check the one-based `channel`, message number, `sent_us` when handoff began, and `send_time_us` spent there. Only a recording can establish the acoustic result. |

`sample_us`, `read_us` and `sent_us` use the same clock starting with
the policy. Use `sample` for alignment with the file. `wake_delay_us`
excludes time the last read was still working. Check `skipped_at_wake`
and `skipped_in_work` for missed positions on the grid. They can be
null when a stop interrupts the read.

Dispatch reports `accepted`, `refused` or `no_port` from the send log.
In older traces, `demo` means the note stayed in software.
A shared key can stay down for another owner (`shared`). A release
without a claim is `unowned`. A connection can hold a release for later
(`deferred`). If a job stops during a note change, the worker can still
release the old key while dropping the new attack. A dropped attack has
no dispatch receipt. `unknown` means the send could not be matched uniquely.
`unobserved` means there was no worker receipt when the report was made.

### Did a note reach the port late?

For an isolated replay, use the saved job report and its numbered send
log. This optional check reads only those two files. Run it in the
[Python environment](../development.md#development) that Development sets up.

```sh
python3 -B \
  scripts/measure/speech_trial.py --timing-only report.json sends.json --note-receipts
```

Open `note_receipts` even when `events` is zero. The summary counts
starts and releases in the detailed trace window and in `other_note_reads`
when present. Final releases at restoration are reported separately under
`restored.release_dispatch`. The check requires zero `dropped_reads`,
`dropped_notes`, `dropped_starts` and `dropped_other_notes`. A missing
receipt prevents verification. Older reports cover only the window or
give `null` if they lack worker timing. No target is projected.

Each detail matches a send by message number, channel, key and velocity.
Offsets in microseconds use `target_grid_us`, the intended worker tick,
as zero. `read_from_target_us` measures the start of the policy read.
A negative value is the time still available before the target.
The enqueue stamp precedes submission. The drain stamp follows
dequeue. `port_from_target_us` measures when the handoff began and
`send_time_us` measures time spent in the call.

Compare `worker_grid_us`, the tick that handled the command, with the
target. A positive `worker_ticks_from_target` means a later tick took
the command. A zero means the intended tick took it. That tick can still
run late. For example, a handoff 3,200 µs past target on the intended
tick adds one to `late_on_intended_tick`, which counts handoffs at least
1 ms late. A missing grid gives `null` for the tick difference and adds
one to `unknown_grid`. Only a recording can establish acoustic onset.

For a late enqueue, open that note’s `before_enqueue_us` in the receipt
details. These intervals run from the start of the read to submission.
`window` includes setup through reading the input. `voice` covers the
full voice analysis. `analysis` continues through pitch and any synth
analysis. A missing voice observation leaves `voice` null and includes
that time in `analysis`. `snapshot` covers reading the patch and recording
the prior tick. `policy` brackets the decision. `prepare` runs until the
engine call and `admission` ends just before the engine submits the
command to the queue. The queue operation itself can still take time.

Notes in one batch share these times. Count the interval once per read.
They are elapsed times and include thread scheduling. Older traces and
final cleanup releases have no breakdown. The original timestamps in
`stages_us` use the same clock as `read_us`.

### Did RIGHT open on a short consonant?

For a saved replay, keep `note_trace_ms` on the early notes. Set
`attack_trace_ms` inside the file, slightly before the sound of interest.
For example, 8200 covers the input from 8.200 to 8.700 seconds. The
second window is optional. It does not change the input clock or the
policy. **A normal replay plays the whole take.** Use the
[fake MIDI check](../performance-research.md#trace-a-replay-without-the-instrument)
for silent diagnostics.

Open `result.content.attack_trace` in the final job. Compare these
three stages in time order.

1. **Input.** Each read records the last file sample, the reader trim,
   the room's upper estimate, time since the last confirmed voice and
   the reference used for this decision. A policy with a 3,000 to 7,900 Hz
   band also reports `high_dbfs`. Check `keys_speak` before attributing
   a level decision to the file. The input trim can change on the next read.
2. **Decision.** `right_before` is the prior requested level.
   `right_request` is a new write after policy rules. Null means no new
   write. Zero requests closure. `right_applied` shows the editor level
   after an admitted write, which can differ under mixer control.
3. **Port.** `sends` gives Global-channel CC24 numbers, times, values and
   dispatch outcomes from the first recorded read until two ticks after
   the last, ending earlier if the loop stopped. `prior_accepted` gives
   the last known accepted level since observation began, if any.
   Absence leaves it unknown. These sends are independent observations.
   A request can be replaced before dispatch. Port acceptance alone
   cannot show what the instrument sounded like.

Reject comparisons on a route change, unavailable input or a lost or
truncated trace. The limits are 64 reads and 128 sends. With saved
hardware evidence, [right_events.py](../../scripts/measure/right_events.py)
checks the second window against the separate send log and puts the
decision rows beside each covered burst. It keeps the original
diagnostics available for older takes without the second window.

### Did the last keys get released?

At the end of a policy, read `restored.notes_released` for the logical
panel and note pairs the policy gave up. Match them in order with
`restored.release_dispatch`. The latter uses the dispatch terms above,
one-based panel numbers and the MIDI channel at dispatch. Two panels can
hold one physical key. In that case look for a shared release followed
by the actual note-off. A release handled earlier by PANIC or playback
can show up as unobserved. Check the send log before drawing conclusions.

This part of the report works outside the replay trace window. The job
checks for up to 100 ms after the run, with the MIDI worker free to
finish. No retry or extra note-off is sent. A port receipt alone cannot
tell you whether a sustain pedal or analog envelope is keeping a sound up.

### Checking the trace

Check `dropped_reads` and `dropped_notes` before interpreting a gap.
The report keeps up to 64 reads and 128 note events from that replay
input. An interrupted run or a replacement input can leave a partial
window. Missing evidence cannot establish silence.

### Did the reader receive fresh audio?

A policy replay reports `result.content.read_timing.replay_coverage`.
Reports from old builds can lack it. File positions are
zero-based. Read numbers start at one.

| Field | Meaning |
| --- | --- |
| `source_samples`, `sample_rate` | Original file length in samples and rate in Hz, excluding the feeder's silence |
| `source_windows` | Successful reader windows that contain at least one file sample |
| `covered_samples`, `uncovered_samples` | Distinct file samples in at least one successful window and those outside every such window |
| `first_uncovered_sample` | First missing file position, including an unread prefix or tail |
| `repeated_windows`, `first_repeated_read` | Count and first read reusing the preceding successful feeder position |
| `unavailable_windows`, `first_unavailable_read` | Count and first failure to obtain a complete reader buffer touching the file |

The first positions are null if the event never happened. Two fresh
reads of silence are distinct. Two advancing windows that both
include the last file sample are also distinct. An unavailable read
can be followed by a good overlapping read that covers every file
sample. The failure still counts. A cancelled replay can have an
unread tail. Check how the run ended before attributing a gap to
the input. The top-level counts cover the longest voice window.

`replay_coverage` also has `level` and `spectrum`. Each
reports `window_samples`, `uncovered_samples` and
`first_uncovered_sample`. Check them even with zero skipped reads.
At 48 kHz the level uses the newest 960 samples and the FFT uses
1024. A burst can still be present in pitch history after it has
passed both shorter windows. Coverage tracks which samples entered
each window. Weighting, the voice gate and the mapping still affect
what reaches the synth. The counts alone cannot diagnose scheduler
delay, a dropped device callback or a physical dropout.

The speech trial and blind listening tools reject reports with
skipped reads, repeated or unavailable file windows or incomplete
coverage in any reported window. The two short windows must appear
together. Older reports remain usable under their original checks.
`right_events.py` can inspect an excluded run for diagnosis.

### Did the synth input lose audio?

Find the entry with `input: "synth"` in
`replay.saved.files`. A fresh callback can make `live` true
after a stream error. Check `input_health` as well.

- `same_stream` compares the input at admission with the source
  of the saved audio. A reopened input with the same device name
  counts as a change. If they differ, exclude the recording.
  There are no comparable counters. The app also counts changes to the
  synth input. Switching away and back to the original stream
  during the take makes `same_stream` false. Swapping the mic
  for a saved voice leaves the synth counter alone.
- On the same stream, `stream_errors`, `dropped_callbacks` and
  `dropped_frames` report increases from admission through
  collection of the audio, including setup and the tail. These
  counts exclude older errors and overruns by other readers.
  They do not locate a gap in the file or explain a late tick.

Keep interrupted recordings for diagnosis. The trial and blind
listening tools reject a changed input, any positive count or
invalid counters. On the same stream, `right_events.py` shows
the counts alongside the controller timing. An older report with
no `input_health` still uses the earlier checks. Its device error
history is unknown.

### Did the gap cross the end of a recording?

Check `phase.during_alignment` for a worker tick
passed over while adjusting the lead. This is part of the reported
gap. Count it only once. An older trace can undercount lost places
even with zero late wakes. See [Sound Lab timing](../sound-lab.md).

In `result.content.read_timing.first_skips` or `last_skip`, compare
`phase.replay_window` and `phase.following_window`. These are the actual
reads on either side of the gap. They work outside the optional
half-second trace. The following window is absent if no next read
completed. The window length is the longest span the voice reader
uses. Individual features can use shorter spans.

| Region | What reached the reader |
| --- | --- |
| `pre_roll` | The file has yet to begin. The sample index is null. |
| `source` | The newest sample belongs to the file. This can include recorded silence. |
| `window_overlap` | The newest sample is padding but the window still contains part of the file. |
| `padded_tail` | The whole window lies after the file. Held notes and time rules can still act. |
| `unavailable` | The window could not be read. The overlap is unknown. |

`sample` is the zero-based cursor on the file clock and continues into
padding. `source_in_window` counts samples from the file. `cc_changes`
and `note_events` count policy requests at that read. Check actual
delivery against the port log. Neither window supplies a missing
decision or a word recognition score.

### Compare a late wake with another process

On the same Mac and boot, start a local witness before the interval you
want to observe. Give it an unused output path. It opens no audio or MIDI.

```sh
python3 -B scripts/measure/wake_probe.py sample 60 waits.json
python3 -B scripts/measure/wake_probe.py compare report.json waits.json
```

Use a saved job report with `read_timing` or a status reply with
`tick_lateness`. To inspect several skips between polls, call
`get_synth_status_and_patch` with `include_recent_skips: true`.
`tick_lateness.recent_skips` holds up to eight skipped wakes, oldest
first. Each `through` is the cumulative count of missed grid places
at that wake. Use it to match repeated snapshots of the same worker.
Gaps can mean older entries expired or a sample was unavailable.
An immediate wait can have no timer stamp. Without a stamp or
matching count, the comparison keeps observations separate even
when they may describe the same wake. Use changes in `ticks_skipped`
for totals. Adding comparison rows can count a skip twice.
A skipped read can carry `previous_wait.host_wait`. The comparison also
checks non-skipped reads that started at least 1 ms late in the trace
window or in `other_note_reads`. A chord counts once. Compare the timer
return with `wake_delay_us` and the [note receipts](#did-a-note-reach-the-port-late)
to see how much time remained before the worker target. A late start
can follow a punctual return.
The MIDI worker can report `last_late_wait.timer.host_wait` and
`last_skip.wait.timer.host_wait`. The three times measure entry,
deadline and return in microseconds on the Mac's raw uptime clock.
The `uncertainty_us` bound covers clock alignment. Expect them only
for a single uninterrupted timer event returning at least 1 ms late.

`arm_delay_us` measures time between calculating
the relative wait and taking the entry timestamp just before the
timer call. A long pause here can make the wait late. A short one
leaves delays after the timestamp unresolved. On the observer,
pauses just before or after Python sleeps count toward lateness too.

The probe sleeps for 3 ms at a time. It flags a coincidence when the
late intervals overlap by at least 1 ms and end within 500 µs, allowing
for timestamp uncertainty. An earlier probe return shows that another
process ran during the delay. Neither result identifies a cause, a
missing MIDI message or a glitch in the sound. Missing timestamps,
non-overlapping captures and inconclusive cases stay separate.

### Keep what it made

`save_wav` writes the run to files that begin with the voice's first sample and are equally long, so
they line up when you drop them in an editor together. A run you stop early saves only what it
played. With `"save_wav": "takes/line.wav"` they are, under `recordings`:

| File | What is in it |
| :--- | :--- |
| `takes/line_synth.wav` | The synth's own sound. With Vocoder that is the plain chord |
| `takes/line_mic.wav` | The voice that was replayed |
| `takes/line_vocoder.wav` | Vocoder's words. Only a run with [Vocoder](#vocoder) has it |

```json
{"file": "sessions/tuesday/mic.wav", "factory": "vocoder", "save_wav": "takes/line.wav"}
```

The computer makes Vocoder's words, so they are not in the synth's file and do not come out of the
synth's own speakers. Those play the plain chord, which can cover the words in the room. To hear the
line, play the `_vocoder` file back with the synth silent.

The words lie on the synth's file to within a millisecond. Against the voice they are some
milliseconds off, and that can move during a run. In three offline test runs on a busy computer, with
the synth's input at 96 kHz and the voice at 44.1, they were from 3.4 ms early to 5.5 ms late.

The answer names the output the words will come out on. If the one you picked is not plugged in, it
says which plays them instead. The result's `replay.words` names every output that played them, says
if they stopped before the run did, and names the file that holds them.

You can change the microphone while a replay runs: the words still come from the file. If the synth's
audio input changes, the words and the synth's sound are saved from the change on, and the words'
file carries a `warning`.

A file that is there already is never replaced. If any of the names is taken, all the files of the
run get a number, such as `line-2_synth.wav`, and the result's `renamed` says so.

## Limits

Voice takes and policies:

- A closed-mouth hum gives pitch, vibrato and dynamics but no formants, so `voice_to_patch` sets no
  formants from it. Sing an open vowel for those.
- One policy runs at a time, and only while the speaker saver is on.
- A policy that plays notes of its own needs multi-channel mode: `held_notes`, a switch's keys, or
  `mirror_keys` not marked `multi_channel_only`.
- A policy holds at most 32 rules, 33 outputs and 3 switches, and sounds at most 32 notes at once.
  It has no expressions and no loops.
- The [level guard](../glossary.md#level-guard) watches every run. By default, it triggers
  PANIC after accumulating 300 ms above −3 dBFS. Brief dips reduce that count at half
  speed. An input that stops delivering also triggers PANIC.
- [Stop the run](#how-a-run-stops) before quitting. A forced quit can interrupt the return.

Timing and replays:

- The latency report stands the synth's 8.2 ms note-on response in for a CC's response, and leaves
  out the mic's own input delay. On the talkbox's level path the estimate (31.6 ms) and the
  measurement (31 ms) agree. On a formant path the measurement ran 6 to 14 ms over the estimate.
- To time a voice against the synth, save both with `capture_last` and `"input": "both"`, or record
  a session. Two separate captures start at different moments and add their gap to every reading.
- `replay_voice` runs at most 600 s with its tail. With `save_wav`, the run must fit in the hub's
  60 s rewind.

## Sources

- Current measured figures: [Hardware facts](../hardware.md).
- The dated runs behind them: [the measurement record](../../reference/measured-response.md).
- Control, the governor and jobs: [Control and safety](../control-and-safety.md).
