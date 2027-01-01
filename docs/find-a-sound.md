# Find a Sound

**The guide runs from here to [First review](#first-review).** After that the page is mostly lab notes, with the build numbers they were taken on. Four guides stand among them: [Hear a changing sound on three panels](#hear-a-changing-sound-on-three-panels), [My measurements](#my-measurements), [Comparing a paired survey with the standard sound](#comparing-a-paired-survey-with-the-standard-sound) and [Analog speech](#hear-the-instrument-alone-with-analog-speech).

## One dial at full resolution

Connect the PS-3300 and open **Find a Sound → One dial → 10-bit**. The
choice appears once the window has an instrument image. Choose a panel
or unprotect more than one. Choose Attack, Decay, Sustain, Release,
Resonator 1, 2 or 3, Intensity or Mixer level. Each available panel has
its own starting value. Use the slider to explore, **Less** or **More**
for 64 steps, and **-1** or **+1** for the smallest change.

Release all keys, choose **Try exact edit** and wait for the instrument
to confirm the complete edit buffer before playing. **Return to original**
checks the current sound again before sending anything. **Keep edit**
leaves the result in the edit buffer. Neither writes a stored program.
Ordinary undo and saved panel presets still have MIDI resolution.

### If PANIC interrupts a trial

An edit already sent can stay on the instrument. After **Try exact edit**
or **Try Linger**, Find keeps the starting values on screen if the trial
is interrupted after submission. **PANIC** never starts a return.

1. Release all keys. Check the connection and the starting values.
2. Choose **Check and return** if offered. Find checks the entire edit
   buffer again, including the low bits on protected panels. A second
   PANIC cancels a pending check. Wait for confirmation of the return.
3. If the connection or sound changed, copy the starting values before
   choosing **Dismiss**. Dismiss drops the comparison without sending
   anything. The starting values are held only for this trial.

### Exact edits on the instrument

[Hear the three Resonator 1 takes](audio/README.md#2-move-one-resonator).

Measured on LEFT alone, MIDI 60, 620 ms. The connected window confirmed these full
image round trips. The CC arrays returned to their respective baselines.

| Control | Before | Trial | Return |
| --- | ---: | ---: | ---: |
| Attack | 0 | 465 | 0 |
| Resonator 1 | 540 | 221 | 540 |
| Channel 1 level | 516 | 279 | 516 |
| Channel 1 level | 516 | 452 | 516 |

Stage was used between the Attack and resonator checks. The resonator
read 539 before Stage and 540 afterward at the same CC, so the second
comparison used the new starting image. At 279 the measurement tool
declined the take because the signal was only 28 dB above the noise.
At 452 it reported -44.5 dBFS versus -42.1 dBFS at 516.

The pitch check flagged wrong_note across the takes. No stable pitch
or attack calibration is inferred. In the 0.50 to 0.90 s interval of
the recorded WAVs, a Hann-windowed power spectrum at 48 kHz had a
centroid of 514 Hz before, 418 Hz with Resonator 1 lowered, and 515 Hz
after return. These are individual observations on one sound.

The [Metal voicing experiment](performance-research.md) uses the existing
key survey independently of these edit trials.

## Play with the panel in view

Choose **Find a Sound** in the toolbar, with or without a synth. It stands there at every window width.
The controls open beside the instrument. At narrow widths, hover over a dial to read its name.
Choose **Linger** and **Show three ideas** to compare longer releases. The orange rings show
which controls would move. Protected panels stay unchanged. To hear the difference on your
keyboard, start at low monitor volume and release all keys.
With a current hardware image, **Added steps** adjusts Release in single steps out
of 1023. Each unlocked panel starts from its own value and stops at 1023.
Choose **Try Linger** and wait for **Verified on the PS-3300**.
Play a note, lift your finger and listen to its tail. Release the keys before choosing
**Return to original** or **Keep edit**. Keeping an edit does not write a hardware program.

Use **Return to original** for the exact return while Linger is active. Ordinary
undo and saved panel presets use MIDI resolution. Each direction checks the current
edit buffer before sending and reads it back after sending. Both checks compare
the full program image, including the fine values on protected panels. A connection
change, PANIC or a new edit can interrupt the comparison. Follow the
[recovery steps](#if-panic-interrupts-a-trial) before continuing.

Some hardware settings fall between MIDI steps. If a proposed edit would round one, leave
it alone or review a different dial when offered. The alternative changes the goal and
requires a new review. Automatic comparisons also temporarily lower mixer levels. When a
level cannot be restored exactly, the listening buttons stay disabled. A keyboard trial
can still be available because it leaves the mixer untouched.

### Vowel Sieve

Open **Find a Sound → Describe → Vowel Sieve**
or type its name. Imagine a held vowel broken up by three different
rhythms. The guide shows how close the current patch comes. You can
inspect all three panels without changing any dials, playing a note
or clearing Protect. **The panel itself stays live.**

1. Start with **Pulse rates**. The marks under the keyboard show
   how many pulses you would like in one second. Read **MG1 Hz**
   for the current dial estimate, **GOAL** for the idea and **CC
   STEP · Hz** for the nearest MIDI value and its predicted rate.
   The cyan rings locate MG1 FREQUENCY on the panels.
2. If a panel is missing a pulse, choose **Signal paths**. The
   rings move to the waveform selector, AMP MOD switch and depth
   knob. A regular wave, switch on and depth above zero count as
   set to pulse. A tiny depth may be inaudible. PINK and WHITE use
   noise. A muted mixer channel can hide a working pulse.
3. Check **MG1 ALSO** before moving a dial. Changing MG1 can change
   vibrato or filter motion as well as the rhythm. **MG2 RESO**
   shows the separate resonator sweep switch. Check physical cords
   by hand. **Check CV** means a listed cord could change rate or
   depth, even if the app only knows the planned connection.
4. Choose **Examples** to compare your settings with one factory sound
   that has a pulse.
   Read **Yours** beside **Factory** on the same panel. The rings show
   where to look on your instrument. The drawing under the keys shows
   two cycles of the factory sound's MG1 shape. Its width carries no timing
   information. Switching tabs leaves your patch and undo history alone.

| Panel | Goal | MG1 frequency CC value | Estimated rate |
| --- | ---: | ---: | ---: |
| LEFT | 7 Hz | 57 | 7.02 Hz |
| CENTER | 10 Hz | 61 | 9.66 Hz |
| RIGHT | 13 Hz | 65 | 13.29 Hz |

**10-bit** uses a matching instrument image. **Editor CC only**
uses the coarser controls, where a small depth may round to zero.
**Below curve** means the dial lies below the measured range. Rates
use a [shared model from LEFT](../reference/measured-response.md#modulation-cal_mgpy-cal_sinepy).
The marks illustrate the goal. They cannot tell you the actual
pulse timing, phase or sound on your instrument.

**Examples** uses the built-in starting settings, even if you have
saved a different sound under the same name. The gesture does not play.

| Factory start | Look here | MG1 step | Estimated rate | What moves |
| --- | --- | ---: | ---: | --- |
| Trance Sixteenth Gate Pad | CENTER | 60 | 8.91 Hz | The rectangle chops the level. AMP MOD starts at 100%. |

The pad starts with the same MG1 setting on all three panels.
Only CENTER has AMP MOD on. The original
[preset notes](../crates/ps3300-core/src/genre/trance_sixteenth_gate_pad.json)
report 9.22 to 9.23 Hz on CENTER. When all three gates were tried
together, their timing drifted apart. A shared dial position cannot
synchronize these three analog oscillators. The pad's CENTER mixer
level is 0.48 (MIDI value 61). This is a different control from
the MG1 frequency step of 60.

### Pressure Lock

Open **Find a Sound → Describe → Pressure Lock** or type the name.
Imagine lifting your hand from a low chord. Which layer should disappear
first? The orange rings show the RELEASE knobs that would move.

1. Compare **Current**, **Tight**, **Vault** and **Reverse** in silence.
   Tight gives a short staggered finish. With all panels available,
   Vault fades LEFT first and leaves RIGHT ringing. Reverse swaps the
   roles of LEFT and RIGHT. CENTER stays in the middle.
2. Check **Protect**. A protected panel keeps its own release. To see
   the whole effect choose **Allow all three panels for review**. This
   clears all three Protect boxes, including for the draft. Recheck
   them before continuing.
3. Compare **NOW** and **DRAFT**. A value marked CC is the editor's
   MIDI step. The other values use the full range from 0 to 1023.
   The bars estimate the time after note-off for the sound to fall by
   40 dB. A bar uses the same time scale as the other bars in the view.
   **Outside curve** means the measured range ends before that setting.
4. **Open 10-bit draft** takes the unprotected values to
   [One dial](#one-dial-at-full-resolution) without sending them.
   The editor needs a matching instrument image and an idle session.
   **Try exact edit** is a separate action. Wait for verification.
   **Return to original** checks the whole edit buffer. If another
   player takes over, check the new sound before making more edits.

All three estimates use the same PWM measurements. A patch may ring
longer, and a muted layer cannot be heard. The draft changes release
only. It adds no retriggers or mixer changes.

#### Which harmonic stands out?

Open **Resonator 2** beside **Release**. Cyan
rings locate the three dials. The comparison reads your saved
[paired survey](#repeating-the-measurements) in silence. You can
leave **Protect** on. Switch back to **Release** to continue with
the same shape. No survey setting goes into the draft.

- **Split** shows LEFT at 58, CENTER at 76 and RIGHT at 94, out of
  127. Choose **Low**, **Mid** or **High** to see the same dial
  position across the three panels.
- **A** and **B** show independent takes. Read the frequency in Hz
  followed by the change in dB against that harmonic with resonators
  off. H5 means five times the measured pitch. Negative dB means
  the harmonic got quieter, even if it stood out most in that band.
- Each panel shows the survey key, SCALE and resonator intensity
  (**INT**). Older reports show **INT unknown**. A pair of values
  follows A then B. A question mark means the log could not establish
  that value. Check both rows of numbers when the harmonic or INT
  changes, the gains have opposite signs or they differ by over 1 dB.

The survey held one note at a time with Resonators 1 and 3 at 127.
It sampled harmonics near each predicted band. Changing the setting
can change which harmonic wins. These readings cannot predict a
chord, a ringing tail or the balance of the current patch.

**Reload survey** rereads the report and clears **Use my synth**.
If the report fails validation, the old numbers disappear. Check
the source files before trying again.

### Linger on the instrument

[Hear the release, longer fade and return](audio/README.md#1-how-long-does-a-note-last).

The app read LEFT Release at 717/1023 after reconnect. The panel
and mixer CC arrays matched the prior Slow Beating Drone session, though the
instrument reported Init Program. CENTER and RIGHT were protected. Each trial
used the window's **Try Linger** and **Return to original**, with the connected
workstation measuring LEFT alone, MIDI 60 held for 620 ms. Each edit and return
matched the full expected edit buffer on readback.

| LEFT Release | CC 48 | Measured decay by 40 dB |
| --- | --- | --- |
| Original 717 | 89 | 1.21 s |
| Gentle fade 870 | 108 | Threshold not reached in the 5 s gap |
| Restored 717 | 89 | 1.19 s |

All three held levels were -28.3 dBFS. In the 100 ms starting 5.5 s into each
recording, RMS levels were -83.1, -45.9 and -82.9 dBFS respectively. Only LEFT
CC 48 changed in the CC arrays. All CCs matched on return.

A separate one-step trial read 718 with the entire CC array unchanged.
Three releases measured 1.19, 1.21 and 1.21 s at 718 and 1.21, 1.21 and
1.20 s after restoring 717. This verifies resolution on the wire. These
measurements do not establish an audible difference for one step.

### A refused edit, and the spacing of notes

With the PS-3300 FS in multi-channel mode, LEFT Release was 480/1023.
The review refused to round it and offered LEFT Cutoff instead. Automatic playback
was unavailable because reducing LEFT's mixer level would also lose a fine setting.
**Try on my keys** changed only LEFT CC 39 from 82 to 58. With the edit active,
a 620 ms MIDI 60 note measured -47.2 dBFS. After **Return to original**, the
same test measured -43.3 dBFS. Pulling the edit buffer reported zero changed
controls and the panel and mixer CC arrays matched the starting arrays. This
checks the cutoff trial. The proposed release variation was never played.

A separate 24 s trajectory scheduled four 600 ms notes on LEFT, six seconds
apart, without control changes. The worker log contained four accepted starts
and four releases. Intervals between starts were 5999.997, 6000.001 and
6000.006 ms. The synth-only recording from microAUDIO 722 at 192 kHz gave
6005, 6000 and 6000 ms between attacks using `scripts/measure/probes/p1a_analyze.py`
with its 5 ms bins. The playback skip counter stayed at zero. This short
check measures spacing. It cannot establish absolute latency or rule out
intermittent skips. The recording and send log stay local.

Repeating for 48 s while the workspace tests ran gave eight accepted
note starts and eight releases. Send intervals ranged from 5999.989 to
6000.008 ms. All seven audio intervals measured 6000 ms at the same
5 ms resolution. The worker reported zero skipped playback ticks and
the synth input reported zero dropped frames.

## Start here

Choose **Start here** in the toolbar or **Macros → Start here** at any time, with or
without a synth. The physical panel stays visible behind the guide. Opening a
workflow does not play notes. Start at low monitor volume.

| I want to… | Start with | What happens next |
| --- | --- | --- |
| Describe an idea or use a recording | Create | Pick a description, WAV or assistant brief. Review before applying. |
| Move a sound while I play | Play | [Teach a dial](#teach-a-dial), choose a gesture or build layers. Supply your own keys during movement. Test key plays a note. |
| Use my voice | Transform | Pick a Stage effect or open the private call check. Verify the output and meeting input separately. |
| Find something unexpected | Discover | Rate measured takes, browse the map or review a new measurement. Ratings stay local. |
| Understand my PS-3300 | Learn | Inspect a paired survey, pitch history, warm-up drift or panel timing. Running a measurement is a separate step. |

Starting a guided Find task keeps the first unprotected panel and protects the others. If all were protected, all stay protected. Check the Protect boxes before applying anything. Returning directly
through Find a Sound resumes the current view. Finish any active edit with
**Keep edit** or **Return to original** before switching workflows.

### Prepare four sounds for XY Morph

Choose **My synth → Set up XY** to arrange the corners in silence.
With no pins yet, choose **Open Sound idea**, select **Glass into velvet**
and click **Pin idea**. Pin another sound, then choose **Pins to XY**.
Use **Explore XY** to inspect a blend and **Back to layout** to return.

**Back to My synth** returns to the measurement you were viewing.
If you opened the layout from Sound idea, use **Back to ideas** instead.
Use **Undo staging** before leaving if you want to remove the corners
you just added. Moving the pad in **XY Morph** changes the live sound.
[See how pins and corners work](sound-lab.md#turn-pinned-ideas-into-an-xy-performance).

## Compare three ideas before choosing

During silent review, open **Compare three ideas**. Each allowed panel
has a table showing the starting controls and all three variations. Only
settings that differ between ideas appear. Select a column heading to
change the whole selection across panels. The orange numbers show the
current choice. **Exact changes** compares that choice to your original
patch and includes settings shared by all three variations.

Try **Bloom** and compare attack, decay and release. Choose **Afterglow**
for a longer pluck or **Dewdrop** for a shorter one. For a WAV the table
compares the three steady tones. The separate motion comparison uses
the time-varying fit.

### Compare on your own keys

Choose **Bloom → Show three ideas → Blossom**. Release the keys and
choose **Try on my keys**. When Blossom says **sent**, play a short
phrase. Lift your fingers, choose **Try Afterglow** and play the same
phrase. Try **Dewdrop** next. The orange name marks your current choice.
The buttons stay in place while you play. A press during a held note
does nothing. Press again after release.

Every idea starts from the same original sound. Switching sends only
the controls that need to change and plays no notes. **Sent** means
the MIDI worker has sent the changes. Listen on the synth to judge them.
If a choice would round a fine setting, the panel names the dial and
disables that choice.

Use **Return to original** once to go all the way back or **Keep edit**
to leave the last choice in the editor. If you kept Afterglow, look for
**Afterglow in editor**. One **Undo** brings back the starting sound
and changes the message to **Original in editor**. **Redo** restores
Afterglow. A different edit or a reconnect clears this reminder.
Use **Save** to keep a local preset. None of these steps writes a program.
This comparison works for ordinary MIDI edits, including the steady
tone of a WAV. Exact Linger, 10-bit edits and motion keep their own
trial controls.

### When Try on my keys is unavailable

Find a Sound checks the proposed changes against the MIDI worker’s copy
of the edit buffer. Review and local saving work without this copy.
An ordinary edit can round a dial set between MIDI steps. Look for the
panel, dial, CC and value out of 1023 in orange.

If Bloom stops at LEFT Attack, choose **Edit LEFT Attack in 10-bit**.
This leaves the Bloom comparison and opens the single dial at its actual
starting value. CENTER and RIGHT stay protected. The shortcut also works
for Decay, Sustain, Release, the three resonators and their intensity.

Press **+1** to see a single step in the editor and under the panel.
For a larger change, try **More**. Nothing goes to the synth until
you choose **Try exact edit**. Wait for verification, play a key, then
choose **Return to original** to restore the fine value.

To keep exploring the full idea, choose **Protect** for that panel when
enough other layers remain, then review again. The remaining panels can
take on different roles. You can also choose another control.

The app checks again when you apply. A protected panel stays untouched by
the edit. A saved local preset contains all panels at MIDI resolution, so
recalling it later can round fine values even on a protected panel.

## Shape a vowel with Choir

Under **Create → Describe**, choose **Choir** and **Show three ideas**.
Round starts with Oo, Open with Ah and Bright with Ee. With one allowed
panel, hold a key for a steady vowel. Allow all three for a changing
vowel. Read the panel order in the review, then compare **Original**
and **Hear idea** at low monitor volume. Those buttons play a test note.

The resonator settings come from the measured dial curves. Different
attack and sustain settings bring each layer forward as you hold a key.
The effect depends on the harmonics already present. Choir preserves
the oscillator settings, pitch and mixer. It needs no microphone.

## Teach a dial

Choose **Start here → Play → Teach a dial**. Start with **LEFT** and
**Cutoff** on a sound where you can hear LEFT. Look for the cyan ring
on the panel. Moving cutoff higher lets more high frequencies through.
For a change in vowel color, try one of the three resonators on any panel.
You may hear little change with low resonance intensity.

Choose **Mark A**. The number shows the current dial in MIDI steps
from 0 to 127. Pick one way to set the other end.

| If you want to… | Do this | Where the movement starts and ends |
| --- | --- | --- |
| Draw the change silently | Leave the knob alone. Choose **Sketch B** and drag the slider. | A. The curve visits B and comes back to A. |
| Show it by ear | Turn just the selected knob on the synth or on screen. Check that the number changes, then choose **Mark B**. | B. The curve visits A and comes back to the position you just played. |

Turning a real or on-screen knob edits your sound immediately. **Reset
marks** forgets the pair and leaves that edit in place. Switching controls,
changing the connection, loading another sound or pressing **PANIC** can
also clear the marks.

Once the two positions differ, choose how the same dial on each of the
other panels should move. **Stay** leaves it alone. **Follow** moves it
by the same number of steps from its own starting point. **Opposite**
moves it by that many steps in the other direction.

For example, mark **RIGHT Resonator 3** at 70, turn it down to 46 and
mark B. The first move goes back up 24 steps. With LEFT at 36, choose
**Follow** to visit 60. With CENTER at 99, choose **Opposite** to visit
75. All three come back to their own starts.

Labels that say **off** and **level 0**, in the color of their panel, flag
a closed mixer channel. The dial can still move. To hear that panel, check the channel switch and
volume before marking A. A movement leaves the mixer alone.

If a dial would run past 0 or 127, Play and Save wait. For a sketch,
**Fit to … steps** offers the longest distance all the moving dials can
travel in the chosen directions. Check the proposed B, then click to
shorten the whole sketch silently. If a panel has no room at all,
choose **Stay** or change direction. For positions taught by hand,
choose **Stay** or mark a shorter range yourself.

The graph and marked knobs use cyan for the start and orange for the other end.
Choose one to three **Trips**. **Total seconds** covers all the trips
together, from 3 to 30 seconds. Adjusting the plan sends nothing.

For **Play movement**, connect in multi-channel mode with Speaker saver on,
a current edit buffer and a quiet, live synth input. Release the keys,
click **Play movement**, then play your own keys. The app supplies no notes.
If the chosen dial has a fine value between MIDI steps in the current
image, choose a different dial. For a fine setting on another panel,
choose **Stay** there. A refused start needs a fresh click.
**PANIC** can leave dials partway through a move. Check their live values
before starting again.

Leave the page open during the gesture. When it ends, **Timing details**
separates MIDI worker timing, port delivery and lost audio input frames.
**App controls match** compares the starting and ending control values
in the editor. **Port trips** counts how often the MIDI port accepted
the far endpoint followed by the return home for each moving dial.
Neither check reads the edit buffer back from the instrument.

Try a longer sweep or a second trip. Changing the plan hides the
previous result. **Use last move** brings back the previous endpoint,
timing and panel choices for these marks. It sends nothing. Choose
**Play movement** again when you want to hear it.

If a MIDI tick was skipped, the latest available trace
shows how many ticks had already passed before the wait, how long the
wait took and the time between its return and the worker tick. A
[late wake](performance-research.md#recovery-after-a-slow-read)
alone cannot establish that a note was missed. Listen to the return
before judging the effect.

**Save movement** saves the full starting patch and movement locally at MIDI resolution,
including when you sketched offline. It writes no instrument program.
[Recalling a saved copy](#recall-a-starting-patch-or-play-its-movement)
replaces the whole patch and can round fine settings. Choose **Patch only**
to recall the starting settings without the movement.

## Inspect a movement before playing

In **Play**, drag across the motion graph or use **Next point** and
**Previous point** to step through each cycle silently. The center line
represents the starting value. Read the starting and selected values
under each panel in MIDI steps (0-127). Arc shows level, sustain and
release together. The graph traces level for Arc and sustain for Breath.
A mixer warning means the panel starts switched off or at zero volume.
The preview leaves those settings alone. These are planned control
values, not measurements of loudness. **Play movement** always starts at
the beginning, even after you inspect a later point.

Choose **Save movement** to keep the entire movement with its starting
patch. Use your own name or accept a suggestion such as **Arc L-R 8s**.
Saving a second version adds a number. You can inspect and save even if
the atlas or local ratings cannot be read. Play then uses fixed timing.
Choose **Refresh takes** after the data is available again.

Saving runs in the background and leaves your current edit alone. Selecting
a motion preset by name loads the full patch and starts its movement. Test notes
stay out of the preset. Fine settings may round on recall.

## Recall a starting patch or play its movement

Open **Presets**. For a moving preset, the main button starts the gesture
and shows its duration. **Controls only** means you supply the keys.
**Note events** means the gesture includes scheduled note commands.
Choose **Patch only** beside the name to load the starting settings
without starting that gesture. Both choices change the current patch.

An assistant can inspect the same information with `list_presets`.
The optional `motion` object reports `duration_ms` and `note_events`.
The count includes hold and release groups on both tracks. One chord
counts as one event. Use `load_preset` for the starting patch or
`play_factory_gesture` for the whole movement, including local presets.

## Keep an idea without changing the instrument

During review, select a variation and choose **Save local copy**. Give
it a name or leave the field empty for a name such as **Bloom Blossom**.
Look under **Find a Sound** in the preset picker. Repeating a name adds a
number. The original preset stays in place. You can save several variations
without applying them, even with the synth disconnected.

The copy stores the entire static patch, including unchanged panels, the
mixer and virtual cable assignments. Protected panels stay unchanged in
the draft. Recalling the preset later loads the whole patch. As with other
panel presets, fine settings can round to MIDI values. For a WAV, **Save local copy**
keeps the selected steady tone. The recording, its path, test notes, motion and
hardware slot assignment stay out of the copy. Saving leaves the current
review and undo history intact. Choose **Try on my keys** separately to
apply the idea, or **Return to original** after a live edit.

## Play a recording from the keys

Give the app a tap, a call or a machine, and play it on the PS-3300. The
synth makes every sound. The recording is never played, and it is not
needed once the app has listened to it.

1. Open **Create → Match a recording** and choose a WAV.
2. Choose **Play it from the keys**. Keep the name or type another.
3. Press **Start**. The page says **Listening to it** for some seconds.
   **Cancel**, leave the page or go to Stage, and nothing is kept.
4. Look at the answer. There are up to three ways to play the sound: its
   strongest pitches, air and noise, or one singing voice. The nearest to
   the recording is first. Each has the name it is kept under and the key
   that plays it as recorded.
5. Press **Play it** on one. **Play from the keys**, under Transform, opens
   with this one chosen, the dials at rest and no movement on it. No key
   plays it yet.
6. Press **Hear it** there, then play the keys. If a kept sound is
   already playing from the keys, **Play it** puts this one in its place
   at once.

Find it again any day in **Start here → Transform → Play from the keys**.
The row **Sounds** has one button for each recording, such as **Glass tap**,
and **Played as** has the ways to play it, such as **struck**.

![Three ways to play a glass tap, each with a Play it button](../crates/ps3300-app/tests/snapshots/play_this_sound_ready_min.png)

How near each way comes is worked out from the synth's measured levels.
It is a prediction, so listen before you choose. A fourth sound, **still**,
is kept with them to compare: one steady tone color.

The app takes up to 4 s of a recording. For a longer one the page draws its
level and marks the loudest 4 s, and **Use this part** takes them. The app
looks at the first minute of a file. A sound that rings, like a glass, plays
to its end when you tap a key. Any other goes on for as long as you hold it.

An assistant can do the same with
[voice_to_gesture](tools/voice-and-stage.md#voice_to_gesture). Both use one
function, so the same recording gives the same sounds.

### Make it breathe

A tap is over in a moment. Put a breath under it, and it goes on for as
long as you hold the key. Then lay a hum of your own over it, and the tap's
pitches move as your hum did. The PS-3300 makes all of it. Neither recording
is played.

You need two WAV files: a tap, such as one on a glass, and a hum of two or
three notes going up. [Record each with the
app](first-five-minutes.md#5-make-a-sound-of-your-own-from-a-short-recording)
and give it a name you will know. Then find the ways to play the tap, as in
numbers 1 to 4 above.

1. Press **Make it breathe** beside the way that ends in struck.
2. A new way stands above the others. Under its name you read "Your sound's
   strike, then a breath for as long as you hold the key." Press **Hear it**
   beside the name. **Play from the keys** opens and plays it once.
3. Hold a key. You hear the strike, then the breath until you lift the key.
   Another key moves the pitches and leaves the breath where it is.
4. In the row "Movement" press **From a WAV…** and choose your hum. The app
   reads how it moves, keeps that as **My movement** and chooses it. A
   performance you save with it holds the path of the recording.
5. Hold a key again. The pitches move as your hum did, over the same breath.
   After the hum they come back to the key, and the breath goes on. Another
   key plays all of it higher or lower.
6. Drag **Depth** to set how far the pitches go. All the way to the left they
   stay on the key.
7. Press **Stop**. It says "Your own sound is back, exactly as it was."

![Play from the keys with a glass tap that has a breath under it, and a hum chosen to move it](../crates/ps3300-app/tests/snapshots/make_it_breathe.png)

If there is no **Make it breathe**, no steady pitch stands out in the
recording. Try a glass, a bell or a string.

If you kept the tap on another day, or chose another recording since, the
answer is gone and the tap is still there. In the Start here window choose
**Transform**, then **Play from the keys**. Choose your recording in the row
"Sounds", and "struck" beside "Played as".
**Make it breathe** stands at the end of the line "Played as". Press it, then
**Hear it**, and go on with number 3.

If it says "The app hears nothing in this recording that moves. Choose one with
a hum in it.", record the hum again, closer to the microphone.

The sound stays in the list. Choose your recording in the row "Sounds", and
"woven" beside "Played as". The movement stays too, and goes with any other sound
or sentence. **Draw…** opens it in [the Movement window](gui.md#movement), to
change it by hand. On a sound with a breath, a hum moves the pitches and nothing
else, so the strike keeps its force.

## Explore a WAV without playing a note

Open **Create → Match a recording** and choose a local WAV. After analysis,
drag across the three rows or use **Back 25 ms** and **Next 25 ms**.
The cursor starts at the first voiced sound. Each row shows the estimated
contribution of one panel before mixer limits. A taller bar means a
stronger layer. An empty column can indicate a quiet or unvoiced frame.
The values describe the fitted mix. Hardware response can vary.

You can explore with every panel protected. Moving the cursor leaves the
patch and protection settings alone and does not select a playback start
point. For at least 600 ms of fitted motion, you can separately allow all
three panels and review a comparison. Shorter clips still offer the steady
tone if the analyzer found enough voiced frames. **Reload survey**
and **Use my synth** also work for that steady tone. A short clip can have
enough information for a tone without enough motion for an A/B performance.

### Find a missing WAV

If **Find a Sound → WAV** says **WAV not found**, choose **Choose WAV…**
and locate the original recording. To paste its location instead, click
**Replace path**. The old text stays selected until you type or paste.
Click **Analyze path** to read the new file. Hover over the warning
for the system message.

![Find a Sound offering two ways to locate the file in a small test window](../crates/ps3300-app/tests/snapshots/find_missing_wav_min.png)

Look for the voiced frames before choosing **Review sound • silent**.
Finding the file is separate from finding the right phrase. If the
vowel comes later, check the times below before changing your patch.

### Find a later phrase

For a recording longer than 15 seconds, **Analyze path** now looks
past a quiet opening. The cyan times show the section it analyzed.
**First pitch near** locates the first usable pitched sound in the
original file. The cursor below starts at zero for that sound.

![A late vowel shown in the small Find a Sound window](../crates/ps3300-app/tests/snapshots/find_a_late_vowel_min.png)

If the first sound is a count-in, a loud breath or a different
phrase, choose **Later section**. Use **Earlier section** to go
back. Each step moves about 11 seconds and analyzes up to 15 seconds,
so adjacent sections overlap by at least four seconds. Switching
sections clears the old comparison, cursor and optional motion name.
It leaves the Protect boxes and the instrument as they were.
Choose **Review sound • silent** again for the new section.

Automatic selection uses input level. Noise can bring it in early.
An empty section keeps the controls for trying the next one. The
reader averages channels and accepts local WAVs up to 32 MiB at
16-192 kHz. It needs at least six voiced windows. No file cuts or
recording are needed.

### Keep the changing sound for your own keys

Choose **Allow all three panels for review**, then **Review sound**.
**Save movement A** keeps the standard movement. **Save movement B** appears
when your selected survey changes the resonator targets. Both keep the
25 ms control path and any active filter timing adjustments. Give each a
name or look for **WAV A standard** and **WAV B my synth** in Presets.
Saving is silent and requires no audition.

Selecting the preset by name loads the full starting patch and starts the movement
immediately. Play your own keys. Levels return to their starting values
at the end, so start with a low monitor level. The preset contains the
derived controls, including their timing. It omits the recording, its path,
the survey files, the comparison notes and the hardware slot.

## Compare saved takes

**Did the same part of the phrase come through every time?** In Build
102, **Compare takes** lets you check this using recordings already on
disk. Leave your synth and mic alone. This check plays nothing, records
nothing and leaves the draft unchanged.

1. In **Find a Sound → WAV**, load the **original reference** and choose
   **Analyze path**. Select the section you used to make the recordings.
   Look for **Compare takes** beside **Analyze path**. It needs a fitted
   path with 600 to 4,000 ms of motion, measured from the first pitch.
2. Bring two or three independent recordings **of each version**. A is
   **Play standard**, B is **Play my synth**. Use the same section and
   keys, with **Auto filter timing** off. Keep each untrimmed WAV beside
   its matching `_sends.json`. If you only have a session recording, see
   [how to capture a WAV and send log](recording-guide.md#capture-a-wav-and-send-log)
   for your next comparison.
3. Click **Compare takes**. On macOS use **Choose takes…** and select
   all four or six synth WAVs. You can also paste one path per line and
   press **Check paths**. The logs identify A and B, so file order does
   not matter.

![The saved takes chooser accepts either selected WAVs or a list of paths](../crates/ps3300-app/tests/snapshots/phrase_coverage_min_choose.png)

**One file is missing?** Look above the list for the
filename. Put the original WAV and its matching log back together or
correct that line, then press **Check paths**. Scroll inside the list
to reach the other recordings. A long path may wrap onto several lines.
Keep each path on one line when typing.

If you picked too few files, add the missing paths to the list or
choose the whole set again. Cancelling the picker keeps your existing
list. If a selection cannot fit or a filename cannot be shown exactly
in the editor, the app clears the old list. Use **Choose takes…**
again. These checks never play audio or change the draft.

### Read the two rows

Click or drag along the rows. Each column covers 25 ms. Time zero is the
first pitch in the analyzed section. **Next gap** moves to the beginning
of the next stretch with missing estimates, wrapping to the first one.

![At 1,025 ms both A recordings yielded a pitch estimate and only one B recording did](../crates/ps3300-app/tests/snapshots/phrase_coverage_min.png)

- **Cyan** means every repeat of that version yielded an estimate.
  **Gold** means some or all repeats missed it. In the example, **A 2/2**
  and **B 1/2** give a reason to listen again around the one-second mark.
  A missing estimate can mean a soft or noisy sound. Listen before
  calling it a missing note.
- **Blank space** means the reference had no usable pitch estimate.
  A hiss or consonant can be audible here.
- **Shape** compares the relative energy across frequency bands.
  **Movement** removes each band's average difference first, so a consistent
  difference in brightness matters less. Both use only frames measured in
  **every** take. Lower is closer. Neither measures intelligibility.

**Notes and evidence** shows the accepted keys and details of each take.
A comparison favors B only if every B repeat covers every frame measured
in any A repeat and both average errors improve by more than the larger
spread between repeats of either version. This is a conservative rule for
this phrase. Listen to the [original and returns](player-guide.md#listening-room)
before choosing. **Back to draft** leaves the current draft unmeasured.

### If the files do not match

Check the original reference section first. The app checks the recorded
cutoff movement on all three panels against that section using the accepted
keys. A phrase with little cutoff movement may be impossible to verify.
Choose the original fast-detail recordings. Fixed tone and automatic
timing runs use different controls. A missing log, repeated file, changed
sample, incomplete send sequence or late note can invalidate the set.

The log records what the computer sent. It cannot prove which source you
chose or which notes sounded. New single-input logs contain a
[sample check](tools/measuring.md#what-was-sent-and-when-send_log).
Older logs without it require the original timestamped filenames.
Keep each WAV and log together. Never relabel a take to force a match.

## Will my survey change this clip?

After analyzing a WAV, look under **Use my synth**.
If the checkbox is dim, the message there explains what's missing
or which measurement failed. **A   Play standard** still works
without a survey when the normal playback checks pass.

1. Choose **Open folder**. Back up any existing `unit-survey.json`
   before putting your instrument's [paired report](#repeating-the-measurements)
   there. A keyboard map or filter timing profile alone won't work.
2. Choose **Reload survey**. Your WAV, analysis and protected
   panels stay in place. Reloading clears the previous comparison
   and turns off **Use my synth**, even with the same file. It
   leaves the live patch alone.
3. If the report belongs to this PS-3300, select **Use my synth**.
   Choose **Review sound** again. This step is silent. Look for
   the measured changes before choosing **B   Play my synth** when
   a motion comparison is available.

![WAV review flags a reused CENTER recording and keeps standard playback available](../crates/ps3300-app/tests/snapshots/wav_survey_recovery_min.png)

During silent WAV review, [read the key and affected bands on each panel](#which-parts-of-b-use-my-measurements).
Open **What changes in B?** Each panel shows how
many 25 ms frames have a different resonator target and the largest shift
in CC steps. A frame counts once even when several bands move. These are
planned settings before timing compensation and rounding. They cannot tell
you whether a change is audible or a better match.

If every target is identical, **B matches A · why?** explains the result
and the second playback button stays disabled. A panel can fall back to
standard settings because its playback key differs from the survey key
or because no paired readings justify a change for this sound.

Both comparison buttons check mixer switches, levels, octave settings and
any selected filter timing calibration before playing. Correct a flagged
channel or setting and review again. A single-panel filter test remains available in
**More playback & filter tests** even if another panel is unavailable.

## Bloom · turn a pluck into a pad

In **Create → Describe a sound**, choose **Bloom** or type “pluck to
swell”. Review the panel labels. With one unprotected panel you get
the pluck alone. With two, the second fades in beneath the pluck.
**Allow all three panels for review** adds a middle layer. It clears
all three Protect boxes and stays silent.

Select **Show three ideas** and compare **Dewdrop**, **Blossom** and
**Afterglow**. Each step lengthens the envelopes and darkens the cutoff.
Use **Original** and **Hear idea** for a short comparison. **Try on my
keys** lets you compare a quick tap with a long hold. **Return to
original** restores the reviewed settings. **Keep edit** leaves the
result in the editor for saving.

The first available panel has zero sustain. With **Use my synth** active,
paired decay readings on that panel can adjust its decay by up to 14 CC
steps toward 150, 200 or 295 ms. The review shows any adjustment. Conflicting
or out-of-range readings leave the standard value in place. The other
layers sustain, so the decay-to-silence measurement does not apply. The
sound depends on the existing oscillators, mixer and routing. The three
variations have been checked offline for preview and restoration across
all seven nonempty panel selections. Listening on hardware is still pending.

## Hear a difference in the first minute

1. **Start here → Learn → Hear what one dial does** opens Cutoff with
   **Low CC** at 36 and **High CC** at 84. It leaves an existing 10-bit
   draft intact. Choose **10-bit** to return to it. Opening **Find a Sound**
   directly resumes the last view. Pick the panel you want to hear.
   The other two become protected. Keep Call muted, Speaker
   saver enabled, and the keys released.
2. Choose **Show three ideas → Low → Hear idea**. Wait for the three-second
   preview to finish, then select **High → Hear idea**. Listen for upper
   harmonics. Compare **Original** at the same reduced level. If the synth
   input was quiet, choose another audible panel and review again.
3. **Create → Describe a sound** also offers Original and Hear idea.
   **Try on my keys** is a separate live edit. The automatic previews play
   MIDI 60 on each allowed panel. Different octave switches can produce
   different pitches. PANIC can interrupt the return.
4. In **Discover**, use **Hear** before voting. This borrows the measured
   filter and envelope for the current panel. The Hz and attack readings
   describe the source take. Your oscillator, tuning and wiring remain
   yours. **Play** can also start without any saved takes using the live
   sound and a fixed motion curve. This creates no ratings or measurements.
5. **Transform** shows a meter for **Microphone** and one for **Synth audio input**. Confirm the
   microphone responds to your voice before entering Stage. **Match a WAV's tone** opens silent WAV analysis. The file supplies a timbre reference.
   To assess live intelligibility use the private check and listen separately.

A completed preview adds an undo entry and can clear redo. Find retains
its comparison only when the route, PANIC counter, full patch, expected
trajectory label and single history advance agree. Another edit followed
by Undo still invalidates the comparison. No preset or program is saved
by listening.

## Compare measured takes without losing your place

Open **Find a Sound → My synth → My tastes**. In **Discover**, try
**Hear** on CENTER. You hear one quiet note with six filter and
envelope settings borrowed from a take. The two numbers describe
the original take's brightness and attack. A different panel,
oscillator or cable can change what you hear.

1. Choose **More** or **Less** to influence which sounds come up next.
   Choose the same rating again to remove it. Ratings save locally
   and the sounds stay on their panels while you compare.
2. **Review on panels** puts those settings in the preview. This is
   silent. Use **Show new picks** to apply the new order when ready,
   then **Next set** to page through it.
3. **Reset ratings** offers **Keep ratings** and **Clear all ratings**.
   With multiple choices and no ratings left, **Show newest** returns
   to the newest takes. Reset leaves the takes and the separate MCP
   `rate_sound` history intact.

![Comparing three measured takes after rating CENTER](../crates/ps3300-app/tests/snapshots/taste_comparison_min.png)

## First review

On the connected workstation choose **Find a Sound**. The compact route is **Macros → Sound Lab → Find**. Start at low monitor volume, with Call muted and Speaker saver enabled. On first launch CENTER and RIGHT are protected. The remaining panels can still sound when you play the physical keyboard.

- **Describe** accepts simple local directions. Choose Duck quack, Shimmer, Warm, Cascade or Bloom. Uncheck a second panel for Cascade. Select **Show three ideas**, then a variation. **Why this works** explains the mechanism. **Exact changes** lists each panel, control and MIDI value.
- **One dial** compares three fixed positions inside a chosen range. It preserves unrelated controls. To move cutoff or a resonator continuously between two positions, use [Teach a dial](#teach-a-dial) under **Play**.
- **Ask via MCP** carries the phrase and protected panels into Sound idea. Choose **Invite reply** and paste the copied brief into a client connected to this workstation with propose_sound_idea available. The one-use invitation expires in ten minutes. Review the response on screen. The reply describes filter and envelope targets and cannot directly play notes. Never share the invitation publicly.
- **Voice & calls** opens the existing setup. Check the destination in the meeting client separately. **My synth → Tuning & drift** opens Drift. Neither shortcut starts a take.

Review is silent. **Try on my keys** makes a live, undoable control edit. It never triggers a note. Sent means the MIDI worker's image contains the requested values. It does not prove an acoustic result. **Return to original** undoes the last owned edit. **Keep edit** ends comparison. Closing the view also leaves the current edit in place. Save a local preset separately. No stored program is written. A changed patch, intervening undo, PANIC or reconnect invalidates the review. The app refuses to replace off-grid high-resolution controls. Protection applies to panel settings. Shared acoustic interactions and physical cables can still influence the result.

## Hardware evidence, December 24

The signed Build 17 ran on the connected PS-3300. Each local duck variation changed only LEFT. A separate guarded measure request in the same app sounded MIDI 60 for 380 ms on that panel. It listened to the synth input at 192 kHz. The original patch and raw controls matched again after each Return.

| Choice | Sample peak, dBFS | Approximate event duration |
| --- | ---: | ---: |
| Peep | −24.0 | 120 ms |
| Quack | −23.2 | 180 ms |
| Honk | −22.6 | 280 ms |

Duration spans the first through last 5 ms RMS frames above 20 dB below the loudest frame. These are single observations on this patch. The held-note analyzer rejected Peep and Quack because they decayed into the noise before the pitch window. Do not count those takes as valid sustained pitches. Their recorded transients are audible events. This measurement says nothing about how convincing a listener finds the imitation.

Build 17 also exposed a packaging problem. The invitation UI reported a copy while the normal eframe build lacked the clipboard feature. Build 18 enables the system clipboard. When qualifying release builds, test a real copy, paste and one-use reply from the running application. A test harness that checks only the requested clipboard output misses this failure.

On signed Build 18 the system clipboard brief reached a local MCP client. A proposal returned to the visible review with CENTER and RIGHT protected and no change to the original patch. The later transient diagnostic is source-only and preserves the held-pitch rejection.

## Offline reference checks

The reference checker writes its diagnostic rows to standard error. Use `cargo run --quiet` to suppress build progress when collecting them.

**Sing & talk** and **Call** are separate choices. Both open the corresponding setup without starting a performance. **Connect an assistant** links to Find a Sound. A localhost URL requires a compatible local client.

Run `cargo run --release -p ps3300-audio --example check_references -- file.wav` with local WAV paths. Each tab-separated row contains the filename, seconds, above-gate frame count, tracked above-gate frame count, note count and warning count. For the specific Build 17 recordings described above, add `--probe` before the filenames to check the pitch verdict and transient detail. The example reads files without opening an audio device.

On 20 local VocalSet straight /a/ takes, pitch was present in 15,835 of 15,878 above-gate frames. On 20 spoken excerpts it was present in 18,550 of 20,624. The detector uses a separate gate per file. Pitch presence cannot establish pitch accuracy, naturalness, word recognition or Zoom intelligibility. Unvoiced consonants are expected. Do not discard speech just because a pitch detector returns no note. The recordings stay local.

## Match the color of a held sound

The following procedure describes Build 19. For a longer recording you can
now [choose a section](#find-a-later-phrase).

Choose **Find a Sound → WAV**, paste a local WAV path and click **Analyze WAV**. Use a clean isolated vowel. The reader averages channels, accepts 16-192 kHz and files up to 32 MiB, and analyzes at most the first 15 seconds. It needs at least six voiced windows. The app neither uploads nor plays the reference. Review the three choices with LEFT unprotected and CENTER and RIGHT protected. For the closest comparison use a sawtooth on LEFT at 4′, low monitor volume, C3, no other sounding panels. The model leaves oscillator and mixer choices to you. The full resonance setting can sound strong. Try one key at a time.

The program takes the median of peak-relative voiced envelopes over 28 points from 200 to 7,000 Hz. The existing measured panel model predicts a static tone from three resonator positions and a cutoff, using the C3 fit for LEFT. Four starting points are refined on the CC grid. The fitted error shown is a prediction for the middle choice. Darker and Brighter move cutoff by six steps. No melody, timing, pitch contour, words or individual vocal identity are reconstructed.

### Instrument test

Signed Build 19 used three separate straight vowels from VocalSet male1. The app loaded each WAV and applied its fit through the visible window. The local MCP measure tool sounded only MIDI 48 on panel 1 for 1.15 seconds. The synth input was recorded at 192 kHz. Each read checked protected controls, the patch, mute and ownership. Tests went a, i, u then u, i, a. The two u measurements repeated the same live setting. A separate return to the original was confirmed between edits and at completion.

| Vowel reference | CC 51 / 52 / 53 / 39 | Model dB | First dB | Repeat dB | Closest competing fit, first pass dB |
| --- | --- | ---: | ---: | ---: | ---: |
| a | 63 / 64 / 95 / 77 | 2.56 | 3.02 | 3.01 | 10.64 |
| i | 41 / 95 / 126 / 75 | 3.84 | 3.92 | 3.92 | 7.86 |
| u | 62 / 66 / 82 / 38 | 4.04 | 4.44 | 4.43 | 7.65 |

Scores are RMS differences in dB after flooring bands 35 dB below each peak and centering each spectrum. Lower is closer. Brighter u scored 5.75 dB. Darker u failed the signal-to-noise preflight and has no score. No gain change was made. Run `cargo run --release -p ps3300-app --example compare_tone -- reference.wav take.wav` to compare local recordings. These are short-run observations on one panel and one key. This is no test of listener recognition or long-term temperature stability.

As a separate offline comparison, keep the three original hardware takes fixed and compare them with the same three vowel labels from the other 19 VocalSet singers. The matching take had strictly lower error than both alternatives for 19/19 a, 9/19 i and 13/19 u clips. This asks if one singer's settings transfer. It does not test fitting a new patch for each singer. The overlap between i and u warrants testing a fit that preserves moving formants and validating it by ear.

## Hear a changing sound on three panels

In **Find a Sound → WAV**, use a held vowel or a voice changing from one
vowel to another. Analyze the file, choose **Allow all three panels for
review**, then **Review sound**. Check the proposed keys before playing.
Start with low monitor volume.

Choose **A   Play standard** to hear the changing filters, nine resonators
and relative panel levels. For a comparison, open **More playback &
filter tests**. **Steady tone** follows the loudness cues with one fixed
spectral fit. **Slower updates · 50 ms** follows the motion less often.
Each starts quietly and aims to return to the original controls. Check
the result before a second pass. PANIC takes priority over restoration
and can leave partial edits. No program slot is written.

The static estimate above the controls describes the earlier single-panel fit. It cannot score the motion. The motion comparison takes up to 80 frames spaced 50 ms apart from the first voiced sound, including gaps. It fits the control to the median of that interval. Both passes use the same reference level cues with a reduced ceiling. The physical outputs can still differ in level. The app does not follow the speaker's pitch, reproduce consonants or play the source audio. The displayed levels are the synth input, with the three panels together, not separate audio meters for each panel.

### Measuring the change

Keep the original untrimmed synth WAV and its companion `_sends.json` together. Run `cargo run --release -p ps3300-app --example compare_motion -- reference.wav fixed.wav moving.wav`. Use one performance per capture. The comparison estimates onset from the accepted note-on and the audio hub's estimated end time. It does not compensate unknown input latency or stretch the recording. Alignment by first detected voice failed for a quiet opening on the second speaker and was dropped for both speakers.

For each common voiced frame, floor the 28 relative bands at −35 dB and subtract their mean. Shape error is RMS over bands and time. Motion error also subtracts each band's average difference over time, so constant coloration cannot dominate the score. Lower is closer. The −65 dBFS gate for the synth input is lower than the source gate because playback is attenuated. Unvoiced intervals and frames missed by any take do not contribute. This is a partial measurement of spectral tracking, not a measure of intelligibility.

### Earlier results, scored the old way

**Superseded scoring method.** These original measurements placed the start of a 120 ms history buffer at note-on. The envelope is near the end of that buffer. This compared the reference to later audio, especially misleading during a fast change. Use the corrected observations below for conclusions.

The signed app played ten guarded passes across Builds 20 and 21. Each pass used one four-second interval from a local VocalSet spoken row excerpt, with MIDI keys 48, 48 and 72 on LEFT, CENTER and RIGHT respectively for the current footage switches. We captured only the synth input from microAUDIO 722 at 192 kHz. Build 21 compensates filter tracking with each panel's actual MIDI key. Build 20 had assumed key 48 for all three. Build 21 also clears the previous take's status on reference changes.

| Build and speaker | Shared voiced frames | Shape error fixed → moving, dB | Motion error fixed → moving, dB |
|---|---:|---:|---:|
| 20 m1, mean of two pairs in opposite order | 69/75 | 6.16 → 5.33 | 5.23 → 4.82 |
| 20 f1 | 45/59 | 6.99 → 7.00 | 6.06 → 6.82 |
| 21 m1 | 69/75 | 6.16 → 5.36 | 5.24 → 4.81 |
| 21 f1 | 43/59 | 7.13 → 6.46 | 6.17 → 6.30 |

Build 21 improved overall shape for both speakers. Motion by itself was still slightly worse for f1. Coverage differed between builds. Avoid attributing the entire change to the cutoff correction. A useful next experiment is to measure the response delay of each panel on the same keys before fitting fast vowel transitions. Keep fixed tone available as a control.

All ten host logs showed three accepted note-ons and three accepted releases with no refused sends or lost log entries. Each pass reported zero skipped updates and zero lost frames. The app's reported patch and raw controls matched the starting state after each pass. Host timings cannot establish acoustic onset or prove the instrument applied every message. These short trials do not establish overnight stability or thermal compensation.

### Timing correction and fast detail

The scheduler assigns the first voiced observation to note-on. To score recordings, the
analyzer now includes pre-roll and places the centre of the 20 ms level reading at the
scheduled time. It takes a reading every 25 ms. Spectral weighting depends on pitch and
is concentrated near the end of the buffer. No per-take time shift is fitted. This
corrects the analysis clock without delaying the instrument or treating interface
latency as an individual synth characteristic.

Use **Play WAV motion** first. **Fast detail** adds intermediate observations every
25 ms. In Build 22 each extra observation changed the solver's state for all later
frames. Build 23 fits the intermediate observation using a copy of that state, so
every 50 ms the original tone settings are preserved. Loudness is normalized to the
peak of the selected sampling grid. More observations may expose more variation
between adjacent sounds. Neither setting promises to match the original voice.

### Filter step checks

In a reviewed WAV with all panels unprotected, choose a panel under **Test filter
steps**. The WAV is not played. One sustained note tests twelve alternating changes
of filter cutoff CC 39 between 36 and 95. A faster opening increases the upper
harmonics sooner. The engine returns the controls to their starting values at the
end of a complete pass. Repeat the review to test another panel.

For offline measurement, use the synth input and include the send log in a full
capture of each pass. Run `python3 scripts/measure/filter_steps.py take.wav` with
NumPy and ffmpeg installed. The result records each WAV's hash, MIDI key, step
spacing within each change, six opening and six closing measurements. Only compare
single-step runs. An intermediate CC can make a panel look slower. Build 23 uses
the new `step` easing to hold the old value right up to the change.

The metric is linear amplitude in the 3.8-6.5 kHz band relative to the two local
plateaus. It uses centred 16 ms Hann windows every millisecond and requires five
successive readings beyond each threshold. Times start at the first host CC and
include scheduling after that send, the interface, the synth and clock uncertainty.
These are response estimates for this setup. RIGHT uses a different key, so equal
knob positions need not produce the same change in cutoff frequency.

### Fixed, moving and fast detail on the instrument

For each speaker compare all four Build 23 takes together. Lower motion error
means a closer match to the changing spectral envelope. The last column gives
both repetitions so the difference between them remains visible.

| Spoken excerpt | Shared voiced frames | Fixed, dB | Motion, dB | Fast detail, dB |
|---|---:|---:|---:|---:|
| m1 row | 143/149 | 5.420 | 3.854 | 3.808 and 3.698 |
| f1 row | 95/117 | 5.749 | 3.848 | 3.696 and 3.922 |

The fixed-to-moving benefit repeated for both speakers. The smaller improvement
from increasing the observation rate was inconsistent on f1. Comparing the
original Build 21 pair alone with corrected timing also favored motion on f1
(5.996 to 4.032 dB over 103/117 frames). The earlier apparent regression was
sensitive to the scoring method. No panel-specific playback delay was added.

| Panel | Key | Opening 50% / 90%, ms | Closing 50% / 90%, ms |
|---|---:|---:|---:|
| LEFT | 48 | 9 / 19.5 | 5.5 / 7.5 |
| CENTER | 48 | 9.5 / 23 | 4 / 7.5 |
| RIGHT | 72 | 5 / 9.5 | 7.5 / 14 |

Each entry is the median across six transitions of that direction. In Build 22
one CENTER run sent an intermediate cutoff value followed by the destination
10 ms later. Its median opening halfway time was 15 ms from the first message.
Another CENTER run sent only the endpoint and measured 9.5 ms. Build 23 sent
exactly one cutoff message per change on all 36 steps. Seventeen short passes
across the two builds had paired note events, no refused sends or lost message
log entries, and matching app patch and raw controls after the pass. These data
do not isolate hardware latency, establish drift or rule out occasional skips.

## My synth and individual filter timing

Open **Find → My synth**. The six numbers show the median time for each filter
to get halfway through an opening or closing change. The paired bars show how
long it took to reach 90%. Each panel also shows the MIDI key used for the test.
The same view links to tuning and drift, local preferences, the performance pad
and the MCP invitation workflow. Opening the page is silent.

To check one panel, leave the others protected, choose **Review filter test**,
then press **Test** for the panel. No WAV is needed. Start at low listening volume.
Only enable **Auto filter timing** when using the measured instrument and input.
The setting is shared with the WAV review for this connection. A new route or
restart requires a fresh opt-in. Device identity does not distinguish two units
of the same model. The app blocks compensated playback on a mismatched key.
A completed check does not overwrite the calibration.

For **Play WAV motion** and **Fast detail** the app moves each filter target
earlier by the measured halfway time in the direction of travel. It merges
the three time grids with the original one, interpolating mixer and resonator
settings at the new times. It preserves the original note schedule and level
ceiling. The first cutoff is set before note-on. Fixed tone bypasses the model.
Discrete test steps also advance by half the engine tick (5 ms) to centre the
expected wait for the next tick. This extra adjustment is specific to steps.
Continuous WAV motion does not get that extra shift.

### Local calibration and limits

The profile is the JSON array from `scripts/measure/filter_steps.py` for
three full **uncompensated** single-step captures with adjacent send logs.
Use one take per panel on the same unit and input. Inspect the report before
installing it as `filter-response.json` in the application data directory.
On macOS this is `~/Library/Application Support/ps3300/`. Preserve any
previous report before replacing it. Choose **Reload timing** to read a
replacement without restarting. Reload turns off automatic timing, even
on the same port. Review the new times and keys before opting in again.
If the profile fails validation, standard timing remains available.
The app checks panel coverage, capture hash format and uniqueness, step
endpoints, measured band, directions, contrast and consistent medians. It
does not authenticate a report or re-read the recordings. Invalid or missing
profiles leave normal playback available. The six measurements used here were
recomputed from the original Build 23 captures and matched the earlier report.

This model covers filter timing for the tested keys. It does not infer an
oscillator, temperature, pitch or resonator model. As a first approximation
it applies the measured delays to smaller and larger cutoff changes. The
capture path and host clock contribute to the estimates.

### Recorded evidence

Build 25 compared two runs in each condition per panel in opposite orders.
Each run contained twelve changes. The metric is absolute time from the
intended grid point to the recorded halfway crossing. The grid starts 350 ms
after the logged note-on and advances by 300 ms. Measuring from the actual
cutoff send instead would conceal the effect of changing its schedule.

| Panel | Median absolute error off | Median absolute error on |
|---|---:|---:|
| LEFT | 14.50 ms | 2.51 ms |
| CENTER | 11.94 ms | 2.31 ms |
| RIGHT | 15.13 ms | 3.14 ms |
| Pooled, 72 changes per condition | 13.99 ms | 2.64 ms |

The compensated range was 8.20 ms early to 4.78 ms late. The 90th percentile
absolute error was 6.03 ms compared with 17.91 ms off. The grid refers to the
host note-on, not acoustic note onset. These short tests share scheduler phase
within each take. They are not 144 independent latency measurements.

The three-panel Fast detail trials gave a smaller, source-dependent benefit.
In Build 24 two runs per condition gave mean motion errors of 3.70 dB off and
3.72 dB on for m1 (141/149 shared voiced frames). For f1 the means were 3.80
and 3.68 dB (90/117 frames). In Build 25 a fresh f1 pair gave 4.12 and 3.79 dB
(95/117 frames). Lower is closer. These results support a switchable control.
They do not demonstrate perceptual preference or better intelligibility.
Across 28 passes in Builds 24 and 25 the host logs had paired notes, no refused
sends and no lost message entries. Reported patch and raw controls matched
the starting values after every pass.

## My measurements

Open **Find → My synth → My measurements**. Select a bar or drag the key slider
to inspect the same physical key on all three panels. This page makes no edits.
Filter compensation and the survey controls are under **Filter timing & scans**.

- **Oscillators** shows measured pitch, cents from equal temperament, second
  harmonic level relative to the fundamental, repeat difference and change from
  the earlier keyboard map. These are observations at the output, including the
  current register, tuning, waveform, filtering and audio path.
- **Envelopes** shows attack from 10% to 90% of steady RMS, steady level and
  time from the host note-off to −20 dB. A separate reference-key test uses
  zero sustain and decay settings of 20%, 40% and 55%. Hover to see the repeat.
  When importing a new survey, use the send log from the same take. The
  measurement script uses the logged hold time and requires four consecutive
  RMS windows fully before note-off for decay. Existing reports keep their
  old timing until reanalyzed.
- **Resonators** shows both passes at three positions per band. The other two
  resonators are parked high. The strongest sampled harmonic in the search
  region around the existing measured curve is compared with the same key with
  resonator intensity at zero. Negative values mean attenuation. This method
  does not identify a continuous centre frequency or Q.
- **Heat** interpolates changes from the first reading in each historical
  warm-up series, using complete twelve-key tuning calibrations on all panels.
  Power-on times within three minutes are grouped together. Time since power-on
  cannot establish temperature or prove a cold start. A separate optional fit
  estimates cents per degree from matched thermometer and tuning observations.
  Neither model applies a pitch correction. Live correction remains under
  **Tuning & drift** with its existing agreement and safety checks.

### Twin Moon Sonar

Open **Find a Sound → My synth → My measurements → Twin Moon**.
Two close tones can swell and fade together. A difference of 1 Hz
can make one swell a second. Twin Moon looks for a pitch where the three
pairs of panels could give you one, two and three swells a second.
It uses the saved survey in silence. It sends no notes or edits.

- **Closest** and **Next** compare the two best candidates. Open
  **Pitch** to inspect any shared pitch. The number in that list is the
  largest miss from a goal, allowing for variation between takes.
- **KEY** and **MIDI** give the key for each individual panel. **SCALE**
  is the register used in the survey. **EDITOR** shows the current
  editor setting. On one measured instrument
  the closest pitch was F4. LEFT and CENTER used F4 at 4′, while RIGHT
  needed F6 at 16′. A single F4 across the keyboard would miss the match.
- **Hz** and **dBFS** come from separate takes. The recorded levels
  depend on each survey setup. They cannot tell you the live mix balance.
- **PAIR** uses L for LEFT, C for CENTER and R for RIGHT. **GAP** is the
  difference between their mean frequencies. **REPEAT RANGE** estimates
  how far the gap could move between the two readings on each panel.
  A **Close match** keeps each range less than half a hertz from its goal.
  That cutoff separates adjacent targets. It says nothing about audibility.

The survey captured the tuning at the time. Even with matching SCALE,
later readings can fall outside those ranges. The panels have yet to
be checked together. [Pulse](pulse.md) checks a pair and rejects a
third panel partial in its band. It cannot confirm this three-panel effect.

**Reload** reads the survey again, resets the comparison and switches
off **Use my synth**. If a survey fails validation the old estimates
disappear. Standard sound generation remains available.

### Gridfall

Open **Find a Sound → My synth → My measurements → Gridfall**.
The idea is to let a chord fall away in layers. First find a voicing
where you can follow the low, middle and high notes separately.
This comparison uses your saved survey and sends no MIDI.

1. Start with **C4 and G4**. **Same keys** puts that fifth on all
   three panels. The colored lines join each panel’s two notes.
   Pitch rises to the right. The lines follow the table from top
   to bottom, LEFT, CENTER and RIGHT.
2. Select **CENTER down** to compare C3 and G3 on CENTER, leaving
   the other panels at C4 and G4. Select **LEFT up** to raise LEFT
   to C5 and G5 instead. RIGHT keeps the original fifth in each case.
3. Read the **gap** beside each choice. It is the smallest space
   between neighboring layers across both takes, rounded down in
   cents. A semitone is 100 cents. Pick a row to see both gaps from
   low to high, or which panels overlap.
4. Change the fifth in the menu. If a move is **Unavailable**, select
   it to see which key would fall outside C3 through C7 or which
   measurement needs checking. No note wraps around the keyboard.

**KEYS** and **MIDI** identify the keys for each panel. **MEAN Hz**
gives the two measured fundamentals. **SCALE** is the switch position
in the survey. **EDITOR** is the current setting. Even if they match,
a later tuning or a different instrument can give a different result.
After replacing the survey, choose **Reload**. This resets Gridfall
and turns off **Use my synth**.

On one measured PS-3300,
both moves gave the same smallest gap at C4 and G4. Raising LEFT
left much more space above the bass. These are separate notes.
Their harmonics can still overlap. Use [Pressure Lock](#pressure-lock)
to explore the RELEASE controls separately. Gridfall leaves them alone.

### Repeating the measurements

Keep monitor volume low, Speaker saver on and Call muted. Use the same sawtooth
patch, tuning, input and channel for both passes. The survey expects 4′ or 16′.
Protect the other panels. Select **Full keyboard · 45 s**, review, then scan
one panel. A complete run sends 49 isolated keys (MIDI 48-96), a reference,
nine resonator checks, three decay checks and a final reference. Hold time is
420 ms and the next test starts 700 ms after the last onset. Use PANIC to
interrupt. An interrupted run can leave partial edits and must be discarded.
The test preserves Peak. Above 70% Peak it reduces the mixer ceiling to 16%
and resonator intensity to 70%, compared with 23% and 85% otherwise.

Immediately after each successful pass use MCP `capture_last` with
`input="synth"`, `seconds=48`, a unique `save_wav` and `send_log={}`.
Keep each WAV with its own adjacent `_sends.json`. Review the logs and the
restored controls. Record another independent pass for each panel. The app
does not overwrite the profile when a scan finishes. The analysis below uses
NumPy and ffmpeg. Substitute your local paths and use fresh output filenames.

```sh
python3 scripts/measure/unit_survey.py left-a.wav center-a.wav right-a.wav > pass-a.json
python3 scripts/measure/unit_survey.py left-b.wav center-b.wav right-b.wav > pass-b.json
python3 scripts/measure/unit_model.py pass-a.json pass-b.json keyboard-v1.json unit.drift.jsonl > candidate.json
```

The tools can recover the sent Resonator 2 intensity from
existing logs. They look for the same INT throughout the three
probes with the other bands parked high. Each panel in the new
candidate keeps the two optional values in `r2_intensity_cc`.
Only the comparison reads them. Keep your original report and WAVs.

For temperature data, append `--temperatures readings.json` to the model command.
Each JSON row is an array of four numbers in the order °C, LEFT cents, CENTER
cents, RIGHT cents. Use the same thermometer position, pitch reference and
settings. The fit uses the median pairwise slope across separations of at least
1 °C. It requires five or more readings over at least 3 °C. It estimates
association, with no separation of thermal and time effects. Never infer sensor
values from minutes or from computer temperatures.

Inspect the candidate before installing it as `unit-survey.json` in the app
data folder and pressing **Reload**. Back up an existing profile first. The
reader checks dimensions, pitch consistency and six distinct source identifiers.
The analyst must check that the takes come from the same instrument and patch.
The profile does not identify a serial number.

**Reload** clears the selection and returns to the first warm-up. If the
report fails, the survey view explains which measurement to check when
possible. Standard sounds remain available. Each of the six source IDs
must have 64 hexadecimal characters. Differences in letter case do not
make two takes independent. These checks examine the report only. They
cannot verify the source audio.

**Heat** checks each history separately. Each warm-up needs at least two
checks at distinct, increasing minutes from 0 to 1440 with absolute pitch
offsets below 200 cents. A reversed or duplicate timestamp makes that
session unavailable for interpolation. Other valid sessions and the
paired keyboard survey remain available. The temperature view checks
the reported count, range and finite slopes. Neither view applies a pitch
change to the instrument.

### December 24 hardware check

Seven completed surveys, each with 63 paired note events, produced six fitting
takes and one independent CENTER check. An earlier LEFT attempt was blocked
before note-on by the fine-setting guard and excluded. All seven accepted
logs had zero Peak CCs and zero lost message entries. All reported patches
and raw controls matched after each pass. LEFT retained a high fine Peak
setting and ran with lower boost. Its absolute levels and gains are not
directly comparable with the other two.

| Panel | Median absolute pitch difference between passes | Maximum | Median rise | Median release |
|---|---:|---:|---:|---:|
| LEFT | 0.18 cents | 0.56 cents | 33 ms | 42.5 ms |
| CENTER | 0.17 cents | 0.50 cents | 33 ms | 41 ms |
| RIGHT | 0.30 cents | 0.60 cents | 28.5 ms | 38 ms |

The held-out CENTER recording had median absolute errors of 0.125 cents,
0.5 ms rise and 0 ms release against the paired means. Release error reached
2.5 ms. The RMS detector uses 1 ms hops and a window of at least one period
or 8 ms, so zero median error does not imply exact timing. Four positions
differed from the earlier keyboard map by more than three cents after removing
the panel median shift (LEFT 50 and 57, CENTER 50, RIGHT 57). The two protocols
use different envelopes. The comparison cannot attribute the changes to heat.

## Comparing a paired survey with the standard sound

In Find a Sound, choose WAV and select a local file or paste a path and
choose Analyze path. The analysis stays local. To hear motion, allow all
three panels. This clears the three Protect boxes, including for subsequent
drafts. Recheck them before changing tasks. Choose Use my synth only if
the paired survey belongs to the connected instrument. Changing the MIDI
route clears the choice. A survey file does not establish hardware identity.

Review sound is silent. Play standard and Play my synth each aim for one
pitch across three panels and update the target every 25 ms.
The comparison stays open after a verified return. Both use the same
filter timing choice. More playback & filter tests contains the steady tone,
50 ms motion and panel probes. PANIC can leave partial edits. No stored
program writes are involved.

The shared note review shows the physical key for LEFT, CENTER and
RIGHT. Start at C3. If a panel cannot reach it within 50 cents, the
review can offer the next higher pitch all three can reach. Choosing
it is silent. Check the MIDI key and estimated offset on each panel.
The tolerance applies to each panel separately. Two panels on
opposite sides of the target can be nearly a semitone apart.

This changes the keys played, without turning the tuning controls.
The preview, cutoff compensation and paired survey use the same
physical keys. A filter timing measurement made on a different key or octave setting
doesn't transfer. Measure again or use standard timing. The individual
filter probes still use their calibration keys. Saved motion omits the
comparison notes so you can play it yourself.

### Which parts of B use my measurements?

Choose **WAV**, review a clip and select **Use my synth** with a
paired survey loaded. In **Three panels**, read across each panel
from its planned MIDI key to the result for that key.

* **Survey adjusts R1** means the first resonator target changes
  somewhere in the clip. The row lists every affected band.
* **Standard · surveyed at MIDI 72** means the comparison plays a
  different physical key. The note name alone can be misleading
  when the panels have different footage settings.
* **Standard · -24.2c vs survey** means the estimated pitch is
  24.2 cents below the measured pitch, outside the 10-cent tolerance.
* **Standard · same targets** means the survey matches the key and
  pitch but supplies no change for these frames.

Open **What changes in B?** for the number of affected 25 ms frames
and the largest shift before MIDI rounding. Small changes may sound
identical. If all three rows say Standard, open **B matches A · why?**
for details. B stays unavailable.
If playback is blocked by the mixer, [check the highlighted channels](#setting-up-the-mixer-for-a-wav-comparison).

**Static sound · play your own keys** is a separate patch. Its
comparison lists changes to the rounded controls against the same
standard variation. It can differ from the motion comparison above.

### When your survey and the panel disagree

If a row says **Standard**, open **Check tuning for B** in the
three-panel WAV review. This guide appears for a key or pitch
mismatch. It can also explain the mismatch while the
mixer is blocking playback. You can leave your patch alone and use
A when the playback checks pass.

![A silent comparison with SCALE and FINE marked on the synth](../crates/ps3300-app/tests/snapshots/wav_tuning_guide_min.png)

The guide estimates what would work in a fresh C3 review. It uses
the pitch of the physical key in your survey and the current tuning
of each panel. Different SCALE positions can be right for the same
note. A panel surveyed at 16′ uses MIDI 72 for C3. At 4′ it uses
MIDI 48.

1. Read the cyan suggestions first. Opening the guide is silent.
   No change for this clip means matching the survey would leave
   that panel's resonator targets alone. A panel outside the range
   of C3 may still need SCALE for the other two to play with it.
2. To try a suggestion, release the keys and keep your monitor low.
   **The marked controls are live.** Click SCALE to step through
   the positions. For FINE, hover over the knob and use Shift with
   the up or down arrow. The CC number in the tooltip distinguishes
   settings with the same printed dial reading.
3. Choose **Review sound • silent** again after an edit. The old
   comparison closes as soon as a control changes. Check which
   bands would move before playing. Use **Undo** for each edit you
   want to reverse. Playing A or B leaves your own tuning edits
   in place.

A measured key must also agree with **Auto filter timing** if you
use it. Check **More playback & filter tests** if the two surveys
need different keys. The guide skips an ordinary FINE adjustment
if the instrument image shows a value between CC steps. Without
a readback the editor can only estimate the starting value from
CCs. Modulation and drift can change what you hear. The predicted
gap is an estimate of pitch after the suggested edits.

### Setting up the mixer for a WAV comparison

Once all three panels are available for the moving comparison,
look for cyan rings on the PSU-3302 mixer. Each ring marks an off
signal switch or a level below 10%. The message names each channel
and control. The orange marks on the synth panels show the separate
static patch proposal.

1. Keep your monitor volume low. If the mixer is hard to see, choose
   **Mixer close-up** below the keyboard. It appears when there is
   room below the keys and at least one mixer setting needs attention.
   Opening it sends nothing.
2. **Mixer edits are live.** Check the volume before turning on a
   channel. Drag the volume knob up or down or hover and use the
   arrow keys. CH-1 controls LEFT, CH-2 CENTER and CH-3 RIGHT.
   Set each volume to at least 10% and turn on each SIGNAL switch
   to compare. A change clears its ring when that condition is met.
3. Choose **Close mixer** to return to the patch summary. Closing
   keeps your edits. Use the normal Undo button to reverse an edit.
   Choose **Review sound • silent** again before playback. The other
   checks on keys, timing and survey coverage still apply.

### How the survey changes the sound

The generator inverts adjacent measured harmonic landmarks for each band,
limiting the shift to three MIDI steps. Both readings must show at least
1 dB boost, agree within 1 dB and 4% frequency, and be close to the nominal
curve. For decay corrections both passes must rise with knob position
and each pair must agree within 15%. Frequency and decay tolerances use
the smaller reading as the denominator in either pass order.
Outside the bracket the standard value stands. Motion also checks
the panel's survey reference key and estimated sounding pitch. MIDI 48 at
2′ sounds an octave above the survey at 4′. A match requires the estimated
pitch to fall within 10 cents of the measured fundamental. This conservative
design choice limits displacement at 5.5 kHz to about 32 Hz, within the
survey's search window of 0.28 times the C3 fundamental on either side.
The same check governs the preview, generated frames and saved motion.
In these tests LEFT had weak landmarks.
Both versions preserved the high LEFT Peak setting and reduced that panel's
mixer and resonator limits. These measurements do not locate exact resonances.

Describe applies the same band lookup to quack and shimmer drafts, as does
the static WAV draft. Quack also aims for 115, 145 or 185 ms at zero sustain
using paired decay times, with a 14-step limit. One dial and protected
panels bypass these adjustments. This does not change
controls an assistant sets, tuning, drift compensation or arbitrary external patches.

### Instrument check

Two four-second spoken references, two takes per condition, opposite order
on the repeat. Input came from the synth on microAUDIO 722 channel 1 at
192 kHz. Call stayed private. Scores below average the two takes on the
same voiced frames across all four captures per reference. Lower is closer.

| Reference | Common frames | Standard shape / motion dB | Survey shape / motion dB |
| --- | ---: | ---: | ---: |
| f1 row spoken | 73 | 4.085 / 3.835 | 4.012 / 3.791 |
| m1 row spoken | 141 | 4.508 / 3.834 | 4.423 / 3.856 |

Every send log showed three note starts, three releases, no refused messages
and no LEFT Peak CC. App patch and raw CC state matched the initial read
after each take. This is a host-side check. The second f1 survey take scored
3.851 dB motion, worse than either standard take. Two repeats cannot establish
a reliable audible preference. Keep both choices available.

## Workstation check

On Build 32, Discover → Use this set to shape a movement opened Play with the current set.
Relay ran for eight seconds on all three panels. Create → Match a recording
then played the standard and paired-survey versions of the same f1 spoken
excerpt. The three runs reported zero skips and zero lost frames. Each send
log had three note starts, three releases and no refusals. Raw controls
and app patch returned to the initial state after each run.

The shared 75 frames gave shape / motion errors of 4.255 / 4.038 dB for
standard and 3.980 / 3.776 dB for personalized. This single pair tests the
workflow. The shared frame set differs from Build 30. Learn displayed the
147 paired key readings. Transform showed the microphone and synth inputs.
Call remained private throughout. No meeting or speech test was performed.

## Workstation checks for listening previews

The first live previews revealed an invalidation after the preview's own
undo entry. Build 34 retained the comparison across an original and a
quack, two dial settings and the two WAV choices. The m1 spoken reference
had 144 shared frames. Standard shape / motion error was 4.591 / 3.893 dB
and the paired survey gave 4.481 / 3.929 dB. This supports keeping the
choice explicit. The survey did not improve motion in this run.

A Build 35 cutoff comparison on CENTER used MIDI 60, velocity 48 and
CC 39 targets 36 and 84. The loudest 50 ms windows measured −53.8 and
−53.4 dBFS RMS. Power-weighted spectral centroids in the 40 Hz to 10 kHz
band using a Hann window were 340 and 607 Hz. These are illustrative
brightness readings on this patch, not estimates of filter frequency.
No ratings were added during testing. Only the synth input was saved.

Build 36 kept CENTER selected from Learn into Create, reset the variation
and kept LEFT and RIGHT protected. High cutoff, Original and personalized
Quack used only CENTER. Discover auditioned the RIGHT candidate before the
handoff to Play for an eight-second Orbit. Transform showed both input
meters and opened the f1 spoken reference. Both WAV buttons remained
available after each playback. All seven runs returned to the starting
patch and raw controls. Logs showed 7,365 control changes, 13 note starts,
13 releases and no refusals. The in-app monitor reported no skips or lost
frames. This short run does not establish long-term timing stability.

On 76 common voiced frames, standard shape / motion errors were
4.058 / 3.844 dB and personalized errors were 4.157 / 3.956 dB. The
standard version was closer on this pair. The measured landmarks are
optional and cannot promise a better match. No live speech, call recipient
or meeting was involved in these checks.

## Hear the instrument alone with Analog speech

Open **Start here → Transform → Sing or speak**. Listen at
the audio interface. Leave direct mic monitoring off at the interface.
Use **Private call check** to mute Call. Check the **Microphone** and
**Synth audio input** meters. Connect in Multi-channel MIDI mode, enable Speaker
saver, stop other playback and let go of the keys.

1. Start with **Keep tuning**. In
   **Follow pitch** (the default), LEFT and CENTER change notes together.
   **Harmonics** puts CENTER an octave above LEFT. Try it if you hear
   a separate sliding tone. The resonators carry the vowel movement.
   In **Shared voice**, start with **Standard**. Sing “ah, ee, oh”
   on one pitch. LEFT carries the lower vowel while CENTER follows
   the strongest upper tone. For a low speaking voice, try
   **Raise CENTER one octave** and compare the same phrase.
   Try **Independent vowel** to hear the vowel move separately. LEFT
   follows the pitch while CENTER bends one key for the upper vowel.
   RIGHT supplies air. All variations use nine resonators. Choosing an option
   leaves the instrument alone.
2. **Start analog speech on Stage** moves the Voice switch and begins
   listening. Speak or sing without playing a key. The Stage heading
   shows your variation. **MIC ACTIVE** means the microphone signal
   crossed the gate. Listen for the result at the synth outputs.
   Hold a key to choose the pitch. Try the Stage sensitivity
   control if quiet syllables drop out. Words can still be hard to
   recover. See [the hardware comparison](performance-research.md#shared-voice-on-the-instrument).
3. To check what comes back from the instrument, choose **LEAVE STAGE**
   while the variation is running, then **Call muted** on the front
   panel. Watch **Synth audio input** while speaking. It shows the level
   at the named input. The three rows below show mixer and resonator
   settings. If the mic responds and the synth input stays quiet, check
   the synth output level and the interface channel.
4. Release the keys, then choose **Stop analog speech** there, or
   **STOP** or **PATCH** on Stage. The app requests the previous values
   for controls the run still owns. Changes made by hand take precedence.
   The variation lasts for one run. Check the tuning and fine settings
   before saving the underlying patch as a scene.

Call starts muted. [Send instrument only](video-calls.md#send-just-the-ps-3300)
lets you send the checked synth input for this performance.
Stopping mutes Call before restoration. Changing
the microphone or synth input ends the performance. If either input
reports a stream error, the app stops and restores the controls it
still owns, even if the meter starts moving again. Check the named
input in Settings and start analog speech again when it is ready.
Check your mix before unmuting. The normal Call mix can include
your direct microphone or a loop, even when you used the synth
alone for this check.

To compare consonants, say “see, she, tea” at a steady pitch with
**Shared voice → Standard**. Stop, then try **Shared voice → Bright air**
at the same level. Keep tuning and sensitivity unchanged. Listen for
the difference between the first two sounds. Bright air changes
only how RIGHT's three resonators follow high frequencies. It is
an optional experiment in the source after Build 59. On Build 59
the [measured setting](performance-research.md#does-right-put-the-high-energy-in-the-right-place)
was available through a custom replay policy.

For a sentence with short gaps, choose **Start here → Transform →
Shared voice → Quick speech**. Keep Call private and choose **Keep tuning**
for the first comparison. Click **Start analog speech on Stage**.
Say “six red roses” at your usual pace. Listen to the instrument outputs.
Try it once hands free and once holding one key for a steady pitch.
**STOP** or **PATCH** ends the run. Try **Bright air** with the same
phrase if a vowel breaks up or a short sound comes out too sharp.

Quick speech releases the old note sooner on LEFT and CENTER. RIGHT
aims its three resonators higher for sounds like “s”. All three panels
make the sound. The [recorded comparison](performance-research.md#quick-speech-on-the-instrument)
uses saved speech to control the synth. The words still need a listener.

### When speech sounds much quieter than the keys

Stop the current run and lower the listening volume first. Open
**Start here → Transform → Shared voice → Stronger speech**.
Keep Call muted and choose **Keep tuning**. Click **Start analog speech
on Stage** and repeat a short phrase at your normal speaking volume.
Raise the listening volume gradually. Stop with **PATCH** before you
compare it with a key on the restored sound.

This choice lasts for one run. It gives LEFT and CENTER more level for
vowels. RIGHT waits for 35 ms of continuous quiet before lifting
its keys. If a sound starts again it can play on the next reading,
even just after release. Room noise can keep those keys held even
when the mixer closes. **Sensitivity**
changes how the microphone triggers the instrument. Leave it alone if
the app already hears you reliably. If one panel stays quiet, check
its channel switch and level. A hand-set limit still applies.

The [Stronger speech recipe](../scripts/measure/probes/stronger-speech.json)
raises the three mixer ceilings from 33, 24 and 14 to 60, 42 and 27
on the 0-127 scale. The result depends on the phrase and the instrument.
It can still sound quieter than a key. This leaves the original Quick
speech setting, other Stage voices and the Call mix unchanged.

### Tuning and restoring the sound after analog speech

**Unison** asks for equal temperament. **5 cent spread** asks LEFT
for -2.5 cents and CENTER for +2.5 cents. RIGHT stays at a target of
zero cents. Both options use all three panels' temperament pots and
require a measured table and edit buffer. The actual pitches depend
on calibration and drift. Keep tuning still bends FINE during speech.
The stop restores the 7-bit controls it owns. A value between steps
may return to the nearest step. The source after Build 59 also tries
to [restore FINE at 10 bits](performance-research.md#fine-after-a-voice-replay)
when the instrument is idle and the starting value is known. Check
the edit buffer before relying on the exact tuning.

This experimental setting drives the PS-3300 over MIDI. It opens no
computer voice monitor. Call is a separate output that can include your
original voice if opened. Leave it muted. For a processed return, stop the
experiment and choose **Vocoder** instead. See the
[hardware and listening comparisons](performance-research.md#speech-on-the-instrument).

### Check what someone actually understands

If you have a [private listening page](performance-research.md#prepare-a-private-word-check)
from two sets of saved instrument recordings, open `listen.html` in
your browser. It works with the workstation and synth switched off.
Choose a quiet headphone output and keep screen and computer audio
sharing off. The browser uses its own output, independent of Call.

1. Choose **Play once**. Write what you heard before anyone tells you
   the phrase. Choose **Lock answer** or **No words** if you heard
   sound but could not make out words. Mark phrases you knew or had
   already heard.
2. If the output was silent, use **No audio?** and check the route.
   **Stop**, Escape and hiding the tab also interrupt playback.
   **Try again** marks the attempt separately.
3. Choose **Save answers** to keep the first round on this computer.
   **Compare other takes** plays the same phrases with the other
   setting, one at a time. Leave the first answers as they were.
4. After both rounds, use **Reveal settings** and choose the matching
   `private/key.json` to compare your words side by side. Keep the
   answer file private. The page sends no answers to the workstation.

The first listen is the best check for unfamiliar words. A repeat
can tell you which sound you prefer, even if you recognize the phrase.

## Comparing the instrument and understanding speech

The two listening tasks need different tests. **Match a recording** follows
the voiced spectrum with the three panels. Its shape score ignores level.
Its motion score also subtracts each band's average error. Neither score
tests words. **Transform → Vocoder** uses the instrument as a carrier and
keeps consonants from the incoming speech.

For a private trial keep Call muted, use headphones, and start Vocoder on
Stage. Open Voices or return to Transform and enable **Speech focus**.
The switch belongs to the running vocoder. A new run or replacement input
starts with it off. It does not unmute Call. Recipients and recordings
can hear a recognizable part of the original voice, even during gaps in the
synth. This feature is unsuitable for disguising identity. The ordinary
Call mic balance controls the dry route outside Vocoder.

### Why the original correction could miss

Build 36 repeated the f1 spoken test in AB BA AB order with A standard and
B survey. On 69 common frames, absolute shape RMS averaged 4.140 vs 4.145 dB.
Motion RMS averaged 3.883 vs 3.921 dB. Both rankings reversed on the final
pair. Individual standard takes spanned 0.164 dB of shape error. The
between-take variation exceeded the difference of means.

The WAV solver fits three resonators together using a quadratic in log
frequency. The old correction inverted a separate, single-band calibration.
The survey also locates the strongest *harmonic* near each target, not the
continuous resonance. Two passes can agree on the same harmonic while
missing the true centre. Build 37 uses the solver's curve for WAV motion,
ignores deviations inside half the measured fundamental spacing and caps
the residual shift at two CC steps. It tapers to zero over four steps at
the edges of measured intervals. Stand-alone drafts keep the single-dial
calibration. A protected high Peak, waveform or different resonator drive
can still violate the response assumed by the solver. No tuning or
temperature changes are inferred from a speech comparison.

### Speech bench

Use the audio crate's check_speech example with four paths, in order,
for equal-rate, equal-length mono voice and instrument inputs and two
new output WAVs. It applies the live DSP and removes its known algorithmic
delay. No microphone, meeting or MIDI connection is needed for this check.

Speech focus mixes up to 68% of the aligned voice in each frequency bin,
ramping up between 100 and 320 Hz and down between 2.5 and 4 kHz.
It shares the vocoder window, level control and limiter, with a 25 ms
switch ramp. The effect trades some carrier character for articulation.

Local tests used the VocalSet spoken row excerpt at 48 kHz, trimmed from
100 ms before 4.5% of peak to at most 16 seconds. The carrier concatenated
seconds 2.45-6.45 from four recorded three-panel runs (Orbit36, Relay34,
relayTest31, relayTest32). The second group used the reverse clip order.
The four-second pilot with a narrower 38% mix was inconclusive. Results for
the 68% version use longer excerpts and do not isolate mix strength alone.

| Voices | Mean ESTOI, standard → focus | Whisper base word edits, standard → focus |
| --- | --- | --- |
| Female and male 1-6 | 0.588 → 0.702 | 22 → 2 of 217 reference words |
| Female 7-9 and male 7-11 | 0.593 → 0.704 | 28 → 17 of 143 reference words |

ESTOI improved on all 20 examples. Whisper compared lowercase word tokens
to its own reading of each unprocessed file (English, temperature zero).
That reading can be wrong. All speakers used one passage and the second
group reused the same instrument recordings. This is not a listening
test, spontaneous speech or a measurement through a conferencing codec.

For a local repeat use the same source voice, the standard edit and the
focus edit. The scoring script reads only local paths. Omit the checkpoint
argument to skip speech recognition.

```sh
cargo run --release -p ps3300-audio --example check_speech -- voice.wav carrier.wav standard.wav focus.wav
python3 scripts/measure/speech_focus.py voice.wav standard.wav focus.wav --checkpoint ~/.cache/whisper/base.pt
```

### Spoken phrases on the instrument

[Hear the first four A/B examples](audio/README.md#3-can-three-panels-follow-a-spoken-phrase).

Measured on Build 37. Three complete repetitions of each condition per reference. The first voice
used AB BA AB and the second BA AB BA, with A standard. Each row uses only
frames voiced in all six captures and the reference. The solver scores are
RMS dB and lower is closer.

| Spoken reference | Shared frames | Standard shape / motion | Survey shape / motion |
| --- | ---: | ---: | ---: |
| f1 | 69 | 4.042 / 3.773 | 4.011 / 3.792 |
| m1 | 141 | 4.533 / 3.819 | 4.522 / 3.833 |

All 12 runs returned to the starting raw CC and patch state, with 36 note
starts and 36 releases. No MIDI messages were refused or missing in the
captured logs. LEFT retained its high Peak setting. The three sawtooth
panels were at 4′, 4′ and 16′. The slight improvement in mean shape came
with slightly worse motion on both examples. Both differences fit within
the observed take-to-take variation. Keep A available. These results do
not isolate a causal effect of the new correction. No live microphone
speech or unmuted call was needed for either comparison.

### Rechecking the recorded comparison

In a repeated comparison, label each capture in playback order. A is
standard and B is the proposed correction. Supply one untrimmed WAV per
take with its own send log. For example, for two independent takes of
each condition use

```sh
cargo run --release -p ps3300-app --example compare_motion -- \
  --ab ABBA reference.wav a1.wav b1.wav b2.wav a2.wav
```

The [tool](../crates/ps3300-app/examples/compare_motion.rs) still scores
the same shared frames. It also checks which voiced frames each take
retained. It rejects repeated paths. The caller must check the files
are independent captures of the same performance, with the intended
note, complete logs and no unrelated playback. A copied file cannot
supply an independent repeat.

**How to read the result.** If any B misses a frame covered by any A,
keep A. An intermittent miss can count in both directions. The second
count asks a stricter question. Did every take of one condition miss
the frame while every take of the other had it? With at least two
repeats per condition, B must also lower both mean errors by more than
the larger repeat range for each measure. This is a cautious rule for
one reference. It cannot establish a general improvement or clearer
words. It never applies a patch.

On the original Build 37 recordings, F37 in ABBAAB order and M37 in
BAABBA order, all twelve send logs showed three accepted note starts
and releases apiece, zero refused messages and no lost entries. The
shared-frame counts and rounded group means matched the table above.

| Reference | Voiced frames | All six measured | None measured | A missed, B present at least once | B missed, A present at least once | Consistent difference either way |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| f1 | 117 | 69 | 37 | 7 | 8 | 0 |
| m1 | 149 | 141 | 4 | 3 | 4 | 0 |

The larger f1 gap is common to both settings. In those 37 frames,
204 of 222 return windows fell below the −65 dBFS analysis gate.
The remaining 18 passed the level check but yielded no pitch. For the
four m1 frames missed throughout, only two of 24 fell below the gate
and the other 22 lacked pitch. A missing estimate alone cannot show
a silent panel, a timing skip or an unintelligible word.

### Does the quieter part of the return change the result?

Reanalyzed the same 12 Build 37 captures offline, keeping the original
alignment. Tested a lower gate for the **return analysis only**. The
reference and the recorded sound stayed unchanged. Require an envelope
and a pitch within half a semitone of MIDI 48 in every repeat. With this
extra check even the baseline can have fewer frames than the table above.

| Voiced reference | Common at −65 dBFS | Common at −75 dBFS | Mean shape RMS at −75, A / B | Mean motion RMS at −75, A / B |
| --- | ---: | ---: | ---: | ---: |
| f1 | 65 | 103 | 4.149 / 4.118 dB | 3.989 / 3.991 dB |
| m1 | 140 | 141 | 4.523 / 4.517 dB | 3.824 / 3.840 dB |

The means here use the example's printed per-take errors. In f1, 29
of the 37 frames previously missed by all six takes recovered the
expected pitch throughout. Across those same positions, A recovered
90 of 111 individual observations and B recovered 91. The extra
38 common frames also include frames that only some takes missed.
On those extra frames alone, A and B had mean motion errors of 3.996
and 4.020 dB. In m1 none of the four universally missed frames
recovered. The small shape differences remain inside repeat variation.

**Negative control.** Take 40 windows per capture, 25 ms apart,
from 1,000 to 25 ms before the logged note. Across those 480 windows,
the lower gate increased detected envelopes from 65 to 83. None had
the expected pitch at either gate. A quieter gate alone can score the
wrong sound.

**Pitch control.** Inspect indices 0, 92, 104 and 138 in f1 and
0, 34, 130 and 137 in m1. These returns cleared the lower level gate
but still lacked pitch. In the original 5,908-sample pitch windows
at 192 kHz, the largest normalized square difference function peak
across these 48 misses was 0.589. The smallest selected peak across
57 neighboring positive controls was 0.616, with the
[tracker threshold](../crates/ps3300-audio/src/gesture.rs) at 0.60.

An independent check swept MIDI 47.5 to 48.5 in 0.025-semitone steps.
Choose the strongest sum of the first 12 harmonics. Compare its power
to the mean of two sums shifted half a fundamental each way. With a
Hann window the largest contrast before the note was 6.14 dB. All 18
later f1 misses exceeded it, but only four did using a rectangular
window against its own pre-note maximum. None of the six m1 readings
at index 34 exceeded the Hann maximum. Neither voice had a reliable
onset at frame zero. Keep the current score and live tracker. These
checks do not identify which panel sounded or measure intelligibility.

### Call mute across input changes

A Stage change can replace the audio source feeding PS-3300 Call. In Build 37
the toolbar could still say **Call muted** while the replacement output reported
`private: false`. The watcher recreated gain controls with an independent,
unmuted privacy flag. This also affected recovery after an audio device restart.

This is fixed. The replacement stream now receives the original shared controls before its
first callback. The regression in `ps3300-audio/src/call.rs` follows a changed
mic through the watcher, checks silent samples and the muted buffer count,
then simulates device loss and verifies mute and unmute after recovery.
On the signed build, switching from the interface to Vocoder on the real
PS-3300 kept 7,120 of 7,120 observed output callbacks muted. Five underruns
and one resync occurred during startup. These counters do not measure
speech intelligibility or confirm what a remote listener hears.

### Make the instrument speak

For a first listen, choose **Stage → Vocoder → Clear**. In Voices or
Transform, enable **Fine articulation** and leave **Speech focus** off.
A voiced syllable needs a carrier. High consonants still come from the
microphone. The two switches reset when the vocoder starts a new run.
Speech focus adds recognizable voice and can be enabled separately.

Fine articulation takes the microphone magnitude at individual FFT bins
and the synth phase, with a gain floor referenced to the recent carrier
peak. The transition covers 100-320 Hz and 2.5-4 kHz. This can reduce
the character's formant shaping in that range. Test with the same
check_speech example, adding --detail before the four paths. The final
WAV then contains articulation alone instead of Speech focus.

On the same two groups above, mean ESTOI moved from 0.588 to 0.599
and from 0.593 to 0.606. Whisper base edits were unchanged at 22 of 217
and fell from 28 to 25 of 143. Both groups informed development. These
are comparisons on existing recordings, with no evidence yet of a
comparable change in a live conversation.

With Call muted, **Unmute Vocoder only** enables the current processed
stream. Its replacement starts muted, including a return to the direct
mic. The persistent mute marker stays in place. This protection applies
to that button, not to an already unmuted general mix. Vocoder playback
starts with at least 16 ms of buffering at normal device rates. A
privacy flush preserves the lag learned from underruns.

### Tracking gaps on PS-3300 Call

The machine uses microAUDIO 722 inputs 1 and 2 at 192 kHz. Each vocoder
hop spans 256 frames. In a 90-second muted Clear run on Build 41,
the 51-54 second observation interval included a 35.5 ms worker wait,
a 37.3 ms backlog, two Call underruns and a Call resync. The mic feed
inside the vocoder separately reported three underruns and three resyncs.
Both interface inputs reported zero dropped frames. These are cumulative
maxima and counts, not a trace of the order of events within the interval.

The worker used to consume old synth blocks against the latest microphone
position during catch-up. Build 42 maps each synth block to the matching
mic position on the shared stream clock, allowing two average mic callback
blocks of headroom (capped at 20 ms). Different devices, unequal rates and
missing stream clocks retain the rate-converting reader. A short paired
read is padded with silence and counted. The polling interval request
is 750 µs. Scheduling can still delay the thread beyond that interval.

The virtual PS-3300 Call output starts the Vocoder feed at 40 ms, up from
16 ms. This adds 24 ms to that path. It leaves the direct mix and local
monitor targets alone. The Call buffer is only part of end-to-end latency.
Inspect list_audio_inputs → call_output for the output counters and
vocoder_timing for the worker maxima, paired hops and mic counters.
Compare within a run since replacing a stream resets its counters.

Fine articulation now attenuates frequencies below 220 Hz and emphasizes
1.27-3.2 kHz, returning to unity by 5 kHz. This is an opt-in adjustment.
On the same 20 speech examples, recognition edits went from 47 to 41
of 360 reference words. The two mean ESTOI scores moved from 0.599 and
0.606 to 0.600 and 0.608. These are development samples, not independent
validation or a measure of intelligibility in a remote call.

Build 42's 90-second live-input run in a mostly quiet room ended at
34,124 muted callbacks and 68,460 clock-paired hops without an underrun
or resync. The largest wait was 28.8 ms. During an active paired_A replay,
the separate 48 kHz feed instead reached seven mic short reads, four
resyncs and one output underrun by the last sample before teardown.
The observed maximum wait was 43.1 ms. A quiet check alone misses this.

### Waking the worker and checking the route

The synth callback now signals one registered worker after publishing audio.
The worker registers before checking the sample count again, with a 10 ms
fallback timeout. A different-rate or separately clocked mic reader starts
with a 24 ms target and 6 ms tolerance. That extra margin applies to replay,
not to the shared-clock path on this interface.

In a Build 43 paired_A replay, the last observation while the vocoder was
active showed no mic or Call underruns. After the producer closed, Call
reported a short read before the watcher switched back. Build 44 fades
the final 2 ms of an explicitly closed Vocoder source, pads the end with
silence and reports drained_buffers separately. A source still open when
it falls behind continues to increment underruns.

With Clear and Fine articulation enabled and Speech focus disabled,
the live Zoom local microphone test had zero observed mic and Call
underruns or resyncs. The listener reported a surprisingly natural voice.
In a separate paired_A replay, 11 seconds of the virtual PS-3300 Call
input at 48 kHz matched the time-aligned vocoder track at r = 0.989,
the replayed mic at 0.326 and the synth input at 0.474. Each comparison
uses the peak absolute cross-correlation lag, then Pearson correlation
on that segment. This checks the virtual device upstream of Zoom.
It cannot identify a remote listener's signal or prove what Zoom played
during the earlier live phrase.

For a more obviously processed comparison, keep the voice blend off,
turn off Fine articulation and choose Machine on Stage. The general
voice-mix control does not apply while the effect owns the Call feed.

Build 44's 26-second paired_A hardware replay reached 1,508 CCs. The
sampled run showed zero mic or Call underruns and resyncs. The subsequent
90-second muted live-input check reached 34,132 callbacks and 68,450
paired hops without a reported gap despite a maximum wait of 39.8 ms.
Longer sessions and remote calls still need verification.

To check it yourself, start Vocoder from Talk / Stage, then open Start here →
Transform → Private call check. Choose Clear, Machine, Choir or Whisper
beside the meters. This changes the saved Stage voice. Fine articulation
and Speech focus reset on each run. The muted hardware check switched
from Clear to Machine and back. Returning to Patch stopped the vocoder
and restored the initial patch and controller values in app status.

### Compare how much microphone sound comes through

With Call muted, start Vocoder in Talk / Stage. Open Voices or go to
Start here → Transform → Private call check. Try Machine with **Synth
only**, then switch to **Consonants** on the same Stage voice. The
three choices affect the whole vocoder mix, including calls and recordings.

- **Synth only** is the default on a new live Vocoder run.
  The microphone shapes the synth. Both microphone paths start closed.
  Switching back from another blend fades those paths out over 25 ms.
  Some words can lose clarity, especially S and T.
- **Consonants** allows high microphone sounds through even when the
  synth is silent.
- **Speech focus** adds recognizable speech to help listeners follow words.

Fine articulation works with any of the three. Changing the blend takes
effect on a live call. Use Call mute for privacy. Speech can still be
recognizable through a modulated synth, and the effect has a short tail.

The offline paired_A regression switches between the three modes during
vowel and sibilant excerpts. With a digitally silent carrier, Synth only
produced exactly zero after settling, both with and without Fine articulation.
The vowel produced output with a test carrier. Speech focus passed the
vowel and Consonants passed the hiss with the carrier silent. An analog
noise floor can also act as a carrier. Live intelligibility and Zoom
playback still need a listening comparison.

### Read the Call mix meter

Open **Transform → Private call check**. While muted, **Mix before mute**
shows the peak of the combined signal after the output level and limiter.
Compare it with the Mic and Synth meters. With Synth only selected, a
moving Mic meter and a quiet mix can mean the vocoder needs more synth
signal. Check the synth input before adding direct speech.

After unmuting, the output discards old samples and waits for fresh
audio. The guide now shows that wait until a callback passes the gate.
If it persists, check both input streams. **Call output open** describes
the local route. In Zoom or another client, select PS-3300 Call as the
microphone and verify it separately.

In Call status, read `mix_peak_dbfs` only while live. It measures the
latest buffer before mute. `private` is the requested gate state and
`last_buffer_muted` says whether the gate silenced the last buffer.
In the offline test a −6.02 dBFS mix delivered zeros during mute. The
first fresh buffer through the gate measured −12.04 dBFS.

### Unmute the mix you checked

In **Start here → Transform → Private call check**, read the button
before unmuting. It identifies a direct mic, a direct mic at zero gain,
a vocoder mix, or a mix without a separate microphone. A vocoder mix
can contain recognizable speech. Changing levels or speech settings on
an open stream affects the call immediately.

Unmute now applies to the current PS-3300 Call stream for both the
direct and vocoder paths. Opening another stream requires a new click,
even if the device name is unchanged. The saved mute marker remains in
place for the next launch. If the mix changes while you are reviewing
it, check the new meters before trying again. These controls apply to
this app's output. A client using a physical microphone can still hear it.

The offline regression replaces a microphone with another of the same
name, checks the stale request before and after the output reopens,
and restarts the output with the same settings. It also checks a level
change between review and unmute. The replacement stream stays muted.

For an assistant-led check, follow the [Call routing guide](video-calls.md#ask-an-assistant-what-is-reaching-call).
The app and MCP both distinguish the microphone attached to the current output
from the saved voice mix. While inputs change, wait for the new route before
calibrating or unmuting.

### Recovering from a callback stall during Private call check

A mute request remains pending even when mute and unmute both happen
between output callbacks. The mixer remembers the first permissible
source sample on each feed. After the quarter-second refill, a larger
output request waits for more samples if necessary. The direct mic has
its own refill threshold at its own input rate. A stalled zero-gain mic
does not hold up the synth, and raising its gain cannot bypass the wait.

Three synthetic tests reproduced the missed mute interval, an oversized
first buffer and a stalled zero-gain mic at twice the synth rate. They
exercise the local mixer. External routing and hardware timing still
need live verification.

### Independent clocks and short reads

With 128-frame input packets and 512-frame output requests at 48 kHz,
a synthetic input clock running 500 parts per million slow ran dry at
pull 500 (counting from zero). The original correction threshold was
432 frames. The output needed 512 just to finish one callback. The
reader now starts adjusting earlier when little audio remains in reserve.
It keeps the same starting latency and adjusts by at most one frame per pull.

The offline regression exercises 128/512, 512/512, 128/256 and 256/128
input/output frames at both +500 and −500 ppm. Each case includes a
100 ms output stall halfway through 12,000 pulls. A constant input
makes any inserted silence detectable. The expected result is one
resync per stall, no underruns and no target latency growth. This test
does not establish the cause of a particular audible skip or measure
the sound of individual frame corrections.

### Large microphone buffers at a different sample rate

The offline microphone test found a second limit on drift correction.
At 192 kHz input and 48 kHz output, each 1024-frame request consumes
4096 microphone frames. At 500 parts per million of clock skew, the gap
changes by about two input frames per request. A correction of one frame
per request fell behind. With a slow input and 128-frame packets, the
test ran dry at pull 125, counting from zero.

For rate conversion where a 600 ppm adjustment exceeds one input frame
per block, the reader now spreads the correction across the block using
the existing cubic interpolator. The adjustment is capped at 600 ppm
(about one cent). Same-rate audio keeps its existing path. The nudge
counter counts integer corrections only.

The regression covers 24,000 output requests across four sample-rate
pairs at both signs of 500 ppm. Each case includes a 100 ms output
stall. A separate 1 kHz test checks cycle count and adjacent sample
changes through block boundaries. These checks exercise the local reader.
A meeting client's processing, device latency and audible quality still
need live checks.

### Repeat the focused offline checks

This subset skips screenshots, `stdio_clean` and `live_path_threads`.
Before merging, run `cargo check --workspace`, `cargo test --workspace`
and `cargo clippy --workspace --all-targets -- -D warnings`.

Run `sh scripts/check-sound-lab.sh` from the repository root with the
locked Rust dependencies already cached. It checks Sound Lab journeys,
preset saving, microphone routing, vocoder operation, scheduling, MIDI
encoding, audio fixtures and app/MCP parity, then runs workspace Clippy.
It reports passed and ignored counts and fails on an empty test binary.
The script leaves ignored tests disabled. It does not install or launch
the workstation.
