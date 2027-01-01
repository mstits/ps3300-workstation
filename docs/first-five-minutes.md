# The first five minutes

You play a sentence on the PS-3300's keys, change it with one dial, turn a short recording of your own
into a sound, and find that sound again after closing the app. You do not need to know what a
synthesizer is.

Everything you hear is made by the PS-3300. The app sends it keys and knob positions, never a
recording. No step writes over a sound stored in the synth. A sound on the synth now that is not
stored gets lost: store it first if you want to keep it.

Before you start:

- The PS-3300 is on, and a USB cable joins it to the computer.
- It is in multi-channel mode. [Getting started](getting-started.md#turn-on-multi-channel-mode) shows
  how to turn that on. You do it once, and the synth remembers it.
- You have headphones or speakers on the synth, turned down low.
- The synth's output also goes to an audio input of the computer, so that the app can listen to the
  level.

Has nobody set this up yet? Follow [Getting started](getting-started.md) first.

Too loud, or it does not stop? Press the red PANIC button at the top of the window.

## 1. See that the app has found the synth

1. Press one of the 16 PROG buttons on the synth. That chooses a stored sound, and it is the one you
   come back to later. Do this each time you have switched the synth on.
2. Open the app. The first time, a window called "Set up" is in front. Under "The synth's sound",
   choose the input that the synth is plugged into. Press **Done**.
3. Press **Start here** at the top of the window. It says "PS-3300 connected".
4. Press **Check the sound** and leave the keys alone for about ten seconds. The synth has three panels,
   called LEFT, CENTER and RIGHT, and plays a short note on each one that your sound uses. You hear them
   where you hear the synth: in its headphones or speakers, and not from the computer. When the notes
   reached the app well, the window says "The app hears the PS-3300."

Press a key on the synth. You hear the sound you chose.

![The app's window with Start here open in the middle](../crates/ps3300-app/tests/snapshots/start_here.png)

If the app's window is low, it shows one short line first. A line that all three came back at a good level
is what you want. Press **Show all** to read the rest.

If the check says something else, a panel was not heard or was too quiet or too loud. Look at the things
it names, in their order, and press **Check the sound** again. The same button is in Set up, beside the
input. With no input chosen it says so and plays nothing. A panel that your sound does not use is named
as switched off. That is no fault.

If nothing at all is heard, the app may also not be allowed to listen. macOS counts the synth's input as a
microphone and asks you about it. Allow it. If you said no, open System Settings, Privacy & Security,
Microphone, and switch the app on there. Then see that the cable goes from the synth's output to the
input you chose.

If it says "Check MIDI connection", the app has not found the synth. See that the synth is on and
that both ends of the USB cable are in. Then press **Settings** and **Detect again**.

If the synth is found and you hear nothing, turn its volume up and check the headphones. The app does
not carry the sound to you.

## 2. Hear a sentence, and play it from the keys

1. In the Start here window choose **Transform**, then **Play from the keys**.
2. Press **Black cat**. You read "the black cat slept on the chair". Nothing sounds yet.
3. Press **Hear it**. The synth says the sentence once.
4. Hold the second C from the left on the synth's keyboard. The keyboard drawn in the window marks it
   C4. The window says "Saying it on C4." and the synth says the sentence at the pitch of that key.
   Lift the key and it stops.
5. Try a lower key, then a higher one.

It sounds like a machine with a throat, and some words are hard to catch. That is how it sounds today.
If the window says "The Mac was busy, so part came late", close other apps and press **Say it again**
beside it.

![Play from the keys, before a sentence is chosen](../crates/ps3300-app/tests/snapshots/saved_speech.png)

"It will play as the synth is tuned now." is fine for a first try.

If **Hear it** is grey, the words beside it say why:

| It says | Do this |
| :--- | :--- |
| "Choose a sentence first." | Press **Black cat**. |
| "Choose the Synth audio input in Settings." | Press **Settings**, then **Set up**. Under "The synth's sound" choose the input that the synth is plugged into. |
| "Mute Call first, so that nobody on a call hears this." | Press **Mute Call** beside it. |
| "Set the PS-3300 to Multi-channel MIDI first." | Store the synth's sound first if you want to keep it, because switching off loses it. Switch the synth off. Hold PANEL while you switch it on. Press PROG 11 once, then PROG 16. Close the app and start again at step 1. The synth stays in this mode. Pressing PROG 11 a second time would turn it off again. |
| "Connect the PS-3300 first." | Go back to step 1. |

## 3. Turn one dial, and hear the difference

1. Put the mouse on the **Melody** dial and drag straight down until it reads "one note".
2. Hold the same C again.

Compare the C before you turned the dial and after. Listen for the voice: first it rises and falls as
a person's does, then every word stays on the one note, like a robot.

![Black cat with Melody turned all the way down](../crates/ps3300-app/tests/snapshots/first_melody.png)

If you hear no difference, read the word under the dial. If it still says "normal", press on the knob
itself and keep the button down as you drag.

## 4. Put it back

1. Double-click **Melody**. It reads "normal", and the next key speaks as it did in step 2.
2. Press **Stop**. The window says "Your own sound is back, exactly as it was."

Compare a key before you press Stop and after. Listen for the voice first, then the sound of step 1.

If it says "Release the keys to finish.", lift your hand from the keys.

If it says "Your own sound is back, almost exactly.", some fine settings were rounded. Press the PROG
button of step 1 again. That brings the stored sound back whole.

## 5. Make a sound of your own from a short recording

You need one short sound, such as a tap on a glass, in a WAV file. You have one? Go on at number 6.
No file yet? Record one with the app:

1. Press **Settings**, then **Set up**, and choose your microphone under "Microphone". Press **Done**.
2. Press **Talk / Stage** at the top, then **SET UP**. Switch **MIC TRACK** on.
3. Press **RECORD**, tap the glass once, wait until it is quiet and press **STOP REC**.
4. Press **SHOW FILES**. A folder opens. Copy "mic.wav" from it to your Desktop. That is your tap. The
   other file, "synth.wav", is what the synth played meanwhile.
5. Press **LEAVE STAGE**. The Start here window is there again.

Now make the sound:

6. In the Start here window choose **Create**, then **Match a recording**.
7. Press **Choose WAV…** and pick your file.
8. Press **Play it from the keys**, then **Start**. It says "Listening to it" for some seconds and finds
   up to three ways for the synth to play your sound. Nothing sounds yet.
9. The first way comes nearest to your recording. Read which key plays it as recorded, then press
   **Play it** beside it.
10. The window from step 2 opens with your sound chosen. Press **Hear it**, then press that key. The
    keyboard drawn in the window marks every C with its number.
11. Press **Stop**. Your own sound comes back, and what you made stays in the list.

Compare your recording and the key. Listen for the ring, and for how long it lasts. The synth makes a
sound of its own, so it comes near and is not the same.

![Three ways to play a tapped glass, the nearest first](../crates/ps3300-app/tests/snapshots/play_this_sound_ready.png)

If the window is small, Talk / Stage is in the menu **Talk / Views**, and MIC TRACK is on a page of
SET UP that you choose first: [Save a performance](recording-guide.md#save-a-performance).

If it says that there is a sound of that name already, type another name. If your recording is longer
than 4 s, it shows you the loudest part. Press **Use this part**.

## 6. Keep it

1. In the Start here window choose **Play**.
2. Click the field that asks for a name and type one, such as "My glass".
3. Press **Keep this performance**. It says "Kept as My glass. It is here after you quit."

What is kept is every knob, and what the keys played last.

![Start here, Play, with the sound kept](../crates/ps3300-app/tests/snapshots/first_kept.png)

If **Keep this performance** is grey, the name is empty.

## 7. Close the app, open it again and play

1. Quit the app. The synth has the sound of step 1.
2. Open the app and press **Start here**. It says "PS-3300 connected".
3. Look at the top of the window. If you are on a call, "Call muted" has to stand there, or the call
   hears you play.
4. Choose **Play**. Under "Kept performances" press **Open** beside your name. It says "My glass is
   open. Press a key."
5. Press a key.
6. Press **Stop** when you are done. The kept knobs stay on the synth. For the sound from before,
   press **Undo** at the top of the window once, before you quit the app.

Compare a key before you quit the app and now. Listen for a difference. There should be none.

![The sound opened again after the app was closed](../crates/ps3300-app/tests/snapshots/first_open.png)

If the window says something in orange, it says what to do as well:

| It says | What it means |
| :--- | :--- |
| "This sound needs" and a number of patch cords | Plug the cords it lists into the front of the synth. The app cannot do that for you. |
| "The synth's tuning was measured again since." | Press **Fitted to today** for the pitch you kept, or **As saved** for the knobs you kept. |
| "This was made on another synth" | Play it and listen. It may sound a little different. |

## Go on

- [Make it breathe](find-a-sound.md#make-it-breathe): the glass of step 5 with a breath behind it, moved by
  a hum of your own.
- [Play the PS-3300](player-guide.md): what else you can do with your hands on the keys.
- [Performances](tools/voice-and-stage.md#performances): what a kept file holds, and how to export it.
- [Glossary](glossary.md): the words on the front panel.
