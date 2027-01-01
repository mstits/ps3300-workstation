# Eight voices for Stage

Start with **Bright** and **Low** on the same key. Then say the
same short sentence through **Raincoat** and **Tunnel Control**. The first
pair changes how the instrument phrases a line. The second pair lets you
hear how much of your own timing and inflection survives the change of tone.

## Play the two characters

Hear the same held C6 on the instrument with [Bright](audio/bright.wav)
and [Low](audio/low.wav). Listen for the spacing of the
bursts, then try it yourself.

Use multi-channel mode. Choose **Settings → Microphone → Off** before
opening **Stage → Chirp**. Check for **MIC CLOSED**. Choosing Chirp
keeps an off microphone closed in this version. An already open mic stays
open. To add voice control later, choose **SET UP → OPEN MIC**.

Tap **Character** to go from the original Chirp
to Bright, then Low. You can also use **Set up → Character**.
In the small window choose **Mode** inside Set up first. The Character
list shows a playing tip beside each built-in choice. Voices learned
from recordings appear below them. Scroll to see long lists.

Hold C6 (MIDI 84) for three seconds, then release. Change character and
repeat. Higher and lower keys transpose the performance. If the page asks
you to release keys, lift them before trying the new character.

- **Bright** gives a clipped, high reply. Play short, widely spaced
  notes, then press them closer together to agitate it.
- **Low** bends down into a lower register. Let a key ring long
  enough to hear the gaps between its swells.
- **Bramble**, the next in the list, is a small animal that lives under the
  keys. Tap a key and it chirps. Play fast and it takes fright.

Bramble also has a [policy of its own](../crates/ps3300-core/src/characters/bramble.policy.json)
for `run_policy`. There a held key settles it into a purr within about five
seconds, high keys make it small and low keys make it large. Picking Bramble
as Chirp's character on Stage does not do that part.

**Speed** gives each character its own cue. Compare
[Bright’s short tap](../crates/ps3300-app/tests/snapshots/play_chirp_bright_speed_min.png)
with the sustained note below. Let Low finish the pause.
Pressing a fresh key restarts the phrase. **Chord size** has a different
prompt because the number of keys down steers the next syllable.

![Low waiting for a held C6 with the mic closed](../crates/ps3300-app/tests/snapshots/play_chirp_low_speed_min.png)

Your key supplies the note on LEFT. The factory policy mirrors the key
to CENTER and releases its copy on key-up. LEFT changes register, coarse tuning, waveform,
filter, modulation and level. Both designs use original 10 ms control
sequences. There is no recording of a character speaking. Enabling the mic
also lets your voice steer the regular Chirp whistles between key presses.

![Choosing a character in the small Stage window](../crates/ps3300-app/tests/snapshots/workstation_min_window_stage_chirp_character_open.png)

## Let a character say a sentence

Bright and Low can also say a saved sentence, such as
**Black cat**. While `run_policy` plays one, send `update_policy` with the
run's `job_id` and `"phrase": {"character": "Bright", "amount": 0.5}`.
Move `amount` while it sounds: 0 is the plain voice and 1 is as far as the
character goes.

- **Bright** steps from note to note, a minor third apart, and rings
  with a second note above the first. Add `"pitch": 0` and it stays on the
  note of the key, but some words get unclear.
- **Low** has a wide melody that slides up into each voiced sound.
  Its color never stands still, and every press is a little different.

The consonants and the way the mouth moves stay as they were, so the words
stay clear. This is for sentences and other voiced sounds.

## Play the spaces between chirps

Choose **Bright** in **Stage → Chirp**. Leave **Sloppy** off and
**Push** alone for the first pass. Choose **Gesture →
Chord size** before playing.

![Bright with the mic closed and a dark C6 label for the first key](../crates/ps3300-app/tests/snapshots/play_chord_size_idle_min.png)

Try this on the instrument with the main Stage face
showing. The **dark label** marks your next move. Orange means a key
is already down. Read the line under the notes to see whether to add
or lift the marked key. Take your time. The seconds are suggested
holds and the guide waits for your hands. It plays nothing on its own.

1. Hold C6 for two seconds. Keep it down through the next two steps.
2. Add A5 for one second, then add F5. Hold all three for two seconds.
   Listen for shorter gaps. The lower notes also sound. They steer the
   next syllables without sending the character back to the start.
3. Lift F5, wait one second and lift A5. Give C6 two more seconds.
   Watch **Held keys** drop to one before **Energy** settles.
4. Lift C6. Repeat with **Low**. Listen for the length of
   the swells as well as how often they start.

**Why does the label move when I come back to A5 and C6?** The first
time, F5 is the key to add. After you hold all three and lift F5,
the label moves to A5. Lift it and keep C6 ringing. These test windows
show the same pair of held notes at those two moments.

![Low on the way in, with F5 marked on an unplayed white key](../crates/ps3300-app/tests/snapshots/play_chord_add_min.png)

![Low on the way out, with A5 marked on an orange held key](../crates/ps3300-app/tests/snapshots/play_chord_lift_min.png)

Play a different chord and Stage gives general advice about your
highest key. To start the exercise over, lift everything, wait for
**Held keys** to reach zero, then hold C6 again. The screen keyboard
follows one pointer. Use the physical keys to hold the chord.

**Play the same pitch twice.** In multi-channel Chirp,
keep the pointer off the keys and play C6 twice on the instrument.
Let the key come all the way up between presses. Watch **Phrase**
advance on the second strike, even if **Held keys** never flashed
zero. Now hold C6 and play A5 twice below it. On **Chord size** the
phrase continues. On **Speed** each separate strike can start it over.
Try the contrast with both characters.

If the screen still holds C6, lifting the physical key alone leaves
it held. For a clean restart, release both. Stage can catch one repeat
between controller readings while the new press is still down. A tap
that ends entirely between readings is over and will not play late.

Watch **Phrase** and **syllable** under the trace while
you hold C6. The first number counts starts in this run. The second
shows progress inside a phrase. The window waits for a report that
matches the character and held keys. Allow a moment after a change,
especially if you strike the same note twice quickly. Use your ears
for timing.

To start a fresh phrase without a gap, press D6 **above** C6. The cue
follows your highest note. Try the same melody on **Speed** to start
a fresh phrase with each new press. An [assistant can follow the
phrase count](#ask-an-assistant-what-is-playing) as you play.
[Record both characters](recording-guide.md#keep-two-character-takes)
and open [COMPARE TAKES](recording-guide.md#compare-the-keyboard-takes-privately)
in the Stage recorder. Listen to how the gaps change on the chord and
how long each character takes to settle back on C6.

**Compare the gestures on one character.** Record
Bright once with **Speed**. After Stop open **COMPARE TAKES**,
label the first recording **Bright** and **Speed**, then press
**Done**. Switch to **Chord size** and play the same keys. Label the
new take **Bright** and **Chord size**. These choices appear in
your private player. Keep the character the same so you can hear what
changing the gesture does to the reply.

In an offline comparison
the time between syllable starts usually shrank more for Bright.
Low sometimes sustained its syllables instead of adding more.
Those measurements describe the controls. Listening on the instrument
is still open.

### Switch gestures while a chord is held

To hear the effect of the gesture on its own, switch while holding a chord.

1. Start with **Gesture** on **Speed**. Hold F5, A5 and C6 together.
2. After two seconds, click **Gesture** once to choose **Chord size**.
   Hold the same notes for four more seconds. Listen for shorter gaps
   between chirps. The switch keeps the phrase going.
3. Lift the two lower keys together. Keep C6 down and watch **Held keys**
   fall to one while **Energy** eases down. Now release C6.
4. Return to **Speed**. Try the same move with **Low**.
   Listen for a smaller change in how often it speaks.

Expect a clearer difference over a long hold than a tap. That comes
from the control sequences and has not been checked by ear.

## Speak through the instrument

For practice material, [listen to the same words spoken and sung](player-guide.md#listening-room).
To keep your own examples, [record a short performance](recording-guide.md#save-a-performance).

Keep Call muted and monitor privately. Start **Stage → Vocoder** with
**Microphone** and **Synth audio input** set to separate inputs. Open **Set up → Voices**.
At the minimum window size use **Set up → Mode → Voices**. Choose Bright
or Low directly, or open **Cyberpunk** for the other six choices.
Each choice takes effect immediately. **Natural** returns to neutral dials
and tone. It leaves **Synth only** and **Fine articulation** on.

Before comparing voices, look at **WORDS** beside **OUTPUT**. If you see
**FALLBACK**, the system may have moved from headphones to speakers.
Pause until you recognize the output. **OPEN FAILED** names the attempted
device. Hover for details. Press **OUTPUT** to cycle local choices.
**LOCAL OFF** leaves Call alone. Keep **CALL MUTED** for a private check.

The instrument provides the sound. Software shapes it with the
speech analysis. The direct voice and consonant paths fade out over 25 ms.
The buttons keep the existing output destination. An interface that already
mixes the mic into the synth input can still pass the mic. Give the synth
an input of its own. The [instrument-only Call send](video-calls.md#send-just-the-ps-3300)
bypasses the Vocoder and is a different effect.

Try singing a steady vowel, then take over with a key. If you stop singing
and release the key, the synth should stay quiet. Keep singing through
the key release to hear your pitch come back after half a second.
Between words, the synth can hold a note it is already playing for a
second. The processed voice can go quiet before the instrument does.

| Voice | Try this | Listen for |
| --- | --- | --- |
| Bright | Say “Gate six. Stand by.” Lift the last word. | Crisp attacks and restrained pitch bends |
| Low | Draw out “follow me” and slide down slowly. | A darker vowel with a small pitch spread |
| Chrome Choir | Hold “ah” and raise Choir from 44 across 50 without holding keys. | A wide unison giving way to a fifth and octave on the sung line |
| Ghost Relay | Answer your own two short calls with one long one. | A hollow doubled tone and a shifting edge. You play both parts. |
| Black Ice | Alternate “sh” with a clipped “ee.” | Air against a narrow, brighter pitch |
| Raincoat | Speak quietly, close to the mic, then emphasize one word. | A low, close voice that preserves the rhythm of speech |
| Tunnel Control | Say four equal syllables, then stretch the last offbeat. | A low octave under a firmer, more mechanical line |
| Glass Kraken | Hum low, open into “oh,” then close your mouth slowly. | A slower, hazier change of vowel over a broad unison |

A matching live choice shows its name and a cue. Editing the dials makes
it your own. If a saved voice has the same dials its saved name can appear
on Stage. **Keep as** stores the six dials and Voice spread. Bass, treble and Character
belong to the current run. Press the original button to get those back.

## Widen a held vowel

Start **Stage → Vocoder** with Call muted. Open **Set up →
Voices → Cyberpunk → Chrome Choir**. Leave Choir at 44, release the
keys and let go of Push. Push adds its own tuning spread.
Say a short “ta,” then hold a steady “ah” for a second. Repeat with
**Voice spread** checked.

Listen for the difference at the start of the sound. With the switch
off, the three panels already have a fixed tuning spread. With it on,
the panels start together. Hold the vowel steady for 180 ms and CENTER
and RIGHT ease apart over the next 120 ms. A short syllable or a change
of key starts the wait again. Try a slide followed by one steady note.

Watch the line next to the voice meter. **Hold** shows
how much of the first 180 ms you have sustained. Try a slower vowel
if it says **Too short**. If it says **Pitch moved**, keep the note
level for a moment. Playing or releasing a key can restart the hold.
**Spread · 7.0 cents each side** means the gesture is asking each side to
move seven cents. Open **Voices** to see that request next to the
**FINE** settings.

Try ending your vowel just as you lift a key. Try again, this time
singing through the key release. The keyboard keeps priority for about
half a second. The spread can move during that time. Listen for
the sung note to return before judging its width. A pause
at handoff should bring matching CENTER and RIGHT bends back to LEFT's
last step without striking the old note again.

**NO UPDATE** means the reader is waiting for audio. Give it a
moment and check the input if the message persists. A pause in
your voice has a separate indication. Leave the level alone while
checking the input.

![The spread in cents beside the voice meter](../crates/ps3300-app/tests/snapshots/workstation_min_window_stage_voice_spread.png)

You can also ask an assistant “Watch this vowel. What kept the voices
together?” It can [read the current gesture](tools/voice-and-stage.md#follow-voice-spread)
without taking over the instrument. Try a sustained vowel for this
check. A quick syllable can pass between two reports.

End the vowel with a small pitch bend and pause. The
two sides return to the last FINE step sent for LEFT, even when the
last pitch change came too soon to send. LEFT keeps its bend.
Custom rules with independent pitch maps retain their own settings.

Read **C** and **R** as the CENTER and RIGHT FINE settings in cents
relative to LEFT. They target +7 and −7 cents on a sustained vowel.
The MIDI steps, bend limits and the analog tuning of the instrument
affect what you hear. Those numbers show settings. They cannot measure
the oscillators or show an octave or fifth introduced by another dial.

Uncheck **Voice spread** to get back the original width. Picking a live
shortcut also clears the switch. To recall it later, check the box after
choosing the sound and use **Keep as**. When you blend two voices, the
second voice's switch takes effect at 50%.

## Turn a fifth from minor to major

**False Witness** lets you change the mood of a chord without striking
the keys again. Try a sustained patch with all three panels on. For the
first pass, match their scales and tuning so the thirds land where you
expect. Leave the mic closed and Call muted.

1. Use multi-channel MIDI. Release the keys and choose
   **Stage → PATCH → Set up → False Witness**. At the smallest window
   size, choose **Mode** inside Set up first. Use the **Face** display.
   Check the three SCALE settings below the chord. With LEFT and CENTER
   at 4′ and RIGHT at 16′, the major third lands two octaves lower
   than you might expect. Keep that split for a bass answer, or match
   the three switches to keep the thirds close.
2. Hold C4 and G4 on the synth. LEFT keeps the fifth. CENTER adds
   E-flat (shown as D#4). RIGHT holds E4 with its volume down.
3. Hold the **HOLD + SLIDE** strip and slide right. The third changes from
   minor to major. Pause halfway to hear the two thirds rub together. Let go
   of the strip to go back to minor. With the strip focused, hold Space for
   the full change.
4. Add your own E-flat or E. Both generated notes release. Lift that
   finger and the pair returns while you hold the fifth. Try a different
   pair of keys seven semitones apart.

The key names show MIDI notes. The three bars show mixer settings.
Listen for how long your patch
sustains, especially if the major third fades away before you reach it.
The gesture holds both notes through the fade, so a short envelope
can finish while the volume is down. The instrument keeps your patch
and tuning. The gesture takes over the CENTER and RIGHT channel levels
for the performance. A level you set by hand limits that side. After
switching a channel off, release all keys before playing again.

Release the keys, then press **PATCH** to stop. Stage requests the
previous mixer settings for controls you left untouched. If you see
**CHECK PATCH**, check fine values before saving.
**Leave Stage** keeps the mode running. After a disconnect or PANIC,
choose the gesture again. It is temporary. Return to PATCH to save a scene.

## Ask an assistant what is playing

Keep a Bright chord down in Stage and ask
your assistant “What is steering this phrase? Just watch.” Switch
**Gesture** while holding the chord. Ask “Did I start a new phrase,
or did the same one change pace?”

The assistant can [read the running job](tools/voice-and-stage.md#follow-a-character-while-someone-plays)
without taking control. The phrase count should stay steady while
the energy changes. Release the chord and the character stays named
with no key playing. Press **Patch** and the live reading goes away.

## Ask an assistant what would change

Ask “What would I lose if I picked Chrome Choir
again? Leave everything as it is.” The assistant can call
`get_settings` with `{"preview_voice":"Chrome Choir"}` while you play.
This is a silent comparison. It works with Call off and before you
open the microphone. To browse first, call `get_settings` with no
arguments and read `stage_vocoder.voices`.

For a silent routing check ask “Which output is getting the Vocoder
right now, and is Call muted? Leave everything as it is.” Read
`stage_vocoder.monitor` and `call_output_now.private` from the same
`get_settings` response. The monitor reports the last request checked,
the target selected by the system and the device with a recent callback.
Only a listening check tells you what came through.

Try it in **Stage → Vocoder → Set up → Voices → Cyberpunk**. Choose
**Chrome Choir**, then check **Voice spread**. The name still reads
Chrome Choir. The comparison shows the switch would turn off if you
pressed the shortcut again. Leave it on to keep the widening gesture.

- `label` and `label_source` explain which name the Stage controls use.
  Factory dials and saved voices take precedence. `exact_shortcut`
  requires the dials, spread switch, absence of a recording, tone,
  Synth only and Fine articulation to agree.
- `preview.cue` suggests what to play or say. `preview.changes`
  shows only the differences, each with `from` and `to`. If Choir
  is at 53, picking Chrome Choir would bring it back to 44. An empty
  object means the controls already match.
- A stopped Vocoder has no live blend or articulation. Tone is
  inactive unless Synth only and Fine articulation are on. These
  controls show `from: null` when unavailable. For `recording_pct`,
  null means no recording is attached. Zero leaves one attached.
- The preview always uses the menu shortcut. `saved_name_collision`
  points out a kept voice with the same name. The preview leaves it
  alone. Select the shortcut in the window to apply its entire sound.

This reports Stage settings and current effect controls. A policy that an
assistant runs can use other dials. For the signal reaching a call,
inspect `call_output_now` separately and check the receiving app.

## Reproduce a setting

The six numbers follow the order **Words, Size, Machine, Choir, Breath,
Strange**. The last column gives **Bass dB, Treble dB, Character**.

| Choice | Six Stage dials | Tone |
| --- | --- | --- |
| Bright | 100, 28, 48, 0, 0, 0 | −3, +3, 38 |
| Low | 100, −46, 0, 18, 0, 12 | +3, −1, 32 |
| Chrome Choir | 100, −15, 28, 44, 0, 0 | 0, +2, 37 |
| Ghost Relay | 98, −18, 34, 38, 0, 12 | −1, +2, 45 |
| Black Ice | 90, 25, 12, 8, 67, 16 | −3, +2, 52 |
| Raincoat | 100, −25, 18, 8, 27, 12 | +2, +1, 22 |
| Tunnel Control | 100, −35, 54, 12, 8, 16 | −1, +3, 48 |
| Glass Kraken | 78, −42, 32, 44, 27, 22 | +2, 0, 56 |

For a connected assistant, `set_settings` with
`{"stage_character":"Low"}` selects the character for Chirp.
`get_settings` reports the effective selection in
`stage_character_now.plays`.

For Vocoder, the menu names are live shortcuts. To set just the six
Chrome Choir dials with MCP, use the following `set_settings` arguments.
This changes settings and can change a running Vocoder. It leaves tone,
mic blend, articulation, routing and the saved voice list alone.

```json
{"voice":{"start_from":"clear","words":100,"size":-15,"machine":28,"choir":44,"breath":0,"strange":0}}
```

To try the gesture on the current dials use `set_settings` with
`{"voice":{"voice_spread":true}}`. Use `false` to return to fixed width.
To inspect the result without playing, use `run_policy` with
`{"factory":"vocoder","dry_run":true}` and look for
`plan.vocoder_voice.voice_spread` when the switch is on.

## Next performance ideas

The first two ideas from the design pass are now available as
[Voice spread](#widen-a-held-vowel) and
[False Witness](#turn-a-fifth-from-minor-to-major). Twin Moon and Gridfall
have silent comparisons in My synth. Find a Sound offers Pressure Lock for
release shapes and saved resonator measurements, and Vowel Sieve for
tracing the three amplitude pulses. The remaining performances are proposals.
Their timing values are starting points to test.

| Order | Instrument idea | Gesture and first test |
| --- | --- | --- |
| 3 | **Ghost Relay · Answer** | After a burst and 90 ms of quiet, let a second panel answer a fifth up. Cancel at the next syllable. Run fast speech, a sustained hiss and PANIC in the gap. Only a deliberate gap gets a reply. |
| 4 | **Beatmouth** | Map short low bursts, sharp middle transients and sustained hiss to kick, clap and hat. Try eight alternating soft and strong hits. Count missed and double hits before adding tempo sync. |
| 5 | **Black Ice · Fracture** | Turn a short whispered “t” into a metallic pulse. Learn the room floor first. Silence, sustained hiss and speaker bleed must leave it closed. |
| 6 | **Neon Pickpocket** | [Use Chord size](#play-the-spaces-between-chirps) to steer a phrase from one to three keys. The Bright character gave the clearest contrast in the offline comparison. Alternating offbeats still need a rhythm source. |
| 7 | **Twin Moon Sonar** | [Compare pitches in My synth](find-a-sound.md#twin-moon-sonar) for overlapping 1, 2 and 3 Hz differences. On one instrument F4 and B3 came closest. Listening with the panels together remains open. |
| 8 | **Pressure Lock** | [Compare Tight, Vault and Reverse](find-a-sound.md#pressure-lock) on the three RELEASE dials. [Inspect Resonator 2](find-a-sound.md#which-harmonic-stands-out) separately for emphasis or attenuation on a held note. A metallic tail after one short low chord still needs a listening check. |
| 9 | **Vowel Sieve** | [Compare three pulse rates](find-a-sound.md#vowel-sieve) and find out what else moves with each MG1. The guide is silent. The illusion of grains on a sustained vowel still needs a listening check. |
| 10 | **Gridfall** | [Compare three voicings of a fifth](find-a-sound.md#gridfall) using the measured keys. Let the bass drop out first and the high layer die away last. That release order and a clean restrike still need a listening test. |

For any gesture that can add notes, bind the gesture to the current
performance and route. Cancel pending events on stop, takeover, disconnect
or PANIC. First prove that no late note starts on the fake instrument.
Then try it on the PS-3300 in a private, restorable session. Require three
repeatable performances and an independent listening comparison before
claiming a gain in clarity.
