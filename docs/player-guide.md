# Player guide

**Start with one note.** New to synthesizers? Take [the first five minutes](first-five-minutes.md)
before this page. Check the instrument name in the toolbar, keep
**Speaker saver** on and listen quietly. Play a key, let it go and watch
the synth input meter fall. USB carries the controls. To hear the synth
in a recording, [connect the audio output to your interface](getting-started.md#3-patch-the-audio).

Open **Start here** above the instrument. You can browse with the panel
in sight. Opening a guide is silent.

![Start here over the instrument, with Create selected and all five starting points visible](../crates/ps3300-app/tests/snapshots/start_here_min.png)

| I want to… | Start here | First move |
| --- | --- | --- |
| **Create** a sound I can describe | **Describe a sound** | Try “wood into fog” and [compare three ideas](sound-lab.md#compare-ideas-without-changing-the-instrument). For a sound you can sing, [open a WAV](find-a-sound.md#explore-a-wav-without-playing-a-note). |
| **Play** a movement | [Teach a dial](find-a-sound.md#teach-a-dial) | Show it two positions and play the same key as the sound moves between them. |
| **Transform** a voice | [Talk / Stage](#keys-or-words) | Try one character on a key, then a short sentence with a microphone. |
| **Discover** a sound on this instrument | [Measured takes](find-a-sound.md#compare-measured-takes-without-losing-your-place) | Listen to the same key on different panels before deciding which one to change. |
| **Learn** what a control does | [One dial](find-a-sound.md#one-dial-at-full-resolution) | Compare two positions at full resolution. Listen for the difference at the start and end of a note. |

For a first edit, try [Linger](find-a-sound.md#play-with-the-panel-in-view).
Protect two panels and give the third a longer release. Play the same note
and lift your finger. Listen to which layer is left. Release all keys and
choose **Return to original**. **Keep edit** keeps the change in the edit
buffer. Saving to a program slot is a separate action.
If PANIC interrupts the edit, [check the starting values](find-a-sound.md#if-panic-interrupts-a-trial)
in Find. Ordinary Undo can miss a one-step change.

## Will the cable I draw change the sound?

The drawing is a plan. **Show cords** lists both jacks and the
destination controls. Match the physical cord on the PS-3300 and
tick that row yourself. USB cannot detect a plug, identify either end
or connect the jacks. Check any saved ticks against the real instrument.

If the panel is crowded, click a jack on a line. Follow the two cyan
rings, check the matching row, then select **All cords**. A click
alone will never tick a box.

For a sweep without a cable, use the **MG1** amount in the same
panel's cutoff modulation section with modulation on. For an
external source, check the physical cable and **EXT** amount
instead. [See the wiring checklist and a worked example](gui.md#patch-bay).

## Keys or words?

**Play a character with the mic closed.** Open **Talk / Stage** (under
**Talk / Views** in a narrow window). Choose **Chirp** in multi-channel
mode. Use **Character** to select **Bright**. Leave **Gesture** on
**Speed** and set **Sloppy** to **Off** for a repeatable first try.

![Chirp with Bright selected, mic closed, Speed selected and C6 marked on the keyboard](../crates/ps3300-app/tests/snapshots/play_chirp_bright_speed_min.png)

Tap C6 for a high, short answer. Release it, select **Low** and
hold the same C6 through a pause. Listen for a low bend. Lift the key
and check that **HELD KEYS** returns to zero.

**Shape one phrase as it plays.** Set **Gesture** to **Chord size**.
Hold C6 with your right hand. Use your left to add A5, then F5.
A [dark label on the next key](../crates/ps3300-app/tests/snapshots/play_chord_size_one_min.png)
helps you find it. On a white key, press it. On an orange key, lift it.
Leave C6 down as you lift F5 and then A5. Watch **Energy** rise
and fall. Listen for the gaps between syllables to change. For a fresh
phrase, play D6 above C6. Then try a quick repeat of C6
on the instrument with the screen keys up. Lift the key all the way
between strikes. [Try it with both characters](voice-designs.md#play-the-spaces-between-chirps).

Look below the pitch trace. **Phrase** should stay
the same as you add lower notes. **Syllable** advances as the character
plays. D6 should start the next phrase. [Compare your two keyboard
takes](recording-guide.md#compare-the-keyboard-takes-privately) after playing.
Open **COMPARE TAKES** after the first Stop to label
the character and gesture while you remember them. Press **Done**
and make the second recording.

![Stage prompts you to add keys below the C6 you are holding](../crates/ps3300-app/tests/snapshots/play_chord_size_one_min.png)

**Make words with the synth.** Use **Vocoder** for [a spoken
character](voice-designs.md#speak-through-the-instrument). Use separate
mic and synth inputs, headphones and **CALL MUTED**. Check **OUTPUT**
before speaking. Say “Gate six. Stand by.” Try the same words twice.
First listen for the ends of words, then for whether the last word rises.
If you hear your unprocessed voice, check direct monitoring on your
interface and which signal you are listening to.

Vocoder shapes the instrument's return in software. [Analog speech](find-a-sound.md#hear-the-instrument-alone-with-analog-speech)
is a separate experiment in getting the instrument itself to articulate
speech. Clear words remain an open question. For meetings, [check your
private mix](video-calls.md#voice-puppet) before choosing a virtual mic.

**Have the synth say a sentence.** No microphone is needed. Choose the
**Synth audio input** in Settings, leave **Speaker saver** on and mute
Call. Open **Start here → Transform → Play from the keys**, choose a
sentence and press **Hear it**. Every sound comes from the PS-3300, and no
recording is played. Then hold a key. The synth says the sentence at that
pitch, and lifting the key stops it. Turn **Melody**, **Speed**, **Body
size** and **Breath** while it speaks. **Voice** changes who says it and
**Movement** how it moves, each with a slider for how far it goes. A
movement goes by once or repeats, and a sound that is longer goes on
without it. **From a WAV…** makes a movement of a hum you recorded, and
**Draw…** opens the one chosen in [the Movement window](gui.md#movement).
Sounds made from a recording stand under the sentences, one
button each, with the ways to play the one you chose under them. Make one
from a WAV file with
[Play it from the keys](find-a-sound.md#play-a-recording-from-the-keys), or
ask an assistant, who has the tool
[voice_to_gesture](tools/voice-and-stage.md) and its `play_from_a_key`.
A tap can go on for as long as you hold the key:
[Make it breathe](find-a-sound.md#make-it-breathe).
Press **Stop** and lift your keys to have your own sound back. On Stage,
**PATCH** is the stop. **Stop now** ends it with a key still down, and then
some fine settings may be rounded.

What you play from this page needs all three panels. If you keep one of them,
or the attack, the page names it, and the **Let go of** button beside it lets
go of that and nothing else. A panel you keep while it plays stands still in
it until you let go.

![The Play from the keys page while the synth says a sentence on C4](../crates/ps3300-app/tests/snapshots/saved_speech_says_min.png)

**Make a sentence of your own.** On the same page press **Say a
recording**, then **Choose a WAV…**, and open a recording of someone
speaking. Takes from the microphone are private and cannot be chosen. Drag
over the picture to mark up to 4 s, give the sentence a name and press
**Learn it**. The app works on it in the background, and you can go on
playing. **Cancel** keeps nothing. When it is done the sentence is in the
list and chosen, and **Hear it** has the synth say it. The recording is never
played, copied or sent, and it is not needed again. Use one you have
permission to use.

![A part of a recording marked for the synth to say](../crates/ps3300-app/tests/snapshots/say_recording_part_min.png)

- **A voice memo or an MP3** has to become a WAV first. An audio editor can
  save it as one. So can Terminal on a Mac:
  `afconvert -f WAVE -d LEI16 "Memo.m4a" "Memo.wav"`.
- **What others can read:** programs connected to the app, such as an
  assistant, can read the sentence's name and what it says. A performance you
  save with it has both in it too, and the path of the recording: its name and
  the folders it is in, which can have your name in them. Anyone you give that
  file to can read them. The path is at `take` in the file.
- **A high voice:** the app follows a voice up to 420 Hz, a little over the
  G sharp above middle C. A vowel sung higher can fall an octave.
- **To rename or remove one,** open **Details** on the page and press **Show
  files**. Each sentence is a file: rename it or delete it there.

The page also lists the WAVs in your [input
folder](clients.md#let-a-client-open-a-reference-file), if you have allowed
one, and what the app recorded from the synth. You need no input folder to
choose a WAV. Programs connected to the app can read whatever is in it.

**Finish** by lifting the keys. Press **STOP REC** to keep your take
and **STOP LOOP** to silence a running loop. Select **PATCH** to stop
your mode, then **LEAVE STAGE** to return to the front panel.

To keep the mode running while you edit, look for **Mode continues** and
press **LEAVE STAGE** directly. You can stop the mode on the front panel.
**Cancels start** means leaving gives up a pending start.
If a note sticks, press **PANIC**. The recorder has its own Stop button.
[Check what PANIC does](control-and-safety.md).

## Listening room

**Compare your own performances.** Record a phrase twice in the same
launch. In Stage, open **SET UP → RECORDER → COMPARE TAKES**. Set the
first key in each recording, then [listen to the same part of both
takes](recording-guide.md#compare-the-keyboard-takes-privately).

**Hear the hardware right away.** [Play twelve saved PS-3300 takes](audio/README.md).
Compare a note before and after a longer release, a single resonator edit,
or a spoken rhythm played across three panels. These WAVs come with the repository.

Try a phrase you know well. Compare it spoken, sung and sung with vibrato.
Does the rhythm still make sense when the pitch changes? Then compare
one held vowel at a time. Use a recording you have permission to use.

From the repository root, run the [listening page builder](../scripts/listening_room.py)
with Python 3. Open the resulting `target/listening-room.html` locally in
a browser. Playback uses the computer output. Nothing starts automatically.

```sh
python3 scripts/listening_room.py
```

Start with **Release** or **Resonator 1**. Play the original setting, the
change and the return in order. The last button plays a fresh recording
after restoring the control. In the speech comparisons you hear the
three panels responding to a phrase. Choose **Practice** to jump to the
input exercises. Press Escape to stop.

![Three practice clips with buttons that skip the quiet lead-in](images/listening-room.png)

The three bundled practice files are synthetic. Press **Play 6.2 s from
18.4 s** to catch [the late vowel](../corpus/voice/sing1.wav), follow the bends in
[three pitches](../corpus/voice/sing1b.wav) or try to hear where
[the vowel gives way to hiss](../corpus/voice/paired_A.wav).

For your own spoken phrases or singing, add one `--voice` per WAV.

```sh
python3 scripts/listening_room.py --out target/my-voice.html \
  --voice "/path/to/spoken.wav" --voice "/path/to/sung.wav"
```

### Compare the same singer three ways

If you have [VocalSet](credits.md#vocalset) on this computer, point the builder at the **FULL** folder
containing **female1** and **male1**. Use a new output filename.

```sh
python3 scripts/listening_room.py --out target/songbook.html \
  --vocalset-full "/path/to/VocalSet_Audio/FULL" --songs
```

1. Pick **Row · Soprano**. Play the first five seconds spoken, sung,
   then with vibrato. Try tapping each repeated word. Does it keep
   the same beat? Repeat with **Row · Baritone**.
2. Use **Back to comparisons** to pause and return to the song list.
   Choose **Dona Nobis Pacem** to hear how each singer starts a vowel.
   In **Caro Mio Ben**, listen for where each singer starts the vibrato.
   Each excerpt starts at the beginning of its file. The singers set
   their own tempos.
3. Pick one WAV as a reference in [Find a Sound](find-a-sound.md).
   Decide which detail you want the instrument to follow. Start with
   just the opening note, the pulse or the bend.

![Caro Mio Ben with a straight and vibrato take from each singer](images/songbook.png)

These songs are local **Voice reference** recordings. Add a pair of
your own instrument recordings as shown below to get **Return A** and
**Return B** on the same page. If you only have the Row excerpts and
long tones, omit `--songs`. The builder links the files in place.

### Compare a phrase by ear

Replace the example paths and times below. Each optional
`--pair` takes an original and two recordings of the synth in the order
you want to hear them. Repeat it for more phrases. If you have a local
VocalSet collection, `--vocalset-full` also adds the soprano and baritone
versions of *Row, Row, Row Your Boat* plus held **a**, **i** and **u**.
Omit that line to use only your own recordings and the practice files.

```sh
python3 scripts/listening_room.py --out target/voices.html \
  --vocalset-full "/path/to/VocalSet_Audio/FULL" \
  --pair "/path/to/voice.wav" "/path/to/phrase-a1.wav" "/path/to/phrase-b1.wav" \
  --title "First line · A standard, B my synth" --cue 0.20 2.37 2.38 4
```

The three start times skip the lead-in on the original, A and B.
The last number sets the phrase length in seconds. Here the buttons
play about four seconds each. Starting one pauses the other players.
Use the regular controls for the whole file. If you add titles or cues,
give one of each chosen option per group, in the same order. You can
omit both while you find the start of each phrase.

Choose a fresh output name each time. The page links to the original
files on your machine. It contains private paths, so keep it local.
The original files and levels stay unchanged. A and B here are
your choices. To check which settings were sent and see where the synth
lost the pitch, [compare the saved takes](find-a-sound.md#compare-saved-takes).

### Listen for a change in one vowel

For a smaller experiment, try a held **u**. Record the same key twice
with the same settings and listen to how much it varies. Then change
only the filter cutoff and try again. Give the files descriptive names
and keep their levels unchanged. Use the first recorded note as the
starting point for both comparisons.

```sh
python3 scripts/listening_room.py --out target/vowels.html \
  --pair "singer-u.wav" "left-u.wav" "left-repeat.wav" --title "u · two repeats" \
  --pair "singer-u.wav" "left-u.wav" "left-brighter.wav" --title "u · B is brighter"
```

Listen first for the vowel, then for the filter. A brighter sound can
feel clearer and still lose the quality of the vowel. In the [original
LEFT panel test](find-a-sound.md#instrument-test), the fitted **u** was
closer to the singer's spectrum than the brighter version. These are
short, steady tones. The window's **Compare takes** feature requires
recordings of a moving three-panel phrase with send logs.

## Save what works

- **Just played it?** Press [Keep 60 s](recording-guide.md#save-what-you-just-played) before older sound rolls out of memory.
- **About to play it?** [Record a performance](recording-guide.md#save-a-performance). Leave **MIC TRACK** off if you only want the instrument input. Check **SHOW FILES** and listen to `synth.wav`.
- **Want to build on it?** [Keep a loop](recording-guide.md#save-a-loop) to save its layers.

## Ask an assistant while you play

[Connect an MCP client](clients.md) to the open workstation. Try this
read-only request first.

> Read the patch's virtual cables. Tell me which connections are
> planned and which are marked. Explain what I should plug in by
> hand and which effects I can get with the panel controls alone.
> Do not play notes or change settings.

For a voice setup, try a separate preview.

> Leave the controls alone. Use get_settings with {"preview_voice":"Bright"}.
> Tell me which Vocoder controls would change, where the local monitor is
> going and whether Call is private. If you can't verify a route, say so.

The preview describes the Vocoder shortcut. For a live Chirp performance,
ask for the running policy in `get_job` and what changed as you held the
key. Check `stage_vocoder.monitor` and `call_output_now.private` separately
in `get_settings`. Only your listening check can tell you what reached
your ears.
