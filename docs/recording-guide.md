# Record the PS-3300

**Just played something you want to keep?** Press **Keep 60 s** in the
toolbar now. The workstation holds up to a minute of recent input in
memory. Older sound rolls out as you play. If **MIC TRACK** is on, this
can also save an open microphone’s recent audio.

| What you want | What to use | What you get |
| --- | --- | --- |
| The performance you’re about to play | [Record](#save-a-performance) | Separate WAV tracks and a session manifest |
| Two versions of a keyboard phrase | [Stage → Set up → Compare takes](#compare-the-keyboard-takes-privately) | A private browser player linked to both synth tracks |
| The phrase you just played | [Keep 60 s](#save-what-you-just-played) | A snapshot of recent audio |
| A repeating phrase and its layers | [Stage → LOOP](#save-a-loop), then **KEEP** | One WAV per layer and a combined loop |
| A measured take for a WAV comparison | [`capture_last` with a send log](#capture-a-wav-and-send-log) | A synth WAV and the matching MIDI send history |

For playing, shaping a sound and performing on Stage, see the [player guide](player-guide.md).

## Save a performance

1. **Check the audio.** In **Settings**, choose the interface and channel
   wired to the PS-3300 beside **Synth audio input**. Press **Check the
   sound** in **Set up**: it plays one note on each panel and says which it
   heard. You can also play a note and watch the meter. On first launch,
   [the setup window shows the meter](../crates/ps3300-app/tests/snapshots/setup_min_window.png)
   under **The synth’s sound**. If the keys work but the meter stays flat,
   check the [audio connection](getting-started.md#3-patch-the-audio).
2. **Choose whether to save your voice.** Open **Talk / Stage** from the
   toolbar, under **Talk / Views** in a narrow window. Press **SET UP**.
   On a small screen select the **RECORDER** tab in the second row. Under
   **RECORDER**, switch **MIC TRACK** on before recording if you want
   a separate `mic.wav`. Otherwise leave it off. The choice is
   remembered and also applies to the toolbar.

![Stage setup with the RECORDER tab selected, MIC TRACK off and SHOW FILES dimmed before the first take](../crates/ps3300-app/tests/snapshots/workstation_min_window_stage_set_up_record.png)

3. **Start the take.** Press **RECORD** in the top row or **Record** in
   the main toolbar. Wait for the [red recording light and elapsed time](../crates/ps3300-app/tests/snapshots/play_once_recording_min.png)
   before the first note. Play the phrase and let the last note fade.
4. **Finish and listen back.** Press **STOP REC** on Stage
   or **Stop** in the toolbar. Wait for the saved duration and
   folder name. In **SET UP → RECORDER**, press **SHOW FILES**. Open
   `synth.wav` in your audio player. It contains the synth input as
   received, in mono 32-bit float at the input’s sample rate.

For a first take, try a short chord and a long release. Listen for both
the start of the chord and the quiet tail. If the recorder reports clipping,
reduce the interface input gain and try again. If it reports lost samples
or a stopped input, check the files before relying on their timing.

**PANIC leaves the recorder running.** So do patch and mode changes.
Stop the take explicitly. Closing the window also ends it, and one take
can run for up to an hour.

### Keep two character takes

To compare **Bright** and **Low**, record the same eight
seconds twice with **Settings → Microphone → Off**, **MIC TRACK** off
and **CALL MUTED**. Check for **MIC CLOSED** in Chirp. The track switch
alone controls recording and leaves an open microphone running.
Use **Chirp** on a multi-channel instrument. Choose
**Chord size**, leave **Sloppy** off and keep off the **HOLD + SLIDE** strip.

| Time from the first key | Play |
| --- | --- |
| 0 s | Hold C6 |
| 2 s | Add A5 |
| 3 s | Add F5 |
| 5 s | Lift F5 |
| 6 s | Lift A5 |
| 8 s | Lift C6 and let the sound fade |

You can rehearse this [guided chord](voice-designs.md#play-the-spaces-between-chirps)
before pressing **Record**. Watch the line below the held notes. The
label follows your fingers, so count the seconds yourself.

Start each take before touching C6 and wait for the recording light.
After Stop, [label the first take](#compare-the-keyboard-takes-privately)
while you remember what you played. Keep each `synth.wav` with its own
`manifest.json`. Compare the middle two seconds with the
opening. Listen for what happens to a syllable already in progress
when the lower notes enter.

These are [keyboard performances](voice-designs.md#play-the-spaces-between-chirps).
If you also record [spoken characters](voice-designs.md#speak-through-the-instrument),
label the processed `vocoder.wav` separately. A saved `mic.wav` can
contain intelligible speech. Check the tracks individually before
sharing a recording.

### Compare the keyboard takes privately

Leave Call muted and check that your browser plays through headphones.
Make both recordings in the same window before quitting. To compare
recordings from a previous launch, see [earlier sessions](#compare-earlier-sessions-from-the-repository).

**After the first Stop** open **Stage → SET UP → RECORDER → COMPARE
TAKES**. At the smallest window size, select **RECORDER** on the second
row first. You can already label take A here.

1. Choose what you played, for example **Bright** and **Chord size**.
   Unsure? Leave **Synth input** and **Gesture…**. Choose **No label**
   to clear a gesture. These are your notes about the performance.
   The current Stage mode cannot tell you what a recording contains.
2. Set **Start** to the time of the first key if you know it. Press
   **Done**, record the second performance and come back to **COMPARE TAKES**.

![A test window with Bright and Chord size selected after one recording](../crates/ps3300-app/tests/snapshots/workstation_min_window_stage_keyboard_first.png)

**With both recordings ready**

1. Check the folder dates. A and B normally start on the two latest
   eligible takes, earlier one first. Each menu lists up to eight
   takes. Character, gesture and start stay with each take while it
   remains on the list, even when you switch modes or choose a different
   folder. New recordings start without a character or gesture label.
2. Set **Start** on each row to the time of the first key in that
   recording. Drag the number or click it to type seconds. If you
   need to find the key by ear, start at zero, listen, then adjust.
3. Click **Save and open local player**. The browser opens paused.
   Compare **3-5 s** to hear the chord. Try **0-2 s** and **6-8 s**
   for C6 alone. Both recordings need eight seconds left for those
   buttons. Otherwise the excerpt ends when the shorter one runs out.

![Stage showing separate starts and a timing warning for B in a test session](../crates/ps3300-app/tests/snapshots/workstation_min_window_stage_keyboard_comparison.png)

**Check timing** means the input reported trouble, samples were lost
or the recorder reached its limit. Review that take before attributing
a gap to the character. Stop can report a gap in the input clock or a
device error even after the meter has recovered. Check the synth input
routing yourself. A file name cannot guarantee what was plugged in.

You can open **COMPARE TAKES** after just one recording.
If it says **Review your first take**, note the folder name, press
**Done** and use **SHOW FILES** to check its `synth.wav` privately.
An **input gap** flags a break in the audio clock. A **stream error**
means the audio device reported a fault. **Lost samples** counts a
separate loss at the recorder. **Recording limit reached** means
the ending may be cut short. The take stays available for listening.
The [player for earlier sessions](#compare-earlier-sessions-from-the-repository)
uses the same labels when the saved synth track has that detail.

Only **Record** takes started and stopped by this window appear here.
The app checks the finished manifest and the synth file again before
saving. Keep them together and unchanged. It skips links, replaced
files, incomplete sessions and manifests over 4 MiB. It also skips a
recording that a newer version of the app has saved since. Update the
app to compare that one. **Keep 60 s**, loop layers and previous
launches stay outside the list.

**A file moved before you saved the comparison?** Read the side and
folder name beside the warning. Choose another folder on that row
or restore the originals and try saving again. The app checks both
files again. A replacement of the same length can still fail the check.

If B fails and A still checks out, press **Pair next recording with A**,
then **Done**. Make another recording. Reopen the comparison to see
the retained take as A and your new take as B. If A failed, choose
**Pair next recording with B** to keep B instead. The choice lasts
for one eligible recording. **Cancel pairing** clears it. The app can
keep the oldest selected take by dropping the next oldest from the
menu. All recordings stay on disk.

Each save creates a private `listen-…html` beside the session folders
in `recordings/sessions`. It links the original `synth.wav` files and
contains the folder names, labels and start times. It makes no audio
copies. Once open, the browser reads those paths independently.
Use **Stop** in the browser or close the tab. Stage PANIC and Call
mute cannot silence a separate browser. Keep the page private too.

**Cannot play this WAV** in a saved page?
Use **SHOW FILES** to check the session name and locate the original
`synth.wav`. If you moved it, put that same recording back in its
original folder. Click the excerpt again or reload the page and
press Play. The page stays silent until you ask it to play.
For a missing reference in Find a Sound, use
[Replace path](find-a-sound.md#find-a-missing-wav).

#### Compare earlier sessions from the repository

For recordings from another launch, use two different original
session folders or their `synth.wav` files. The script expects
regular files, plain track filenames and exactly one synth entry.
It rejects linked session folders, linked WAVs or manifests, and
ambiguous track names. Choose a new output file each time.

```bash
python3 scripts/listening_room.py --out target/keys.html \
  --keys Bright "/path/to/first-session" Low "/path/to/second-session" \
  --keys-cue 1.5 2 8
```

Open `target/keys.html` locally and check each folder name against your
notes. The recorder cannot confirm which character you played. The
three numbers give the start of A, the start of B and the length of
both excerpts in seconds. Here C6 begins 1.5 seconds into A and 2 seconds
into B. Adjust the starts by ear. Each excerpt must fit in its recording.

**Try the middle first.** Press **3-5 s** under Bright, then the
same button under Low. Listen for the gaps between syllables
with all three keys held. Compare **0-2 s** and **6-8 s** to hear C6
alone before and after the chord. Starting one take pauses the other.
**Stop** pauses playback. The regular player opens up the whole take,
including the release after eight seconds.

![Two local keyboard players with the middle of take A selected](images/keyboard-compare.png)

The example uses silent test sessions. Your recordings stay in their
original folders.

These shortcuts appear for cues of at least eight seconds. They count
from each start you supplied, so **3-5 s** here begins at 4.5 seconds
in A and 5 seconds in B. Check the timing by ear. The page cannot detect
the keys you played. If you see **Check timing**, inspect the session
before judging a gap or a clipped ending. Omit `--keys-cue` for up to
the first five seconds of each take without shortcuts.

**A shortcut sounds cut off.** Look under that take
for a message before judging the sound.

| Message | What to do |
| --- | --- |
| The file ends before the cue finishes | You heard only part of the section. Choose an earlier section that fits both recordings. |
| The cue is past the end of this file | Both players stop and the selection clears. Check the recording and the start time. |

If you moved or replaced a WAV, check the original take and save a
fresh comparison page. Previously saved pages keep the player they
were created with.

The page links to the original `synth.wav` in each finished session.
Keep the original folder names and manifests. Check the input routing
by ear. A file named `synth.wav` can still contain a mic if the wrong
input was connected. Keep the HTML private too. It contains local file
paths. For a singer and two recordings of the synth, use the
[three-player comparison](player-guide.md#compare-a-phrase-by-ear).

### What else gets recorded

- **MIC TRACK** starts off. With it on, Record can open the microphone and
  needs a working mic. For separate synth and voice tracks, line up
  `synth.wav` and `mic.wav` at their starts in your editor.
- Start **VOCODER** before Record to include `vocoder.wav`. That track ends
  with Vocoder. If the looper plays during the take, look for `loop.wav`
  alongside the synth track.
- **Call and recording have separate controls.** Muting Call can still
  leave a microphone file on disk. Even with MIC TRACK off, Vocoder and
  loops can contain recognizable speech. For a private rehearsal, mute
  Call and check the meeting app’s selected microphone. See
  [Call routing](video-calls.md#routing).
- If you use the [`record_session` tool](tools/sessions.md#options-at-start),
  a live microphone needs [permission in the window](clients.md#microphone-access).
  Set `"include_mic": false` to omit that track even while access is on.

## Save what you just played

Press **Keep 60 s** or use Stage’s **SET UP → RECORDER → KEEP 60 s**.
This writes a separate folder ending in `-last-minute`. A running Record
take continues. You can save the idea now and finish the performance later.

The saved length depends on how much the input has heard. A newly opened
input may have only a few seconds. With **MIC TRACK** on, Keep can include
audio from an already open mic. It cannot recover a closed mic’s history.
Recent Vocoder and loop audio may also appear as separate files.

## Save a loop

1. In Stage, press **LOOP** on the first beat, play a phrase, then press
   **CLOSE LOOP** where the next repetition should start. The loop plays
   through the computer’s **Vocoder and loop output**.
2. Press **ADD LAYER**, play a second part, then **END LAYER**. A loop
   can last 0.25 to 60 seconds and hold up to eight layers. While Vocoder
   runs, the looper takes its sound.
3. Press **STOP LOOP** at the top of Stage to pause between takes.
   **PLAY LOOP** restarts the loop from the beginning. A separate
   recording continues until you press **STOP REC**. If you stop the
   first layer before it reaches 0.25 seconds, it is too short to keep.
4. Open **SET UP**. In a narrow window select **SCENES**. Under **THE
   LOOP**, press **KEEP** to save each layer and the mix. Check **SHOW FILES** in
   **RECORDER** before using **CLEAR**. Confirm **Clear Loop** only if
   you are ready to lose every layer still in memory.

![Stop Loop above Set Up, with Undo, Redo, Clear and Keep under The Loop](../crates/ps3300-app/tests/snapshots/play_once_set_up_scenes_min.png)

Use `layer-1.wav`, `layer-2.wav` and so on to remix the parts, or use
`loop.wav` for the combined phrase. Playing both together doubles the
parts. To capture a solo over several repetitions, use **Record** while
the loop plays. That session’s `loop.wav` follows the performance.
See [the looper](tools/voice-and-stage.md#the-looper) for timing and undo.

## Capture a WAV and send log

For a saved A/B comparison, the app needs the original synth audio and
the controls sent during that specific playback. **Record** and **Keep
60 s** save audio without a send log. **Save movement A** and **Save movement B**
save playable movements. The following workflow uses
the [command line](command-line.md#where-a-call-goes) with the workstation
window open and `ps3300` on your PATH.

1. In [Find a Sound](find-a-sound.md#explore-a-wav-without-playing-a-note),
   choose one source WAV section with **Auto filter timing** off. Use the
   same section and keys throughout. Check that both **A Play standard**
   and **B Play my synth** are available before starting. If B is disabled,
   [check the survey and panel settings](find-a-sound.md#which-parts-of-b-use-my-measurements).
2. Play **A** once. As soon as it finishes, before another playback,
   run this command. It saves the previous ten seconds of synth input
   and requests the send log from the start of the last playback.

```sh
ps3300 call capture_last '{"input":"synth","seconds":10,"save_wav":"phrase-a1.wav","send_log":{}}'
```

3. Check for `phrase-a1.wav` and `phrase-a1_sends.json` in `recordings/`.
   Check the returned path, duration and `live` status. A stopped input
   can return old sound. Either file can succeed on its own, so look for
   `audio_refused` or `send_log_refused`.
4. Play and capture **B**, then **B** again, then **A** again. Change
   the filename each time, for example to `phrase-b1.wav`, `phrase-b2.wav`
   and `phrase-a2.wav`. Reusing a name replaces the WAV and can leave an
   old log if you omit `send_log`.
5. On the same source section, press **Compare takes** next to **Analyze
   path**. Use **Choose takes…** to select all four WAVs, or paste their
   paths one per line and press **Check paths**. You can also compare
   three independent takes of each version. Leave each log beside its
   WAV. The logs identify A and B. Checking the files is silent.
   See [Compare saved takes](find-a-sound.md#compare-saved-takes) for
   help reading the result.

Keep the originals untrimmed. Current single-input captures with a send
log store the input, live status, sample rate, frame count and a sample
checksum in `audio_rewind.single_wav`. Older logs without that field need
the original filename ending in a nanosecond timestamp. For an ordinary
two-track rewind, [`capture_last` with `input: "both"`](tools/measuring.md#keep-what-you-just-heard)
writes separate synth and mic WAVs. Use the single synth input above for
the saved A/B check.

## Find and protect your files

On macOS, open Finder’s **Go → Go to Folder** and paste
`~/Library/Application Support/ps3300/recordings/`. See
[where files go](getting-started.md#where-files-go) for other systems.
**SHOW FILES** opens the latest take kept through the window.

| Inside `recordings/` | Contents |
| --- | --- |
| `sessions/<time>/` | Record tracks and `manifest.json` with session details |
| `sessions/<time>-last-minute/` | Keep 60 s tracks |
| `loops/<time>/` | Loop layers and `loop.wav` |
| `phrase-a1.wav` and `phrase-a1_sends.json` | The example capture and log |

One mono track at 192 kHz uses about 2.76 GB an hour. Check free space
before a long session. The default 2 GiB [disk budget](control-and-safety.md#disk-budget)
reports excess usage. Automatic deletion requires an explicit setting
and excludes `sessions/`. Back up important loops and WAV/log pairs
elsewhere. For named sessions and details of what the manifest can
replay, see [Sessions](tools/sessions.md#record-a-session).
