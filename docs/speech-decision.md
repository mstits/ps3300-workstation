# What would count as clearer speech?

**This is a lab record, not a guide.** To have the synth say a sentence, go to [Have the synth say a sentence](player-guide.md#keys-or-words).

The build numbers name the test versions each result came from. The recordings and run
reports behind the results are not in the repository. A command below that reads them
needs your own recordings and reports in their place. That holds for generated speech too: no
file of it from these tests is in the repository. The commands run in the
[Python environment](development.md#development) that Development sets up.

Someone hearing only the PS-3300 for the first time should understand more
of an unfamiliar phrase. Quick speech is the control. All sound in the
candidate must come from the physical instrument. Use a saved speaker to
control it. Exclude original microphone audio, sample playback, computer
vocoder output and any reconstructed software layer from the answer.

## What changed on the instrument

Measured on Build 219. Keep the [Quick speech](../scripts/measure/probes/quick-speech.json) setting.
In this test the controller was generated speech. LEFT followed pitch and
lower vowels. CENTER followed the strongest upper tone. RIGHT carried
unvoiced sounds. The only musical change between conditions was the last
of five held keys on RIGHT, MIDI 94 or 96. Both conditions used the physical
instrument. There was no software vocoder in the return.

- On the first sentence, the higher key increased 5-7.9 kHz power by
  0.84 and 1.01 dB in two comparisons. The brighter consonants did not
  reliably improve recognition on other words.
- With the same sentence driving the controls but the three mixer levels
  held at zero, 100-3000 Hz power fell by about 35 dB compared with
  normal levels. Measure 250-4650 ms into the phrase to avoid the initial
  switch transient. Some faint pitch-related energy remained.
- Eight new, short English phrases gave 49 reference words. Each phrase
  used both settings once, with the starting setting balanced. We kept
  the first attempts. A local English Whisper base transcription without
  a text prompt gave the following edit counts. We used a fixed 40 ms
  offset, matched RMS with one gain per clip and counted insertions,
  substitutions and deletions.

| Phrases | Reference words | Controller errors | RIGHT 94 errors | RIGHT 96 errors |
| --- | ---: | ---: | ---: | ---: |
| All eight, including timing misses | 49 | 1 | 31 | 37 |
| Five with no missed read on either take | 31 | 1 | 25 | 28 |

One sentence transcribed exactly at both settings. One of its takes had
a skipped read, so the pair belongs only in the first row. These are
automated observations on one generated voice. The eight-pair listener
test still needs eight eligible pairs and independent listeners.

Use [word_check.py](../scripts/measure/word_check.py) to check both WAVs
from each replay before listening. Keep the policy, input gain, direct
return channel and controller bytes fixed within each pair. Verify the
log against the expected note set for each variant. Check exact restoration
after each take. Reject an interrupted take from both sides of the comparison.

Repeated notes can differ even with no missed reads. In five replays
with the same policy, 82 pairs of timestamps read the same source sample.
Pitch estimates agreed at all 82. In 12 comparisons the previously held
keys differed. A millisecond at the first voiced frame can change when
a falling pitch clears the onset interval and which note it rounds to.
Check the preceding frames before attributing a different note to USB
or to tuning drift. The onset regression in
[policy.rs](../crates/ps3300-core/src/policy.rs) compares the falling
case with a steady pitch at the same read times.

## The problem we measured

Quick speech sends [all three CENTER resonators](../scripts/measure/probes/quick-speech.json#L9)
after one spectral peak, scaled by 0.97, 1 and 1.03. The shared volume
tracks the entire 900-3000 Hz band. A peak location and total energy
can stay the same while the distribution inside this band changes.

Saved direct hardware returns were measured again. The figures below are dB
of change in the ratio of 1500-3000 to 900-1500 Hz power. Aligned uses
the source's high and low quartiles. Own uses the return's quartiles
within the same source-active frames. A late or reversed response can
have a large own span and a small aligned span.

| Material and setting | Local reports | Source | Aligned | Own |
| --- | --- | ---: | ---: | ---: |
| M03 Quick | MU3, MU5 | 33.8 | 17.0-17.1 | 18.4-18.5 |
| Passage 2 Quick | U3, U5 | 32.8 | 16.8-17.2 | 18.0-18.6 |
| F07 Quick | Q1, Q2, S1, S2 | 24.0 | 8.8-11.5 | 12.4-15.7 |
| F07 REC 1 | O1, O2 | 24.0 | 8.3-9.1 | 13.1-13.7 |
| F07 PULSE | P1, P2 | 24.0 | 7.1-8.1 | 10.7-11.9 |

Run `python3 -B scripts/measure/speech_return.py --vowel-contrast --delay-ms 40 SOURCE.wav RETURN.wav`
with the original file and the saved synth track. Use 20 ms Hann
windows every 5 ms at 16 kHz. Keep frames where combined middle power
exceeds −30 dB relative to the source's peak 100-7900 Hz power. Omit the
final 100 ms of source at every lag. Report the difference of the upper
and lower quartile medians. Overlapping frames are not independent votes.

The gap persisted with 25 and 55 ms alignment. As a sensitivity check,
keep five consecutive finite source pitch estimates spanning less than
3% of their mean, centered on the spectral frame. Move the split from
1500 to 1350 and 1650 Hz. All three settings still gave a smaller own
span than the source for every Quick return. The original split gave
no return band at the −60 dB floor on these steady frames. This makes
a pure delay or an unfortunate split less likely. It does not identify
which panel is responsible or prove anyone will hear more words.

### A separate timing result

All eight Build 64 F07 jobs had eight sung starts. Seven had 13 moves.
S2 had 14. Five held RIGHT keys plus two panels per sung start or move
account for 47 versus 49 starts exactly. The same 1.8-2.3 s detail window
contained two key 72 releases in all eight. No late ticks or skipped
reads were reported over 8,611 reads. The time of the extra move is
unknown. No evidence here establishes a duplicated MIDI send.

Use `replay_voice.note_trace_ms` on the next useful comparisons.
[Start decisions](../crates/ps3300-mcp/src/policy_tools/note_trace.rs)
cover the first 128 note-on decisions, including those outside the
500 ms window. Check `dropped_starts` before comparing. Group by read
and panel, then align by sample. A decision precedes dispatch. Check
[`other_note_reads` and the numbered send log](tools/voice-and-stage.md#did-a-note-reach-the-port-late)
for direct timing outside the window. Older reports lack these rows.
An estimated worker target cannot prove which tick took a note.

In [SungState](../crates/ps3300-core/src/policy.rs#L4346-L4374), time away
from the old key can include different destinations. Test 60 held
then 62, 58, 62 at 10 ms intervals against 62, 62, 62. Cross recorded
versus uniform sample positions with actual versus uniform decision
times in a fake replay. Preserve slides and the leap guard. Change
the timer only if a reproduced error improves without losing intended
transitions. Keep this independent of the speech comparison.

### Compare pitch decisions on the same file

Check where the last voiced sample falls within each batch. A move can
reach its confirmation time just before an unvoiced observation. If
both arrive together, the new key should stay silent and the old key
should keep its release time, measured from that last voiced sample.
If the confirmed move has already gone out, the new key gets that
release. Test both groupings with the same 5 ms input points. A shorter
confirmation time can change other notes in the same phrase.

If the same syllable plays different notes on repeat, try the experimental
`pitch_grid` option. **Both runs play the connected synth.** Release the
keys before starting. Use
[`replay_voice`](tools/voice-and-stage.md#test-a-mode-on-a-recorded-voice)
with the same `file` and the [Quick speech](../scripts/measure/probes/quick-speech.json)
object as `policy`. Set `note_trace_ms` just before the syllable in both runs.
Run once with the grid off (the default), then add
`"pitch_grid": true` to the request alongside `policy`. Use a custom policy
with `sung_notes`. Omit `factory`, `hold_keys` and `keys_speak`. Vocoder and
mid-run policy changes are unavailable. The grid replay stops if the
app detects a held key.

For a separate comparison of falling notes, leave the grid on and
use a 48 kHz file with the Quick speech policy. Run once with
`pitch_fall` omitted and once with `"pitch_fall": true`. Check
`read_timing.pitch_grid.early_falls` and compare every attack and release,
including the other words. An earlier decision can choose a passing pitch.
The counter measures decisions before dispatch. Confirm the actual sends
separately.

The grid checks pitch every 5 ms of available audio. MIDI still goes out
on the usual control ticks. A gap over 21 ms breaks confirmation and
can omit observations. In the finished `get_job` report, check
`result.content.read_timing.pitch_grid` for `discontinuities` and `omitted`.
Compare the note order in `result.content.note_trace`. Several pitch
observations can fall between trace rows. Each row's `pitch_midi` describes
the latest input window. The grid may have chosen `sung_key` on an earlier
observation. Listen separately for clearer words.

For a timing comparison on saved audio, keep the same grid, policy and
file and switch on `"pitch_lead": true` for the second run. This optional
experiment aims to read at least 5 ms before each MIDI tick after alignment.
It can change the first target tick and which part of the recording drives
each decision. Check note order and the time to the first note as well as
the number of skips. A note can reach the following tick even with zero
skips. Compare the scheduled grid time with the worker and send timestamps
in the note trace. The experiment is off by default and applies only to
`replay_voice` with `pitch_grid` enabled.

To isolate the vowel filter, compare [fixed LEFT cutoff](../scripts/measure/probes/vowel-control.json)
and [tracking LEFT cutoff](../scripts/measure/probes/vowel-tracking.json).
Pass each object as `policy` with the same approved file and grid settings.
Leave the timing experiment off for this comparison. Each replay plays the
instrument. Save the direct return and check restoration between runs.

### Why a brighter burst did not become the default

On one PS-3300, a 20-take test used four groups of three isolated
generated words, each repeated under five conditions. The control was
the tracking LEFT policy with `pitch_grid` and `pitch_fall` enabled.
For RIGHT we compared two changes, separately and together.

* Replace articulation notes 84, 86, 89, 94 with 89, 91, 92, 94.
  Leave the separate low note and all mixer limits alone.
* Map the high-frequency centroid from 2700-5700 Hz linearly to
  2368-6840, 2203-6441 and 2039-6042 Hz on RIGHT resonators 1-3,
  respectively, in physical units.

Across two initial /t/ sounds, the 5-10 kHz power share in the
20-50 ms window rose from 25% to 63% with both changes and 58% on
repeat. The source was 71%. Three fresh model listeners per condition
transcribed recordings of the synth alone without a word list. They matched
1, 2, 2, 1 and 3 of 36 word positions in the control, notes alone,
resonators alone, both and repeat. A separate source check matched 12
of 12. These are repeated words and model judgments on one instrument.
The change in spectrum did not establish intelligibility for a listener.

### Checking buffered CENTER timing

To test the handoff from consonant to vowel, use the tracking policy
unchanged in multi-channel mode with a 48 kHz file, `pitch_grid` and
`note_trace_ms`. Set `center_entry` to `control`, `aligned` or `early`.
All three buffer two reads (about 20 ms). Control keeps the original
order. Aligned sends a changed CENTER fine tuning two reads ahead of a
confirmed joint attack after silence. Early also moves the CENTER note
one read ahead of LEFT. Both require a matching worker send before the
note. An ineligible attack keeps its original order. Omit the option
for ordinary replay. Live microphone performance is unchanged.

Check `result.content.center_entry` for staged and checked attacks,
admitted starts and controls left buffered at stop. The note trace shows
the keys dispatched on that turn alongside the current input observation.
The input is two reads ahead of ordinary buffered output. A worker send
doesn't establish when the hardware responded. Compare the recorded
transitions and listen without seeing the expected words.

In a buffered replay, `center_entry.entries.deadline_advances` counts
attempts to protect a pending output after one missed read. The next
read can start up to 2 ms earlier if the relevant controller lanes are
clear. That changes the input window. It preserves the worker target,
minimum spacing, skip count and 30 ms expiry. A nonzero count does
not establish that a note arrived in time. Check the send log.

On a falling note, the PS-3300 filter can close over the vowel as the
resonators move up. The second policy maps the lowest measured vowel
resonance from 400-800 Hz to a cutoff of 650-1250 Hz. The app uses the
measured key response to choose a knob value. Check LEFT CC39 in the
send log and listen for the vowel opening up as pitch falls. The first
control update after a pitch change can still reflect the preceding key.
Compare words with different vowels in the same consonant context.
Check whether the opening consonant and final release remain distinct.
These are measurement policies. A better vowel spectrum alone did not
improve blind whole-word recognition in the initial comparison.

For Quick speech the voice must stay present for 15 ms. Its pitch must
fit within half a semitone over the last 10 ms, including the middle
reading. This lets a gentle glide start on time. Longer onset settings
use the whole control intervals in the requested wait. A repeated poll
can sustain a note already playing. It cannot start a new sung note.
Check `result.content.stopped` before comparing takes. If replay ran out
of time before reading the end of the file, discard that comparison.

## Decision from the physical instrument

**Use two opposing resonators on CENTER for the next controlled comparison.**
The first test moved just the second resonator. That changed the balance,
but it changed overall vowel energy too much. The second test held the
first resonator still and traded the other two against one another.
These are measurements of two sustained pitches on this instrument.
The test used no speech, so intelligibility remains an open question.

| CENTER control, key | Low → middle → high → middle → low, dB | Ratio span | 900-3000 Hz span | 100-900 Hz span |
| --- | --- | ---: | ---: | ---: |
| Single, 56 | −0.70, 1.64, 2.74, 1.60, −0.68 | 3.44 | 1.98 | 1.60 |
| Single, 72 | 0.81, 4.05, 4.54, 4.01, 0.98 | 3.73 | 2.14 | 1.62 |
| Linked, 56 | −8.85, −4.43, 1.63, −4.21, −8.60 | 10.47 | 0.62 | 0.88 |
| Linked, 72 | −7.37, −3.11, 2.34, −3.18, −7.41 | 9.76 | 0.74 | 0.52 |

The screen required a monotone change in both directions of at least
3 dB, at most 1.5 dB total middle change and at most 1 dB low-band
change. Only the linked settings cleared it. Repeat the calculation
with 150 ms windows beginning 135, 170 and 190 ms after each change,
265 ms for the first position. The decision holds at all three offsets.

### How to repeat it

- Use the signed window's guarded `run_policy` and `update_policy`.
  No other owner, playback or held keys. Read the current edit buffer,
  require the same multi-channel route throughout, Speaker saver on,
  Call private, a quiet live return and no concurrent player. Cancel on
  a mismatch. Never send an older patch to repair a hand edit.
- One CENTER key at a time, 56 then 72, velocity 44. These approximate
  the median source pitches on M03 and F07 at 8′. Use Quick's shared
  and panel 2 setup on CENTER alone, FINE zero, saw, cutoff 0.53,
  intensity 0.92. Start CENTER mixer at zero, ramp to 0.12 at 80-140 ms
  with a time rule. Observed mixer CC23 reached 15. No LEFT or RIGHT
  notes. Duration 3.8 seconds. Apply the setup once. Change just the
  resonator rule targets through the same job, with no further setup.
- Values below are **CC51, CC52, CC53**. Hold the first position
  through startup, then space commands by about 400 ms. Check the
  actual positions on each transition. Repeat the middle and low
  positions on the way back.

| Mode | Low | Middle | High |
| --- | --- | --- | --- |
| Single | 79, 72, 81 | 79, 80, 81 | 79, 86, 81 |
| Linked | 72, 74, 89 | 72, 77, 84 | 72, 82, 82 |

- For the linked settings, start with measured harmonic powers at
  79, 80, 81 for both keys. Project new powers using the ratio of
  squared complex gains in [panel_power](../crates/ps3300-core/src/voice_match.rs#L75).
  That fit came from LEFT. Use it only to shortlist controls.
  Search ordered CC triples from 69 through 89 with the fitted
  resonator frequencies and again at 95% of those frequencies.
  Maximize the worst ratio change across keys and fits, constraining
  predicted middle and low changes to 0.9 and 0.55 dB. Select the
  middle near the mean of both endpoint responses. After the aborted
  run below, constrain the first coordinate to 72 and separate any
  moving positions by at least two steps. Predicted linked span was
  8.09-8.34 dB. Use the physical results above for the decision.
- The first linked attempt requested 73 → 72 on CC51 and observed
  73. Cancelled the run, confirmed the note release and reread all
  controls. No audio from it counted. A plausible cause is the
  [one-step deadband](../crates/ps3300-core/src/policy.rs#L6592-L6601).
  The value 72/127 in f32 times 127 in f64 gives 72.0000035, less
  than a whole step from 73. A regression should reproduce this before
  changing general hysteresis. The successful mapping never needs
  a one-step move.
- Use `capture_last` on synth only with the send log. Four local
  captures are named `Center65-{56,72}-ikDq` and `Pair65-{56,72}-ikDq`.
  Direct microAUDIO 722 input 1, 192 kHz. Validate the note pair, CC
  sequence, no lost messages, no clipping, release and restored state.
  Anchor to the log's rewind end estimate. For each command start the
  window 120 ms later or 240 ms after note-on, whichever is later.
  End 50 ms before the next command or note-off, capped at 490 ms
  after this command. Sum one-sided Hann power normalized by window
  energy, without peak normalization. Use half-open frequency bands.
  The low band on key 56 is close to the lower boundary and the noise
  floor, so do not generalize the low-band limit across keys.
- On the linked passes, the measured ratio crossed 90% of the step
  after 13-31 ms relative to the CC52 host timestamps. Estimate with
  30 ms centered Hann windows every 2 ms starting 25 ms before
  each send. Require five successive crossings. For each plateau, take the ratio of powers
  from a single 150 ms integration starting 190 ms into each setting, 260 ms for the
  first. This includes analysis smoothing and clock uncertainty.
  It motivates a 40 ms initial dwell. It does not measure complete
  voice latency.
- All four completed runs had zero skipped reads and late ticks, one
  start and one confirmed release each. Every fresh read matched all
  112 mapped values. Call was private. No stored program changed.

## Why the first linked run was left out

**Exclude the first M03 control. No linked hardware score yet.**
On December 26, Build 66 played Quick through all three panels with Transform
visible. The 48 kHz saved source was speaker M03. Direct return was microAUDIO 722 input
1 at 192 kHz. The port accepted 117 starts and 117 corresponding
releases, matching the indexed decisions in panel order with no
truncation. The singer had 10 starts and 46 moves across two panels,
plus the five held RIGHT notes. There were no extra MIDI grid skips
during the run. All 112 current mapped values matched on fresh readback.
Call remained private on the same stream, with no underruns or guard trips.

The voice reader lost three places in 1,097 reads. The legacy late
counter was one. No place was lost in the catch-up after publication.

| Read | Wake delay µs | Work to write µs | Previous timer wait ms |
| --- | ---: | ---: | ---: |
| 480 | 6675 | 230 | 16.455 |
| 522 | 1485 | 4922 | 10.925 |
| 978 | 5019 | 56 | 14.881 |

The outside two wakes already exceeded half a 10 ms tick. The middle
one warrants a different check. The previous lead was not logged.
Reproduce a small late wake and sudden lead increase separately from
a delayed timer. A dropped reading does not imply a lost note.

In the 500 ms window beginning at 1350 ms, compare each timestamped
voiced reading with the nearest source frame centered at the end sample
minus half the live FFT length. Keep source middle power over −30 dB.
The 40 comparable readings gave median absolute error 0.41 dB and
correlation 0.99. This checks the source feature, not a speech benefit.

Before another start, the instrument had active keys and the window
had run other modes. The competing player kept control. Do not restore
this earlier buffer. Begin a new comparison from a fresh idle read.
The offline logger on the same M03 WAV then gave 1,000 identical-time
rows for each policy. Only CENTER's three resonators and the write
count differed. Quick proposed 3,389 writes and Linked 3,009. The
linked positions changed 52 times including entry, at least four
10 ms ticks apart. When CENTER volume was positive, the low, middle
and high triples occurred on 118, 166 and 358 rows respectively.
These are policy decisions on a regular grid, without a physical return.

## Replay method for linked CENTER

[Linked CENTER](../scripts/measure/probes/linked-center.json) runs on the
normal replay path. It stays out of Stage. The causal reader reuses the
current spectrum, splitting at 1500 Hz and excluding 3000 Hz. A frame
needs a pitch above the level gate and more than 0.001 of the current
wideband power in the two bands together. Each band has a floor of
one millionth of that frame's wideband power. The 40 ms hold and
directional thresholds are shared across the three rules. Weak or
unvoiced input gives no new position. The level rules still run.
The detailed read trace reports the raw ratio and last held position.

For a local run keep A1, B1, B2 and A2 in chronological order. Use one
isolated port log per replay, covering the run through the final release.
Use `capture_last` on the synth alone with the minimum 0.1 second rewind
and `send_log.last_s` covering elapsed time since the replay request.
The saved replay synth track supplies the audio for scoring. Keep the
short rewind only as the log's companion. Exclude any intervening player
activity. Run this from the repository root with the four reports and
logs in the paths shown or substitute the local filenames.

```sh
python3 -B \
  scripts/measure/speech_trial.py --linked "$recordings" \
  A1.json B1.json B2.json A2.json --wire \
  A1-wire_sends.json B1-wire_sends.json B2-wire_sends.json A2-wire_sends.json
```

The linked comparison requires all four isolated port logs. It checks
note times against the replay job using the wall clock at the end of
the log. The job start has whole-second resolution and the duration is
rounded to a tenth of a second. This excludes a different performance
outside the job window even if its notes match. Time alone does not
identify a take.

The port check matches the note order on each panel to the start
decisions and requires an owned release for every start. On linked
takes it groups CENTER CCs within 5 ms, starting with all three
values then both moving values. It requires measured triples. It also
checks each rule's decision count and last value against the port.
An entire missing pair used to leave every surviving group valid.
Counts and endpoints cannot identify every intermediate substitution.
This assumes the starting patch differs from each initial target.
A deduplicated initial send makes this check inconclusive. Port evidence
cannot establish the exact time of the analog response.

The screen uses fixed 40 ms alignment. A bright start requires three
consecutive finite high-band readings. Match each to a different reply
within 25 ms of alignment. Require the starts heard in both A trials
to survive in each B. Bright windows can include whistles and vowels.
Track pitch, both peak-match counts and rapid 1100-2500 Hz peak motion.
Zero matches in both controls give no positive evidence of preservation.
The [four-listener check](performance-research.md#four-listeners-first-exposures-only)
is a separate first-exposure test.

### Timing and exact steps

With Quick on fake ticks the held 60 moves to 62 on the third reading
of both 62, 58, 62 and 62, 62, 62. Returning to 60 in the middle
prevents that move. A jump of an octave still waits. This demonstrates
time away from the old key. It does not establish an erroneous note
in a particular performance. Pitch logic is unchanged.

The one-step failure reproduced in the runner. Targeting 73, 72, 73
sent only 73 before the change. The deadband now recognizes the exact
normalized f32 endpoint for one-step moves on unipolar controls.
The 72.001 near miss still holds. The linked map never relies on this
exception.

### A timing counterexample from the first control

For a fake check use the unmodified `Pace`, `tick` and `nearest_on_grid`
from [policy_tools.rs](../crates/ps3300-mcp/src/policy_tools.rs).
The local harness and output are `phase.rs` and `phase.out` beside
`A1.json`. Start at a due time D, with a previous slowest work time P.
Set the worker grid reference to D + P + 1 ms. For each recorded
incident call `worked` with beginning D + wake delay and end at
beginning + work. Call `step` with that grid and beginning. Call
`advance_past_work` at the end plus recorded bookkeeping time.

At read 522 a synthetic P of 1 ms drops one place, leaving 14.593 ms
until the next start. With P of 1.5 ms the same wake and work keep the
place, leaving 5.093 ms. Neither loses places in `advance_past_work`.
Forcing another read after 5 ms in the first case would leave 5.515 ms
to the worker tick for a 5.922 ms work budget. A subsequent 250 µs
read could also update the same CC before that worker tick. Do not
shorten the interval to improve the counter alone. The physical trace
does not contain P or prove that two CCs merged.

### Measuring port spacing around a missed read

Inspect an excluded take independently of the four-take comparison.
This command reads only the two JSON files and checks accepted sends,
note ownership, start decisions and releases before reporting intervals.

```sh
python3 -B \
  scripts/measure/speech_trial.py --timing-only A1.json \
  "$recordings/A1_sends.json"
```

When a replay records coverage, `--timing-only` also returns
`analysis_coverage`. Check `full`, `level` and `spectrum` separately.
Each gives the total `uncovered_samples` across the take and the
zero-based `first_uncovered_sample` when any are missing. At 48 kHz,
a read advancing 1,008 samples can miss 48 samples in a 960-sample
level window while the 1,024-sample spectrum still overlaps. The
missing samples may be silent. A count alone cannot locate every gap
or tell you which syllable was affected. Divide the first index by
`sample_rate` to locate the first gap in seconds.

When present, `pitch_grid.omitted` counts missing pitch observations,
not audio samples. A complete pitch grid can coincide with a level gap.
Older reports may lack individual features or the whole section.
An absent section leaves coverage unknown. Keep the normal listening
and scoring checks even when the diagnostic shows no gaps.

The original Build 66 report has no shared write clock. For read 522
the nearest matched note starts were reads 520 and 529. In that span
the port accepted LEFT fine tuning (CC34) at intervals of 10.034,
20.296 and 9.652 ms and CENTER at 10.121, 20.221 and 9.648 ms.
On each panel the longer interval began at value 60 and ended at 73.

The entire held-note interval gives a stronger check. The pitch
rule requested 418 fine changes per panel. The host port accepted
418 on LEFT and 418 on CENTER, with identical ordered values and
a maximum separation of 107 µs between corresponding sends. RIGHT
held notes through the phrase, so this interval excludes setup and
restoration. These counts give no evidence of a missing fine send
on one panel. They cannot tell us whether a missed *input read*
would have changed both values, or what the synth sounded like at
that instant. Read 978 had no later note start, so the tool gives
no interval for it.

The regression `quick_read_522_depends_on_worker_phase_and_forcing_a_read_can_erase_a_cc`
uses the real output scheduler with a fake worker clock. With P of
1 ms, staging a second CENTER CC51 change 250 µs after the next
scheduled read leaves values 21 and 49 at D + 12 and D + 22 ms.
Forcing a new read after 5 ms leaves only 49 at D + 12 ms. With
P of 1.5 ms the scheduler keeps both reads but only 49 reaches the
fake port at D + 12.5 ms. Counting skipped reads alone misses this.

Build 67 adds a `phase` object to each retained skip. It records
the previous and proposed work leads, first worker target relative
to the due time, next due time relative to the start, missed places
during publication and the end of the write on the send log clock.
The timing command shows accepted CC times within 20 ms either side
of that write and spacing within each channel and control. An empty
list cannot establish a missing CC. Check whether the rule changed
its value and whether the worker could have sent both values before
changing the pacing. Leave M03 excluded and start a fresh A B B A.

### Reading the port evidence around a skipped read

With a recorded worker target, `--timing-only` adds `port_grid` to
each retained detail. Use the two `nominal_10ms` windows to find
accepted messages by number, send-log time, kind and bytes. The first
window starts at the first worker target before the pacing advances.
The second starts one tick later. The timestamp is just before handoff.
The log cannot identify which read caused a send, the actual time of
each worker drain or what the synth sounded like.

The tool subtracts work from the write timestamp to get the actual
read start. It adds the reported next interval and proposed lead,
then subtracts 10 ms per skipped place. This also works when there
was no wait between reads. The recorded intervals truncate to whole
microseconds. Messages within 3 µs of an edge appear separately in
`near_boundary`. Check them even if `accepted` is empty. A clipped
window has `accepted: null`. A missing grid gives `port_grid: null`.
`omitted_events` counts skip events with no retained detail. Adjacent
events can share messages. Do not sum their counts.

For a late read, check `previous_work` before attributing the delay to
the timer. `overhang_us` tells you how far the preceding read ran past
this deadline. It includes `write_overhang_us`, the portion through the
policy write. Subtract the latter to see how much time after the write
overlapped this deadline. For example, 6,067 µs total and 5,900 µs through
the write leave about 167 µs after it. These intervals include time the
thread spent waiting to run. They cannot tell you when MIDI reached the
instrument. Older reports and the first read omit this evidence.

If the preceding read finished late, the wake delay starts at that finish.
Otherwise it starts at the deadline. A recorded timer wait and a positive
overhang for the same read contradict each other. Check the run and log
pair before interpreting the result. The timing tools reject inconsistent
intervals and conflicting copies of the last skip.

Use an isolated version 2 log with complete numbered messages and no
reported loss. The check rejects a change of worker grid phase or a
difference of 50 ms or more between the two wall-clock offsets. A
clock adjustment during a long session can prevent this comparison.
The windows themselves use only the monotonic send clock.

### A missed read in the replay tail

**Excluded M03 set.** Build 69 ran the saved 10 s
source in Transform, with the PS-3300 SOUND destination, speaker saver,
private Call and the microAUDIO 722 direct return on input 1 at 192 kHz.
All four logs passed the note, clock and delivery checks. The two
linked takes also passed the CENTER decision check.

| Take | Starts / releases | Linked positions | LEFT and CENTER CC34 sends each | Max separation | Missed reads |
| --- | ---: | ---: | ---: | ---: | ---: |
| Quick A1 | 119 / 119 | none | 428 | 25 µs | 0 |
| Linked B1 | 117 / 117 | 54 | 438 | 25 µs | 0 |
| Linked B2 | 113 / 113 | 60 | 439 | 15 µs | 0 |
| Quick A2 | 123 / 123 | none | 432 | 29 µs | 1 |

Each pair of fine streams had the same ordered values and matched its
decision counts. The sound came in with CENTER and RIGHT off. The log
shows both switches opening and returning to off. After every take a
fresh edit-buffer reply matched all 112 mapped 10-bit values and the
app's original CCs. There were no held notes or additional worker grid
skips. The Call stream stayed private and its mute counter matched the
callback count at the sampled checks.

Run `--timing-only` on `A2.json` and its send log.
Read 1013 woke 5,208 µs late and did 54 µs of work. The next place
before skipping was 4,797 µs from the start of that read, below
`Pace::step`'s 5,000 µs minimum. The step advanced once to 14,797 µs.
No further place passed during publication. The write was 10,103,632 µs
after the first note start. The nearest accepted note or CC messages
were 893,578 µs before and 876,388 µs after. Five RIGHT notes still
awaited release. The last accepted level on each of the three channels
was zero. These are host times and levels. The log gives no evidence
of a lost syllable or the reason the OS woke the reader late.

The timing report now shows this context beyond its local ±20 ms
window. Missing mixer history stays unknown. Later levels cannot fill
in earlier values. A report without the shared write time gets no
port context. The scoring command rejected this set. Keep the speech
map out of Stage. Before another hardware series, distinguish the
active source from the padded tail using the replay sample cursor at
the skipped read. Exercise the boundary with delayed input and a held
release. Retain the full-run skip and release checks.

### Separating source reads from the release tail

The new [replay window report](tools/voice-and-stage.md#did-the-gap-cross-the-end-of-a-recording)
pins the reader's actual input cursor before the policy writes. A
delayed feeder or a slow analysis can make the wall clock unsuitable
for this. Keep the earlier hardware set excluded. Its reports cannot
be retrofitted with these cursors.

In a debug run of `trace_one_replay_on_fake_midi` under build load, the
same 48 kHz M03 controller and Quick policy produced the following
observations.
The test used fake MIDI without an audio output or hardware.

| Read | Region | Last sample | Following sample | CC requests before / after |
| ---: | --- | ---: | ---: | ---: |
| 9 | Source | 4031 | 4847 | 10 / 2 |
| 208 | Source | 99983 | 100703 | 2 / 1 |
| 281 | Source | 135599 | 136319 | 6 / 3 |
| 1085 | Padded tail | 522431 | 522911 | 0 / 0 |

The file had 480000 samples and the reader used a 5760-sample window.
None of the eight observed reads requested notes. These timings cannot
predict hardware scheduling or show what a missed read would have done.
In the separate delayed-write regression a time rule kept moving in
the padded tail and key 48 was released on each of the three channels
of the fake port.
That case rules out treating every tail skip as harmless. Keep the
full-run rejection, the existing pacing and pitch rules, and the
eight-return limit.

The fake run used ordinary thread sleep. The four hardware reports
recorded 1099, 1099, 1100 and 1098 timer waits respectively with no
fallbacks. [The engine](../crates/ps3300-midi/src/engine.rs) enables
its macOS timer for a live hardware destination. The A2 wait before
read 1013 recorded 14.94525 ms inside the call with one event, no
timeout and no interruption. The trace measures elapsed time around
the call. It cannot distinguish late timer delivery from late scheduling
of the waiting thread. The fake run checks the cursor accounting only.

### How much of A2's late wake could come from preparing the wait?

Build 69 A2 read 1013 woke 5,208 µs late. The longest interval between
consecutive read starts in that run was logged as 14,995 µs. The counter
discards fractional microseconds. Every such interval was therefore
shorter than 14,996 µs. Subtracting the 14,945.25 µs between the stamps
around `kevent` leaves **less than 50.75 µs** for everything outside
those stamps, including the previous read's work. More than 5,157.25 µs
of lateness fell inside the measured interval.

Even crediting all that outside time to the skipped position leaves
less than 4,848.75 µs before its target (14,798 µs minus one 10,000 µs
step plus 50.75 µs). The minimum was 5,000 µs. Removing just the delay
before entering the call or after returning would still miss it.
This bound is specific to this read. For Build 66 A1 read 522 the
corresponding outside bound is 5,710.625 µs, too loose to decide.

The evidence cannot separate timer delivery from thread scheduling
or establish a lost audio sample. Keep the current pacing. For a
future eligible run, compare the return to an independent observation
on the same boot and keep the measured preparation time separate.

For a coincident return with `arm_delay_us`, [wake_probe.py](../scripts/measure/wake_probe.py)
keeps the observed overlap and adds `relative_wait`. It moves only the
app's nominal deadline by the measured preparation time and intersects
the remaining lateness with the same observer interval. Two synthetic
waits with identical entry, due and return times still coincide by
6,000 µs. With preparation of 6,000 or 0 µs the remaining overlaps are
0 and 6,000 µs respectively. These are estimates assuming a timer
starting at entry. Kernel arm time is unknown. A legacy report with
no arm delay gets no estimate.

For replay skips, the probe reports `replay_regions` in read order.
`idle_tail_bracket` is true only when both reads surrounding the skip
are wholly past the source and neither asks for any notes or controller
changes. One remaining source sample still counts as overlap. Keep
these skips in the total. The trace cannot tell us what an omitted read
would have requested or whether an analog release was audible.

If a run stops before the last pacing check, the completed-read maximum
can miss the wait that stopped it. Look for `policy_stopped` in the
comparison. It requires a late host wait stamp at the stop, one tick beyond
the completed reads. Its work and skipped-place counts are unknown.
Even a punctual last wake can follow a skipped place that aged a pending
control past its deadline. Check the previous read as well.

### Does an absolute deadline remove the long waits?

A two-minute local probe ran two independent kqueues in one process
while the workspace tests were running. Both used one-shot critical
timers at the same 12,000 deadlines, 10 ms apart. One used the remaining
nanoseconds, the other an absolute Mach deadline. They exchanged threads
halfway through. There was no MIDI or audio in the probe.

Twice, each thread deliberately paused between computing the interval
and entering the wait. Relative timers then finished more than 6.9 ms
late, absolute timers less than 24 µs late. That demonstrates the
specific delay an absolute deadline can remove.

Excluding those two places, both methods were at least 5 ms late
189 times each, 187 at the same positions. This includes grid places
already past on entry. Counting only positions where each thread
actually waited, 175 were late for each method. Of the 173 such late
positions they shared, 169 ended within 100 µs of one another.
Outside the deliberate pauses, the longest observed preparation
took under 9 µs.

Keep the existing timer. Changing the deadline representation alone
did not reduce these delays. These counts are observations under test
load. They cannot predict skips on the instrument or explain read 1013.

In a second minute, two processes used relative waits with deadlines
3 ms apart. They traded the earlier slot after 3,000 of 6,000 places.
The earlier slot was at least 5 ms late four times when both processes
entered the wait. All four pairs finished within 500 µs of each other,
three within 100 µs. At place 2725, the waits ended 20.526 and 17.534 ms
late, about 8 µs apart. The next pair of deadlines was already past.
See `kq-stagger.c`, `stagger-0.csv` and `stagger-1.csv` beside the first
probe. Long waits can coincide even without a shared process or an
identical deadline. The workload changed between probes, so their
counts cannot measure the benefit of staggering. Compare an independent
waiter with the app on the same timeline before attributing any particular
speech gap to a shared delay.

### Four fewer controls at the port

The excluded Build 66 M03 Quick report has 3,339 rule outputs.
Between the first start and last release the isolated log contains
3,335 accepted CCs. Each mixer level differs by one and LEFT CC52
has 224 decisions against 223 sends. Setup sent all three levels
to zero before the first note. The starting LEFT resonators were
67, 72 and 0. At about 50 ms after the first note only CC51 and
CC53 moved, to 68 and 76. At about 70 ms all three moved to
35, 38 and 42.

To test whether that requires losing a change, read the first 150 ms
of the saved M03 source offline. Use the live reader at 48 kHz with
its 5,760-sample window, zero padding, −54 dBFS gate and zero trim.
Step the end by one 48-sample feeder block. For the first F1
observation apply Quick's three scales and the measured resonator
curves. The ends matching the two outer values were 74, 75 and 77 ms.
All three predicted **72** for the middle dial.

In a separate runner and output scheduler check, use a regular 10 ms
clock with source ends at 5, 15, 25, 34, 44, 54, 64, one of the
three matching ends, 84 and 94 ms. Seed the scheduler with the
starting dials and the three setup zeros. All three runs reproduced
the four count differences and both LEFT changes. Changing only the
starting CC52 to 71 made the previously absent 72 go out in every
run. The three mixer count differences remained. No port was opened.

This reproduces the count pattern through duplicate suppression.
The trace begins too late to establish the actual first F1 sample.
The simulated mixer changes do not match every live value. Do not
infer four lost writes or clear the three missed input reads from
this test. For a future unexplained difference, retain the first
decision per control and the decisions either side of a skipped read
on the same clock as the port. Leave pitch and pacing unchanged.

### Can an independent process still run during the delay?

The [wake comparison](tools/voice-and-stage.md#compare-a-late-wake-with-another-process)
uses the same Mac uptime clock for the policy reader, the MIDI worker
and a separate process. In a controlled check, a small executable used
the workstation's macOS timer directly. Its parent suspended **only that
child** on waits 20, 40, 60 and 80 of 100. The app and the instrument
were outside the test.

| Wait | Late by, µs | Earlier probe returns during the delay |
| --- | ---: | ---: |
| 20 | 11,220 | 3 |
| 40 | 11,425 | 4 |
| 60 | 10,014 | 3 |
| 80 | 11,479 | 3 |

All four were distinguished from an unforced coincidence at wait 72.
The probe times the entire interval around a Python sleep. A delay in
entering sleep or resuming Python can contribute. This check establishes
that the tool can distinguish these process observations. It gives no
cause for Build 69 read 1013, which returns `no_wait_stamp`. Correlate
a future gap with a concurrently sampled probe before changing scheduling.
Keep the full-run rejection rule and the existing pacing.

In a second passive check, the workstation timer ran in a standalone
process for 12,000 waits on a 10 ms grid. The 3 ms observer completed
33,660 waits. Neither process opened MIDI or audio. There was no
forced delay, and the release build and workspace run had finished.
Of 73 timer wakes at least 1 ms late, 43 returned close to an
independently delayed wake, six had an observer return during the
delay, 23 were inconclusive and one lacked a stamp. The two longest
were 4,880 and 4,531 µs and both coincided. At 4,391 µs the observer
ran 2,298 µs before the timer returned. None reached 5 ms. This
distinguishes two patterns of host delay. It cannot identify a cause
for a missed read in the app.

### Connected, with no playback

Build 72 was connected to PS-3300 SOUND with no held
keys, no job and Call muted. A separate process timed 24,254 sleeps
during a 90 s passive check. Six status snapshots sampled the MIDI
worker's **latest** late wait. These are occasional snapshots, not a
census. Four were inconclusive, one lacked a clock stamp and one
coincided. On that wake, the app returned 2,258 µs after its deadline.
The independent process was 1,548 µs late and the two returned within
174 µs of one another. No skipped worker tick was reported in these
snapshots. There was no policy running, so there is no policy read
result. A common delay can happen while the instrument is idle. This
does not explain the earlier missed replay read.

The snapshots were compared with `wake_probe.py compare`. For a future
eligible performance, compare
the previous wait attached to an actual skipped read with an observer
on the same boot. No need for another idle timer comparison.

### A playback delay in the open app

Two read-only status checks of Build 72 on December 26 retained the same
`tick_lateness.last_playback_skip` even after a later idle skip.
The counter showed 14 missed grid places in playback for that
process. Seven were in this one event. There were zero places
missed before the wait, one timer event, no timeout, no interrupt
and no fallback. The playback flag covers a trajectory, a MIDI file
or a live policy. It cannot name the performance or count lost notes.

| App reading | Value |
| --- | ---: |
| Requested wait | 9.965083 ms |
| Whole wait | 82.456708 ms |
| Interval around `kevent` | 82.455791 ms |
| After wait return | 0 ms |
| Late tick | 72.491625 ms |
| Raw uptime entry, due, return in µs | 433950958118, 433950968083, 433951040573 |

Only **0.917 µs** of the wait fell outside the two stamps around
`kevent`. This rules out a long pause calculating the timeout
before the entry stamp for this incident. It cannot distinguish
preemption just inside the stamps, timer delivery or scheduling
the waiting thread. The field is called `kernel_ms`, but both
stamps come from the app, in
[`mac_timer.rs`](../crates/ps3300-midi/src/engine/mac_timer.rs).

The return maps to about 21:22:10.979 PST on this boot. There was
no matching app warning or audio overload in the selected local
logs and no concurrent observer trace for attribution. This is
a worker delay in a different run from the A2 missed voice read.
No notes or new recordings were requested to obtain the reading.

Build 79 reports `host_wait.arm_delay_us` for qualifying waits.
In two deterministic examples the same 6,000 µs lateness and identical
entry, deadline and return stamps hid different histories. The delay
between computing the relative timeout and stamping entry was 6,000 µs
in one and zero in the other. This uses existing clock reads. A zero
still permits preemption after the entry stamp. Clock alignment
uncertainty does not bound scheduling delay. The observer can be
paused on either side of Python's sleep. The worker waits as before.

### What RIGHT contributed in older Bright air takes

Use the original M03 source from the [earlier panel comparison](performance-research.md#quick-speech-on-the-instrument)
and the direct synth recordings of its five runs.
The 480,000 samples of each saved controller matched the source exactly,
followed by zeros. Each job completed with zero skipped reads, late
ticks or speaker warnings. All used the 10 ms onset, 185 ms release
and +6 dB sensitivity. Only the mixer switches and file names differed.
These are separate performances. Even with all panels on, note starts
ranged from 113 to 119. The old traces cover only part of each phrase.

Use `speech_return.burst_levels` on the **unscaled** direct return at
25, 40 and 55 ms, selecting windows on the source alone. At 40 ms the
median 3-7.9 kHz levels in dBFS were:

| Take | Panels | 65 bright windows | 288 quiet voiced windows |
| --- | --- | ---: | ---: |
| M2 | All | −60.90 | −78.89 |
| M3 | All | −58.65 | −77.86 |
| M5 | All | −60.68 | −78.20 |
| Mpair | LEFT and CENTER | −76.97 | −77.97 |
| Mleft2 | LEFT | −76.74 | −78.46 |

With RIGHT closed, bright windows lost 16.07-18.32 dB at 40 ms.
Across all three delays the loss was at least 7.87 dB and the change
in quiet voiced windows was under 1 dB. Those 65 overlapping bright
windows form eight runs. No quiet voiced window fell within 100 ms
after a bright run, so the test cannot rule out a short release tail.
Bright windows can include whistles and vowels. Do not call this a
word score or attribute all high frequencies to a particular panel.

Keep RIGHT's attacks on this setting. Simply reducing RIGHT is a poor
candidate for reducing the sustained high band. A single muted take
on Bright air cannot decide the question for Quick or linked CENTER.
No new development return was used. The linked set stays excluded.

### The short M03 burst at 8.430 s

Breaking that comparison into eight events exposes a miss. At 8.430
and 8.435 s the source has two consecutive bright frames, each 20 ms
long. Compare maximum 3-7.9 kHz frame power from each run's first
frame through 100 ms past its last frame start. Use the same source
duration for all files and exclude the variable recording tails.

| Source span | Source peak | M2 | M3 | M5 | Mpair |
| --- | ---: | ---: | ---: | ---: | ---: |
| 2.320-2.360 s | −48.4 | −58.2 | −54.6 | −57.5 | −74.5 |
| 8.430-8.455 s | −48.7 | −74.8 | −72.7 | −74.0 | −74.2 |
| 8.620-8.670 s | −47.8 | −56.5 | −55.7 | −55.8 | −74.3 |

Levels are dBFS. The short event's peak was within 1.5 dB of the
muted-RIGHT return on all three runs. The other seven events each
cleared the muted-RIGHT peak by over 11 dB in all three returns.
These comparisons include any nearby sound in the window. They do
not establish which syllable the player heard.

**Source-only counterexample.** Start the current `LiveVoice` and
`Runner` with M2's saved policy and then Quick. Use the saved 48 kHz
M03 controller, a left-padded analysis window, no previous voice
profile, and regular 10 ms reads. Vary the first end from 0 to 9 ms
in steps of one feeder block (48 samples). In the interval
[8.430, 8.485) s, the peak RIGHT mixer requests at those ten offsets
were **12, 13, 13, 13, 2, 2, 3, 2, 0, 0** with both recipes. No
timer skip was needed. Each of the other seven events had a peak
of at least 7 on every offset within its span plus 30 ms.

At 8.453 and 8.454 s the high-band readings differed by only 0.20 dB.
But `Runner::decided` gave overall level relative to the learned
reference, from which the references were −28 and −13 dBFS. This
moved the high band from −20.19 to −35.39 dB relative to the reference,
and RIGHT from 13 to 2. With reader trim fixed at +6 dB, the peaks
at offsets 3, 4 and 8 ms were 13, 13 and 11. This is a sensitivity
check only. The old reports ended at +6 dB trim. The current offline
runner ended at 0 dB and the old reports do not preserve trim and
port writes at the burst. The source calculation **cannot explain
the physical miss on its own**.

Next, isolate the room estimate from the sung level in a fake run.
Test holding just the last confirmed loud reference across a short
bright attack. Reject any increase during quiet speech or background
noise. Compare accepted RIGHT level writes before spending a take.
Do not increase gain or change the live map on this evidence.

### Why the offline reference jumped

The sung reference stayed at −28 dBFS and the room ceiling at −63 dBFS
on both reads. The difference was **how long ago a voice had been
confirmed**. Two unvoiced detections are still short of the three
needed to confirm a voice. At 200 ms the previous confirmation expires.
The room's upper level can then raise the reference.

| M03 end | Age | Voice still counted | Room top | Reference | RIGHT CC24 |
| --- | ---: | --- | ---: | ---: | ---: |
| 8.453 s | 190 ms | Yes | −34 dBFS | −28 dBFS | 13 |
| 8.454 s | 220 ms | No | −37 dBFS | −13 dBFS | 2 |

At 8.454 s the room top minus the lower end of the level map gives
−37 − (−24) = −13 dBFS. The band itself moved only 0.20 dB.
The 1 ms change in read phase also changed **which earlier frame**
last confirmed the voice. It did not make the clock skip 30 ms.

The regression `short_air_attack_separates_confirmed_voice_from_room_top`
feeds Quick the same two high-band levels and the same room history
at different ages. With a −37 dBFS room top, RIGHT went from 13 at
190 ms to 2 at 200 and 220 ms. Removing just that guard for the burst
in the test returned 13 at 220 ms. Preserve the guard in the app.
The original physical runs lack the corresponding per-read trace.

### Reject the extra RIGHT opening on noise

Test the last confirmed loud reference on **only** the 3-7.9 kHz
input to RIGHT. Keep overall level, the other bands, note decisions
and trim unchanged. For a candidate, require two consecutive
unvoiced readings without pitch, exactly two readings in the new
streak and an old confirmation 200 to under 240 ms ago. Require
unchanged trim, level over 6 dB above the room ceiling, high band
within 8 dB of overall level and a high-band rise of at least 12 dB
in 20 ms. This was an offline experiment with a fake output port.

Each source run used Quick, a 48 kHz M03 control and an ideal 100 Hz
clock. Drain the real output scheduler into the fake port once per
read. Compare the accepted mixer CCs and resulting edit buffer.
In the 55 ms window beginning at 8.430 s the RIGHT peaks were

| First read offset, ms | 0 | 1 | 2 | 3 | 4 | 5 | 6 | 7 | 8 | 9 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Quick | 12 | 13 | 13 | 13 | 2 | 2 | 3 | 2 | 0 | 0 |
| Held reference | 12 | 13 | 13 | 13 | 13 | 12 | 12 | 11 | 11 | 10 |

None of the 288 quiet voiced window centres changed on any offset.
All seven other bright peaks held, though individual readings at
2.584-2.591 s did change. The 0 ms offset also gained a second
nonzero read at 8.460 s. A larger peak cannot establish intelligibility.

1. Substitute 10 ms of band-limited noise at 8.438 s followed by
   silence. At offsets 4 through 9 ms the peaks went from
   6, 6, 7, 6, 3, 0 to **14 at all six offsets**. Reject the hold.
2. Requiring a new confirmed pitch in the next 40 ms rejected that
   pulse alone. Put the original vowel back at 8.458 s after a weaker
   pulse and this check admitted all six false increases. Reject it
   even for saved sources. A future pitch also costs latency live.
3. Require the high band relative to the summed lower two band
   powers to start at or below +6 dB and climb at least 3 dB in one
   tick. This separated the initial narrow pulse from the six
   affected M03 readings. Across 64 new noise seeds at three offsets,
   the preliminary screen still admitted 7 of 192 white and 8 of
   192 wider filtered noise readings. This count covers feature tests
   alone. Repeat seed 30313 with the full fake-port test, 8 ms of
   noise starting at 8.440 s and the vowel back at 8.458 s. Even with
   the pitch check, white noise raised RIGHT from 4, 5, 2 to
   14, 14, 13 at offsets 4, 6, 8 ms. Reject this combination too.

No audio left the process. No new development
return was used. The live policy, pitch and gains stay unchanged.

### RIGHT on the wire at 8.430 s

Build 69's saved port logs answer a narrower question. On **B2**, the
port accepted six RIGHT resonator changes during this event, but its
last mixer command was still zero. The next nonzero CC24 arrived about
8.538 s into the phrase. The source reader reported **zero skipped
reads** on B2. On the other three passes CC24 briefly reached 12 or
13 and returned to zero about 10 ms later.

| Existing take | RIGHT peak CC24 | Estimated send, ms | RIGHT CC51-53 writes | Mixed high-band peak, dBFS | Peak centre, ms |
| --- | ---: | ---: | ---: | ---: | ---: |
| A1 | 13 | 8452.29 | 4 | −65.41 | 8460 |
| B1 | 12 | 8451.22 | 9 | −65.24 | 8460 |
| B2 | 0 | No opening | 6 | −81.91 | 8545 |
| A2 | 12 | 8452.30 | 9 | −65.36 | 8460 |

The difference is over 16 dB in the **mixed direct return**. This
localizes the B2 miss to a window where the host never opened RIGHT.
The available records cannot say whether the reader, policy or CC
scheduler suppressed a request. They cannot isolate the acoustic
contribution of one panel. A2 missed a read later in the tail and
the entire set remains excluded from scoring. No change to CENTER
or claim about words follows from this comparison.

Recheck with trusted local files using the same Python environment
as `speech_trial.py`. The command produces diagnostics only.

```sh
python3 scripts/measure/right_events.py "$recordings" "$job_report" "$wire_sends"
```

The tool verifies the saved controller against its source, checks for
the direct companion, rejects a mismatched note sequence and requires
at least two matching numbered receipts on the log clock. It estimates
source zero using the median difference between read times and sample
positions at note starts. Those differences spanned 1.14-1.58 ms
within each run. The detail receipts are early in the phrase. There
is no exact per-read clock at 8.430 s.

Use the state entering the bright interval and accepted writes through
30 ms beyond its end. A missing prior level leaves the peak unknown.
Measure the 3-7.9 kHz peak through 100 ms after the last bright frame
start as above. All 28 other event windows reached CC24 of at least
7. The median time from the largest mixer command to the return peak
was 8.78 ms, with a range from −17.29 to +103.78 ms. These peaks can
belong to other panels or earlier parts of the sound. Do not use the
median to compensate device latency.

### Can the resonator messages distinguish the two explanations?

The same source frames drive the high-band centroid and the level of
RIGHT. Match **only** the first two groups of accepted RIGHT CC51-53
changes between 8.430 and 8.520 s against the ten offline Quick runs.
Group messages within 5 ms. Require identical CC numbers and values
in each group. Leave CC24 out of the match, then inspect its peak.

| Take | Matching offset | Offline peak CC24 | Port peak CC24 | Third group matches |
| --- | ---: | ---: | ---: | --- |
| A1 | 1 ms | 13 | 13 | No |
| B1 | 0 ms | 12 | 12 | No |
| B2 | 8 ms | 0 | 0 | Yes |
| A2 | 0 ms | 12 | 12 | Yes |

Each match was unique among those ten runs. B2 changed the resonators
to 117/116/114, 105/104/102 and 102/100/98. At offset 8 the first
two relevant reads, 8.448 and 8.458 s, came 220 and 230 ms after the
previous confirmed voice. With trim at zero the reference was −11 dBFS
on both. The high band was −50.58 and −51.00 dBFS. Both relative
values fell below the −39 dB foot of Quick's air rule. The runner
requested **no opening**. This fits B2 without assuming a dropped send.

Control for a second explanation by staging the same levels through
the output scheduler but withholding the drain in [8.450, 8.460) s.
At offset 0 the fake port peak fell from 12 to zero. Offset 1 went
from 13 to zero. Offset 8 stayed at zero. All ten phases ended closed
in both cases. A worker can erase a pulse in this controlled case,
but B2's resonator sequence matches a phase that needed no such delay.

This is a retrospective consistency check on one event. We had seen
the levels before choosing the comparison. The third changes on two
passes disagree and the trace does not establish a constant phase
or the input trim at the event. The direct recordings came from
Build 69. No new recording, word score or hardware result is implied.
Local files are `right.rs`, `right-0` through `right-9`, `lag-cc.txt`,
`fit.py`, `fit.txt` and the four event JSON files beside `complete.txt`.

### How often does that match work?

Use the other seven bright events across the same four takes as
controls. Start at the first bright frame, allow 65 ms after the last
frame for the resonator groups and 30 ms for CC24. Include the mixer
state going into the window. Repeat the ten offsets with each fixed
reader trim. The 28 comparisons reuse one phrase and four captures.

| Reader trim | Unique, exact peak | Unique, wrong peak | Multiple matches | No match |
| --- | ---: | ---: | ---: | ---: |
| 0 dB | 14 | 1 | 6 | 7 |
| +6 dB | 8 | 0 | 3 | 17 |

At zero trim, B1 at 2.560 s predicted 14 and the port accepted 13.
At +6 dB even the original 8.430 s event lost the matches on A1
and B2. B1 and A2 still matched at offset zero with peak 12.
The method can suggest a cause for a missed opening. It cannot
recover trim or read phase reliably enough to decide the cause.

### A single earlier read can change RIGHT five seconds later

The saved B2 trace gives 102 distinct source positions through read
852. All are at one of two offsets. At 48 kHz, convert a zero-based
sample index to the end of the read in ms with `(sample + 1) / 48`.
Subtract `10 * (read - 2)`. Of those positions, 38 had a remainder
of 7 ms and 64 had 8 ms. Even the early detailed window switched
between them six times in 49 adjacent pairs.

Run **Linked CENTER** offline on M03, using the 102 known positions.
Use 7 ms for gaps through read 818 and 8 ms after it, fixed zero
reader trim and a steady 10 ms policy clock. Start at read 2. These
choices fill unobserved gaps for a controlled experiment. They do
not reconstruct the original run. Keep the samples at the attack
identical. Change the end of just one earlier window by 1 ms and
let the entire policy run into a fake port.

At read 323, moving from 3.217 to 3.218 s lost the pitch estimate.
The room's upper estimate at 8.448 s moved from −38 to −37 dBFS.
Loudness stayed at −28 dBFS, the ceiling at −63 and the last
confirmed voice at 220 ms ago. RIGHT went from CC24 of 1 to 0.
That single step tests the decision boundary. It does not explain
the full difference between zero and 12 in the recordings.

To test the mechanism, exchange only the two runners' `RoomNoise`
states after the changed read. Do the same in a second experiment
six ticks later. Leave all other state with its original runner.
Each cell gives the two peak CC24 values in the original order.

| Earlier read | End, ms | No exchange | Exchange immediately | Exchange after 60 ms |
| ---: | ---: | ---: | ---: | ---: |
| 323 | 3217 → 3218 | 1 / 0 | 0 / 1 | 0 / 1 |
| 750 | 7487 → 7488 | 1 / 0 | 1 / 0 | 0 / 1 |
| 763 | 7617 → 7618 | 1 / 4 | 1 / 4 | 4 / 1 |
| 790 | 7887 → 7888 | 1 / 0 | 0 / 1 | 0 / 1 |
| 813 | 8117 → 8118 | 1 / 4 | 4 / 1 | 4 / 1 |

The five cases were selected for a changed room estimate with
unchanged note decisions. In every comparison the runners agreed
on every note event through read 852 and produced all three B2
resonator groups at 8448, 8468 and 8488 ms. The later exchange
reversed every level difference. This demonstrates sensitivity
to the room history in the offline policy even when the current
attack, notes and resonator changes agree. The actual B2 room
state is unknown. See `anchors.txt`, `anchored.rs`, `paired.rs`,
`paired_late.rs`, `paired.out`, `late.out` and their logs beside
`controls.txt`. Only the local experiment could exchange states.

An initial availability check used all 415 distinct logged positions
per take and read number through read 852, counting each pair once.
For a file cursor at `10 * (read - 1)` ms, 29 positions in B1 and
all 102 in B2 would have needed future samples. Moving the cursor
back 5 ms left 2-7 ms of available samples beyond the requested
position across the four takes. Moving it back 10 ms left 7-12 ms.
These are cursor distances, not measured end-to-end delays. The
first two reads and most later reads are absent from this check.

### A steady file clock can repeat the wrong attack

Can moving the saved file reader off the feeder's latest sample
preserve the missing RIGHT burst? Use the 415 observations above
to construct four feeder schedules for M03. Carry the last observed
offset through gaps and past the last observation, using the first
offset before observations begin. The first file position in the
simulation corresponds to read 2. Feed the actual file into the
in-memory audio input and run Linked CENTER for 1,000 decisions
through the fake port. Hold policy time at 10 ms intervals.

For step `k` starting at zero, the latest sample falls at
`10k + 7` to `10k + 12` ms. Test fixed windows ending at
`10k + 5` and `10k` ms. The latter starts with silence before
the file. Count LEFT starts over the run and take the maximum RIGHT
CC24 in the source interval [8430, 8485) ms. Columns follow the
four feeder schedules in A1, B1, B2, A2 order.

| Window end | Distance behind feeder | RIGHT peak | LEFT starts |
| --- | ---: | --- | --- |
| Latest | 0 ms | 13 / 0 / 0 / 13 | 58 / 56 / 56 / 57 |
| Half tick back | 2-7 ms | 2 / 2 / 2 / 2 | 56 / 56 / 56 / 56 |
| Full tick back | 7-12 ms | 12 / 12 / 12 / 12 | 54 / 54 / 54 / 54 |

These are simulated schedules. The real B1 peak was 12. The gaps
prevent reconstructing that performance. With the latest sample,
the RIGHT level differed from A1 on 219, 284 and 79 decisions
respectively. At either fixed position the four histories agreed
on every level, control and note with steady policy time. Varying
policy time separately using the logged read times kept all 1,000
RIGHT levels identical within each fixed position. Other controls
still varied, and the B2 note list changed on two ticks at each
position relative to steady time.

At 8455 ms the half-tick read measured −48.79 dBFS in the high
band and used a −13 dBFS reference, 230 ms after confirmed voice.
At 8450 ms the full-tick read measured −48.89 dBFS and used
−28 dBFS at 190 ms. The stronger RIGHT result also changed the
notes. For example, the half-tick run started LEFT keys 58 and
54 at 635 and 675 ms. The full-tick run started 55 at 660 ms.
The peak at the 2810 ms burst fell from 8 to 7.

**Decision.** Reject the half tick as a speech fix. Keep the full
tick as an experimental control. Either offset can give a repeatable
answer while changing the performance. The cursor is test-only.
The regression covers the opening, tail, varying prefill and feeder
lead, skipped positions and missing samples. The production reader
now rejects a short window even if the ring supplied a prefix.
There is no end-to-end latency measurement.

### Distinguishing a closed mixer from a missed dispatch

Build 73 adds an optional [second trace](tools/voice-and-stage.md#did-right-open-on-a-short-consonant)
to saved replay. One debug run through the job handler used M03,
Linked CENTER and fake MIDI. It kept 50 early reads and 50 from
8200 to 8700 ms. The trace included 16 Global CC24 sends with no
lost records. The 8444 and 8454 ms reads requested and applied 6
and 13. The port accepted those levels at 8,450,856 and 8,461,343
µs from policy start. At 8462 ms there was no new request. The
previous request was 13. File position and elapsed time use different
clocks. These observations do not determine what happened on B2.

The run also reported two late ticks and one skipped place at read
9. The wake was 1,030 µs late, work took 5,930 µs and the time
after writing was 5 µs. This debug run cannot establish release
performance. The diagnostic checks a second trap. When trim changes
for the next read, the room estimate must be expressed at the gain
used for the current decision. The failing fixture showed −61 dBFS
where the decision used −77 dBFS.

Reprocessing Build 69's four stored reports with their independent
send logs reproduced the four archived
reports from `right_events.py` including all 32 event rows. Those
older reports have no second trace.

### Four milliseconds of pitch evidence before a missing consonant

An offline experiment varied the first window end from 0 to 9 ms
in 1 ms steps on M03. Each run used Linked CENTER and a fake port
with a steady 10 ms clock. First, give the air rule the strongest
3-7.9 kHz measurement in each 10 ms interval. Use all ten 1 ms
window ends up to the current read, no future audio. Do this through
the first 9 s where all runs shared the same reader trim. Leave
voice detection and the other inputs alone.

All ten runs now saw the same −48.19 dBFS peak at the short burst.
The event at 2810 ms reached 8 on every offset. The one at 8430 ms
still failed on the last six. Extra measurements changed the RIGHT
send pattern on 245-261 of the 1,000 ticks per run. The other port
controls, notes, room top, reference and confirmation age matched
the corresponding baselines. Reject this change.

Next read every millisecond from 8100 to 8520 ms. The high-band
measurements agree within 0.01 dB with the corresponding staggered
runs. The pitch detector lost the vowel after 8234 ms. It briefly
accepted a pitch near MIDI 40 at **8260 through 8263 ms**. At 8264
through 8269 ms it still found that pitch below the gate. These
are analysis window ends. They do not measure the physical duration
of the pitch. Only the first four offsets sampled the accepted pitch.
The two empty reads before it were short enough to preserve the
voice streak. The confirming read then put the burst inside the
200 ms limit.

Test causality by changing one pitch input at the read ending
between 8260 and 8269 ms. Where present, remove it. Where absent,
supply the last observed pitch of 39.978. Keep all other inputs
at that read. These are peak RIGHT CC24 values at the short burst.

| First end, ms | 0 | 1 | 2 | 3 | 4 | 5 | 6 | 7 | 8 | 9 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Original | 12 | 13 | 13 | 13 | 2 | 2 | 3 | 2 | 0 | 0 |
| Strongest band in each interval | 12 | 13 | 13 | 13 | 3 | 3 | 4 | 3 | 1 | 0 |
| Change one pitch decision | 0 | 2 | 1 | 0 | 13 | 12 | 12 | 12 | 11 | 12 |

That one input switched the result all ten times. It also moved
the key release. For example, at offset 4, LEFT and CENTER released
key 53 at 8344 instead of 8314 ms. The intervention changes what
the player hears even before the consonant.

**Counterexample.** Use the actual pitch below the gate in place
of the fixed value on offsets 4, 6 and 8. On the original file,
the peaks went from 2, 3, 0 to 13, 12, 11. Repeat after substituting
the 8 ms white noise pulse from seed 30313 at 8440 ms and restoring
the original from 8458 ms. The peaks went from 4, 5, 2 to
**14, 14, 13**. The vowel tail is identical in the two inputs.
It cannot establish whether the next sound belongs to that voice.
Reject admitting a quieter pitch as a fix. This establishes a
causal mechanism offline. It cannot identify the unlogged B2 read.

The same directory holds `phase-*.txt`, `peak.rs`, `max-*.txt`,
`edges.rs`, `edges.txt`, `tail_pitch.rs`, `toggle-*.txt`, `quiet.rs`,
`clean-*.txt` and `white-*.txt`. No physical returns or listening
scores were collected. Pitch, pace, gain and live rules are unchanged.

### Which archived control changes preceded the weak 8.430 s burst?

Use the already accepted port changes to check the
[brief pitch decision](#four-milliseconds-of-pitch-evidence-before-a-missing-consonant).
The first question is whether the earlier RIGHT settings identify
the later control peak. Compare only the ordered changes to RIGHT
CC51-53 in the 200 ms before the burst. Withhold the later mixer
values. Check LEFT and CENTER FINE separately in the window from
8.255 to 8.275 s. Use the source origin estimated by
[right_events.py](../scripts/measure/right_events.py).

| M03 take | Matched offline offset, ms | Both FINE changes | RIGHT mixer peak, original / pitch toggle / wire | Archived mixed peak, dBFS |
| --- | ---: | --- | --- | ---: |
| 69 A1 | 1 | 2 | 13 / 2 / 13 | −65.41 |
| 69 B1 | 0 | 2 | 12 / 0 / 12 | −65.24 |
| 69 B2 | 8 | absent | 0 / 11 / 0 | −81.91 |
| 69 A2 | 1 | 2 | 13 / 2 / 12 | −65.36 |
| 66 A1 | 4 | absent | 2 / 13 / 2 | −66.27 |

The earlier RIGHT changes were identical in each pair of offline
traces. The FINE changes distinguished the two pitch decisions
in all ten pairs. The original decision matched this earlier
FINE evidence for each archived take. A2's later peak differs by
one step. In B2, CC24 closed at 8228.313 ms and next opened at
8538.323 ms. The 267 air decisions exceed the 266 matching accepted
writes by one. Under a single writer with no extra messages, losing
a complete open and return to zero would require two missing writes.
We cannot recover the first request or rule out a single replacement.

**Limits.** These are retrospective matches. In the other 28 Build 69
windows only six matched uniquely. All six gave the recorded mixer
peak. Eighteen had no match and four had empty histories. The FINE
check did not improve coverage. Moving the assumed B2 origin 2 ms
earlier includes a CC52 change at 8228.314 ms and loses the match.
Build 66 A1 also shows why a low mixer peak alone cannot stand in
for a measurement of RIGHT. The archived return mixes the panels.

**Decision.** Use FINE as a cross-check on archived pitch evidence.
Keep pitch admission, the gate, pacing and levels unchanged. There
is no new listening score, timing diagnosis or physical take.
The check opened no WAV file.

### Did LEFT and CENTER actually release early in B2?

Yes. The last accepted note-offs before 8.430 s were for key 53.
Build 79 checked all 32 windows from the four Build 69 port logs.
The table shows estimates on the source clock for the one weak
burst and its three counterparts. The three decimals preserve
port log resolution. Alignment to the source is less precise.

| Take | LEFT off, ms | CENTER off, ms | RIGHT peak CC24 | Mixed high-band peak, dBFS |
| --- | ---: | ---: | ---: | ---: |
| A1 | 8342.300 | 8342.312 | 13 | −65.41 |
| B1 | 8341.219 | 8341.227 | 12 | −65.24 |
| B2 | 8308.303 | 8308.308 | 0 | −81.91 |
| A2 | 8342.322 | 8342.356 | 12 | −65.36 |

The B2 release preceded the others by 33-34 ms despite zero
skipped reads. Across the 20 existing offline phase and pitch
traces, releases at 8305-8314 ms accompanied RIGHT peaks of 0-3.
At 8340-8349 ms the peaks were 11-13. The release is a useful
marker of an earlier divergence. It does not tell us which input
the live policy saw or whether moving a release will recover a
consonant. A2's later missed read is a separate problem.

**Check against the next burst.** The same key 53 releases were
still the last releases at 8.620 s. RIGHT now reached 12, 13, 13
and 13 respectively. The mixed peaks were −66.59, −66.70, −66.73
and −67.10 dBFS. A rule that simply opens RIGHT whenever those
keys let go early would change an already consistent burst.
In the older Build 66 A1, releases at 8315.606 and 8315.625 ms
also preceded peaks of 2 then 13. It had three skipped reads
and one late tick. Exclude it from scoring.

Recheck with the saved reports and their original port logs.
The tool compares times at microsecond precision and excludes a
release exactly on the boundary.

```sh
recordings="$HOME/Library/Application Support/ps3300/recordings"
reports="/path/to/reports"
for take in A1 B1 B2 A2
do
  python3 scripts/measure/right_events.py "$recordings" \
    "$reports/$take.json" "$recordings/${take}_sends.json" --releases
done
```

### Can the consonant itself separate speech from noise?

**Prediction.** Four ordered spectral readings should recover the
8.430 s M03 burst more reliably than their average while still
rejecting short noise pulses. Both failed on that burst.

Run `python3 scripts/measure/air_screen.py "$recordings"` with the
saved 48 kHz Reeds56 MT9L Panelist clips. Pick bright runs of at least
25 ms using the same whole-file screen as `right_events.py`. These
are proxies and can include vowels. Only the first 25 ms enters
the decision. Compare four 10 ms Hann windows 5 ms apart. Express
power in dB relative to the sum across all frames and bands, with
edges at 100, 900, 3000, 5000 and 7900 Hz. Fit a regularized linear
direction with equal weight for original and substituted examples.
Require a score above every training pulse. Freeze the cutoff.

Train on 64 events from F01-05 and M01-05. Evaluate on 64 events
from F06-09 and M06-11. For each event make eight white pulses and
eight phase scrambles with the same duration and RMS. The latter
also preserve every Fourier magnitude. Use seeds 74001 and 74002
respectively for training and validation. The stronger validation
uses seed 74003 and matches energy every 1 ms for white noise or
the full spectrum every 5 ms for phase scrambling.

| Accepted | Average | Ordered |
| --- | ---: | ---: |
| Original validation events | 8/64 | 10/64 |
| Speakers with an accepted event | 6/10 | 8/10 |
| White or phase control over 25 ms | 0/512 each | 0/512 each |
| White with local level match | 0/512 | 0/512 |
| Phase with local spectrum match | 8/512 | 34/512 |
| Original accepted with all eight local phase controls rejected | 6/64 | 4/64 |

The target M03 event was in training. Neither detector kept it even
there. The extra two hits disappear under the harder comparison.
Phase controls can retain audible speech cues. These counts cannot
predict false openings in a room. Reject this detector before any
test on the live gate. No release, gain, pitch or pace changes.

### Can phase coupling rescue the missed burst?

Run `python3 scripts/measure/air_screen.py "$recordings" --coupling`.
Keep the split, seeds and decision rule above. In five contiguous
5 ms Hann windows, multiply each low bin (200-2000 Hz) by a high
bin (3000 to below 7900 Hz) and the conjugate of their sum bin.
Sum over time before taking the magnitude, normalize by the two
norms and average across 250 pairs. The local phase controls keep
each rectangular frame's Fourier magnitudes before Hann weighting.

| Accepted | Ordered | Coupling | Both features |
| --- | ---: | ---: | ---: |
| Original validation events | 10/64 | 28/64 | 33/64 |
| White over 25 ms | 0/512 | 0/512 | 0/512 |
| Phase over 25 ms | 0/512 | 0/512 | 4/512 |
| White with local level match | 0/512 | 320/512 | 52/512 |
| Phase with local spectrum match | 34/512 | 269/512 | 206/512 |
| Original accepted with all eight local phase controls rejected | 4/64 | 3/64 | 4/64 |

Coupling recovered M03 at 8.430 s in **training**. It bought no
additional clean wins on held-out speakers under the last criterion.
Reject both variants. Keep them out of the live policy. This was a
source classification experiment with no new instrument takes or
word scores.

### Where the sound loses contrast with RIGHT already open

A separate diagnostic uses the **existing**, excluded Build 69
captures. Run this in the same Python environment as the wire check.

```sh
for take in A1 B1 B2 A2
do
  python3 scripts/measure/right_events.py "$recordings" \
    "$reports/$take.json" "$recordings/${take}_sends.json" --balance
done
```

Measure 5-7.9 kHz relative to 3-5 kHz in the unscaled direct mix.
Sum powers before taking the dB ratio. Use the source event's full
20 ms Hann frames at 5 ms steps, sampled at 24 kHz. Repeat at fixed
return delays of 25, 40 and 55 ms. The 5 kHz bin counts once in the
upper band. Silence gives no ratio. A quiet nonzero return can still
be dominated by noise. Exclude the 8.430 s event here because B2
never opened RIGHT there.

| M03 start, ms | Source, dB | Mixed range across four takes and three delays, dB | Peak CC24 range |
| ---: | ---: | ---: | ---: |
| 2320 | −1.55 | −8.41 to +3.52 | 11-13 |
| 2560 | +3.12 | −8.01 to −3.10 | 13-14 |
| 2810 | −3.18 | −2.85 to −1.02 | 7-8 |
| 3675 | +3.74 | +3.07 to +3.67 | 14 |
| 3840 | +7.73 | −2.13 to +4.21 | 12 |
| 7955 | +17.90 | +2.00 to +3.33 | 14 |
| 8620 | +9.66 | +2.37 to +4.10 | 12-13 |

The 3675 and 7955 ms events both reached RIGHT level 14 every
time. Their source balances differ by **14.16 dB**. Subtracting
the first event from the second within each take and delay gave
**−1.55 to +0.26 dB**. The pair was selected after inspection.
Extending the bands to 2-10 kHz at the same split still gave
+13.31 dB in the source and −0.43 to +1.47 dB in the mix. Using
only the middle 20 ms frame of each event, with its centre rounded
down to 5 ms, reduced the source difference to +5.19 dB and gave
−2.69 to +0.39 dB in the original return bands.

On the estimated port clock, track the last accepted mixer and
resonator writes from each start through 55 ms after its end. LEFT
and CENTER mixer levels were both zero while RIGHT was at 14 in
those two windows. Both had nonzero values earlier. For the 7955 ms
event, RIGHT CC51, 52 and 53 ranged over 121-125, 120-124 and
118-122 respectively while at level 14. None hit 127. This cannot
rule out tails, bleed, different actuator responses or alignment error.
The levels and resonator messages alone cannot establish how one
panel sounded. A constant gain on the entire mix would leave the
ratio unchanged.

The available RIGHT-only M03 job used the same five held keys with Bright air's different mapping
and reported one skipped read. Exclude it as a Quick control.
No new audio, rating or development return. Five of eight returns
are used.

### What Quick can send to the third RIGHT resonator

**One centroid loses distinctions before MIDI.** On M03, compare
each opening with 3675 ms. The first column of differences is
5-7.9 kHz relative to 3-5 kHz over the source burst. The second
uses Quick's 2-10 kHz centroid at peak RIGHT volume. The final
column comes from the four archived Build 69 port logs.

| Start | Source difference | Centroid difference | Accepted CC51, CC52, CC53 differences |
| --- | ---: | ---: | --- |
| 7955 ms | +14.16 dB | +369 Hz | +0.5, +1.5, +0.75 |
| 8620 ms | +5.92 dB | −359 Hz | −2, −2, −2 |

Use the source interval plus 30 ms. Take the median of each
quantity at peak CC24, then the median across takes or starting
offsets. Sample held port state every millisecond. For the
offline reader use 10 ms steps at offsets 0 through 9 ms. Omit
missing centroid values from the input and instantaneous curve
estimates. Retain the held commands. All 10,000 M03 reader
positions and CC24 values matched the earlier trace. Quick scales
the same centroid by 1.29, 1.20 and 1.11. Using the existing
LEFT-derived curves, runner, scheduler and fake port, the seven
opening medians matched accepted triplets within one MIDI step.
This does not establish the input to any individual B2 read.

**The return has another constraint.** RIGHT held 84, 86, 89,
91 and 94 at 2′ with coarse +6. Nominal fundamentals are near
2960, 3322, 3951, 4435 and 5274 Hz. At 3675, 7955 and 8620 ms
the strongest upper-band bins were 7250, 7350 and 6700 Hz in
the source and 5325, 5500 and 5325 Hz in the median mixed return.
Use 20 ms Hann windows, 5 ms hops and fixed 25, 40 and 55 ms
lags. At 7955 the return bin ranged from 5300 to 7850 Hz.
Pitch modulation is active. The mix cannot assign energy to RIGHT
or demonstrate the effect of moving one resonator.

**Offline experiment.** Change only the input and map for RIGHT
CC53. Use the two bands above from the same voice frame, with a
valid centroid and both levels above −100 dB. Interpolate in
knob space between the two inverse curve values below. Keep the
3 ms smoothing, two-step hysteresis and 50 Hz limit. Use a separate
analysis slot. Discard the preliminary run that reused a vowel
field cleared without pitch. Check notes, mixer and all other
controls against Quick on every tick and verify fake port CC53.
The two experiments shared identical baseline data for 98,600
reads including M03. Neither map ships.

For 7955 minus 3675 ms on M03 the median CC53 gap grew from
+1 to +7.5 steps with the narrower range and +7 with the wider
range. Both cleared two steps at all ten offsets, up from two
offsets. For 8620 minus 3675 the counts were 0, 8 and 7.

Challenge on Reeds56 speakers F06, F08, F09 and M06-M11.
Exclude the last 100 ms. Keep bursts at least 25 ms long with
peak RIGHT at least 7 at every offset. Of 56 openings, 93
within-speaker pairs differ by at least 5 dB. Count a distinction
when the median held CC53 at peak volume differs by more than two
steps in the direction of the source balance.

| Map | Pairs distinguished at all offsets | Reversed at any offset | CC53 sends per offset across nine files |
| --- | ---: | ---: | ---: |
| Quick | 50 | 17 | 1754-1821 |
| −6 to +18 dB, 4300-7300 Hz | 59 | 1 | 992-1067 |
| −24 to +18 dB, 3000-7300 Hz | 68 | 3 | 1626-1666 |

The narrow map loses low-end detail on M11. The wide one adds
traffic in 37 of 90 speaker and offset combinations and reverses
two F09 pairs involving 3920 ms and one M10 pair. The pairs and
starting offsets overlap. The metric rewards the feature used to
drive CC53. It measures control encoding only. No new audio, word
gain, live policy or change to the five of eight return count.

#### Replaying the narrow RIGHT map

The narrow map is now available for a separate comparison through
`replay_voice`. Quick, Stage and the linked CENTER experiment keep
their original rules. The new input `voice_hf_balance_db` follows the
power in 5000 to <7900 Hz relative to 3000 to <5000 Hz in the same
FFT as the centroid. It works on an unpitched “s”. A closed gate,
insufficient bandwidth, or either band reaching the −100 dBFS floor
gives no reading. Inspect `hf_balance_db` in the detailed replay trace.

To print a candidate policy from the repository root, run

```sh
jq '(.rules[] | select(.id == "p3_hiss_3")) |=
  (.input = "voice_hf_balance_db" |
   .map = {kind:"linear",from:[-6,18],to:[0.83377860,0.93945879]})' \
  scripts/measure/probes/quick-speech.json
```

The endpoints come from the inverse curve for RESO 3 at 4300 and
7300 Hz. The direction test above favoured this map over the wider
one for fewer reversals and fewer writes. Only RIGHT CC53 should
change. Keep the five keys, mixer, smoothing and rate cap fixed.
The first test below checks the reader and policy at four sample
rates without opening any devices. The second needs a folder of tables
that is not in the repository: centroid, band levels and the controls
sent before.

```sh
cargo test --locked -p ps3300-mcp --lib right_balance
PS3300_MIXER75="/path/to/tables" \
  cargo test --locked -p ps3300-mcp --lib match_archived_right_balance -- --ignored --nocapture
```

The policy reproduced the held CC53 values and write counts in
both archived conditions at all 98,600 positions across ten speakers
and ten starting offsets. Use `independent*.tsv` for M03. The earlier
`balance*.tsv` lost unpitched readings. Proposed CC53 writes fell from
19,973 to 11,593 (42%). These tables test control decisions only.
Before changing a default, measure the direct instrument return at
3675, 7955 and 8620 ms, check the port log for other changes, and
require better first-listen word recognition on fresh material.
This check used no new hardware returns.

For a fresh trial use M03, the same direct microAUDIO 722 input and
sensitivity, and four isolated takes in Quick, narrow, narrow, Quick
order. Keep the policy names unchanged. Set `note_trace_ms` to 1350
and save the controller, synth and port log for each replay.

```sh
python3 -B scripts/measure/right_balance_trial.py \
  "$recordings" A1.json B1.json B2.json A2.json --wire \
  A1-wire_sends.json B1-wire_sends.json B2-wire_sends.json A2-wire_sends.json
```

The screen requires the same reported input channel and trim, healthy audio,
complete reader coverage, verified RIGHT notes and CC53 restoration.
CC53 must differ on the same millisecond with both RIGHT levels at
least 7. Other key or CC differences within a pair, including held
state at entry and send shifts over 5 ms, exclude it. Check the cable
separately. Both bands must exceed −90 dBFS and four times
their own power at 10.5-10.9 s. These are screening thresholds.
At each 25, 40 and 55 ms delay, subtract the 3675-3810 ms balance
from 7955-8020 and 8620-8670 ms in that order. Positive
`error_reduction_db` means the direct mix moved closer to the source
contrast at that same delay. A rejected pair gives no comparison.
Word recognition still requires a separate listening test.

**Can the saved audio identify the effect of CC53?** No. On
the same 1 ms grid across those seven openings, require identical
CC22-24 and CC51-52 with RIGHT above zero at the same source
time. Even before matching notes and preceding state, the largest
CC53 gap within A was one step and within B was zero. Across all
six take pairs with RIGHT at least 7, only B1 versus A2 cleared
two steps. From 2833 to just before 2843 ms CC53 was 109 versus
106. At 2825 ms the mixers already differed, 4/7/6 versus 6/8/6.
That ten-millisecond overlap mixes conditions and includes an
excluded take. It cannot isolate the response. See `matched.py`
and `matched.log` in the same temporary directory.

### Does this instrument have energy near 7.3 kHz?

**Yes, in older RIGHT settings.** The available tests do not
isolate the effect of one control. The older twelve-key settings
put much more of their high energy near 7.3 kHz relative to
5.3 kHz than the later five-key example did. Check the carrier
before spending another physical return on a new CC53 map.

**Measurement.** Use the unscaled mono signal at 24 kHz. Select
bright events on the source alone with `speech_return.high_band`,
omitting the final 100 ms. Include the final 20 ms frame in each
run. The new diagnostic reports the power in two bands, each
extending 200 Hz either side of its centre, including both ends.
Use a 20 ms Hann window every 5 ms, sum mean square over the bins,
average over frames, then convert to dBFS with a −120 dBFS floor.
Use fixed lags. A low reading needs a separate noise check.

```sh
for lag in 25 40 55
do
  python3 scripts/measure/speech_return.py --carrier-bands --delay-ms "$lag" \
    "$recordings/speaker-M03.wav" \
    "$recordings/right-only_synth.wav"
done
```

The archived Build 60 `Mright.json` request has the same RIGHT
setup and five held keys as Quick. It uses Bright air's different
resonator mapping. The saved controller matched all 480,000 samples
and ended in zeros. The report says LEFT and CENTER were switched
off and identifies a live microAUDIO 722 synth input. It also
reports one skipped read at read 9. **Exclude this take from any
decision on Quick or intelligibility.** There is no matching
full wire log for this example.

| Source start | Source 5300 / 7300, dBFS | Return at 40 ms, dBFS | Return 7300 minus 5300 at 25-55 ms, dB |
| --- | --- | --- | --- |
| 3675 ms | −58.39 / −54.11 | −61.63 / −78.97 | −18.6 to −17.3 |
| 7955 ms | −64.50 / −51.75 | −67.29 / −77.66 | −11.0 to −10.1 |
| 8620 ms | −65.51 / −56.50 | −62.27 / −85.41 | −24.9 to −19.3 |

These three 7.3 kHz returns were at least 14.6 dB above the
mean power of the last 100 return frames at all three delays.
Other bursts approach that tail, including 8430 ms. Retaining
48 kHz changed individual band levels by less than 0.03 dB.
The direction of the three deficits persisted at ±100 and ±350 Hz.

**Independent hardware evidence.** Revisit the four
[December 17 RIGHT probes](../reference/measured-response.md#sing-mode-an-s-borrows-right-2026-12-17).
Use the same bands, keeping frames within 4 dB of each take's
maximum full-band power. These are sustained sounds. There is
no speech timing claim.

| Saved probe | 7300 minus 5300, dB | At original 44.1 kHz, dB |
| --- | ---: | ---: |
| `breath_probe_voice_s.wav` | −0.45 | −0.44 |
| `breath_probe_pwm8_s.wav` | −0.94 | −0.93 |
| `breath_probe_saw8_s.wav` | −1.09 | −1.09 |
| `breath_probe_pwm8_sh.wav` | −5.34 | −5.34 |

The older `hiss_voice_a_20261217` and `sing_hiss_a_20261217`
controller recordings also matched through the seven long hiss
events. Align ends first, removing 11981 and 11952 leading
return samples respectively at 24 kHz. With delays of 25, 40,
55 and 75 ms, the VOICE ratios ranged from −0.93 to +0.64 dB
and SING from −2.73 to −1.58 dB. Removing 250 ms from both ends
of each event gave −1.01 to +0.85 and −2.32 to −1.05 dB.
These are combined returns and repeated synthetic consonants.
The different source and duration prevent a direct comparison
with short M03 bursts. The clocks drift.

**Where measurement ends.** Of 144 archived send logs, 12 had
RIGHT note starts and no other channel's note starts. None
showed a CC53 write with the five Quick notes held. The two
RIGHT key surveys stepped CC53 through 58, 76 and 94 under
CC50 at 108 on MIDI 72 near 132 Hz. The highest third-band
landmarks were 2639.9 and 2639.6 Hz. The other two knobs were
parked at 127. The earlier single-band sweep extending to the
top used LEFT at about 32.7 Hz. It cannot tell us how RIGHT
responds at Quick's register.

**Can we compare the same short consonants?** Of 238 saved
`*_mic.wav` tracks, 212 were mono at 48 kHz with at least ten
seconds of data. The first 480,000 samples of 27 matched M03 to
within 0.000001. Of those, 25 had a matching completed replay
report in the local search. All 106 distinct replay reports found
with live microAUDIO 722 returns and a submitted policy specified
the same five RIGHT keys. The two remaining M03 matches, Build 56
A and W, lack those reports here. No verified twelve-key comparison.

### Could a single held key fill the gap?

**Source evidence only.** [VOICE](../crates/ps3300-core/src/policy.rs#L7621-L7650)
uses twelve keys at 4′ with pink pitch modulation 0.25 and resonator
intensity 1. [Quick](../scripts/measure/probes/quick-speech.json)
uses five at 2′, coarse +6, modulation 0.07 and intensity 0.74.
Both use sawtooth. Changing the register and modulation together
previously [reduced overlap with CENTER](performance-research.md#what-made-the-whistle).
Leave both alone for this calculation. Changing only the middle
key from 89 to 88 moves its nominal fundamental from 3951 to
3729 Hz and its second harmonic from 7902 to 7459 Hz.

For each of the eight bright M03 bursts above, use `burst_power`
on the source at zero delay. Count the share of power within
200 Hz of any nominal fundamental or second harmonic. Use each
50 Hz bin once. In 5 to <7.9 kHz the median paired increase was
16.7 percentage points. But this upper edge cuts off part of the
original window. Even flat noise would gain 8.6 points.

**Equal bandwidth check.** Extend to 5 to <8.5 kHz so both
placements cover 32 of 70 bins. The share increased on all eight
bursts, median 13.6 points, range 1.9 to 22.3. At widths of ±100
and ±350 Hz the median increases were 6.9 and 14.7 points. There
is a cost below 5 kHz. At ±200 Hz the share in 3 to <5 kHz fell
on five bursts, median change −0.3 points across all eight.
Shift all nominal frequencies together by −5% and the upper
advantage drops to −0.5 points. At +5% it drops to +0.2. These
are sensitivity checks. We have no measurement of the actual
spread in this setting.

**Check against real returns.** Measure the power near 7459 Hz
minus the power near 7902 Hz, ±200 Hz around each, using the same
three source events and fixed delays. The sign reverses. The
speech favours the lower band. The hardware recordings favour
the higher band even in the three-panel mix.

| Source start | Source, dB | Build 60 RIGHT, dB | Build 69 A1, B1 and B2 mixed, dB |
| --- | ---: | ---: | ---: |
| 3675 ms | +2.4 | −6.8 to −6.1 | −9.4 to −4.6 |
| 7955 ms | +7.2 | −3.2 to −2.8 | −7.7 to −4.8 |
| 8620 ms | +6.1 | −6.8 to −4.8 | −8.1 to −2.3 |

The sign also held at ±100 and ±350 Hz. The wider bands overlap.
These are repeated observations of one phrase. The Build 60
diagnostic has a missed read. The Build 69 set remains excluded
and A2 with a skipped read is omitted from the table. Nothing
here assigns a mixed peak to one panel or control.

**Does the upper band track a lower one?** On Build 60 RIGHT,
filter the entire return at 24 kHz with forward and reverse
sixth-order Butterworth bandpasses. Form analytic signals with
a Hilbert transform. Compare the squared lower signal (3951 Hz
±150) with the upper one (7902 Hz ±300) by the magnitude of their
complex inner product divided by both norms. Across the three
events and delays the scores were 0.61-0.88. Circularly moving the
upper signal by each whole millisecond from 4 ms to the event
duration minus 4 ms gave 95th percentiles of 0.18-0.32. The
unplayed 88 frequencies also gave scores of 0.50-0.89. The two
pairs of filters overlap. Even at ±100 and ±200 Hz around 88
the scores were 0.39-0.88. Harmonic motion extends into the
neighbouring bands. A strong score cannot identify a held key.

**How much would have to move?** Assume a fraction `f` of the
higher band's power leaves it and reappears in the lower one.
With linear lower-to-higher ratios `r` in the recording and `t`
in the source, solving `(r + f) / (1 − f) = t` gives
`f = (t − r) / (1 + t)`. This simple calculation ignores the
instrument's response and the phase of the added signal.

For the three Build 69 returns, matching the upper pair would take
51-59%, 79-81% and 69-77% in time order. At the fundamentals
(3729 and 3951 Hz, ±100 Hz) the respective fractions are 17-24%,
58-60% and 58-62%. Moving half the power in both pairs would
reduce the upper ratio error by at least 5.7 dB but could worsen
the first event's lower ratio error by 1.2 dB. A common shift
cannot match both. We have no measurement of the fraction a
real tuning change could move.

**What to try next.** The single-key idea has only been worked out
offline. Look for a way to favour the second harmonic without moving
the fundamental as much. Check overlap with CENTER, ownership, level
and release before trying it on the synth.

## One candidate, one decision

1. **Measure the source on the existing analysis pass.** Add an optional
   `voice_vowel_balance_db` to [LiveVoice::read_spectrum](../crates/ps3300-audio/src/voice.rs#L1689-L1708).
   Use 10 log10 of upper over lower power from the existing FFT.
   Give 1500 Hz to the upper band only. The current `Spectrum::band`
   includes both edges. Reject invalid, unvoiced, gated and weak
   frames. Compare causal estimates with the offline measure at the
   actual timestamps. The two windows differ. Never use the future
   peak of a live phrase for the gate.
2. **Change just the CENTER mapping.** Carry the feature through
   `voice_inputs` and `voice_paths` in [policy_tools.rs](../crates/ps3300-mcp/src/policy_tools.rs),
   `PolicyInput` and `PolicyInputs` in [policy.rs](../crates/ps3300-core/src/policy.rs)
   and clear it when keys lead in [Lead::inputs](../crates/ps3300-core/src/key_voice.rs#L655).
   First try a shared three-position decision using −9 and −1 dB
   thresholds, 1.5 dB return hysteresis and a 40 ms minimum dwell.
   Use exactly the measured triples. Hold through absent readings,
   let existing mixer gates close and reset on run end. Keep Quick's
   pitch, ducks, caps, waveform and other panels unchanged. Use the
   same MIDI worker, never a second writer or a per-tick dump.
   Test bins, level invariance, silence, NaN, gate reentry, rapid
   reversals, sample-rate changes, takeover, PANIC, route loss and
   exact restoration. Confirm the wire, including the second and
   third CC in the same decision. An intermediate unmeasured triple
   must not be mistaken for the intended one.
3. **Try to disprove the benefit cheaply.** In [speech_trial.py](../scripts/measure/speech_trial.py)
   retain the one-leaf check for the old tests. Add a distinct
   comparison requiring the exact baseline and one reviewed replacement
   of just `r2_1`, `r2_2` and `r2_3`. Reject any other change, duplicate
   capture, missing panel, skipped read or incomplete restore.
   Compare Quick and the new mapping in A B B A order on M03 first,
   then F07 only if it passes. Stop at eight development returns.
   Require both B repeats to close the aligned and own contrast
   deficits by at least 3 dB versus the best A, without losing
   correlation below both controls, pitch matches or consonant
   onsets. Check whether parking the resonators loses upper-peak
   motion. Preserve the original Quick policy and all three panels
   in view. Keep the experiment out of Stage until listening.
4. **Decide on words.** Freeze the candidate before opening eight
   unfamiliar, distinct phrases. Capture both settings on each once.
   Use [word_check.py](../scripts/measure/word_check.py) with private
   human-verified reference text. Before exposure, reject repeated
   text, match playback loudness with fixed gains and a common peak
   ceiling, and prepare complementary assignments for two pairs of
   listeners. Each hears four A and four B first, without prompts
   or labels. Count first exposures only. Blank costs all words.
   Keep repeat and interrupted results separate. New words from
   previously heard speakers test phrase generalization only.
   Proposed threshold is at least 15 percentage points lower pooled
   word error, improvement in both pairs and a one-sided exact
   randomization probability at most 0.05 over balanced assignments.
   One person's pilot does not establish this. Stop on an inconclusive
   result. Report absolute word accuracy too, since a relative winner
   may still be unsuitable for a conversation.
5. **If the mapping fails**, isolate leakage on M03 with unchanged
   Quick and only the RIGHT mixer switch off in B. Compare absolute
   3-7.9 kHz power in bright and quiet voiced source windows. Keep
   muted-panel diagnostics out of the word check. If burst power
   falls at least 6 dB but leakage falls less than 3 dB, reject a
   RIGHT-only fix. If leakage falls at least 6 dB twice, try gentle
   RIGHT attenuation with a burst bypass. Avoid the hard gate that
   [already lost sound](performance-research.md#independent-vowel-on-the-instrument). Stop if any
   burst is lost. No more waveform variations on the same phrase.

### Keep the listener's evidence clean

Build 77 separates [input faults](tools/voice-and-stage.md#did-the-synth-input-lose-audio)
from a missed controller read. In a fake return, a fresh callback
hid a stream error and 720 missing frames from a liveness check.
The new check excludes that take. Build 69 lacks those counters.
There is no evidence attributing the B2 loss or the A2 late wake
to a device fault. Five of eight physical returns remain used.
Keep the remaining three until the timing issue is isolated and
a complete comparison fits the protocol.

Build 78 also caught a temporary switch back to the same synth
stream in a fake replay. The original endpoint check accepted it.
Exclude that return even when its last callback looks healthy.
The private mix requires a new approval after an input switch.
The general Call path can still include the microphone and loop.
There were no new physical returns or listening results.

Build 80 adds [Send instrument only](video-calls.md#send-just-the-ps-3300)
after the [private Stage check](../crates/ps3300-app/src/app/stage_switch/analog.rs#L172).
The [Call route](../crates/ps3300-audio/src/call.rs) attaches the
performance’s raw input to a dedicated stream. The fake mic and
playing loop stayed out. The toolbar and Transform both offer mute.
The ordinary mix still requires a separate decision after Stop.

An offline host checked the bundled driver at both rates with
synthetic input. That test cannot establish the interface mix, macOS
routing or what a listener understands. Keep the installed check
private until the player can verify the source. Do not open a
meeting or send audio during unattended checks.
