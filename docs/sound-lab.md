# Sound Lab

**Macros → Sound Lab…** opens a second window for sketching sounds, comparing ideas and reading what the synth did. Sketching, pinning and comparing are silent and need no synth.

| To do this | Go to |
| --- | --- |
| Turn a phrase into three sounds | [One idea, three ways](#one-idea-three-ways) |
| Spread or shift the live sound across panels | [Try a variation](#try-a-variation) |
| Measure a sound and see it on the map | [Measure a region](#measure-a-region) |
| Build a sound from measured takes | [Build three layers from measured takes](#build-three-layers-from-measured-takes) |
| See whether a performance ran on time | [Check a performance](#check-a-performance) |
| See the tuning of every key | [Keyboard in My PS-3300](#keyboard-in-my-ps-3300) |

Run one copy of the app at a time. The `--no-midi` flag turns MIDI off. Audio and the server for assistants stay on.

## Start from the keyboard

On the main panel, press **Command-Shift-I** on Mac or **Ctrl-Shift-I** elsewhere, or choose **Macros → Sound idea…**. Type a phrase like “fog brass wide” over the selected draft and press **Enter**. Inspect the changes on Panels before deciding whether to apply them. The shortcut leaves an active invitation, assistant review, XY layout or running measurement alone. It stays out of the way in Stage, menus and text fields.

## One idea, three ways

1. Open **Macros → Sound Lab… → Sound idea**. Choose **Wood into fog** and select **RIGHT** beside **Keep live**. Try this when RIGHT already has a sound you want to keep.
2. Choose **Try 3**. Idea 1 follows your sketch. Idea 2 switches between a staggered handoff and simultaneous layers. Idea 3 rotates the timing and reverses the colors. The app checks the resulting knob values and tries another timing order if two versions match.
3. With four free corners, A is the starting sound and B, C and D hold the three proposals in the preview. Occupied corners stay put. If space is tight, choose which ideas to include. Expand any idea to see the control changes.
4. Open **Explore XY** and drag from B toward D. Watch the attack and filter estimates change. Try **Keep point** to capture a blend, then choose **Point** in a free row. This is silent. An occupied corner from an earlier sound can change RIGHT in a blend.
5. Choose **Stage selected corners** to put the layout on the performance pad. You can undo staging before leaving the review. **Back to ideas** discards temporary proposals and keeps your pins. Moving the performance pad in **XY Morph** changes live controls.

![Three local ideas with RIGHT held unchanged in the Sound Lab review](../crates/ps3300-app/tests/snapshots/sound_lab_trio.png)

**Try 3** works locally with recognized color words. It closes a pending reply invitation. For a musician-directed alternative, use **Invite reply** instead. Check the incoming proposal one panel at a time, then choose **Review on panels** or **Discard reply**.

## Try a variation

1. Open **Panels**. LEFT and RIGHT are selected initially. Drag DETUNE upward to spread them around CENTER. DETUNE offsets LEFT down and RIGHT up. CENTER stays at its original pitch even when selected. Turn CUTOFF or ATTACK for a shared offset. Shift gives finer control. Double-click resets a dial.
2. Check the old and new control values. The preview is a list of edits and makes no sound. **Capture A** remembers the current live filters and envelopes in this window. Change the live sound, capture B, then choose **Use A** or **Use B**. BLEND mixes the chosen source with the current live patch. It does not crossfade audio. A and B here are session memories separate from the XY corners.
3. Stage the preview in an empty XY corner for later performance, or check the destination on the **Apply** button before making one undoable edit. The speaker saver can refuse a variation. Neither action stores a program in the instrument. Applying can change an already sounding note.
4. **Sound map** reads the takes measured on this computer. Right is brighter and up is slower. Click the plot for nearby measured takes. Restrict by region or MIDI key for closer comparisons. Choose one of the four results to use its filters and envelopes as a source. **Fit takes** rescales both axes to the filtered results. Clear it for the full plotting range. Hover over a result for its recorded pitch, level and release when available. The knob estimates come from the stored panel summary. Extrapolated values are marked. The closest 1,000 eligible points are plotted.

**Apply to PS-3300** targets the connected instrument. **Apply offline** edits the local panel. Check the MIDI mode if the button warns about it. When the destination changes during a local preview, the edit and corner buttons disappear. Check the new destination, choose **Review here**, then inspect the changes before applying or staging. Reviewing alone sends nothing. An assistant invitation or reply from the previous route expires, even if the same destination returns.

While a sentence or a Stage mode plays, the preview starts from your own sound, the one that comes back when it stops. Applying moves only the controls the preview changed.

When a take varied knobs on only one PSU-3301, that unit becomes the source and initial destination. **FROM** identifies the source of the settings. **TO** lets you transfer the filter and envelope to other units. The varied knobs alone cannot identify every panel that was audible. A muted destination stays muted. For a mixed or unspecified source, each selected unit uses its own corresponding settings. The existing Macros command still handles full copies from LEFT to the other units.

The map is empty until you have saved measurements.

Hover over a matching point for **Same saved knobs / Other octave**. It finds the most recent usable take one octave above or below with the same saved knobs, moved controls, model identity and hold time. The current sound stays as it is. Two instruments of the same model can share an identity, and the match cannot tell whether the cords or the room were the same.

## Measure a region

Brightness is the median power-weighted spectral centroid from 50 Hz to 12 kHz over the held note. Older measurements used amplitude weighting, which could make a quiet take appear brighter. The app keeps the old file, patches, ratings and timing readings. Measure those sounds again to place them on the new brightness map.

Open **Macros → Sound Lab… → Measure**. Select a unit, a MIDI key from 48 to 96 and 2 to 12 takes.
Each take holds one key for 900 ms. The meter follows the live synth input. Release the keyboard
and let the sound die away. **Review plan · silent** displays the cutoff and attack settings.
The plan expires after two minutes. Only **Play and measure** or **Accept rounding and measure**
starts the job. The selected unit receives the notes on its own MIDI channel. Leave the keys
clear while it runs. Use **View measured takes** to look at the resulting map.

The app uses the worker's tracked edit buffer when available. The 10-bit readout is an estimate,
not a fresh request to the synth. CC playback can round fine values. The review shows the risk
before playing and checks the tracked settings again on start. With no tracked image the low
bits are unknown. An armed attack hold on the selected unit prevents a new plan. The sampler
restores the starting 7-bit settings on ordinary completion. A stop, takeover or disconnect can
leave a variation live. Inspect the active patch before using Undo. The level guard is set to
−8 dBFS for 150 ms. It cannot prevent a brief transient.

[Why notes go only to the selected unit](../reference/measured-response.md#muted-units-in-an-fm-measurement-2026-12-23)
explains the residual from the other units and includes the control experiment.

## Ask an assistant for similar takes

Pass the following arguments to `query_atlas` for up to four measured matches. The query does not change the patch.

```json
{"sound_target":{"key":60,"centroid_hz":800,"attack_ms":60},"limit":4}
```

The target can also include release_ms and sustain_db. Missing requested measurements and unsuccessful takes are excluded. Distance is the root mean square across requested dimensions. One unit corresponds to an octave of centroid, a doubling of time after adding 10 ms, or 6 dB of sustain. The score describes a recording under its original conditions. A partial transfer to different panels may sound different.

The key matters. In eight matched LEFT takes, key 72 raised the centroid by 432 to 575 Hz over key 60 while the order of the settings stayed the same. Use **Match key** for a close comparison. Those takes used the older amplitude weighting, so do not compare the figures with new ones.

The takes are kept in the `atlas` folder of the app's [data folder](getting-started.md#where-files-go). **Reload atlas** reads them again.

## Check the version of each panel

**Monitor → Check individual PSU-3301 versions** shows how to read each panel's version from the front panel, as Korg describes it. The version the synth reports over MIDI does not say which version LEFT, CENTER and RIGHT each run.

## Check a performance

In **Macros → Sound Lab… → Monitor**, choose **Mark now** just before a difficult passage. Play, then read the changes since the mark. Marking and clearing affect this window only. Neither control sends MIDI or resets the session counters. The mark follows one route and one synth audio stream. After a reconnect or a replacement stream, mark again.

- **Skipped ticks** counts missed places on the worker's 10 ms grid. **In playback** includes a live policy from setup through restoration, a trajectory or a MIDI file. A key played by hand alone does not count. A skipped grid place alone cannot establish a missed note.
- **Wait** divides missed positions into those passed before the worker waited, during the wait and after it returned. Hover for how many occurred within one uninterrupted Mac timer call and how many had no wait record. A long timer call includes any delay getting CPU time again. It cannot tell you when the timer actually fired.
- **Lost frames**, **stream errors** and **reader overruns** cover only the synth input shown above them. A gap warrants checking the recording even if the notes went out on time. The worst MIDI delays below the interval stay cumulative.
- A running beat hold shows the same measured and requested rate as Stage. Hover over the reading for confidence and progress. A missing reading is not zero.

Under `tick_lateness` in `get_synth_status_and_patch`, add `skipped_before_wait`, `skipped_during_wait`, `skipped_after_wait` and `skipped_without_wait` to check the total. The timer count (`skipped_in_timer_call`) is part of the during count. Playback and audition counts can overlap any phase. Counters are sampled independently, so two fields can differ by a wake during a transition.

An amber **MIDI mode unverified** means the Mac opened the port but the mode probe has no confirmed answer. Check USB and the Global channel, then select the port again. For remote checks use `midi_mode_detected` and confirm the instrument identity. Check the current edit buffer before making changes after a reconnect.

A policy job has a separate clock for reading the latest input. Its report keeps `late_ticks` for cycles that finished at or past the next scheduled read. `skipped_reads` includes places bypassed to leave at least half a tick between successive read starts after a delayed wake. Neither field measures dropped audio samples. A run that says a saved sentence also has [`timing`](planned-speech.md#play-a-phrase-from-the-keys), which counts what was late for each saying by itself.

The completed policy report also has `read_timing`. Compare
`max_wake_delay_us` (delay before a read starts), `max_work_us`
(start through control decisions and writes) and `max_after_write_us`
(through bookkeeping and scheduling). `max_start_gap_us` measures the
longest interval between reads. These maxima can come from different
ticks. For one specific incident, look at `last_skip`. It records the
read number, skipped places, wake delay, work and any preceding timer
trace. It stays null if the policy skipped no places.

When present, `first_skips` retains the first 16 incidents with the
same fields. `skip_events` counts incidents, including those beyond
the first 16. One incident can skip several places. The last incident
can also appear in the list, so don't count it twice. The report
reserves space before playback and serializes after the run.

In reports with `read_timing.skipped_during_work`, the policy also counts
places that fully expired while it was busy. These are included in
`skipped_reads`. Do not add the two counters. The newest due place
is still used immediately. If the previous read finished late, wake
delay starts at that finish. The last skip includes `after_write_us`
for the time after the control writes. An older report without these
fields cannot rule out a stall during that interval.

A skip can also occur when the reader adjusts its
lead over the MIDI worker. A larger lead may move the next read to a
later worker tick before the minimum spacing check. On a known grid,
`phase.during_alignment` counts this extra tick in the incident.
`skipped_reads` already includes it, along with the places lost to
spacing and work. Initial alignment has no previous target to compare.
Older reports can miss this case. The deadlines and the definition
of `late_ticks` are unchanged.

When connected to hardware on macOS, the policy has its own timer so
it can wait without rearming the MIDI worker's timer. `timer_waits`
counts observed timer traces and `timer_fallbacks` counts traces
reporting fallback. A missing trace can mean ordinary sleep was in use.
The policy now estimates its lead from work after the actual start.
A late wake used to inflate that estimate and could cause another skip.

In a pitch-grid replay, the scheduler can delay the next read slightly
to keep it at least 5 ms after the current one. This is possible only
when the current read requested no notes or controller changes and
the app tracks no controller writes as pending. If waking late alone
would break spacing, the estimated lead must be falling or the
estimated work must fit within 0.5 ms. In the latter case the minimum
lead leaves room for at least twice that work.

The read still targets the same MIDI worker tick. It must leave at
least 1 ms before that tick and at least 0.5 ms beyond the estimated
work. A grid change or late bookkeeping can still force a skip.
Live input keeps its usual
timing. `read_timing.replay_lead_adjustments` counts these scheduling
decisions. A run can stop before the scheduled read. Check coverage
and note receipts separately.

With `pitch_lead` enabled, an idle read can use some of the 5 ms
lead while keeping both margins above. If a controller write misses
its tick on a continuous grid, the next read leaves a nominal worker
tick after the write. After spacing and work, this can cost one or
two more places. `phase.for_late_write` reports those extra places
when present. They are included in `skipped_reads` and the note
trace's `skipped_at_wake`. A delayed worker or a busy output queue
can still replace a controller value. Check the actual sends.

### Did the reader receive the whole file?

For a saved controller, read
[`read_timing.replay_coverage`](tools/voice-and-stage.md#did-the-reader-receive-fresh-audio).
It checks the file samples available to the voice reader on every
policy read, including runs with no timer skips. A complete saved
controller can coexist with a repeated analysis window. Neither a
clean timer nor this report proves the instrument sounded as intended.

## Timing and natural variation

On macOS a live MIDI worker uses a dedicated one-shot kernel timer with NOTE_CRITICAL to request minimal timer coalescing. It waits on the original grid and checks for early wakes. The worker returns to ordinary thread sleep on a timer error. The timer does not alter MIDI resolution, the audio callback, process priorities or system sleep settings. The supported fallback and other platforms use ordinary sleep. This cannot guarantee a deadline under contention.

**Mean grid delay** measures how late the worker began its ticks. It divides the change in total_tick_us by the number of actual grid wakes and converts microseconds to milliseconds. Unexecuted positions count separately. The two late-wake bands count wakes between 5 and 10 ms late and at least 10 ms late. One delayed wake may skip multiple positions. The counters are independent of pitch, speaker latency and input gain.

For a pitch experiment, first hold one isolated tone without changing any parameter. Compare the variation in repeated readings with the response to a controlled change. Keep a fixed register, panel, patch and input path. The reference script scripts/measure/read_steady.py uses twelve one-second readings from an isolated 14-second CENTER key 84 trajectory on this patch. Its narrow band and level threshold are specific to this test. Temperature, interference, playing history, instrument behavior and measurement error cannot be separated by these readings alone.

## Check an input after an update

macOS can ask for microphone access again after the app is rebuilt, and a synth on an audio interface needs that access too. [Signed local updates](development.md#signed-local-updates-on-one-mac) keep one identity for the app.

Open **Macros → Sound Lab… → Monitor**. Look for the expected interface, input number and sample rate. **SYNTH IN / LIVE** means buffers are arriving. The meter shows the preceding 100 ms peak and refreshes at most ten times a second. A live stream can still be silent or routed to the wrong channel. Play a familiar note and check that the level rises and settles. If no input opens, check the app's input selection and look for a macOS microphone prompt. Check **Privacy & Security → Microphone** if the prompt was dismissed. Audio interfaces use this permission too.

For repeatable measurements of the isolated CENTER patch described above, run `python3 scripts/measure/compare_steady.py first.wav second.wav` with the associated send logs beside the recordings. The order of the files determines the reported changes. Keep the instrument, settings, routing and gain fixed. The report separates one-second readings within a note from differences between note medians. It also separates the two clock sources used for onset estimates. Duplicate recordings, send logs with controller changes and different velocities are rejected.

## Sketch a sound idea

Open **Macros → Sound Lab → Panels → Sound idea**. Type up to three color words in order. Try **Glass into velvet**, **Wood into fog**, or **Shadow brass wide**. Wide offsets the outer panels by five cents in opposite directions. The sketch keeps the live mixer, waveform, resonator peaks, modulation routing and program slots. The picture shows estimated attack times from the instrument curves. An asterisk flags filter settings beyond the measured range.

**Handoff** starts with a fast attack that fades on LEFT, a slower entrance on CENTER and a sustained arrival on RIGHT. **Rotate timing** moves the first panel to the end of the order. **Flip timing** reverses the order. Together they give six ways for one held key to unfold. The timing controls move attack, decay and sustain while each panel keeps its color, release and pitch. Try **Glass into velvet**, then flip the timing so the glass arrives last. The ruler and the assistant brief follow your chosen order. These are envelope shapes, so there is no scheduled sequence of notes.

**Layer** uses the attack for each color and keeps decay and sustain. **Reverse colors** swaps the outside colors. The key controls the filter model. A muted unit stays muted.

**Preview on panels** replaces the current local preview. Refine it with BLEND and the other dials, unselect panels you want to keep, and check the changes. Stage it in an empty XY corner or apply it as an undoable live edit. Knob changes use the normal 7-bit edit path. Undo may lose finer edit-buffer values.

This first sketch uses local vocabulary matching. Extra words are preserved in **Copy brief**, which copies the complete text and local estimates for further discussion. No transmission happens automatically. No notes are triggered by opening, editing or staging a sketch.

**Keep live** lets you build around a panel you already like. For example, choose **LEFT** and **Shadow brass wide**. LEFT keeps every control, including pitch. Only RIGHT gets the five-cent offset. **Live** on the timing strip marks the role that keeps its live envelope. The ruler shows that panel’s current attack alongside the two proposed attacks. Select **None** to design all three again.

The choice follows a pin, including into **Pins to XY**. It preserves the live panel at preview time, so a pin recalled after a patch change uses the new sound. The brief names the protected panel and omits its live values. Even a full three-panel reply leaves it untouched. Review the other two panels independently. This protection applies to the proposed edit. A later XY blend can mix in different controls from other corners.

### Compare ideas without changing the instrument

Choose **Pin idea** to keep the current phrase, key, colors and timing for this app session. Try rotating the timing and pinning again. Use **Pin 1**, **Pin 2** or **Pin 3** to recall a draft. Hover over a pin for its phrase and settings. The highlighted pin matches the current draft. **Swap back** exchanges the current draft with the one you left on the last recall, including unsaved edits. To free a slot, recall it and choose **Unpin idea**. Its settings stay in the editor.

The ruler updates silently. A draft uses the current live panel as its starting point each time. Pins hold no audio, live patch, map assignments, replies or invitations. Recalling a different draft cancels any pending invitation and resets measurement sharing. For a complete patch to play later, preview it and stage an empty XY corner.

### Turn pinned ideas into an XY performance

From **Find a Sound → My synth**, choose **Set up XY** to see the
[silent layout](../crates/ps3300-app/tests/snapshots/find_xy_layout_min.png).
Choose **Back to My synth** to return to your measurements or
**Open Sound idea** to make pins. Opening the layout plays no notes.

Pin two or three variations. Choose **Pins to XY** and inspect the proposed layout. A and B are the top corners, C and D the bottom. Expand each pin to see the individual control changes. Only pins that produce a local sketch are available. The review uses the live settings at the time it opens.

If space permits, the first empty corner captures the live sound and the other empty corners take the pins in order. Select **Live** to keep that starting sound in a corner, **Empty** to leave the corner unassigned, or a pin to choose a different layout. An empty corner takes its sound from the start of the next morph. Occupied corners stay protected.

**Explore XY** opens a silent copy of the proposed layout. Drag the dot or jump to A, B, C, D or Center. Each percentage shows the corner’s geometric weight in the blend. Switches can change in steps. The percentages say nothing about the loudness of each layer. **Kept** uses an existing corner. **Empty** uses the sound captured when this review opened. A later performance may start from a different sound.

The three rows estimate cutoff, attack and release from the instrument curves. An asterisk marks extrapolation. **Estimate key** changes the cutoff model without sending a note. **Inspect control values** lists changed panel and mixer controls. The measurements describe the knob response under reference conditions. Modulation, wiring and the analog instrument can change the result. **Back to layout** leaves the assignments intact. If the layout becomes stale, return to Sound idea and reopen Pins to XY.

**Keep point** freezes one intermediate mix for the current review. It preserves the actual control values even when the dot’s displayed coordinates are rounded. Choose **Point** in a free row to assign the mix. Its amber heading opens the control changes. The original corner sources remain visible even if you rearrange the pins. Reopen **Explore XY** to inspect the new layout. To replace the saved point, unassign it everywhere and choose **Forget point**. Leaving the review discards the temporary copy. An explicitly staged corner remains available.

**Copy point brief** gives you a starting point for a conversation. Paste it into a chat for a variation that keeps one panel familiar. It includes the original A to D labels and rounded weights, the estimate key and each panel’s estimated cutoff, attack and release. It marks values beyond the measured curves. The brief omits your idea text, recordings, raw patch and any invitation. It cannot restore a patch. Use **Stage selected corners** to keep the actual sound on the XY pad.

**Stage selected corners** fills all selected empty corners together after checking the speaker saver, the live panel and the corner layout. It plays no notes and leaves stored programs alone. **Undo staging** is available in that review until a corner changes. It removes only the newly staged corners. It leaves any subsequent live edits in place. Leaving the review ends this undo option. To play the result, open **XY Morph**. Moving its pad changes the live controls.

### Ask for one variation

With the full MCP profile, **Invite reply** copies a brief with a single-use invitation. Paste it into a chat with an assistant you trust that is connected to this app and keep Sound idea open. Anyone with the invitation and access to this app’s MCP server can submit the one reply. The invitation expires after ten minutes. Cancel it on the page, change the idea or leave the page to withdraw it.

The reply supplies a listening cue and three sets of filter and envelope targets. **Discard reply** leaves the panels alone. **Review on panels** opens the proposed changes for inspection. PANIC, a route change, a changed live patch or expiry invalidates the review. An idea staged in an XY corner is retained as your own copy. The invitation grants no hardware control. Existing access to other MCP tools is independent.

### Combine the sketch and the reply

Choose **Keep live**, **My sketch** or **Assistant** independently for LEFT, CENTER and RIGHT. For example, keep LEFT as the anchor, use the sketch on CENTER and take the assistant’s slow arrival on RIGHT. Watch the three attack times update as you switch sources. The assistant cue describes the original proposal. The ruler estimates the combination you have selected.

**Keep live** leaves that panel out of the edit. **My sketch** is available when Sound idea can interpret your words locally. In Layer mode it preserves the current decay and sustain. In Handoff mode it includes both. **Assistant** takes the complete proposed envelope for that panel. Sketch and Assistant borrow only cutoff and envelope shapes, setting EXPAND to zero on the selected panels. A **Map** selection keeps the saved EXPAND setting. Review leaves detune alone even for a wide sketch.

Choose **Review on panels** to inspect the result. BLEND sets how far to move from the live sound toward your combination. Use an empty XY corner to keep the variation without changing the live patch.

### Compare two versions of the same reply

On **Panels**, stage the first combination in an empty corner, for example B. Choose **Remix reply** to reopen the same proposal with your source choices intact. Change just CENTER from **Assistant** to **My sketch**, review again and stage in C. The two corners now differ only on CENTER if you left the preview dials alone. You can explore the transition later in XY Morph.

Remix resets the preview dials. The reply keeps its original deadline and accepts no further submissions. Leaving Panels for another page ends the remix option because your map assignments or draft may change. Resetting or applying the preview also closes the option. Earlier staged corners stay yours.

## Build three layers from measured takes

Open **Sound map → Build layers**. Click a bright, fast point on the plot and choose a nearby take for LEFT. Move the target toward a softer or slower response and choose another take for CENTER. Finish with RIGHT or leave any row empty to keep that live panel. The selected destination advances to the next empty row. Select a panel name to replace its assignment. **Remove** frees one row and **Clear layers** clears the selection.

Each arrow points from the saved source panel to its destination. Hover over an assignment for the region, key, hold time, patch and atlas ID. The displayed centroid and attack describe the original recorded take. The map accepts takes that varied controls on a single panel. Other panels may have been audible. These measurements cannot predict the sound of the combination.

**Fill gaps** suggests a combination from the nearby takes listed below the map. Pick a favorite for one destination or start with all three empty. The app skips duplicate cutoff, EXPAND and envelope settings, even when pitch or recording details differ. It chooses the nearest distinct settings first and assigns them to open panels from left to right in order of the original measured attacks, fastest first. A short list may leave panels empty.

Amber **+** marks each suggestion. Click a panel name and choose another take to replace it. **Undo fill** removes only the remaining suggestions, preserving your manual choices. The list stays local until you choose what to do next. **Open Sound idea** lets you include the selected readings in a brief by checking the sharing box.

![A manual LEFT assignment and two suggested layers from a test atlas](../crates/ps3300-app/tests/snapshots/sound_lab_map_fill.png)

**Review layers** copies the selected cutoff, EXPAND and envelope settings to a local preview. It keeps the live pitch, waveform, resonance, mixer and wiring. BLEND controls how far to move from the live settings. Check the control list before staging or applying. The preview is a separate copy. Return to the map and choose **Review layers** again to refresh it after changing selections, or use **Reset preview** on Panels to clear the preview.

### Take a measured layer into an assistant review

In **Build layers**, assign a take to LEFT and choose **Open Sound idea**. Describe a transition, for example “Glass into velvet with a delayed ember on the right.” The local sketch interprets the color words. The whole phrase goes into your copied brief.

**Include selected map readings in brief** starts off. Turn it on to include the original centroid, attack, MIDI key, hold duration, varied panel and intended destination for each assigned take. The app omits atlas names, IDs, patch settings and audio from those readings. You can inspect the clipboard text before pasting it into a chat. Cancelling an invitation, editing the idea or leaving the page resets the checkbox. Already copied text remains on the clipboard.

You can use **Map** in the reply even when you kept the readings private. Try Map on LEFT, My sketch on CENTER and Assistant on RIGHT. An arrow identifies the original measured centroid and attack. The ruler estimates attack from the selected knobs. The new combination has yet to be measured. Use **Review on panels** to inspect it before staging.

## Keyboard in My PS-3300

This page shows a saved scan of the whole keyboard, in silence. Open **My PS-3300 → Keyboard**. Drag across any panel to select the same key on all three. Orange is above and blue below equal temperament at the sounding octave. The readout includes cents, frequency, synth input level and attack. A blank reading indicates that no take passed. Intentional temperament is part of the sound. The display makes no correction and cannot identify an instrument by serial number. [One full scan](hardware-findings.md#every-key-on-every-panel) accepted all 49 keys on each panel.

### Make your own scan

Use a separate folder per instrument, patch, tuning, routing and input. Retain a local record of the raw controls and verify them between takes. The importer cannot infer those settings from a measurement result. Keep call output private, guard the synth input, stop on takeover and exclude interrupted takes. Never mix scans from different settings.

1. Divide MIDI keys 48 to 96 except 60 into five disjoint groups. For the December scan, shuffle the ascending list with Python's `random.Random(3300).shuffle(keys)` and use `keys[i::5]` for zero-based group i. Prepend 60 to each group. Use LEFT, CENTER and RIGHT in that order for each group.
2. For each panel, keep the JSON result of `measure` with the 1-based numeric `panel` and Unix start time in seconds as `started`. Name it `pass{group}-{panel}.json` with groups 1 to 5. Use a 1,800 ms reference hold, 1,500 ms other holds and 1,100 ms gaps. In December the synth was on input 1 at 192 kHz. Use the actual sounding octave. No WAV is required.
3. Keep rejected results. For one failed non-reference key, an optional separate `{panel}-{key}-retry.json` can supply a single accepted measurement from the same setup. Include the panel number. An invalid anchor, changed input, changed octave or missing group invalidates the import.
4. Run the offline converter with a new output filename. It refuses to replace a file. Put the resulting `keyboard-v1.json` alongside `my-instrument-v1.json` in the local atlas directory and use **Refresh**. On macOS the directory is `~/Library/Application Support/ps3300/atlas/`. Retain earlier profiles separately before switching units.

```sh
python3 scripts/measure/test_keyboard_map.py
python3 scripts/measure/keyboard_map.py ./takes ./keyboard-v1.json --date 2026-12-24 --patch 'Init Program'
```

The converter selects the middle of five measured reference offsets with the level and attack from that same take. The displayed change is the last reference minus the first. Each other key has one accepted reading. No interpolation, smoothing across keys or firmware assumption fills a gap. The raw profile stays local.
