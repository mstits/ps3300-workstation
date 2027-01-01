# Presets

The workstation ships 74 factory presets. Load one by name with `load_preset`, or pick it from the
preset list in the window.

```json
{"name": "fading"}
```

That loads Fading Poly Brass as one undo step. The tool calls are on
[Patches and presets](tools/patches-and-presets.md#presets).

## Find a preset

`list_presets` filters by category, tag and words:

```json
{"category": "Console", "tag": "8-bit"}
```

- `category` and `tag` match a whole value. Case and punctuation are ignored.
- `text` matches when every word appears in the name, file, category, tags or description.
- The result counts the presets in each category.

### Categories

The category is what a sound is for. The window's preset list groups by it.

| Category | Presets | Category | Presets |
| :--- | ---: | :--- | ---: |
| Fundamentals | 1 | Console | 10 |
| Brass | 3 | Bass | 9 |
| FX | 3 | Keys | 9 |
| Choir | 1 | Strings | 2 |
| Trajectory | 25 | Pad | 6 |
| Lead | 5 | | |

Trajectory holds every preset that carries a [gesture](glossary.md#gesture), the console and genre
gestures included. A preset saved with no category lists under Other.

### Tags

Tags are short lowercase words joined by hyphens, such as `80s`, `rave` or `polysynth`.

- Each console preset carries `console`, then the kind of machine (`8-bit`, `16-bit`, `handheld`,
  `arcade`) and what makes the tone (`pulse`, `square`, `wavetable`, `sampled`).
- Each preset from 25 to 67 starts its tags with a genre (`acid`, `dub-techno`, `vaporwave`,
  `avant-garde`), or with an era (`70s`, `80s`) where the sound belongs to a decade.
- Presets 68 to 71 and 79 to 81 start theirs with `recreation`.

## How a name is matched

`load_preset` and `play_factory_gesture` find a preset in the library folder first, then in the
built-in factory set. The first rule that matches decides:

1. A query ending in `.json` is a file name. It matches only a file name, as typed, then
   ignoring case.
2. Any other query tries the file name without its extension, then the preset's full name, each
   as typed, then ignoring case.
3. Then both again, ignoring punctuation.
4. Then any preset whose file name or full name contains the query.

When the deciding rule matches more than one preset, nothing loads and every candidate comes back.
`brass`, for example, names Fading Poly Brass and Mellow Swell Brass. The same goes for a query
that is one preset's file name and another's full name, as typed. A file name always reaches
its own file, even beside a near twin such as `My_Pad.ps3300.json` and `MyPad.ps3300.json`.

### A correction for Trance Sixteenth Gate Pad

The CENTER mixer in preset 62 is set to 0.48 (MIDI value 61). An
earlier export still described the louder setting. The picker,
load banner and MCP show the corrected guidance when the
file name and bytes match that export exactly. The app leaves
the file on disk alone. Renamed, edited or reformatted copies
keep their own descriptions.

To inspect the pad without loading it, open
[Find a Sound → Describe → Vowel Sieve → Examples](find-a-sound.md#vowel-sieve).
The step of 60 shown under the keyboard controls MG1 frequency.

## Tuning at load

Presets 10 to 24, 68 to 71 and 79 to 81 store their intended pitch: FINE and the TEMPERAMENT pots as
they should be on a synth in tune. The file says so with `"tuning": {"stored_as": "intended"}`.

When one loads, the workstation adds each panel's tuning correction to FINE and the pots, in its
trajectory too. The correction comes from the latest `calibrate_tuning` run, or else from the
synth's [unit profile](glossary.md#unit-profile). The load result's `tuning` field says what was added:

- `stored_as`: `intended`, or `as_saved` for a preset that carries its own tuning
- `calibrated`: `true` when every panel had a correction
- `applied`: per panel, the cents added to FINE and to each pot, and how old the correction is
- `uncalibrated_panels`: panels that play the intended pitch with the synth's drift on top
- `clamped`: any control the correction pushed past 100 cents either way, held at the limit

Every other preset stores FINE and the pots as they were set on the unit it was made on, and loads
them as stored. Run `calibrate_tuning` to measure your unit: see [Measuring](tools/measuring.md).

## The factory set

Gesture presets play a [trajectory](glossary.md#trajectory). The window's preset list plays the gesture as it
loads. Over MCP, `load_preset` sets the starting patch and `play_factory_gesture` plays it.

### Classic sounds, 1 to 9

| # | Name | Type | Sound |
| ---: | :--- | :--- | :--- |
| 1 | Pure Filtered Sine | Patch | A triangle at 4' through a low cutoff, LEFT panel only: the nearest the synth gets to a sine. |
| 2 | Fading Poly Brass | Patch | Bright polysynth brass: three sawtooth panels at 8' spread over 9 cents, a slow fade while held, a resonator presence lift. |
| 3 | Classic UFO Hover FX | Patch | PWM, MG1 warble and a resonator sweep. Two cords: LEFT MG1 OUT into S&H INPUT, S&H OUT 1 into CENTER EXTERNAL FREQUENCY CONTROL. |
| 4 | Slow Vowel Choir | Patch | Two detuned sawtooths at 4' and a PWM an octave down, the resonators tuned to an "ah" vowel (750, 1150 and 2600 Hz), with a 1 s swell. |
| 5 | Cluster to Chord | Gesture | 14 s: a drifting cluster that settles one panel at a time into a just E flat major chord from Eb1 to G5. |
| 6 | Trance Lead | Patch | A plucked sawtooth with a quieter 50% rectangle 31 semitones up. Built to go through a fuzz or overdrive. |
| 7 | Rave Swoop Lead | Patch | Three PWM panels at 16', 8' and 2', each with its own MG2 swirl and MG1 vibrato. Each note starts 6.5 semitones high and glides down onto pitch; no cords. |
| 8 | Brightening Pulse Sequence | Gesture | An original two-bar sequence in D minor at 96 BPM for 25 s, long and short notes, the filter envelope deepening. |
| 9 | Mellow Swell Brass | Patch | A mellow brass lead: two detuned triangles at 4' over a quiet triangle an octave below, a slow swell and 4.4 Hz vibrato. Add a long reverb. |

### Console sounds, 10 to 24

| # | Name | Type | Sound |
| ---: | :--- | :--- | :--- |
| 10 | Thin Pulse Lead | Patch | 8-bit console pulse lead at 12.5% duty. The synth's pulse is narrower, so harmonics 2 to 7 come within 1.2 dB on average. |
| 11 | Quarter Pulse Lead | Patch | 8-bit console pulse lead at 25% duty, on REC 2. |
| 12 | Hollow Square Lead | Patch | 8-bit console square lead at 50% duty, on REC 1: odd harmonics within 0.3 dB of the chip. |
| 13 | Rising Pulse Sweep | Gesture | An original rising pitch sweep on the 25% pulse, with the chip's linear fade. Smooth where the chip steps. |
| 14 | Two-Note Pickup Blip | Gesture | An original two-note pickup blip, G5 to D6, on the 25% pulse. |
| 15 | Fast Minor Arpeggio | Gesture | An original 20 Hz A minor arpeggio on one held 25% pulse. |
| 16 | Wavering Square Lead | Patch | 8-bit handheld square lead with the sound engine's small square vibrato. |
| 17 | Soft Wavering Lead | Patch | 8-bit handheld wave-channel soft sine lead. An approximation: h2 sits 7 to 11 dB high. |
| 18 | Two-Step Menu Blip | Gesture | An original two-step menu blip on a 25% pulse. |
| 19 | Decaying Square Lead | Patch | 8-bit console square lead. The chip's 2 dB volume steps become one smooth curve. |
| 20 | Plucked Pulse Harp | Patch | 16-bit RPG harp pluck. An interpretation, not a sample match. Add reverb or delay. |
| 21 | Soft String Pad | Patch | 16-bit RPG string pad: three detuned saws with a 0.4 s swell. Add reverb. |
| 22 | Soft Arcade Voice | Patch | Early-80s arcade sine voice. An approximation: the chip's 4-bit grit is missing. |
| 23 | Arcade Siren Sweep | Patch | A rising and falling siren on the early-80s arcade voice: hold A#4 for a 330 to 660 Hz sweep at 1.07 Hz. |
| 24 | Fast Down-Up Sweep | Gesture | An original fast 880 to 220 Hz down-up sweep on the early-80s arcade voice. |

### Genre sounds, 25 to 67

| # | Name | Type | Sound |
| ---: | :--- | :--- | :--- |
| 25 | Acid Squelch Sawtooth Bass | Patch | Acid squelch: a resonant panel over a dark body panel, bright at the attack and closing over about a second. |
| 26 | Acid Squelch Rectangle Bass | Patch | Acid squelch on a square: hollower than the sawtooth version and slower to close. |
| 27 | Rubber Acid Boing Bass | Patch | One sawtooth at 8'. Each note starts 2.5 semitones sharp and bends down onto pitch in 90 ms; no cords. |
| 28 | Acid Sixteenths with Slides and Accents | Gesture | An original one-bar acid line on D at 126 BPM, played twice, with accents and slides that glide COARSE. |
| 29 | Warehouse Minor Ninth Stab | Patch | Deep house minor ninth stab: three detuned saws, EXPAND closing the filter as each stab decays. |
| 30 | Detuned Sawtooth Bass | Patch | Techno bass: two saws at 16', FINE -7.8 and +7.9, beating slowly. |
| 31 | Techno String Ensemble | Patch | Detroit techno string pad: detuned saws and an MG2-swept pulse, a 250 ms swell and a slow sag. |
| 32 | Dub Techno Resonant Chord | Patch | Three detuned saws through resonators near 900 to 1000 Hz, darkening as it fades. Add delay and reverb. |
| 33 | Hardcore Organ Hit | Patch | Rave organ stab: root, octave and a fifth over the octave as three layers. |
| 34 | Three-Oscillator Funk Bass | Patch | Three-oscillator funk bass: two detuned saws and a square at 16' through a low static filter. |
| 35 | Narrow Pulse Funk Keys | Patch | Electric clavichord funk comping: a narrow pulse and a square an octave up. Fades over about 4 s when held. |
| 36 | Talkbox Wow Resonator | Gesture | Talk-box flavoured wah lead: the resonators glide from "oo" to "ah" and back on a held A3. |
| 37 | Munich Octave Disco Sequence | Gesture | An original two-bar octave-jumping disco bass at 126 BPM, three panels at 16', the filter opening across the run. |
| 38 | Cassette Wow Vapor Ensemble | Patch | Vaporwave pad: three detuned saws at 8' with slow MG1 tape wow on every panel. |
| 39 | Mall Atrium Bell Keys | Patch | Vaporwave bell piano: two triangles for the body, a pulse through the resonators for the strike. Best from A3 to E4. |
| 40 | Slowed Haze Vibrato Line | Patch | Vaporwave slowed lead: a 25% pulse at 8' with 3.6 Hz vibrato. |
| 41 | Prog Ladder Glide Solo | Gesture | An original up-and-back fifth glide from C5: three detuned squares through a dark filter. |
| 42 | Bright Horn Section | Patch | Synth-pop brass: two saws at 8' 6.3 cents apart, with a -0.25 semitone, 150 ms swoop for the scoop. |
| 43 | Phased String Wash | Patch | Phased string-machine pad: two detuned saws over a triangle, the resonators swept by MG2 in place of a phaser. |
| 44 | Pure Vibrato Whistle | Patch | Whistle lead: a near sine on CENTER with 4.5 Hz vibrato. Quiet: 15 to 20 dB under the other leads. |
| 45 | Chirping Songbird | Patch | Songbird: a falling MG1 sawtooth on pitch at about 9 Hz. Hold key 93 in short bursts. |
| 46 | Baroque Ladder Harpsichord | Patch | Synthesizer harpsichord: two 25% pulse registers at 8' and 4', EXPAND darkening each pluck. |
| 47 | Harmonic Series Chord | Gesture | A spectral chord from partials 4 to 15 of a low E, entering low to high. One set of 12 TEMPERAMENT pots tunes every partial. |
| 48 | Non-Octave Scale Solo | Gesture | A scale of 78-cent steps laid on consecutive keys across three 9-key panel windows. Needs multi-channel mode. |
| 49 | Glissando Cloud | Gesture | A cloud of 18 sawtooth glissandi fanned out over 19 semitones, crossing and folding back over about 12 s. |
| 50 | Random Resonator Burble | Gesture | Modular-style burble: 32 stepped random pitches and resonator jumps at 8 Hz, a pluck on each. |
| 51 | Slow Drift Swell | Patch | Ambient swell: three sawtooths at 8', the two detuned outer panels about 12 dB under the middle. |
| 52 | Creeping Partial Drone | Gesture | A held A2 drone: two sawtooths through the resonators, all six bands moving so single overtones swell and fade. 30 s. |
| 53 | New Age Crystal Chime | Patch | A glass bell from MG1 at audio rate on pitch: a 4' body and a 2' strike. Best on keys 76 to 86. |
| 54 | Bouncing Ball Ping | Gesture | An original bouncing ball: 13 strikes of C5 through a low-pass gate, each gap 0.8 times the last. |
| 55 | Trap Boom Drop Bass | Patch | Trap sub bass: a filtered triangle at 16' with a +5 semitone, 80 ms swoop onto each note. |
| 56 | Dubstep Wobble Rate Shifts | Gesture | An original wobble at 140 BPM: one resonant sawtooth whose MG1 filter sweep steps through note lengths. |
| 57 | G-Funk Gliding Whine Line | Gesture | An original whine lead: a near sine on CENTER with 3.6 Hz vibrato, gliding between notes over 180 ms. |
| 58 | Pumping Octave Bass | Gesture | An original octave bass at 108 BPM: two detuned sawtooths at 16', each sixteenth a short pluck. |
| 59 | Berlin Opening Filter Ostinato | Gesture | An original 16-step ostinato at 120 BPM: a resonant sawtooth body opening over four bars under a plucked layer. |
| 60 | Robot Vowel Monotone Phrase | Gesture | A monotone robot voice on an original 11-syllable phrase: a sawtooth buzz whose resonator bands step between vowels. |
| 61 | Circuit Bubbles | Gesture | A triangle frequency-modulated by MG1 at audio rate, the resonator bands jumping ten times a second. |
| 62 | Trance Sixteenth Gate Pad | Gesture | A gated chord pad at 138 BPM: one sawtooth panel chopped into sixteenths by its own AM section; no cords. |
| 63 | Lofi Dusty Tine Wobble | Patch | Lofi electric piano: a 4' triangle body and a 2' strike, each with its own slow MG1 tape wow. |
| 64 | Triphase String Machine | Patch | String machine: a dry sawtooth with two detuned wet voices under it, one on a slow MG1 and one on a fast one. |
| 65 | Synthpop Breathing Width Melody | Patch | Early-80s PWM lead: one panel at 4', its pulse width swept by MG2 at about 2.1 Hz. |
| 66 | Pinging Drop Tom Kit | Patch | Early-80s synth tom: a pulse with the resonators bunched at 660 to 740 Hz. Each hit starts 4 semitones sharp and glides down over 150 ms. |
| 67 | Pinging Drop Tom Fill | Gesture | An original eight-hit tom fill at 100 BPM on the tom kit's patch. Needs multi-channel mode. |

### Sounds matched to recordings, 68 to 81

No preset has a number from 72 to 78.

| # | Name | Type | Sound |
| ---: | :--- | :--- | :--- |
| 68 | Slow Beating Drone | Patch | Two sawtooths at 16' about 19 cents apart: a bass drone whose harmonics roll past each other. Hold low keys. |
| 69 | Breathing Width Bass | Patch | A bass at 16' whose pulse width drifts on MG2 as it fades. |
| 70 | Night Stab Pad | Patch | A soft sawtooth stab that blooms and fades, the resonators low and close together. |
| 71 | Short Round Bass | Patch | A dry, round sequence bass at 16', the filter nearly closed. |
| 79 | Dry Plucked Bass | Patch | A dry plucked bass at 16' with a strong 3rd harmonic, on three panels. Play low keys. |
| 80 | Glass Slow Pad | Patch | Nearly pure tones that swell in over about a second, two panels slightly detuned. Play chords. |
| 81 | Soft Poly Keys | Patch | A soft pulse-width keys voice at 4' with a slow 2.3 Hz wobble and a gentle fall. Play chords. |

## How the presets were made

Each preset's description says what it was built from.

- **1 to 9** are classic kinds of sound. Two started from a recording (7 and 9). The notes of 8 are
  original.
- **10 to 24** were fitted against a render of each sound chip built from its documented spec, not
  a console recording. The gestures are original, not a game's sound effects.
- **25 to 67** come in ten families: acid, house and techno, funk and disco, vaporwave, famous
  leads, avant-garde, ambient, bass and beats, Berlin and space, keys and texture. Each was fitted
  against a render of a written target or of a circuit or voice model, never a recording of the
  original. The sequences are original lines.
- **68 to 71** were fitted against recordings of other makers' polysynths, one note each, and
  measured again on fresh takes: harmonics within 1.0 to 2.8 dB. The recordings do not ship.
- **79** was fitted against a recording of another maker's polysynth and played as stored on six
  takes: harmonics 2 to 8 keep the recording's shape within 1.0 to 1.7 dB mean, while the
  fundamental moves by up to 10 dB with the phase of its three panels. The recording does not ship.
- **80** was scored tone by tone against the opening chord of a recording of another maker's
  polysynth, with `measure` and `with_keys`, on two takes: the tones rise in 1010 and 1080 ms against
  its 1110, and the one harmonic the recording shows above its floor is within 2.0 dB. Two of its four
  tones cannot be read apart from the chord. The recording does not ship.
- **81** was fitted against one held note of a recording of another maker's polysynth on three
  takes: harmonics 2 to 8 and the two bands above them within 4.0 to 4.3 dB on average, against 5.0
  for the plain sawtooth it started from, and the pitch wobbles at the recording's 2.3 Hz, less
  than it does. The recording does not ship.

Most descriptions of 10 to 81 also give the measured result, and most from 25 on say what the
synth cannot do. Read a description with `list_presets`, or in the load result.

### What a preset was checked against

Each `list_presets` row has a `verified_against` field. It is either the record of the last
comparison with a recording of the original, or the words "not verified against stored audio".

- The record holds the reference WAV's SHA-256, the take compared, the harmonic error in dB and
  its `metric`.
- `metric` says what the error averages: `h2-h8` for harmonics 2 to 8, or `h2-h8+bands` with the
  octave bands above them, as `measure` reads it.
- Every factory preset reads "not verified against stored audio". A figure in a description names
  no recording anyone can find, so it does not count.
- No tool writes the record yet. `save_preset` saves a preset without one.

## Scale files

Three Scala files ship in `presets/scales/`:

| File | Scale |
| :--- | :--- |
| `just_intonation_5limit.scl` | 12-tone 5-limit just intonation |
| `pythagorean_12.scl` | Pure 3:2 fifths, Pythagorean |
| `meantone_quarter_comma.scl` | Quarter-comma meantone, pure 5:4 major thirds |

`set_microtuning` uses them for its `just_intonation`, `pythagorean` and `meantone` modes. The
files are built into the program, so an edit to one takes effect only after a rebuild. For any
other scale, pass the text of its `.scl` file as `scala_content` with mode `scala_scl`. The
description line may be left out, as it is in these three.

## Your own presets

`save_preset` writes `<name>.ps3300.json` into the preset library folder:

```json
{"name": "My Pad", "category": "Pad", "tags": ["warm"]}
```

- The folder is the nearest `presets/` at or above the working directory, else the nearest at or
  above the program. `--presets-dir` names another; see [Getting started](getting-started.md).
- An installed app uses `~/Library/Application Support/ps3300/presets`, and fills it from the
  presets inside it. A newer version adds its new presets and replaces the ones you never changed.
  One you edited stays yours, and one you deleted stays deleted. Delete the whole folder to get the
  factory set back.
- Letters, digits, `-` and `_` stay in the file name. Any other character becomes `_`.
- Saving over the same name keeps the old file beside the new one, as `<name>.ps3300.json.bak`,
  then `.bak2` and up. The list leaves these out. To get one back, rename it to end in `.json`.
- A different name that comes to the same file name gets its own file: after "My Pad", "My_Pad" is
  saved as `My_Pad_2.ps3300.json`. Load it by that file name. A file that does not load is left
  alone the same way.
- A symlink in the file's place is refused.
- When no file in the folder loads (it is empty or missing, or every file in it fails),
  `list_presets` and the window's preset list show the built-in factory set, and every load can
  still reach it.

### Older and broken files

- A file can hold a key this version does not take: one an older version had, or one that is
  misspelt. The load drops that key and loads the rest. The result's `dropped_keys` names it by its
  JSON path, such as `cables[0].colour`, and a warning in the log names the file and the key. A load
  from the window writes the same warning.
- `list_presets` shows the same `dropped_keys` on that file's row.
- A file that a newer version of the app saved does not load. Update the app to load it.
- A file in the folder that does not load is still listed, under its file name, with its `error`.
  Loading it reports the same error. Each listing, by `list_presets` or the window, writes a
  warning in the log naming the file and its error, and one per dropped key.
- A folder that holds only such files lists them beside the factory set, so there is still a
  preset to load. The window's preset list does the same; its tooltip on a row shows the error or
  the dropped keys.

The factory files are generated from the code. Rebuild them with:

```sh
cargo run -p ps3300-core --example export_factory
```

Editing a factory file by hand does not last: the next rebuild overwrites it. See
[Development](development.md).

## Limits

- The factory presets were fitted on one synth. Presets 1 to 9 and 25 to 67 carry its tuning, so
  on another PS-3300 retune them by ear or with `set_microtuning`.
- A unit profile is filed under what the synth answers to a Device Inquiry. That answer carries no
  serial number, so two PS-3300 FS units share one profile.
- Two presets with the same name are told apart only by file name.
- Several descriptions note this unit's drift in a sound, such as a beat rate that changes from key
  to key. The stored values do not correct it.

## Sources

- [Tuning and the pot law](hardware.md#tuning-and-the-pot-law)
- [Glossary](glossary.md)
