# Before a session

**This is a preview, measured on one PS-3300 FS and one Mac.** Rehearse
with your own instrument, computer and audio interface before you rely
on it.

## First rehearsal

1. [Listen to the original, longer fade and exact return](audio/README.md).
   This needs only a browser or WAV player. Open `docs/audio/index.html`
   from the downloaded source for all twelve recordings.
2. [Build and connect](getting-started.md). USB carries control. Monitor
   the synth’s audio output at a low level. Check the MIDI mode, the
   input meter and Speaker saver. Leave Call muted. Keep your starting
   sound safe before trying edits.
3. With no assistant connected, use
   [Find a Sound → Linger](find-a-sound.md#play-with-the-panel-in-view).
   Protect CENTER and RIGHT. Try one LEFT change, wait for verification,
   play, release, then **Return to original**. If the window reports a
   conflict, stop and inspect the current patch before making another edit.
   Ordinary Undo can round fine values.
4. [Record a short chord](recording-guide.md#save-a-performance) with
   **MIC TRACK** off. Stop the recording and listen to `synth.wav`.
   Confirm that it contains the instrument alone. A meter cannot
   distinguish the synth from a mic routed to the same input.
5. If a note sticks, use [PANIC](control-and-safety.md). While USB is
   disconnected the instrument cannot receive a stop from the app.
   End recording separately. For optional assistant control, start
   with a [read-only question](player-guide.md#ask-an-assistant-while-you-play).

## How much confidence to put in each result

| Area | Evidence | What is still open |
| --- | --- | --- |
| Exact editing | [LEFT release](find-a-sound.md#linger-on-the-instrument), [attack, Resonator 1 and channel level](find-a-sound.md#exact-edits-on-the-instrument) returned to their starting images. | This covers specific settings. A one-step edit may be inaudible. |
| Patch bay | [The wiring checklist](gui.md#patch-bay) distinguishes a drawing from a manual mark. Built-in modulation has [separate MIDI controls](hardware.md#which-modulation-paths-work-without-patch-cords). | Check both ends by hand. USB cannot identify a cable. [Audio probes](tools/cords.md#limits) still need physical validation. |
| Personal instrument | [All 49 keys on each panel](hardware-findings.md#every-key-on-every-panel) had accepted observations after one retry. | A survey describes its instrument and conditions. In the [spoken comparison](find-a-sound.md#spoken-phrases-on-the-instrument) the standard setting stayed ahead on motion. |
| Stage | [Bright and Low](voice-designs.md) played on the physical synth through the `replay_voice` tool. [Four held-key runs](performance-research.md#returning-from-a-held-key) matched the exact readings after return. [Playing after Measure](performance-research.md#playing-after-measure) exposed a second return issue. | Check both a fresh launch and a completed measurement. Rehearse the window controls by hand, including stop, reconnect and edit return. The keyboard takes do not measure speech intelligibility. |
| Timing | A [late playback cycle](speech-decision.md#a-playback-delay-in-the-open-app) and a [late speech read](speech-decision.md#how-much-of-a2s-late-wake-could-come-from-preparing-the-wait) were observed separately. | Neither establishes lost notes or a shared cause. Long uninterrupted performance still needs qualification. |
| Speech and calls | [Vocoder and private checks](video-calls.md) and [synth-only experiments](speech-decision.md) serve different purposes. | Blind word understanding and end-to-end call clarity remain open. Do a private test before choosing a meeting input. |
