# The window

Run `ps3300` and the window opens: the synth's front panel, its patch bay and keyboard, with a toolbar above.
Turn a knob on screen and the synth's knob follows over MIDI.

![The window at its launch size, 1560 by 980, with no synth connected](../crates/ps3300-app/tests/snapshots/workstation_default_window.png)

The window is also where a person takes the synth back from an MCP client.
Any knob, key, Undo or PANIC here ends that client's [control](control-and-safety.md#control).

## Open the window

`ps3300` with no mode flag opens the window, starts the engine and serves MCP on port 3300 by default.
[Getting started](getting-started.md#4-start-the-workstation) lists the run modes and flags.

The window opens at 1560 by 980 and goes no smaller than 900 by 600.

If the banner is amber, check that the PS-3300 is on and connected over USB.
With MIDI enabled, the workstation checks for the instrument every two seconds.
While disconnected, you can edit the local patch. The on-screen keys stay silent.

![A first launch: no synth found, the INIT PATCH loaded](../crates/ps3300-app/tests/snapshots/workstation_first_launch.png)

## Toolbar

The toolbar is two rows in a window 1400 wide or more, as long as both fit.

| Row | Left to right |
| :--- | :--- |
| First | the program's mark and `PS-3300`, PANIC, Settings, Record, Keep 60 s, connection light, port picker, MIDI mode, MCP, Undo, Redo, A/B, **Start here**, **Find a Sound**, the last notice |
| Second | Program display, < and >, PULL, SEND, Preset, Save as, Save, Macros, XY Morph, the views, Cords, Speaker saver |

In a narrower window it takes three rows, and **Talk / Stage**, Vowels, Voice Field and Glass move into the **Talk / Views** menu.

![The window at its minimum size, 900 by 600, with the toolbar in three rows](../crates/ps3300-app/tests/snapshots/workstation_min_window.png)

### Record

See [Record the PS-3300](recording-guide.md) for the **MIC TRACK** switch,
the difference between **Record**, **Keep 60 s** and **Loop**, and how
to find the WAVs. [Listen to a phrase beside two synth takes](player-guide.md#compare-a-phrase-by-ear)
with a local browser.

**Record** writes the synth's own sound to a WAV, in the toolbar and in Stage Mode. While it runs the button is red, reads **Stop** and counts the time. Nothing is recorded until you press it.

- The file is the interface's signal as it arrives, mono, 32-bit float, with no gain, limiter or mixing. The synth's interface is opened at the highest rate it offers: 192 kHz on the microAUDIO 722. Another program using that interface sees its rate change.
- **MIC TRACK**, in Stage Mode, also writes the microphone, as a second file that begins at the same moment. It is off by default and remembered. The synth's file is the same either way.
- While [Vocoder](tools/voice-and-stage.md#vocoder) runs, its words are a third file, `vocoder.wav`. Start Vocoder first, then Record. That file ends when Vocoder does, and the others go on.
- What the [looper](tools/voice-and-stage.md#the-looper) plays is a file too, `loop.wav`, in a take where it played at all. `synth.wav` never has the loop in it.
- **Keep last minute** (**Keep 60 s** in the toolbar) saves the last 60 s that were heard, for a sound made while nothing was recording.
- **Show files**, in Stage Mode, opens the folder of the last take.

Each take is a folder named for its time, such as `2026-12-18-215500`, under `recordings/sessions` in the app data folder (on a Mac, `~/Library/Application Support/ps3300`). It holds `synth.wav`, `mic.wav` with MIC TRACK on, and for a recording the `manifest.json` that [`replay_session`](tools/sessions.md) reads. The disk cleanup never removes these folders.

A recording ends when you press Stop, close the window, or reach an hour. An assistant cannot stop it. It goes on through PANIC, modes and patch changes. If the program is killed, the take is kept up to its last second and finished the next time the window opens.

If an older take lists `Demo synth` as its input, its synth track came from software.

In Stage Mode the time of the take turns orange, with a word on why, when the input clips, stops delivering, or loses samples. Stop gives the length of the synth's file and warns about a short file. It also reports input gaps and stream errors that cleared before Stop.

In **SET UP → RECORDER**, [COMPARE TAKES](recording-guide.md#compare-the-keyboard-takes-privately) lets you choose two finished Record sessions, label the characters and line up the first keys. The local player opens paused in your browser. Its **Stop** controls playback independently of PANIC.

### Connection light

The light says whether the window reaches the synth. Hover it for the port name.

| Light | Meaning |
| :--- | :--- |
| Green | Connected |
| Amber | Offline. Check the banner for the reason. |
| Red, flashing | The synth's [MIDI mode](glossary.md#midi-mode) does not match the window's |
| Red, with STOPPED or STALLED | Nothing from the window reaches the synth. The red line in the [banner](#banner) starts `Turn the synth's volume down by hand` and says what to do next |

The port picker reads **Auto (PS-3300)** until you choose a port.
The MIDI mode label reads `Multi-channel, ch 1` once the synth has answered, and adds `not confirmed` before. In a narrow window it is shorter: `Multi, ch 1`, or `Multi, ch 1?` while it is not confirmed.
[Getting started](getting-started.md#turn-on-multi-channel-mode) shows how to set the synth's mode.

### MCP pill

The pill reads `MCP :3300` while the server listens.
It pulses for a moment after each tool call, and stays amber while an [assistant](glossary.md#assistant)'s job holds the synth.
`MCP OFF :3300 in use` means another process has the port, and no client can reach this window.

### Undo, Redo and the notice

Undo and Redo step through every change to the [live patch](glossary.md#live-patch), the window's and every assistant's.
What a sentence, a Stage mode or another run moves is no step. It goes back by itself as the run ends.
Hover Undo to see what it would take back.
While Settings or Set up is open, Undo and Redo work in the text field
you are editing. Close the window to undo or redo a patch edit.
Changes to settings save automatically.

| Action | Keys |
| :--- | :--- |
| Undo | Cmd+Z or Ctrl+Z |
| Redo | Shift+Cmd+Z or Shift+Ctrl+Z |

The notice at the end of the first row shows the last message for 4 s. A reply from the synth stands there in its own words, such as `The synth took the sound.`

A key the window could not play, or a Stage SENSITIVITY the running mode could not take, also stays in red in the banner.
It goes when you click its **x**, when a key sounds, or when a later action reports that it went through.
The lines icon beside the patch name opens the last 50 notices, newest first, refusals in red.

### Two clicks to commit

SEND and turning the speaker saver off need a second click within 4 s.
SEND turns red and reads `SEND?`.

WRITE opens a separate review. Check the slot, then choose **Replace**
with that slot number within 4 s. **Cancel write** leaves it alone.
Pressing WRITE again only opens the review. Undo cannot restore a stored program.

## Who is driving

The driver strip beside the patch name says who is playing the synth right now.
It turns amber while an assistant, a MIDI file or a measurement holds it.

![An assistant measuring: the strip says what it is doing, the note and the time, and asks for hands off](../crates/ps3300-app/tests/snapshots/workstation_agent_measuring.png)

| Strip | Meaning |
| :--- | :--- |
| Amber, filled, `ASSISTANT` | An assistant's take, MIDI file, trajectory or audition is playing. It says what it is doing, the note and [panel](glossary.md#panel), and the time. |
| Amber outline, `ASSISTANT` | An assistant called a tool in the last 10 s: `last call 3 s ago` |
| Cyan outline, `YOU` | The window's own trajectory is playing |
| Cyan outline, `STAGE` | A Stage mode or a saved sentence plays from your keys. Press **Stop** beside it to end it. A sentence stopped with a key down says `Release the keys to finish`, and **Stop now** ends it at once. |
| Empty | Nothing else is playing the synth |

- During a measurement or a replay it starts `Recording: hands off`. Hover it for the tool and session.
- **STOP (PANIC)** on the strip stops whatever is playing. Its tooltip reads `Stops everything: all notes off, the measurement, the trajectory and the MIDI file.` See [PANIC](control-and-safety.md#stop-everything-panic).
- **Stop file** shows beside it while an assistant's MIDI file plays. It ends the file alone, and keys you hold keep sounding. A file that only plays notes [plays on when you move a knob](control-and-safety.md#the-window-always-wins).
- While an assistant holds the synth, the banner's border, the panels it plays and the MCP dot turn amber too.
- A `replay_session` holds the strip for the whole replay.
- While nothing plays, the right end of the strip names an audio input the workstation is waiting for, in amber: `Waiting for the synth input microAUDIO 722`. Hover it for why. It opens by itself when it is there: [When an input is missing](control-and-safety.md#when-an-input-is-missing).

![The strip at the smallest window, waiting for two inputs](../crates/ps3300-app/tests/snapshots/workstation_min_window_waiting_for_inputs.png)

### A suggested change, and the way back

When an assistant suggests a change, a strip under the toolbar says what it would move. Nothing is sent
until you click, and the knobs it would move have a ring.

![A suggested change on two controls, with the button that makes it and the way back](../crates/ps3300-app/tests/snapshots/change_strip.png)

- **Do it** makes the change, as one undo step. **Not now** puts it away. **See them** lists each control, old and new.
- **Back to your sound** returns to the sound from before the first change an assistant made, and ends a gesture that would move it again. What you changed since goes too, but not what you [keep](tools/patches-and-presets.md#keep-what-is-good). Undo brings the other one back.
- **Keep this sound** makes the sound as it is now yours. So does putting in a whole sound yourself: a preset, a performance, a scene or a program.
- **Keep a part of a take** asks for one part of something played earlier, such as its attack, and leaves the panels you name alone. Once something was played, it is in Macros too.

A suggestion can bring a [movement](tools/voice-and-stage.md#play-a-movement) with it, such as your
humming. The strip says which panels follow it, and **See them** lists from where to where each
control moves and where it goes back to.

![A suggested change that LEFT and CENTER follow a movement after, with each control listed](../crates/ps3300-app/tests/snapshots/change_strip_follow.png)

After **Do it** the movement starts with the next key, on the synth or on screen, and plays until you
end it:

- **Stop Rising hum**, with the movement's own name, puts what it moved back and leaves the change. On Stage, where the strip is not shown, **PATCH** does that, and so does a pedal that turns the mode off.
- **Undo** takes back the movement and the change in one press. A knob the change had moved then stands on its MIDI step, as after every undo, within one step of where your hand had left it.
- **Back to your sound** ends it and returns to your sound. With no key down each knob is exactly where it was, and the notice says when one is not.
- A Stage mode, a scene, opening a performance, PANIC and closing the window end it too.

What an assistant plays stops for **Do it**, as for any use of the window. A run of the assistant's own then
leaves the knobs it moved on their MIDI steps, and if the assistant had changed nothing before, that is the
sound you go back to. While something else of yours plays or runs, or an assistant's MIDI file of notes
alone, **Do it** is refused with why, and nothing is changed.

## Banner

The banner above the front panel shows the patch name, two lines of its description, and anything that needs you, most urgent first.

A sound read from the synth is named by its slot and name, for example `A-05: Brass`. With no slot known it reads `Synth edit buffer: Brass`, or `Synth edit buffer` when the sound has no name either. PULL and a program change on the synth clear the previous drawing and instructions when they bring in the new sound. On connection you may still see the plan from the editor or a previous workstation session. USB has no record of your physical cords.

- A red line when nothing reaches the synth, when the synth did not confirm a PANIC, or when it refused a SEND. Each stays in full until it is resolved. After a PANIC without an answer it reads `Turn the synth's volume down by hand. PANIC is not confirmed, so the synth may still sound.` When another red line already says to turn the volume down, it reads only `PANIC is not confirmed, so the synth may still sound.`
- The last refusal, in red with an **x**.
- An amber line while no synth is connected, or while MIDI is off or held by another program.
- A red line for a MIDI mode mismatch.
- An orange SPEAKER SAVER line for each volume the [speaker saver](control-and-safety.md#speaker-saver) capped.
- How to patch the cords, then a count such as `2 cords to patch`. **Show cords** opens the physical wiring checklist. See [Patch bay](#patch-bay).

The banner shows three of these lines. With more, **Show all** on the third line opens the rest, and **Show fewer** closes them.
Click **more** to read the whole description.

## Front panel

The front panel is drawn from Korg's photo of the PS-3300 and scales as one picture.

- **Knobs:** drag up or down. Hold Shift for fine steps. Double-click to reset. One drag is one Undo step.
- **Scroll and arrow keys:** the knob under the pointer turns with the scroll wheel, 10 steps a notch or 2 with Shift, and with the up and down arrows, 8 steps a press or 1 with Shift.
- **Value tag:** while a knob turns, a tag above it shows its name and value on the knob's own dial, 0 to 10 or -5 to +5.
- **Switches:** click to turn on or off.
- **Selectors:** click or drag to step.
- **The orange dot** beside a knob marks the value stored in the loaded [preset](glossary.md#preset). While a Stage mode runs, the dot beside CH-1, CH-2 and CH-3 VOLUME is the level the mode plays at now. The knob stays where you set it, and once you turn it the mode goes no louder: [The mixer while a run plays](tools/voice-and-stage.md#the-mixer-while-a-run-plays).
- **A white bar** at a control says that you [keep it as it is](control-and-safety.md#the-knob-you-touched): what an assistant, a mode or a gesture changes leaves it. Your own hand still moves it. Hover it and the tip says so.
- **MG1, MG2 and S&H lights** blink at the rate their knobs set. Fast rates read as steady.

Hover a knob for its name, its value on the dial and the CC value sent.

![A knob turned at the minimum window: the tag reads its dial value](../crates/ps3300-app/tests/snapshots/workstation_min_window_knob_value.png)

[Knob laws](hardware.md#knob-laws) says what each value does on the synth.

### Not on MIDI

TOTAL VOLUME, PHONE LEVEL, LIMITER A and B and KBD SELECT are drawn, but the window cannot turn them.
They are set by hand on the hardware, and hovering one says so.

### Keyboard

The 49 keys run C3 to C7. A key sounds on all three panels from the moment you press it until you let go.
Slide along the keys with the button down and the note follows.

The computer keyboard plays too, while no text field has the focus:

| Keys | Play |
| :--- | :--- |
| A S D F G H J K L ; ' | White keys, from C4 |
| W E T Y U O P | Black keys between them |
| Z and X | An octave down or up, from C3 to C6 at A |

A key whose release is lost, say when the window stops drawing, stops by itself within 1.5 s.
A PANIC silences held keys; a key still down stays silent until pressed again.
The computer keys do not play in Stage Mode, so a stray key there cannot stop an assistant's run.
Keys light by who plays them:

| Colour | Played by |
| :--- | :--- |
| Teal | An assistant or a MIDI file |
| Peach | Your keys in this window |

Notes played on the synth's own keyboard do not light.

### Channel badges

Each panel shows the MIDI channel it listens on: `LEFT CH 1` in multi-channel mode, or `LEFT shared CH 1` in single-channel mode with the Global channel at 1.
The mixer listens on the Global channel and reads `MIXER CH 1` there.

## Patch bay

**A line is a wiring plan.** Dragging changes the drawing. The PS-3300 FS
does not report either end of an analog cord over USB. A preset, SEND
and an assistant can change supported controls and suggest cords.
You make the jack connections on the instrument.

1. Drag between two jacks. The new line pulses. **Show cords** lists
   the source and destination.
2. Match both ends on the real instrument. Follow the instrument manual
   for physical connections. Tick **I plugged it in** for that row only.
   If you remove the cord, untick **Marked**.
3. If you hear no change, check the destination panel. For external
   pitch or cutoff modulation, check the corresponding modulation
   switch and **EXT** amount. Off or zero can hide the effect. Check
   that the source is moving and that you can hear that panel.
4. Right-click a jack to remove its lines from the drawing. Unplug
   the actual cord separately. **Cords** adjusts the opacity of the
   drawing. Neither control changes the sound.

![A planned cable with its destination settings and a built-in alternative](../crates/ps3300-app/tests/snapshots/cord_plan_min.png)

**Follow a line in a busy patch.** Click either jack on a drawn cord.
With several cords on the panel, the checklist shows only the ones at
that jack. Both ends light up in cyan and the other lines fade. **All
cords** brings back the full list. Clicking a jack changes no marks.

![Checking a saved LEFT to CENTER drawing with the rest of the panel dimmed](../crates/ps3300-app/tests/snapshots/cord_review_min.png)

**Without a cord.** For MG1 on LEFT to move LEFT cutoff, use LEFT's
cutoff modulation switch and its MG1 amount. For pitch use frequency
modulation and its MG1 amount. For the resonators use peak frequency
modulation by MG2. These are built-in controls. The same knobs on
CENTER use CENTER's generators. They cannot carry LEFT MG1 to CENTER.
Drawing a cord never engages these controls automatically.

**What the app knows.** A tick belongs to the drawing. A preset,
scene or undo can bring back old ticks. Check the two jacks before
relying on any saved mark.
An assistant's wiring instructions clear when you replace the plan.
[An optional audio test](tools/cords.md#check-cords-by-ear)
plays notes and looks for a change at a supported destination. It
cannot identify the exact source jack or find unlisted cables. The
check stops before playing if returning a knob would
round its value. Check the real plugs by hand in that case. A stopped
test can leave the test sound active. Check the sound before playing
again.

## Programs

The program display shows the synth's current [program slot](glossary.md#program-slot), A-01 to P-16.

| Control | What it does |
| :--- | :--- |
| < and > | Step to the previous or next bank |
| PROG 1 to 16 | Recall that program in the bank |
| PULL | Ask the synth for its [edit buffer](glossary.md#edit-buffer) and load it as the live patch. Undo brings yours back. |
| SEND | Send the live patch to the edit buffer as a [41h dump](glossary.md#41h-dump). Two clicks. |
| WRITE | Review the slot, then confirm replacement. The workstation saves a backup first. |

SEND starts from the last edit buffer the synth sent, so bytes the window does not map stay as they were. Before any has arrived it starts from a blank image.
WRITE follows the [slot backup steps](control-and-safety.md#program-slot-backups).

### Presets

**Preset** opens the library, grouped by category.
Hover a preset for its description, tags and file. A row starting with
**Play** starts a gesture and says whether it includes notes. Choose
**Patch only** to load those settings without starting the gesture.
To save, type a name in **Save as** and click **Save**. The live patch goes into the preset library under that name.
While a sentence or a Stage mode runs, that is your own sound, without what the run moves.

### Macros

| Macro | What it does |
| :--- | :--- |
| Start here… | Opens the list of things to do: create, play, transform, discover and learn |
| Sound Lab… | Opens the [Sound Lab](sound-lab.md): panel variations, measured sounds and program writes |
| Sound idea… | Opens the Sound Lab at a sound sketched from a few words |
| Find a Sound… | Opens [Find a Sound](find-a-sound.md) |
| Keep a part of a take… | Takes one part of something played earlier, such as its attack, and leaves the rest. It is there once something was played. |
| Keep as it is… | Opens the [Keep window](#keep): it holds the attack or a panel still while the rest changes, takes back only what an assistant changed, and repeats a movement you show on the synth's knobs |
| Movement… | Opens a window that shows how a sound swells, brightens and bends over time |
| Play Cluster to Chord | A drifting cluster settles into a wide E flat major chord, one panel after another |
| Link LEFT, CENTER and RIGHT | Edits LEFT, CENTER and RIGHT together. Choose **Unlink panels** above the instrument to edit just one again. |
| Copy LEFT to CENTER and RIGHT | Copies the left panel to the other two |
| 1977 Drift | A seeded 3 cent drift on all 36 TEMPERAMENT ADJUST knobs. A sentence that is [put in tune](planned-speech.md#play-a-phrase-from-the-keys) keeps it. |
| Equal Temp | Equal temperament on all panels |
| Reset Pitch | FINE, COARSE and TEMPERAMENT to 0, as SHIFT + PROG 15 does |
| Init Panels | Initializes the three panels, as SHIFT + PROG 16 does |

### Movement

![The Movement window while a key plays a changed Rising hum: a bend pulled into its pitch, and orange where the synth stops short](../crates/ps3300-app/tests/snapshots/movement_plays_min.png)

A movement is a few lines over time: loudness, brightness, pitch and strikes. The window shows the ones it has. **Draw…** beside the movements in [Play from the keys](player-guide.md#keys-or-words) opens it on the one chosen there.

- **Hear it** plays it on the sound that is on the synth. Hold a key: on the synth, on the screen or on the [computer keyboard](#keyboard). **Stop it** puts the sound back.
- The tick by a strip's name says whether that part is heard. Take it away and the sound stays as it is there, and the strip goes dim. Once **Loudness** has no tick, a line under **Strikes** says how fast each dies away. Tick it to hear that in place of the loudness.
- **Depth** sets how far it goes. **Speed** sets how fast, from quarter speed to double speed; the seconds under the strips are those of the movement as drawn. **Backwards** plays it from its end to its start. The ticks and these three are taken at once while it plays, and it goes on from where it is. At its end, **Backwards** takes it back if you still hold the key.
- Drag a line up or down. Where a line shows points, the one you drag moves alone. Where its values are too close to show, the line bends around the place you took hold of.
- Drag along a strip to draw that stretch anew.
- Hover a strip to read a value. With **Depth** under 100% it says in brackets what you hear of it.
- Click in **Strikes** to add one, drag one to move it, and click one to take it out. Where there is a Loudness strip, that sets how loud each strike is. Where there is none, the time under their name is how long each takes to die away.
- **Smoother**, **Bigger** and **Smaller** change a whole strip. **Undo edit** and **Redo edit** are the window's own: the Undo in the toolbar is for the patch.
- **Orange** is where the sound on the synth cannot go as far as the line. It stops short there.
- **Keep it** saves a new movement under a new name, as it is drawn: every part, forwards, at its own speed. The one it was made from stays as it was. What you do not keep is gone when the app closes. To keep the ticks, **Depth**, **Speed** and **Backwards** as you hear them, keep a performance while it plays.

For a movement from a recording of your own press **From a WAV…** beside **Draw…**. An assistant makes one with [voice_to_gesture](tools/voice-and-stage.md#voice_to_gesture) and `save_expression`.

### Keep

**Macros > Keep as it is…** opens the Keep window. Use it when you like a part of the sound and want the rest to go on changing. What you keep stays as it is for an assistant, a Stage mode, a gesture and Find a Sound, until you let it go or close the app. Closing the window lets nothing go.

- **Keep this attack** holds how the sound starts: attack, decay and EXPAND on all three panels. **Keep LEFT**, **Keep CENTER** and **Keep RIGHT** hold every knob and switch of that panel. A button is lit while it keeps, and a second press lets go. On the front panel a white bar marks each control that is kept.
- **Also kept** names what an assistant was asked to keep, such as a single knob, with **Let go** beside it.
- You still move what you keep: with your hand, a preset or a scene you load, Undo and the XY pad.
- **Undo the assistant's change** puts back the knobs and switches an assistant moved. What you moved since stays where you put it. The line under the button names the change.
- **Watch me** learns how you turn the knobs on the synth, for up to 60 s. Turn them, then press **Done**. For each one the window says from where to where it went and in how long. It draws a knob's way as a line, which you can drag to bend. **Play it back** moves the same knobs the same way: hold a key to hear it. **As you turned it** takes back what you bent.
- Turn a knob on the synth while a sentence or a sound plays from [Play from the keys](player-guide.md#keys-or-words), and the window begins with that knob and where you left it. **Keep that part** saves a copy with your turn in it, under the name in the field, and leaves the first one as it is. **Back to the sound as it was** takes your turn off while it plays. The page itself has the same two buttons.

## A/B and XY Morph

**A/B** switches between the live patch and the preset as stored.
While it shows STORED, edits wait: click A/B again to go back to LIVE.
It is refused while a Stage mode or a policy runs: stop that first.
If anything else changes the patch during the compare, the compare ends, and one Undo restores the live patch from before it.

**XY Morph** has four corners, A to D.
Click **Capture A** to store the current sound in that corner, and so on for B to D. Then drag the point to blend between them.
Moving this pad changes the live controls. To plan a blend in silence,
use [Find a Sound → My synth → Set up XY](find-a-sound.md#prepare-four-sounds-for-xy-morph).

## Views

Three views read what the synth is doing. None of them changes the patch.
Hover the **(i)** beside a view's title for how it reads what it shows; its legend keeps to one word a mark.
In [Stage Mode](#stage-mode) DISPLAY shows the same three as VOWELS, KEYS and GLASS, in the panel's own white, grey, orange and red and in plain words.

### Vowel chart

The vowel chart plots formants: F1 downward, F2 to the left, both on a log scale.

- Grey marks are textbook vowel averages.
- A cyan path traces the last voice take, from `capture_voice` or a `voice_to_` tool, with a cross at its median.
- Each panel has one marker for RESONATOR 1 and 2, placed from its knobs through the measured band laws.
- A ring around a marker means that panel's RESONANCE INT is under 0.75, so its formants are weak.

On Stage, VOWELS is the same chart named by the mouth: shut at the top, open at the bottom, the tongue at the front on the left and at the back on the right. The path is red, and each panel is a disc with its letter in it, hollow where the marker here is a ring.

![Stage Mode with DISPLAY at VOWELS](../crates/ps3300-app/tests/snapshots/workstation_stage_view_vowels.png)

### Voice Field

The Voice Field is a grid of the 49 keys by the three panels, lit by who holds them: teal for an assistant or a MIDI file, peach for this window and the modes it runs, white for the synth's own keyboard.
Each panel shows a count of its keys held, keys outside C3 to C7 included.
It is a model, not a measurement: the keys the workstation sent, and those the synth reports held.
On Stage, KEYS has orange for this window, red for an assistant or a MIDI file and white for the synth's own keyboard, and no counts.

### Listening Glass

The Listening Glass is a spectrogram of the synth input's last 6 s, with now at the right.

![Stage Mode with DISPLAY at GLASS](../crates/ps3300-app/tests/snapshots/workstation_stage_view_glass.png)

- Frequency runs 50 Hz to 12 kHz on a log scale. Colour runs from white at 0 dBFS to black at -90 dBFS.
- Lines mark each panel's RESONATOR 1 to 3 centres. A line is thin when its knob is under 0.3, and faint when RESONANCE INT is under 0.75.
- White ticks mark harmonics 1 to 16 of the newest note, at the pitch `measure` would expect from the key, [footage](glossary.md#footage) and [COARSE](glossary.md#coarse).
- With no synth input open, it says so. An input that stalls keeps its last picture.
- On Stage, GLASS draws the sound in greys, every resonator in orange with its number under its panel's letter, and the last note with its overtones in white.

## Stage Mode

[Stage Mode](glossary.md#stage-mode) fills the window with one page for playing live, laid out over the synth's own keyboard and read from a step away.
Open it with **Talk / Stage** in the toolbar (under **Talk / Views** in a narrow window), or Cmd+Shift+F (Ctrl+Shift+F off macOS).

Release the keys before changing modes to let Stage restore the fine
settings. **PATCH selected** means you changed modes. The last MIDI
messages can still be on their way. **CHECK PATCH** means Stage
skipped the 10-bit return. Check the fine values before saving the
sound. A knob can look unchanged even when the synth is a few steps
away. Stage does not retry the write when you lift your fingers.

![Stage Mode with Vocoder just chosen: press a key, or talk](../crates/ps3300-app/tests/snapshots/workstation_stage_vocoder_chosen.png)

The page is the same in every mode and at every size:

- **At the top** you see the mode or patch name, **LOOP**, **RECORD**, **SET UP** and **LEAVE STAGE**. **PANIC** stays at the top right. The [looper](tools/voice-and-stage.md#the-looper) shows what the next press will do. **STOP LOOP** appears above **SET UP** while you record or play a loop. The [recorder](#record) reads **STOP REC** while a take runs, with the elapsed time underneath.
- **At the left** what to do: [the orders](#the-orders).
- **At the right** the mode's [face](#the-face), and under it the [way out](#the-way-out) of the sound.
- **Under the orders** the playing guide in PATCH, or two to five controls in a running mode. **SLOPPY** and **SENSITIVITY** keep the same positions across those modes.
- **At the foot** the nine modes, and a keyboard that shows the notes held. Rest the pointer on a mode's button to read what it does.

**PATCH** plays the current patch. The lamp shows the active mode,
including a mode started by an assistant. A custom performance with
no matching button leaves all nine lamps dark. The words above
the other eight buttons say what your voice adds.

### Try a mode in Stage

![Chirp playing tip while PATCH is still selected](../crates/ps3300-app/tests/snapshots/play_guide_chirp_min.png)

1. In **PATCH** with the synth connected, choose **SET UP → DISPLAY → FACE**
   if you use a different display. Close SET UP. Point at a mode or
   use Tab. The playing guide gives you a short exercise. Reading
   the tip leaves PATCH selected and opens no input.
2. Select **CHIRP** and tap a low key, then a high one. Release the
   keys and speak to try a whistle. Starting a mode can open the
   microphone. For **VOCODER**, use headphones and check **WORDS**
   for the output carrying the words.
3. Select **PATCH** to [stop the mode](control-and-safety.md#a-stage-run-from-the-window)
   and return to the patch. **LEAVE STAGE** returns to the front
   panel. **Mode continues** means your mode keeps running there.
   You can stop it from the front panel. **Cancels start** means
   the mode is still waiting and leaving will cancel that start.

The page's keyboard plays: the patch in PATCH, as the main window's keyboard does, and in a mode the mode, as the synth's own keys do. While a mode starts, and in a mode an assistant runs, it is dimmed and only shows the keys held. Every key held on it is let go when you leave Stage or change mode, on PANIC, and when another window takes the focus.

A saved sentence stopped with a key down is silent and says **RELEASE THE
KEYS**. It ends when they are up, and your own sound comes back. Pressing
PATCH again changes nothing.

A refusal replaces the playing instructions until you press **DISMISS**.
Pressing PATCH or playing a key also clears the reason a mode stopped.
With SET UP open, the line under the name tells you to close SET UP to
read the warning. A connection fault stays visible until it clears.

Stage shows the newest notice. **PANIC requested** means the app is
waiting for the MIDI worker. **PANIC sent to synth** means the worker
sent All Notes Off. A notice such as **PANIC stopped TALKBOX** names
the mode that ended. You may see only the latest of these messages.

### Watch an assistant play

![Custom performance on Stage with notes on all three panels](../crates/ps3300-app/tests/snapshots/workstation_min_window_stage_agent_no_lease.png)

When an assistant starts a custom performance, look for **AN ASSISTANT
IS PLAYING**. Under **SET UP → DISPLAY → FACE**, close SET UP to see
the time, how many changes to the sound it has asked for and the notes on **LEFT**,
**CENTER** and **RIGHT**. Point at a key count to see the whole
chord. Notes include keys held on the synth and MIDI notes sent
to the panels. Listen to the synth for the result.

**Waiting for MIDI routing** means the app hasn't learned which
panels receive a key yet. **KEYS MISSED** means the recent MIDI
history is incomplete. The screen keyboard still shows held
instrument keys. Clicking it leaves the assistant playing.

To take over, press **PATCH**. This sends **PANIC** and stops a
playing loop. The loop stays available. Wait for the PATCH lamp,
then play. Changing a panel volume also takes control. An assistant
can release control while its performance is still running.

### The orders

![Chirp with a key held and a voice heard](../crates/ps3300-app/tests/snapshots/workstation_stage_chirp.png)

When you run **Chirp** from the window, click **GESTURE** to switch
between **SPEED** and **CHORD SIZE**. Speed responds to how quickly you
play and how far you jump. Chord size lets you hold one key for calm,
two for the middle or three or more for wild. Hold
your highest note while adding or lifting lower keys. The phrase
continues. Play a new higher note to start another phrase.
[Try a held chord with
Bright](voice-designs.md#play-the-spaces-between-chirps).

**HELD KEYS** counts each pitch once, even if you press the same key on
the PS-3300 and the screen. **ENERGY** follows gradually. It shows how
agitated the character is before Push. A dash means there is no current
reading. The gesture belongs to this window session. A fresh launch
starts on Speed.

Each mode has a row for the keys and a row for your voice. Each row has a line with a switch in it, which closes as soon as the keys or the voice arrive. A solid line is needed for a sound in that mode. A dashed one is up to you.

| It reads | Meaning |
| :--- | :--- |
| `PRESS A KEY` | No key is held. With a key down, its place is taken by the notes held, in orange |
| `TALK` or `SING` | The voice is under the gate |
| `HEARD` | Your voice opened the gate. The bar shows the voice level and the mark shows the gate |
| `MIC CLOSED` | No microphone is open. Press **SET UP**, then **OPEN MIC**, or read there why it cannot open |
| `MIC OPENING` | The microphone is on its way. The keys play meanwhile |
| `NO MICROPHONE` | The microphone did not open or has stopped, with the reason under the mode's name. Pick one in SET UP. The keys still play |
| `it waits for your voice` | A key is held in an assistant's own policy, which is silent until you talk or sing. No mode here is |
| `PRESS IT AGAIN` | A key may still be down, but was let go of, by a PANIC or another MIDI port, or was down before the mode could play it. After the synth went away and came back it reads `PRESS A KEY` |
| `CHECK SYNTH AUDIO INPUT AND CABLE` | With keys held and panels open, the selected input stayed quiet for 1.5 s plus the panel attack. Check the synth input device, channel and audio cable before changing the volume. |
| `NO SYNTH` | Switch it on, or connect its USB. A mode chosen meanwhile starts by itself [once the synth is there](control-and-safety.md#a-stage-run-from-the-window) |
| `STARTING`, `WAITING` | The mode does not run yet, and what it waits for |
| `AN ASSISTANT HAS THE SYNTH` | An assistant has control and no performance of its own is running. Pick a mode or press PANIC to take over |

HEARD lights once your voice has stood over the gate for 0.15 s, and goes out 1 s after it has dropped 3 dB under it. It goes by what the mode itself hears: the microphone with the synth taken out of it, over [a gate that knows your room](tools/voice-and-stage.md#a-gate-that-knows-the-room). With no mode running nothing listens.

### The way out

Each triangle shows the mixer setting for **LEFT**, **CENTER** or
**RIGHT**. Half volume fills half the triangle. A closed panel reads
**SHUT**. After one second, the reason appears beside it. In **PATCH**,
turn the VOLUME knob next to a triangle to set that panel’s level.

The bar beside the **SYNTH** jack shows the audio coming back from the
synth. Hover over it for the peak in dBFS. A quiet input can leave the
bar empty even with all three panels open. **NO SYNTH AUDIO** means
the app gets no reading from the synth input. Choose the input in
**SET UP → SETTINGS**.

In **Vocoder**, the synth speakers play the plain chord. Use headphones for the processed words.
**OUTPUT** cycles between the computer, the synth interface when available and local listening off.
The settings `hear_vocoder` and `vocoder_output` keep that choice. Only the window changes `vocoder_output`. Call and recording have separate controls.

Read **WORDS** beside the output jack. A device name on its own means the app recently received an
audio callback there. **FALLBACK** means the selected device disappeared and the system output took over.
Check that destination before speaking, especially if it names speakers. **OPEN FAILED** names the
device that refused to open. Hover for the reason or press **OUTPUT** to change the choice.
**LOCAL OFF** with **CALL MUTED** means neither path is monitoring your words.

### Controls and SET UP

**SET UP** has the rest, and closes again with the same button. In a large window all of it shows at once. In a small window the four pages are **INPUT**, **MODE**, **SCENES** and **RECORDER**. Open **MODE** for **DISPLAY** and **RECORDER** for the recorder and THE RUN. The name, LOOP, RECORD, PANIC, the modes and the keyboard stay in their places.

![SET UP in a large window with Sing running](../crates/ps3300-app/tests/snapshots/workstation_stage_set_up_sing.png)

![SET UP in the smallest window, at its page INPUT](../crates/ps3300-app/tests/snapshots/workstation_min_window_stage_set_up_input.png)

A knob turns with a drag up or down, the wheel or the arrow keys. The arrow keys turn the knob Tab has reached, or the one under the pointer while Tab is on nothing. Hold Shift for small steps, and a double click puts it back where it starts. On macOS, enabled Stage knobs expose step and set-value actions to accessibility tools. A switch with names round it takes a click on a name, or on its middle for the next one.

On the page, in every mode:

- **SLOPPY**, from OFF to 100%. OFF, every mode plays exact. Turned up, each key press comes out a little different and the knobs a mode moves drift: [Sloppy](tools/voice-and-stage.md#sloppy). A running mode takes it at once. It is in Settings too, on the **Talkbox panels** row, and a scene keeps it.
- **SENSITIVITY**, -12 to +12 dB, starting at +6 dB. Raise it for a quieter mic. A running mode takes the new value at its next tick.

In SET UP:

- **SCENES**: whole sounds kept by name, each with its mode and controls. Press one to change to it. With more than eight, you see the one that is on, or the one you just chose, with those round it; **SET LIST** has them all, orders them and teaches [pedals and knobs](tools/voice-and-stage.md#pedals-and-knobs). Type a name and press **SAVE** to keep what is live. Previous and Next are not buttons here: a pedal or an assistant has them. A long name takes two rows, and one too long for two loses its middle: [Scenes](tools/voice-and-stage.md#scenes).
- **THE LOOP** has **UNDO**, **REDO**, **CLEAR**, **KEEP** and **LEVEL**.
- [RECORDER](#record) has **KEEP 60 s**, **SHOW FILES**, **COMPARE TAKES** and **MIC TRACK**.
- **THE RUN**: the mode and how long it has run, LATENCY and the last key. While they are there, also the beat Sing is on, an outside clock, and the beat an assistant holds with `hold_beating_drone`.
- **DISPLAY**: what stands in the face's place. **FACE** is the face of the mode that runs, **LOOP** the loop and its layers, each marked where it sounds, with the one you record in red as it grows, **RINGS** the [36 generators](#rings), **PULSE** the [silent interval planner](pulse.md), **VOWELS**, **KEYS** and **GLASS** the [three views](#views).
- **MICROPHONE** shows the active input, a link to **SETTINGS** and **OPEN MIC** while closed. **Chirp** plays from the keyboard with **Microphone → Off**. It leaves an open input running. To add whistles between keys, choose **OPEN MIC**.
  - Other voice modes can open the microphone at startup. With no input chosen, they and **OPEN MIC** select the first input outside the synth’s interface and save **System input (default)**. To use a mic on the same interface, select its channel in Settings.
  - A missing selected mic is [waited for](control-and-safety.md#when-an-input-is-missing). The app keeps the device you chose. Vocoder waits for the mic. Other modes play from the keys and pick up the mic when it opens.
  - With a live input, the window shows “Learning your voice” and then “Set to your voice” with any gain applied to a quiet voice. See [what the app learns](tools/voice-and-stage.md#it-learns-your-voice-as-you-use-it).

The controls of one mode are on the page, and what is left of them in SET UP under **MORE OF** its name:

- **CHARACTER** in Vocoder: who says your words, **Clear**, **Giant**, **Small**, **Whisper**, **Machine**, **Choir** or **Storm**: [Characters](tools/voice-and-stage.md#characters). Its name always stands beside VOCODER, **Clear** as **CLEAR VOICE**, and the button under it takes the next one. Of the [six dials](tools/voice-and-stage.md#the-six-dials) they are made of, **WORDS**, **MACHINE** and **SIZE** are on the page and **CHOIR**, **BREATH** and **STRANGE** in SET UP. SET UP also has the characters as a list. **VOICES** there opens a window with the voices you kept, **BLEND WITH** to move toward another voice, and **KEEP AS** to keep yours by name. **Like a recording** there takes on [the tone of a voice in a WAV](tools/voice-and-stage.md#sound-like-a-recording), which you can also drop on the window. Vocoder takes a change as it runs.
- **CHARACTER** in Chirp shows which [character](tools/voice-and-stage.md#robot-and-chirp) you hear. Press it to move to the next one or pick from **SET UP**. The list has the built-in Chirp, Bright, Low and Bramble, and each character [learned from recordings](tools/voice-and-stage.md#learn-a-character-from-recordings), with its syllable count. A pick starts a new phrase on the next syllable. The setting `stage_character` and saved scenes remember it.
  If a character file disappears or returns while you hold keys, finish the phrase. The current name stays above **CHARACTER**, or is left out while it is Chirp, like the mode. The line under the notes tells you what comes next, for example **Release keys to play WHALE**. **SET UP** also names both characters. With the file missing, the built-in Chirp takes over on release and the saved pick stays intact.
  - You can turn **SLOPPY** or **SENSITIVITY** mid-phrase. If the
    character file changed, even under the same name, the current
    character stays with the held keys. Release them to hear the new
    version. The app checks for a replacement on a control edit.
    Picking another character yourself still starts its phrase immediately.
- **PANELS** in Talkbox: **1**, **2** or **3** panels play the keys you hold (LEFT alone, LEFT and CENTER, or all three). On a multi-channel synth Talkbox copies the keys from LEFT; a change reaches a running Talkbox at once.
- **CHORDS** in Sing: **Steady** holds a chord through slides and short gaps and moves once you hold a new note; **Quick** moves 40 ms sooner, stops as soon as you do, and chases slides. From the keys it only sets how soon a chord ends.
- **PITCH** in Sing: **As sung** (the default) bends the chord with you, slides and off notes included; **Corrected** plays each note in tune and keeps your vibrato. A key pressed slides up into its note as sung, and starts on it corrected: [As sung or corrected](tools/voice-and-stage.md#as-sung-or-corrected).
- **KEY** in Sing: **NONE** plays the same major chord on every note; **MAJOR** or **MINOR**, with the key's note on **ROOT** in SET UP, gives each note the major or minor chord that fits; **AUTO** finds the key from the notes you sing. The key stands in the voice's row as `in D minor`, and the face dims the notes outside it. AUTO has found one once it has heard 10 notes and one key leads: [Auto key](tools/voice-and-stage.md#auto-key).
- **METER** in SET UP for Sing: **OFF** (the default) accents nothing; **2**, **3**, **4** or **6** beats a bar, at the **TEMPO** beside it, make a note that starts on the downbeat louder. The beat the note sounding started on is COUNT under THE RUN: [Meter](tools/voice-and-stage.md#meter).

![Stage Mode with Sing on Auto and the key it found](../crates/ps3300-app/tests/snapshots/workstation_min_window_stage_sing_auto_key.png)

**ECHO CANCELLING** in SET UP is for playing through speakers: it takes the synth back out of the microphone, so the modes follow only you. The bar reads how much synth the mic hears against everything else, and AUTO starts at the line across it. Hover the words under it for what to do when they turn orange: turn the speakers down, use headphones, or pick AUTO.

| ECHO CANCELLING | Use it |
| :--- | :--- |
| AUTO | The default. Works while the mic hears the synth, and leaves the mic alone on headphones |
| PHONES | Off: the mic is read as it is |
| DESK | Always on, for speakers near the mic |
| ROOM | Always on, following a longer echo |
| CUSTOM | Set **Amount** (0 to 100%), **Longest echo** (50 to 400 ms) and **Learning** (Slow, Normal, Fast) yourself, in Settings |

It needs the synth's own sound on the synth audio input, and a few seconds of playing to learn your room. [How well it works](tools/voice-and-stage.md#echo-cancelling).

![The Set list, with scenes in order and a pedal on Next](../crates/ps3300-app/tests/snapshots/workstation_min_window_stage_set_list.png)

When saving over a scene, check the name before choosing **Replace Scene**.
The old patch, mode and controls for that scene will be lost. **Forget Scene**
removes the saved scene. Cancel to keep it. For a voice, the corresponding
choices in **Voices** are **Replace Voice** and **Delete Voice**.

**Stop Loop** keeps completed layers. A first layer shorter than 0.25 seconds
is discarded. **Clear Loop** erases the loop, including
any unfinished layer. WAV files you already saved stay on disk.

What the mic drives in four of the modes ([all of them](tools/voice-and-stage.md)):

| Mode | What the mic drives |
| :--- | :--- |
| Vocoder | Your words, clearly, on the keys you hold or the note you sing: [Vocoder](tools/voice-and-stage.md#vocoder) |
| Talkbox | Your formants set the resonators; your level sets the volumes. With no voice each key says a syllable |
| Voice | A two-band vocoder with hiss |
| Sing | A pure major chord on the pitch you sing, or on the key you press. It bends with your vibrato and slides, takes your vowels, and opens as you get louder. An "s" or "sh" comes out as a hiss, short notes sung short play short, a held note rings on after you stop, and a note held straight takes on a slight vibrato of its own |

Voice and Sing need multi-channel mode.
Choosing a mode starts a run owned by the window: see [A Stage run from the window](control-and-safety.md#a-stage-run-from-the-window).

**LATENCY**, in SET UP under THE RUN, reads the measured median from a mic sample to the CC it sends. Hover it for the p95, how many CCs were timed, and the voice to synth estimate: the pipeline plus analysis, smoothing and the synth's note-on, against a 40 ms budget. It turns orange when the estimate reaches the budget.

![The smallest window with a loop of three layers playing, and DISPLAY at LOOP](../crates/ps3300-app/tests/snapshots/workstation_min_window_stage_loop.png)

### The face

The face shows what the mode does. Every face uses the same marks:

- **White needle, bar or line**: the synth. It stands at what was sent to the synth or what it holds, not at what the mode aims for, and it is not a hearing of the synth. Two differ: Vocoder's bars are your words, and Match's bars are what its model of the panels gives for the settings sent.
- **Small open triangle**: your voice, as the mode hears it. No voice, no triangle.
- **Orange**: what is chosen, such as the notes of the chord in Sing or the vowel in Talkbox

In **WEIRD**, play a key or sing a steady note. With the microphone open,
**HEARD** means your voice opened the gate. Check **MIDI MIXER**
for the panel settings and **SYNTH INPUT** for sound from the synth.
**OPTIONAL KEY** means you can hold a key to choose the pitch, then
release it to follow your voice again. Moving up the keyboard speeds up the three dials
on the **KEYS** row.

The nine dials show LEFT between phrases, even when the mixer is shut.
The white stripe and the number beside each dial show the latest
controller position on a scale of 0 to 127. Zero is a valid reading. A dash
means the position is unknown, so that dial has no stripe. If all nine
are missing, look for **waiting for dial readings**. The leading dial’s
name lights orange during a sound. Hover over a dial, its value or its
name to see what sets its speed. The dials move automatically. Use
**SLOPPY** and **SENSITIVITY** below the instructions to change how it plays.

So that a face can be read from a step away, its marks do not blink with every syllable. A mark, a chord and a vowel's name stay 0.2 s after they end. A chord or a vowel shows once it has lasted 0.08 s. The bars of Talkbox, Voice and Match ease into place, and in Voice a bar stands still while its panel is silent. Only the picture is held: what goes to the synth is not changed.

A chord keeps its names while your voice bends it: the names are the keys', and the needle shows the bend.

| Mode | The face |
| :--- | :--- |
| **PATCH** | The three panels' volumes, which you can turn. The speaker saver holds them as it does on the front panel |
| **SING** | The twelve notes round a wheel. The needle is LEFT's note |
| **ROBOT** | The twelve notes as a flight of steps, with the note it holds in orange |
| **CHIRP** | What LEFT has sung in the last 2 s, from C3 to C9, with the key held across it in orange. The bar beside it, from CALM to WILD, is what steers the character while a key performs it |
| **VOCODER** | The twelve bands of your words, low to high |
| **TALKBOX** | The vowels from OO to EE with S apart, and the three resonators: each bar is the mean of the panels that are open |
| **VOICE** | LEFT, CENTER and RIGHT, for the low and middle resonances and the hiss |
| **MATCH** | The low, middle and high of the tone, yours and the synth's. SET UP has each panel's three resonators as sent, under **MORE OF MATCH** |
| **WEIRD** | Nine dials on LEFT. Each row follows the speed shown beside it under **JAW**, **MOUTH** or **KEYS** |

![Stage Mode with Sing just chosen: a scale, and no needle](../crates/ps3300-app/tests/snapshots/workstation_min_window_stage_sing_chosen.png)

### Keys on Stage

The keys' row and the keyboard at the foot show what the app sees of the synth's own keyboard. KEYS in SET UP, under THE RUN, reads `none yet` until the first key arrives, `2 held` while keys are down, and how long ago the last one was once they are up. It is the count `get_synth_status_and_patch` gives as `keyboard_notes_seen`, so a press that does not show here did not reach the app.

Every mode plays from the keys with no voice. In Talkbox, Match, Voice, Sing and Robot a held key speaks in your voice's place until you sing: see [The key voice](tools/voice-and-stage.md#the-key-voice). In Vocoder the synth plays the plain chord and only the words need you. When the keys do nothing, see [The keys seem dead](getting-started.md#the-keys-seem-dead).

Every mode but Vocoder also runs with no microphone. The page then reads `NO MICROPHONE`, with the reason under the mode's name, until one delivers. Pick one in SET UP.

![Talkbox played from the keys while the microphone does not open](../crates/ps3300-app/tests/snapshots/play_once_no_microphone.png)

### Rings

**DISPLAY** in SET UP, turned to **RINGS**, puts the 36 tone generators in the face's place. The rings only read: nothing on them changes the sound.

![Stage Mode with DISPLAY at RINGS: LEFT beats with CENTER about three times a second on A](../crates/ps3300-app/tests/snapshots/workstation_stage_rings.png)

- **Where.** Angle is the note, ring is the panel: LEFT outside, CENTER in the middle, RIGHT inside. COARSE turns a ring. **ORDER** at **SEMITONES** puts the notes in the order of the keys; at **FIFTHS** each is a fifth from the next, so a chord's notes stand closer.
- **What sounds.** A bar is wide and its note's name orange while a key sounds it, whoever sends the key. A panel that is switched off or has its volume shut keeps thin bars.
- **Tuning.** A bar leans by its cents from equal temperament, worked out from COARSE, FINE, the pot, its measured law and the calibration. The scale is a square root, so 2 cents already shows: it leans 9 degrees. At 50 cents and past it a bar leans 45.
- **Beats.** Two panels within 50 cents of each other on a note swell and fade together, and that note's bars go from white to grey and back once per beat. They show the rate, not the moment of the beat. Over 4 beats a second they stay white. When MG1 bends two panels apart by up to 10 cents the rate stays, as "about", and drift's range widens by the bend. Bent further, or by EXT, there is no one rate, and the rings say so.
- **The knob in the middle** points at the rate of the loudest beat, from 0.05 to 20 a second. The rate is worked out, not heard; the bracket round the knob is what drift can do to it since the last calibration. The red lamp there is the rate heard, and is lit only while `hold_beating_drone` listens.

Beside the rings stand the beat, with the note and the two panels it is on, each panel's cents from its notes, the keys held, and the rate heard while `hold_beating_drone` listens. Panels tuned alike read `IN UNISON`. A warning stands there in orange: keys that may be missed, or a MIDI mode not read yet.

**ORDER** is beside DISPLAY in SET UP while it stands at RINGS.

![The rings in the smallest window, in fifths](../crates/ps3300-app/tests/snapshots/workstation_min_window_stage_rings_fifths.png)

With nothing held, every bar shows the tuning as it stands, so a stray pot shows before a note does. The rings read `AT REST` with the fastest beat one key would make on every panel that is on with its volume open, and the knob points at it in grey. With every volume shut nothing can beat, and it says so.

![The rings at rest](../crates/ps3300-app/tests/snapshots/workstation_stage_rings_rest.png)

Hover a bar for its cents, pot, keys, level and beats, the knob for every beat, or a word for the rest of what it stands for.

In Stage Mode, PANIC, Esc, Undo, the mode buttons, a scene, and in PATCH the page's keyboard and volumes take control from an assistant. LEAVE STAGE, the views and the computer keys do not.
[Voice and stage tools](tools/voice-and-stage.md) covers the same modes from an MCP client.

## Settings

**Call output.** The **voice** slider mixes the microphone under the
synth. The **level** slider sets the overall gain. The window shows
two decimal places and keeps the saved precision until you make an
edit. A tiny positive voice mix reads **<0.01**. Set **voice** to
zero for the synth alone. Use the private call check before unmuting.

Opening Settings leaves your channel, port and disk budget alone,
even if a connected interface currently lists fewer channels. Confirm
the channel when choosing a different device.

**Timing the loop.** Select a live microphone and your
output, then press **Time it**. If Microphone is Off, the app asks
you to select an input before it can measure the delay.
Check the output name next to **Cancel timing**. Cancel or close Settings
to stop the clicks. If a device changes, the app leaves the previous
delay in place. Check the selection before trying again.

**Settings** opens over the window with the **Settings** button beside PANIC or Cmd+, (Ctrl+, off the Mac). Each change is saved as you make it, and the line at the top says what it did.

### Set up

At the first launch the same window opens by itself on **Set up**. Later, its **Set up** button goes back there.

![Set up shows how to play a first note above the optional inputs](../crates/ps3300-app/tests/snapshots/setup_default_window.png)

Check the MIDI connection and play a key on the instrument.

**Check the sound**, beside the synth's input, plays one short note on each panel and says what came
back from LEFT, CENTER and RIGHT. In single-channel mode it plays one note on all three together.
When a panel was not heard it names what to look at first. It changes nothing in your sound and leaves no step to undo. The button is shut while the app changes
over to an input you have just chosen. The same button is in **Start here** and on the pages that
play: **Play from the keys**, **Say a recording**, **Play this sound** and **Pulse**. Beside it those
pages say which panels are on, which input the app listens on, whether the last check heard the
synth, and whether the microphone and Call are open. On **Play from the keys** the result
stands in the line over the sentences until **Close**, and **Show all** opens the rest of it.
**Done** returns to the panel. **All settings** opens the other choices.

You can set up recording and voice later. Check that the meter on the named
input moves in time with your keys. Other sounds on that input also move
the meter. Listen through the speakers or headphones you intend to use.

### Stopping a Sound Lab run

During a measurement sweep or drift check, the active run takes the place
of the usual page controls. **Stop and PANIC** stops all notes. Closing
Sound Lab during the run also sends PANIC. Wait for the run to finish if
you want to keep playing without interrupting other notes.

If Sound map has no measured takes, choose **Review measurement** to
inspect the settings silently. If a region or key hides all the takes,
use **Clear filters** to see them again.

### The settings

- **MIDI port**, **Global channel**, **Synth audio input**, **Microphone**, **Echo cancelling**, **Sing chords**, **Sing pitch**, **Sing key**, **Sing meter**, **Talkbox panels**, **Sloppy**, **Vocoder and loop output**, **Call output** and **Presets folder** apply at once. **Sloppy** is a tick box and an amount from 0 to 100% at the right of the **Talkbox panels** row, the same setting as Stage's [SLOPPY](tools/voice-and-stage.md#sloppy): moving the amount turns it on. **Vocoder and loop output** is where [Vocoder](tools/voice-and-stage.md#vocoder) and [the looper](tools/voice-and-stage.md#the-looper) are heard: the output macOS uses, or one you pick; while that one is unplugged, the one macOS uses plays. **Heard late by** under it is how far ahead the loop plays on that output, and **Time it** [measures it](tools/voice-and-stage.md#hear-the-loop-in-time).
- **Call output** sends the mix to the device you choose as the meeting microphone.
  The default is **PS-3300 Call**. Every launch starts muted. Review the mix in
  **Start here → Transform → Private call check** before unmuting.
  If Call is missing and the app includes the driver, use **Review install command**
  and **Copy install command** for a first install. Leave any calls before running
  the command in Terminal. For upgrades, save your edits, quit the app and stop
  any MCP server running from it. Open a newer numbered installer, choose
  **Customize** and select the driver. See [Call setup](video-calls.md#what-you-need).
- A new Global channel releases the notes still sounding on the old one first. Each input has a level meter, so you can see the synth or your voice arrive. A synth input plugged in after the app opened, or unplugged and put back, is picked up by itself within a few seconds; so are the synth input and an open microphone after the audio server restarts, as installing the PS-3300 Call driver does. A new presets folder must already exist; assistants list, load and save presets there from then on.
- **Multi-channel MIDI** says what to assume until the synth is read; it applies at the next launch. **Detect again** reconnects and reads the synth's setting now, and the line beside it shows what was read.
- **Assistant port**, **Assistant tools**, **Disk budget** and **Save folders** apply at the next launch. `PS3300_DISK_BUDGET_MB` and `PS3300_SAVE_DIRS` win over the last two when they are set.
- A row set by a launch flag or one of those variables says "set at launch for this run": that value wins until the program closes, and the saved value is kept.

**Automatic (microAUDIO)** as the **Synth audio input** looks for that interface. With any other interface, choose the input your synth is plugged into. The foot of the window gives the program's name and version and says "Not made or endorsed by Korg."

An input that does not open keeps the one you had, and the top line says why. The speaker saver is never saved. The table of settings and defaults: [Getting started](getting-started.md#settings).

## Keyboard shortcuts

On Mac, open **Help > Start Here** for the five guided tasks, even
without a synth. **Edit > Find a Sound** opens the current draft.
**View** leads to Stage, Sound Lab, Sound Idea, My PS-3300, the charts,
Notices and PANIC. Leave Stage to return to the editor commands.
**File > Save Preset As** focuses the name field. Check the name and
choose **Save** to keep the preset.

| Keys | Action |
| :--- | :--- |
| Esc | PANIC, when no text field or menu is open |
| Cmd+, , Ctrl+, | Open Settings |
| Cmd+Z, Ctrl+Z | Undo |
| Shift+Cmd+Z, Shift+Ctrl+Z | Redo |
| Cmd+F, Ctrl+F | Open Find a Sound in the editor |
| Shift+Cmd+S on Mac | Focus the preset name |
| Cmd+Shift+F, Ctrl+Shift+F | Stage Mode on or off |
| A S D F G H J K L ; ' | Play white keys, when no text field has the focus |
| W E T Y U O P | Play black keys |
| Z, X | Computer keys an octave down, up |
| Up, Down arrows | Turn the knob under the pointer; Shift for fine steps |

## Limits

- TOTAL VOLUME, PHONE LEVEL, LIMITER A and B and KBD SELECT are not on MIDI, so the window cannot show or set them.
- The Voice Field and the resonator lines are models of what the workstation sent. They do not read the hardware.
- The Glass's harmonic ticks leave out FINE and temperament, so a detuned note sits beside them.
- The voice to synth estimate uses the synth's note-on response in place of its response to a CC, and leaves out the mic's own delay. Measured apart, a volume change reached half level 10 to 11 ms after the call going up and 21 ms going down.
- Keys from the window play at velocity 100.
- The Glass hears one mono mix of all three panels; it cannot split them.

## Sources

The window's snapshot tests produce these screenshots from fixed test data with no synth attached.
[Development](development.md) shows how to rebuild them.
[Control and safety](control-and-safety.md) holds the rules the window enforces.
