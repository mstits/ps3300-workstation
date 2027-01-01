# Playing the synth into a video call

## Voice puppet

Mute Call first. Start Vocoder on Stage, then open **Set up → Voices**.
In the small window choose **Mode** inside Set up first.
**Natural** sets the six character dials to their neutral starting values.
**Pond** moves the formants upward and adds slight unison and resonator
movement. **Neon** lowers the formants and adds a metallic sound with a
lower octave. **Bright** is high and clipped. **Low** is
deeper and softer. **Cyberpunk** opens six more choices, from the quiet
Raincoat to the rhythmic Tunnel Control. See [Eight voices for Stage](voice-designs.md)
for playing cues, dial settings and the two keyboard characters.
All of these choices select **Synth only** and **Fine articulation**.
They change the instrument while it plays. After picking a voice, try
[Voice spread](voice-designs.md#widen-a-held-vowel) to widen sustained
vowels. **Keep as** saves the Stage dials and the switch. The tone
controls below are temporary.

**Voice puppet** in the blend controls starts a neutral effect on the
current character. **Bass** and **Treble** each move up or down by up to
6 dB. At zero **Character** follows fine speech magnitudes in the
articulation band. At 100 it follows the broader vocoder bands. The
carrier supplies the phase. A weak carrier may leave gaps in words.
The direct speech and consonant paths fade out over 25 ms. The effect
needs a synth signal. It cannot reproduce an arbitrary voice waveform.

Use the private call check before unmuting. When Vocoder stops, review
the ordinary call mix again, as that mix can include a separate microphone.
For an offline comparison of aligned recordings at the same sample rate
and length, use the following command. It creates Neutral and Warm versions
of the supplied carrier, without changing Stage or the call output.

```sh
cargo run --release -p ps3300-audio --example check_speech -- --puppet voice.wav synth.wav neutral.wav warm.wav
```

## Routing

The **call output** plays what the synth input hears, and your microphone under it if you want,
out to an audio output. Point Zoom or Google Meet at that output as its microphone and the call
hears Talkbox, Match, Voice, Sing, Robot, Chirp, Weird or anything else you play, as the synth makes it.
With [Vocoder](tools/voice-and-stage.md#vocoder), the separate microphone feed drops out.
The effect itself can blend in recognizable speech. Choose **Synth only** for a stronger
instrument sound, **Consonants** to let high mic sounds through or **Speech focus** for
more of your own voice. Use **Start here → Transform → Private call check** to review
the mix before unmuting. The Vocoder unmute button names the selected blend.
If the blend or Fine articulation changes during the click, check the new
selection and click again. After unmuting, changes to these controls go live.
Mute Call first to experiment privately. Reopening the output after this
check requires a fresh unmute.

Changing either the microphone or the synth input
also mutes a mix opened from **Private call check**. This includes
switching away and back to the same device. A buffer already
being sent can still finish. Mute first before changing cables or
inputs. Wait for the selected inputs and Vocoder to catch up,
review the mix and press **Unmute** again. If the phrase check
reports an interruption, check the named device and repeat the
phrase in private.

Call starts muted on every launch. Raising the direct microphone gain
(voice mix times output level) above the approved value mutes the output
again. Review the new mix before unmuting. Check that the meeting
app actually uses **PS-3300 Call**. Muting it cannot silence a
physical microphone selected directly in the meeting app.

A sentence or a kept sound plays only while Call is muted. If you open
Call while one plays, it falls silent and ends, and the window says so.
To go on, open **Start here → Transform → Play from the keys**, which has
**Mute Call** and **Hear it**. Lift your hands from the keys: a key held for more than 30 seconds then
plays your own sound into the call.

### Send just the PS-3300

Use this when you want the microphone to move the controls while
listeners hear the PS-3300. Keep Call muted while you set up.

1. Start [Analog speech](find-a-sound.md#hear-the-instrument-alone-with-analog-speech)
   and select **LEAVE STAGE**. The performance keeps running.
2. Select **Call muted** on the front panel. Speak while listening on
   headphones. Check the **Synth audio input** device and channel. Anything
   mixed into that physical input at the interface will go out with it.
3. When ready, choose **Send instrument only**. It sends the input you
   checked to **PS-3300 Call**. The app leaves out the direct microphone,
   Vocoder and recorded loop. The loop stays on the ordinary mix. The
   first quarter second refills from fresh input, so wait before speaking.
4. Choose **Mute instrument** to keep playing privately. To end the
   performance, release the keys and choose **Stop analog speech**.
   Stopping also mutes Call. Check the fine settings before saving.
   A new performance needs a new send. Check the input again after any
   device change.

Use individual inputs for this send. A name containing “Aggregate” or
“Multi-Output” blocks it. A custom name can hide a group, so check the
interface mixer too. If the output stalls, review it again before sending.
While it is active, **Sending synth to Call** and **Mute instrument**
appear together.

This controls the workstation output. Another application can still
listen to the microphone directly. Confirm the selected input in that
application before use.

![Checking the synth input before sending](../crates/ps3300-app/tests/snapshots/private_instrument_min.png)

### When the loop is connected

In **Private call check**, look for **Review the loop mix**. The
loop can carry recorded speech even with the direct mic turned down
or absent. **Clear** empties the deck but leaves it connected. Future
layers and live Vocoder changes can reach Call once you unmute.

Listen privately and check the direct mic level. If you want to send
that mix, select **I understand the call will include the loop mix**,
then press the separate **Unmute loop mix** button. Its label describes
the direct mic. A Vocoder restart before unmute requires a new review,
even with the same settings. Use **Mute loop mix** before changing the
sound privately. There is no voice calibration or **GO** cue on this
route. To leave the loop out during analog speech, use
[Send just the PS-3300](#send-just-the-ps-3300).

![Reviewing the loop before unmuting Call](../crates/ps3300-app/tests/snapshots/private_loop_min_reviewed.png)

### Output level

Otherwise nothing is added to the sound. Each sample is the synth, plus the microphone times **voice**, all
times **level**, the same on every output channel. When that sum goes over -1 dBFS a limiter turns
it down for a moment, so the call never gets a sample cut flat; the status line then says
"too loud" with a count, and lowering **level** or **voice** stops it. The workstation changes no system setting by
itself: the one install step below is yours to run.

## What you need

**PS-3300 Call**, the workstation's own virtual audio device. It is a loopback: what the call
output plays to it comes back on its input, which Zoom, Meet, Discord or OBS list as a
microphone. It runs at 44.1 or 48 kHz, 2 channels, and macOS converts the synth's sound to that
from the interface's own rate (192 kHz on the microAUDIO 722). Its source is in `driver/` and nothing else
is downloaded.

For a first install or upgrade, leave any calls. Save your work, quit the
workstation and stop any MCP server running from the installed app.
Keep them closed while installing. Choose **Customize** in the
[installer](development.md#the-installer). Select **PS-3300 Call audio driver**.
Installing the driver interrupts all audio on the Mac. For upgrades, use a numbered
installer newer than both the app and driver. Leaving Call unchecked keeps the
existing driver, even when the app contains a newer copy.

For a first install from a trusted checkout, run `driver/build.sh`. It builds and
tests `target/driver/PS3300Call.driver` and prints separate install and removal
commands. A trusted app with a bundled driver also offers **Settings → Audio →
Call output → Review install command** and **Copy install command** when Call
is missing. The workstation never runs the command. Review the complete command
and paste it into Terminal to install. It asks for your password, checks the staged
driver, refuses to replace an existing copy in `/Library/Audio/Plug-Ins/HAL` and
restarts audio. A signature check alone cannot establish who built a local driver.

If the driver is present but Call is absent from the device list, restart the
Mac and check Audio settings. “PS-3300 Call driver installed” means the device
is listed. Check the mix separately before using it in a meeting.

To remove the installed driver from a test Mac, leave any calls first.
This removes the system copy and restarts audio. Any copy inside the app stays in place.

```bash
sudo sh -c 'rm -rf /Library/Audio/Plug-Ins/HAL/PS3300Call.driver && killall coreaudiod'
```

There is no sample rate to set. The call output plays at the synth interface's rate and macOS
converts to the one PS-3300 Call runs at; the log names both.

### No install: your interface as the microphone

Mute in Zoom or Meet before selecting the audio interface as the meeting
microphone. This sends the interface input directly, including anything mixed
into it. **Call mute cannot silence that input.** Use the meeting app to mute it.

## Turn it on

Open **Settings → Audio → Call output**.

1. Tick **On**. The default output is **PS-3300 Call**. Choose another device
   from the list if needed.
2. **voice** puts your microphone under the synth, from 0 (the synth alone, the default) to 1.
   The microphone is the one in Settings, read dry, before echo cancelling, and converted when it
   runs at another sample rate than the synth's interface.
3. **level** scales the whole output, 0 to 1.

Check the status line for a mute indicator, output delay or a reason the stream stopped.
With **On** saved, the stream reopens when the synth input and output are
available. **Every launch starts muted.** Review the mix in **Start here →
Transform → Private call check** and unmute there when ready.

With the window open, you can configure the same settings in Terminal.

```bash
ps3300 call set_settings '{"call_output": {"on": true, "voice_mix": 0.3}}'
```

An assistant can change these settings with `set_settings` and check
`call_output_now` in `get_settings`. Enabling the stream does not approve
a muted mix. In `list_audio_inputs`, `call_driver` reports what the Mac sees.

- `ready` means the device is listed. This does not check the driver version.
- `not_loaded` means the driver path exists but the device is unavailable.
  Even a broken link can occupy that path.
- `missing` means neither the device nor the driver path was found.

Keep listening to the synth the way you do now (speakers or headphones). You do not hear the call
output itself.

## Ask an assistant what is reaching Call

Use **Create → Connect an assistant → Check my call setup** for a read-only
request. The assistant can inspect `list_audio_inputs` under `call_output` or
`get_settings` under `call_output_now`.

1. Confirm the device, `on` and `live`. If `inputs_changed` is true, wait for the
   input switch to finish and read again. During a muted saved voice replay,
   `private_replay` and `inputs_changed` can both be true. The controller has the
   mic role, but Call keeps the existing muted stream and its own `voice_input`.
   Wait for the recording to finish before checking the route or unmuting.
   Check the input connections if the difference persists.
2. Check `private` and `last_buffer_muted`. The latter can stay true briefly after
   unmute while the app waits for fresh samples. The mix meter is before mute.
   A direct mic at zero gain can stop delivering samples without delaying
   the synth. If you raise the mic gain while it is still catching up,
   `mic_waiting` is true and the synth can continue alone. Check the mic
   input if that message persists.
3. Read `direct_mic_gain`. A number means there is a separate mic feed. Zero means
   it is turned down. A null value means that feed is absent. The saved
   `voice_mix` can still be positive in all three cases.
4. `loop_mix` identifies an attached loop, including an empty deck.
   `vocoder_mix` reports the current `blend` and `fine_articulation`
   when Vocoder feeds Call directly or runs upstream of that loop.
   `vocoder_timing` covers the direct route only. Changes take time
   to fade through. A null mix cannot rule out speech in a layer.

These checks cover the local output. Confirm the microphone selected in the call
app separately.

### Watch the PS-3300 during a private replay

Open **Start here → Transform** with Call muted. While a saved voice controls
the instrument, watch each panel's mixer switch, level and three resonator
positions. The numbers are the app's current MIDI settings (0-127). Listen
to the synth to hear the combined result. The bars show control
positions, so a high bar alone cannot tell you which panel you hear.

The mic check pauses for playback. Start a fresh check when the recording
ends. A real synth change or a stalled output still triggers a reconnection.
If Call reopens while muted, it leaves the saved controller out of the direct
mic path. The normal watcher reconnects the live mic when it returns.

## Zoom

From Zoom's help pages ("Setting up professional audio for Zoom Meetings" and "Changing audio
settings during a Zoom meeting"):

1. Zoom desktop app: your profile picture > **Settings** > **Audio**. Pick **PS-3300 Call** as
   the microphone.
2. Under **Microphone modes**, select **Original sound for musicians**.
3. In the options that appear, turn **Echo cancellation** off. Zoom's own note recommends that
   only with headphones or when playing instruments. **High-fidelity music mode** also turns echo
   cancellation and post-processing off and raises the codec quality; Zoom asks for a
   professional interface and headphones with it. **Stereo audio** gains nothing here: the call
   output is the same signal on both channels.
4. In a meeting, the up arrow next to the **Audio** button shows **Microphone modes**; the checked
   one is active.

## Google Meet

From Google Meet Help ([noise cancellation](https://support.google.com/meet/answer/9919960),
[microphone](https://support.google.com/meet/answer/10409699)):

1. Before joining, **More options** > **Settings** > **Audio**. Pick **PS-3300 Call** as the
   microphone. In a meeting, the arrow next to the microphone icon picks it too.
2. In the same **Audio** settings, turn **Noise cancellation** off. Meet cancels sounds that are
   not speech, and its help says to turn it off for music. Not every account has the switch;
   without it there is nothing to turn off.

## Feedback guard

The call output never plays to a device the workstation reads as an input. It refuses to start on
the synth input's or the microphone's device, an input switched to the call output's device is
refused, and an input put in place any other way stops the call output within a quarter second.
Each refusal is in the Settings line, in `get_settings` under `call_output_now.problem`, and in
the log.

Devices are compared by name. A device hidden inside an aggregate or multi-output device is not
seen, so do not pick an aggregate that contains the synth's interface or PS-3300 Call as an
input while the call output plays to it. For the ordinary Call mix, when the call output or an input is a device with
"Aggregate" or "Multi-Output" in its name, the workstation still uses it and warns you: in the
answer to the change, in `get_settings` under `call_output_now.loop_note`, and in the log. One you
have given another name gets no warning.

## When it stops

- When the synth input or microphone changes, Call normally opens again
  with the same levels. A saved voice temporarily taking the microphone
  role during [private replay](#watch-the-ps-3300-during-a-private-replay)
  keeps a healthy muted output on the same synth stream.
- No synth input: it plays silence and waits. If it stopped meanwhile and the settings have it on,
  it starts again with the synth input, also when that comes back at another sample rate.
- The audio server restarts (an install, `killall coreaudiod`, a crash): the output stops asking
  for audio, and the workstation opens it again once PS-3300 Call is listed, same levels. Zoom or
  Meet may need the microphone picked again after a restart. The synth input and microphone it
  plays from stop too and open again by themselves:
  [When an input is missing](control-and-safety.md#when-an-input-is-missing).
- The device is not listed again within 10 s (the driver removed): it stops and says so. Turn it
  on again once the device is back.
- The driver is missing, or installed and not loaded: the call output does not start and says
  which.
- A level change applies on the next buffer, with no restart.

Each of these is in the Settings line, in `get_settings` under `call_output_now`, and in the log.

## Giving the driver to someone else

Keep local builds private. The default build uses an ad hoc driver signature
and an unsigned installer. A signature check alone cannot confirm that macOS
will load the driver. If Call is missing after a restart, check the audio
server log on that Mac.

```bash
log show --last 5m --predicate 'process == "coreaudiod"' | grep -i -E "PS3300|PS-3300"
```

For distribution, [prepare a signed installer](development.md#prepare-a-signed-candidate)
with Developer ID Application and Installer identities from the same team.
Complete notarization, staple and validate the ticket, then test a fresh
install and an upgrade on a separate Mac. Check both the app by itself and
the optional Call driver. Confirm Call starts muted after relaunch.

## Delay

The call output reads each input a fixed lag behind its newest sample: one input block, one output
buffer and a millisecond, grown after a gap. The Settings line shows that lag as it runs.

Measured on 2026-12-17 on a MacBook Pro, three 10 s runs of the ignored test `measure_call_latency`
with the MacBook Pro Microphone as the input and MacBook Pro Speakers as the output at level 0, both
at 44,100 Hz: the lag held at 23.2 to 24.2 ms (medians), with 512-frame buffers on both sides and
no gaps, skips or jumps. The microAUDIO was not attached for this run, so the synth's own interface
was not measured; its block size sets the lag the same way.

Through PS-3300 Call, measured on 2026-12-17 at 48,000 Hz with a loopback capture: five 60 s runs
of 109 clicks each gave delay medians of 40.6, 48.7, 52.3, 55.4 and 61.1 ms, from click in to click back
on the driver's input. Fed at another rate than the driver's 48,000 Hz, which macOS converts, 8 s runs
on 2026-12-18 gave medians of 40.0 ms from 192,000 Hz and 41.4 ms from 44,100 Hz (15 clicks each, no
gap while fed; add `PS3300_CALL_RATE=192000`). That is the call output's lag plus the audio server's buffers on the two
sides. The call app's own input buffer comes on top and is not measured.

```bash
PS3300_CALL_SECONDS=60 PS3300_CALL_LOOPBACK="PS-3300 Call" cargo test -p ps3300-audio measure_call_latency -- --ignored --nocapture
```

It clicks into a synthetic synth input, plays it to PS-3300 Call and times each click back in on
its input. `PS3300_CALL_SECONDS` sets the run's length (8 s by default). The line it prints counts
gaps after the first 2 s while clicks were fed, and the longest wait of the thread that feeds the
clicks. Four of the runs counted that way had one gap each while fed, on a machine at a load
average above 60; in the two that timed the feeding thread it had waited 23.1 and 35.7 ms, longer
than the lag in hand. A real input's callback does not wait on a sleeping thread: with the MacBook
Pro Microphone into PS-3300 Call at 44,100 Hz, two 60 s runs of 5,732 and 5,733 output buffers
had no gaps.

A gap plays silence for the missing part, then silence until the input is a full lag ahead again,
with that lag grown by half an output buffer or one input block. Starting to read again at once, with
nothing in hand, ran dry on the next short block, over and over: 31 gaps in 779 buffers in an 8 s
loopback run.
