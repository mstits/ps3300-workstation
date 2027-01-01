# Planned speech

`scripts/measure/planned_speech` turns a recorded speech clip into something the PS-3300 can say: a phrase you play from the keys, or a control file that plays by itself. LEFT is the voice source and the first formant, CENTER the upper formants and the breath before a vowel, RIGHT the consonant noise, alone or on top of the voice. The planner sends nothing to the synth. It writes files, and the app plays them.

It plans a whole clip ahead. The pitch and formant paths are chosen from the clip's end backwards, and each consonant is fitted knowing the vowel after it. So it replays a finished recording and cannot follow a live voice.

The app makes a phrase of up to 4 s of a recording by itself: press **Say a recording** on the page with the saved sentences ([player guide](player-guide.md#keys-or-words)), or call [voice_to_gesture](tools/voice-and-stage.md#voice_to_gesture) with `say_from_a_key`. It takes a WAV of any rate and mixes its channels to one, where the script reads 48 kHz and the first channel. It also leaves out the hiss or rumble of the room before the first word and after the last, which the script plays as noise. The script is for longer clips and for control files.

## Run it

```
cd scripts/measure
python3 -B -m planned_speech CLIP.wav --out "My line.phrase.json" --says "the words of the clip"
python3 -B -m planned_speech CLIP.wav [CLIP.wav ...] --out FILE.mid
```

The first command writes a phrase, from one clip of 30 s at most. The app calls it by the file's name, here My line, so the name is 1 to 40 letters, digits, spaces, hyphens or underscores, and not the name of a phrase that comes with the app. `--says` is the text shown beside it. The second command writes a control file from one clip or several.

It needs numpy and scipy. Clips are 48 kHz WAV files, 16-bit, 24-bit, 32-bit or float, and the first channel is read. For each clip it prints the length, the common gain and how many frames the hiss rule changed. Add `--describe` to print what each stretch of each clip asks for. Python's isolated mode keeps the current folder off the import path, so under `-I` run the folder instead: `python3 -IB planned_speech CLIP.wav --out FILE.mid`.

On one machine, planning took about nine seconds for each second of speech: 241 s to 272 s over four runs of ten clips that hold 28.5 s between them.

For a phrase it writes one file:

- **NAME.phrase.json**: what each panel does every 10 ms from just before the first sound to just after the last, the patch the phrase was planned on, the key nearest the clip's own pitch, and the measured laws the player needs. It holds no audio, and it names the clip only by a hash.

For a control file it writes two:

- **FILE.mid**, a format 1 Standard MIDI File at one tick a millisecond: a tempo track, then LEFT, CENTER and RIGHT on MIDI channels 1, 2 and 3. The first clip starts at 0.6 s and each next one 0.9 s after the last ends.
- **FILE.json**, the manifest: when each clip starts (`clips`), how much the file holds (`counts`), the patch the file expects (`setup`) and a line saying the plan read each clip whole (`lookahead`). `counts` includes the most control changes in one 10 ms tick. The app sends at most 35 in a tick, and the ten clips peaked at 18.

## Noise in voiced frames

The pitch tracker reads 40 ms at a time. So it goes on calling frames voiced just after a voice stops and through a short closure, and a weak voice under a fricative keeps the fricative voiced. A frame classed voiced would be planned as voice alone, and the noise in it would not be played. The hiss rule (`hiss.py`) puts that noise back in two ways:

- **Noise alone.** A voiced frame whose low band, 80 to 900 Hz, is not periodic at the pitch is planned as noise. So is one whose level from 1.5 kHz up stands 6 dB over its low band with no clear period in it. One such frame with voice on both sides stays voiced. One or two voiced frames left beside a frame that became noise go with it.
- **Noise over the voice.** A voiced frame where the clip stands 8 dB over the voiced fit from 5 kHz up stays voiced, and RIGHT plays noise on top of the voice. Beside a noise stretch the overlay keeps that stretch's key cluster and bands. Inside a voice it gets its own, and a run of one frame is dropped.

Both look only at frames whose high bands are within 30 dB of the clip's loudest frame. In the ten clips, 2848 frames, the rule made 23 frames noise alone and laid noise over 75. `--describe` lists each stretch it changed, with how periodic the stretch read.

## Play a phrase from the keys

Put the file in `<data dir>/ps3300/phrases/` ([where files go](getting-started.md#where-files-go)). The first time, make the `phrases` folder yourself. Four phrases come with the app: the sentences Black cat, Fresh bread and Wash the cup, and the sung rhyme Row your boat. Each was planned from a recording that [`scripts/speech_source`](../scripts/speech_source/README.md) makes from a written score, and no recorded voice went into it. `python3 -IB scripts/speech_source/phrases.py --check` makes all four again and compares them with the app's files. Give yours another name: the planner refuses these four, and the app plays its own phrase and not a file named like one of them.

| Phrase | Frames of 10 ms | Own key | Widest bends, semitones |
|---|---|---|---|
| Black cat | 195 | 58 | -3.7 and 2.6 |
| Fresh bread | 201 | 59 | -2.8 and 1.9 |
| Row your boat | 1071 | 61 | -5.0 and 7.9 |
| Wash the cup | 171 | 58 | -3.6 and 2.1 |

The planner left nothing of the four out. The loosest fits are in Row your boat: 11.5, 11.1 and 8.5 dB in three voiced frames and 16.0 dB in one frame of noise. In the spoken three the last voiced frame of "bread" stands out at 8.2 dB, where an earlier version of the recording gave 5.5. CENTER's volume reaches the planner's limit of 90 in one frame of Black cat. Row your boat spans an octave and some vibrato, so its middle pitch moved by 0.3 semitones to fit the tuning, and the tune sounds that much under the key you press.

With the synth in multi-channel MIDI mode, the speaker saver on and Call muted, as it is after every start of the app, start a policy that holds the phrase:

```
ps3300 call run_policy '{"policy": {"name": "said", "phrase": {"name": "My line"}}, "duration_s": 300}'
```

It runs for 1 to 600 s, or 120 s if you leave `duration_s` out, and the [governor](control-and-safety.md#governor) charges the whole time at the start. The phrase's patch takes the place of your sound until the run ends.

One hand plays the words at any pitch:

| You | The phrase |
|---|---|
| press a key | starts from the top, at that key's pitch |
| hold it past the end | falls silent and waits for the next press |
| press another key over it | keeps its place and moves to the new pitch, or starts from the top where no voice is left to move |
| lift the newer of two keys | keeps its place and goes back to the older one's pitch |
| lift the last key | falls silent at once |
| press another key within 30 ms of that | goes on from the same place, as if the two had overlapped |

The other hand moves the voice. `update_policy` takes any of these while the phrase speaks, with the `job_id` that `run_policy` answered:

```
ps3300 call update_policy '{"job_id": "job-3", "phrase": {"speed": 0.75, "breath_db": 6}}'
```

| Field | Range | What it does |
|---|---|---|
| `pitch` | 0 to 2 | How much of the recording's pitch movement rides on the key. 1 is as recorded. At 0 a sentence stays on the key, and a [sound made playable](tools/voice-and-stage.md#voice_to_gesture) on its own pitch. The tune knobs end 7.9 semitones either side of the key, and the top note of Row your boat goes that far as recorded. So over 1 small bends grow by nearly all you ask and the widest hardly grow, and the melody keeps its shape. |
| `speed` | 0.25 to 2 | How fast it speaks. The pitch does not change with it. |
| `tract` | 0.8 to 1.25 | A ratio on every formant. Under 1 is a larger body. |
| `breath_db` | -12 to 12 | dB on every breath and consonant. |
| `character` | Bright or Low | Says it in [that character](voice-designs.md#let-a-character-say-a-sentence). |
| `amount` | 0 to 1 | How far the character goes. 0 is the plain voice, and it starts at 0.5. |
| `say` | true | Says it once from the top, on the key held, or with no key down by itself on the key nearest the recording's pitch. |
| `as_it_was` | true | Forgets the knobs you turned on it on the synth. More on those below. |

To start with the controls moved, give the same fields to `run_policy` as `set`: `"phrase": {"name": "My line", "set": {"pitch": 0}}`.

**What LEFT does by itself.** The synth sounds LEFT as soon as a key goes down, before the app hears of the key. So the run keeps LEFT's volume shut until the voice begins and wherever the phrase has no voice. It plays CENTER and RIGHT, and it cannot let go of a key your finger holds. While two keys overlap, both sound on LEFT and on CENTER, under one volume and one tuning, with the low-pass set for the newer key. Lift the older key as soon as the newer is down, and one voice goes on from the same place. Lift it before you press the next, and there is one voice throughout: within 30 ms the phrase goes on from the same place, and after longer it starts again from the top.

**High keys.** A key moves the pitch and leaves the vowels where they were, because the resonators do not follow the keyboard. The low-pass does follow it, so the run works its knob out again for each key. From key 70, two semitones under C5, LEFT begins to sound brighter than planned, and more so the higher the key: its low-pass would have to close further than the lowest knob setting the planner uses. The app's four phrases have 1358 voiced frames between them. At key 69 LEFT's low-pass closes far enough for all of them. At key 72 it stays too open for 15, by up to 1.3 times in Hz. At key 78, the highest key of the takes below, it stays too open for 40, by up to 2 times. At key 84 it stays too open for 471, and at key 96 for 1355. CENTER's closes far enough up to key 93, and at key 96 it stays too open for 46, by up to 1.2 times. These counts are worked out and not heard: the low-pass was measured on keys 48, 60 and 72, and its law goes on in a straight line above them.

**In tune.** A panel has twelve tone generators, one to a note name, and each is off by a few cents of its own. While all three panels have a calibration at most 3 hours old ([`calibrate_tuning`](tools/measuring.md#tune-the-panels)), the run takes each key's error out of every voice and tone. With an older one, or with a panel missing, each key sounds as it stands on the synth. Over 22 readings of one PS-3300 in 11 days a panel's keys had moved by 0.2 to 0.7 cents (median) 1 to 3 hours after a reading, and by 1.8 to 9.1 after 3 to 8 hours. The error to take out is 5 to 8 cents. `tuning` in the answer of `run_policy` says which it is and why. A phrase that `update_policy` brings to a run goes by what the run found as it started, and its answer has `tuning` too. The page Play from the keys and the log say it as well. `in_tune`, beside `playing` in `get_job`, says it of the run. A kept [performance](tools/voice-and-stage.md#performances) goes by the calibration it was kept under, and by today's if it was kept with none to go by.

Three things on the TEMPERAMENT pots stay in: a scale from `set_microtuning`, which moves the whole phrase with the key you press, **1977 Drift** in the [Macros menu](gui.md#macros), which sets the panels a few cents apart, and the amounts of [SPREAD](pulse.md#choose-how-it-is-tuned). The app knows a scale or a drift until another sound is loaded or the app is closed. Every other pot setting counts as an error, a pot you turned by hand and the pots of a preset too.

**A knob you turn on the synth.** Turn RESONATOR 1, 2 or 3 or CUT OFF while the phrase moves it, and your turn stays on top of the movement at every press. The movement waits while your hand is on the knob and comes back around the place you leave it. PEAK, RESONANCE INTENSITY and RIGHT's CUT OFF stand still in a phrase and stay where you put them, except PEAK on CENTER and RESONANCE INTENSITY on RIGHT, which the phrase sets itself. To keep the result, press Keep that part on the page Play from the keys or call `keep`: `ps3300 call keep '{"phrase": "My line by hand"}'` saves a copy that plays from a key by itself, and the first phrase stays as it was. `"phrase": {"as_it_was": true}` in `update_policy` takes your turns off again.

**When it ends.** When its time is up, or on `ps3300 job <id> --cancel`, the phrase falls silent, the run waits up to 30 s for your last key to come up and until its three volumes have shut at the synth, and then every control goes back to where your sound had it, the knobs above among them. Anything else you moved during the run, on the synth or in the app, stays where you put it, unless it was a pitch knob on the synth that the phrase was moving at that moment: the app takes such a turn for its own echo, and the knob goes back with the rest. `ps3300 panic` and a second `--cancel` stop it at once. So do a preset or a program loaded over it, which stays, an undo, and a synth that goes away. After any of those, or if you moved anything else during the run, any other control that stood between two 7-bit steps goes back only to the nearest step. The job's result says which it was: `between_midi_steps`, under `restored`, is `exact` or `rounded`, or `not known` when the synth did not answer.

**When Call is opened.** Nobody on a call may hear a phrase, so opening Call while one runs silences it at once and ends it in the same way, and Call stays open. Under a key you still hold it stays silent for up to 30 s. After that your own sound comes back and plays on that key into the call, so lift it. `stopped` in the job's result says "Call was opened", and until then `ends` under the live `phrase` in `get_job` does. If you open Call after a Stop, while the phrase still waits for your key, the first reason stands and `call` in the result says that Call was opened. The window and the log name Call too. Mute Call before you start the phrase again.

**When the Mac was busy.** A phrase changes the synth up to 100 times a second, so a Mac that is busy with something else can send part of it late. The run counts that for each time it says the phrase. `get_job` has it as `timing` under the live `phrase`, and the job's result as `timing`: the figures of all of them together, how many there were (`sayings`), and those of the `last` one.

| Figure | What it counts |
|---|---|
| `late_wakes`, `worst_wake_ms` | Times the app's MIDI clock woke 10 ms late or more, and the longest of them |
| `changes_late`, `worst_change_ms` | Changes that left the app more than 30 ms after their time, and the longest of them |
| `frames_passed_over` | 10 ms steps the app skipped to keep time |
| `said_s` | How long it took until the volumes had shut |

With `late_wakes`, `changes_late` and `frames_passed_over` at 0, nothing was late. The figures cover what left the app, not when the synth sounded it. `run_late_wakes` counts the late wakes of the whole run, the pauses between two sayings included. The page Play from the keys says when one was late, with a button that plays it again.

### What the takes showed

The phrases that come with the app have since been planned again, from the recordings named above. No take has been made of them and nobody has heard them. The figures here belong to the plans of that day, among them earlier ones of these sentences.

On 2026-12-30 a test player played five sentences on the synth, and a speech recognizer (Whisper base, eight hearings a clip) was scored on their 30 words. The app's player sends the same values as that test player wherever they can be heard, but for two things changed since. Where one consonant's noise follows another at once, as it does twice in Fresh bread and in Wash the cup and once in Black cat and in Row your boat, it strikes the second one's keys 10 ms later. And it fits a `pitch` over 1 into the tuning. `crates/ps3300-core/tests/phrase_parity.rs` checks the rest on Black cat as it is now, in seven settings and with its low-pass at key 76.

| Played | Share of words right |
|---|---|
| the control file | 0.92 |
| one key held | 0.94 and 0.86 in two takes, 0.90 together |
| 5 semitones up, 5 down | 0.85, 0.85 |
| an octave up, an octave down | 0.90, 0.89 |
| a new key every 0.35 s, over an octave | 0.87 |
| `pitch` 0 | 0.95 |
| `speed` 0.5, 0.75, 1.5 | 0.93, 0.85, 0.85 |
| `tract` 0.85, 1.18 | 0.86, 0.73 |
| `breath_db` 6 | 0.86 |

Two takes of the same file came out 0.08 apart. The rule set before any take was that a difference under 0.15 counts for nothing. Only `tract` 1.18 goes past it: it lost 0.17 against the held key, and all five sentences got worse. Nothing between 1 and 1.18 was tried.

The vowels stayed put. At every key tried, the scale that best lined the formants up with the held take's was 0.990 to 0.999, where 1 is no shift. With `breath_db` at 6 the breaths and consonants rose by 5.1 dB and the voice did not move.

These figures have limits:

- The five sentences are ones the planner was developed on. No fresh sentence was tried, and each setting but the held key had one take.
- One person listened. In the room, they wrote down three of the five sentences with all 18 words right, after hearing each five to seven times.
- The takes covered keys 48 to 78.
- The test player sent LEFT's note itself, before each clip began. No finger started a phrase, and nobody has measured how long a press takes to sound.

## Play a control file

Put the synth in multi-channel MIDI mode and call `play_midi_file` with `channel_routing` true and the manifest's `setup` as `patch`:

```
python3 -c 'import json; json.dump({"path": "/full/path/FILE.mid", "channel_routing": True, "patch": json.load(open("FILE.json"))["setup"]}, open("play.json", "w"))'
ps3300 call play_midi_file @play.json
```

The app applies the patch once before playing, as one undo step, and starts the notes 500 ms later. Each note goes to the panel its channel names and each control change plays as the knob it names. Add `"dry_run": true` to see the file's summary without playing. A file may hold at most 10 minutes and 20000 notes.

The patch is part of the file. A control change that would only repeat what the patch set is left out, so the file played without its patch gives another sound.

## What it writes on the synth

| Where | A control file writes |
|---|---|
| LEFT, channel 1 | one key through each voiced stretch, FINE and COARSE, CUTOFF, the three resonator knobs |
| CENTER, channel 2 | the same key and pitch, CUTOFF, the three resonator knobs, and the SG MOD switch that turns its noise on and off |
| RIGHT, channel 3 | key clusters, the three resonator knobs, RESONANCE INT, and the waveform, SCALE and noise depth of each cluster |
| Mixer, on channel 1 | the three channel volumes, every 10 ms |

The manifest's patch sets the rest once: waveform, SCALE, envelope and switches on each panel, where the knobs start, the noise source on CENTER and RIGHT, and the three mixer channels on with their volumes shut. A control file puts nothing back when it ends. The volumes and CENTER's noise switch stay where the last clip left them.

A phrase moves the same controls, with these differences:

- LEFT and CENTER sound the keys you press, and a key may change inside a voiced stretch.
- Your key stays down between words. So LEFT's volume shuts wherever the phrase has no voice, and CENTER's wherever it has neither voice nor breath.
- Its patch sets every panel control but the TEMPERAMENT pots, so nothing of your own sound colors the words. When the run ends it puts back every control you did not turn meanwhile.

## What a control file never writes

The player's own sound holds some controls between two 7-bit steps, where a control change could not put them back exactly. No control file writes them:

- LEFT's RESONANCE INT and RIGHT's CUTOFF
- on every panel PWM, DLPF MOD EXT, KBD VOLUME BALANCE, AMP MOD, MG2 FREQ and the twelve TEMPERAMENT pots
- every mixer control except the three volumes

The manifest's patch leaves the panel controls in this list alone too. Of the mixer it also switches the three channels on. A phrase's patch does set the panel controls in this list, all but the TEMPERAMENT pots, and its run puts back those you did not turn meanwhile.

Two checks stand behind this. The writer refuses such a control change with an error before any bytes exist. The finished bytes are then read back by a scan that shares no table with the writer, and a file that fails it is not written. The scan's list is the shorter one. PWM on RIGHT, any control number under 22 and a volume on a channel other than 1 are refused by the writer only.

## What to know before trusting a plan

- **The laws are measurements of one instrument.** `laws.py` and `planned_speech/data/` hold what one PS-3300 did on 2026-12-29 and 2026-12-30 with its mixer at 40: resonator centres by knob, the low-pass corner by knob and key, the levels of each noise source. Another unit, or this one after service, will differ. A phrase file carries the laws it was planned with, so a new measurement reaches it only when the clip is planned again. One figure was assumed and not measured: a three-key noise cluster is taken as the twelve-key recording less 6 dB.
- **The fit is a search.** It stops at a good answer near where it started, so another numpy or scipy could stop at another. Two pairs were tried, numpy 2.2.6 with scipy 1.15.3 and numpy 2.5.5 with scipy 1.17.1, and they agreed: ten clips gave the same file, byte for byte. Nothing was measured for any other pair.
- **In a control file every event leaves 4 ms early, control changes included.** A frame starts on a whole 10 ms of the file, and what is planned on it leaves 4 ms before that. The writer keeps each control change in the millisecond its plan gave it, so a control planned with a note leaves in the note's millisecond, ahead of the note. A file in which a panel control would land 1 to 5 ms after a note-on of its panel is refused and not written, because that note would start with the knobs where the last sound left them. `counts.controls_just_after_their_note` in the manifest is that count, and it is 0 in every file written.
- **A phrase has no such lead.** Its run works every 10 ms and sends notes ahead of controls. So a panel that is silent takes the settings of its next sound a frame early, and RIGHT its noise source two frames early.

Tests: `python3 -IB scripts/measure/test_planned_speech.py`. They plan two synthetic clips and need no clip file, no network and no synth. `cargo test -p ps3300-core --test phrase_exporter` gives the phrase file of one of them to the app's own reader.
