# Playing a vowel across three panels

**This is a lab record from its first line on, not a guide.** To speak or sing through the synth, go to [Stage voices](voice-designs.md).

The build numbers name the test versions each result came from. The recordings are not in
the repository.

Can a voice steer the instrument by asking three physical keys to
reinforce three different resonances? This first experiment ranks
voicings offline. It opens no audio or MIDI ports.

```sh
swift scripts/measure/formant_cast.swift "$HOME/Library/Application Support/ps3300/unit-survey.json" 730 1090 2440
```

The survey supplies MIDI 48 through 96 on each panel. Each key offers
its measured fundamental and an estimate of its second harmonic.
The search assigns one key and one partial per panel, giving 98 cubed
choices. Each candidate sorts the partials from low to high and adds
five squared errors. A 50-cent miss at any target, a 12 dB range in
estimated level, or a 40 ms range in rise time each costs one point.
These weights are experimental. Overall key level is a proxy for
fundamental level and H2 is relative to the fundamental.

On one M4 Max the GPU and a separate exhaustive double-precision CPU
calculation chose the same indices. A notation such as 87×2 means use
MIDI 87 and score its second harmonic. Both harmonics and all other
partials still sound together.

| Targets in Hz | LEFT | CENTER | RIGHT | Predicted peaks in Hz | Index |
| --- | --- | --- | --- | --- | ---: |
| 730, 1090, 2440 | 85×1 | 87×2 | 90×2 | 731, 1100, 2512 | 718523 |
| 300, 2200, 3000 | 85×2 | 90×2 | 74×2 | 293, 2200, 2945 | 728683 |
| 350, 800, 2100 | 96×1 | 67×2 | 77×2 | 352, 786, 2103 | 925865 |

GPU command durations were 0.09 to 0.21 ms in these runs. This excludes
compilation, CPU work, audio buffering, MIDI transport and acoustic response.
Changing the survey patch, especially oscillator footage, changes the
predictions. The following comparison uses the current patch.

## Comparison on the instrument

On Build 54 we captured each panel separately on keys 48 to 93 in steps of three.
For each chord we predicted the sum of three measured power spectra.
We then played the survey and scan choices together as separate chords
in both orders. The score is the sum of square roots of corresponding
normalized power products across 80 log bands from 70 to 7200 Hz.
Each target has three equal Gaussian peaks with sigma 0.16 octave.

| Target Hz | Survey scores | Scan keys | Scan scores |
| --- | --- | --- | --- |
| 730, 1090, 2440 | .8261, .8342 | 84, 72, 93 | .8799, .8789 |
| 300, 2200, 3000 | .7913, .7925 | 84, 90, 75 | .7708, .7703 |
| 350, 800, 2100 | .6684, .6685 | 81, 66, 90 | .7983, .8202 |

Adding the solo survey keys and averaging repeated observations brought
the second prediction back to 85, 90, 74. Use the extra scan for speech.

## Speech as a control signal

Use local sessions with one stopped trajectory each, a matching unit,
patch and recording route, and no lost samples. This offline command
prints a dry run request. It cannot verify current hardware state.

```sh
python3 -B scripts/measure/voice_cast.py "$scan" --extra "$solo" --phrase "$wav" --start 11 --mode keys
```

Add `--check "$capture"` to score a matching recording. For the two
resonator modes, verify LEFT resonator 1 on the live instrument first.
Only the tested starting value is supported (`--left-r1-readback 540`).
Use fine resolution at 10 Hz and check the dry run owns only that dial.
The learned mode also takes `--train "$keys_take" "$resonator_take"`.
Keep readback and recovery separate from the predicted endpoint.

We analyzed 16 successive 400 ms frames of a saved phrase. The active
frames drove 320 ms strikes on all three panels. We recorded only the
synth. Scores compare the smoothed band shapes for each reference frame
and the audio 110 to 300 ms after the scheduled strike. The reversed
column compares the same recording with reference frames in reverse.

| Control | Forward | Reversed |
| --- | --- | --- |
| Best predicted fixed chord | .7689 | .7718 |
| Changing keys | .8172 | .7637 |
| Changing keys plus brightness driving LEFT resonator 1 | .8147 | .7760 |
| Keep resonator moves that gained over .005, fresh playback | .8088 | .7551 |
| Changing keys repeated | .8146 | .7637 |

The changing keys followed this phrase better than the fixed chord.
The per-frame resonator selection failed to improve the repeat. Voice
intelligibility, response on other phrases and long-term variation
remain untested. Before generalizing, randomize repeated trials, measure
onset and release overlap per panel and hold out entire phrases.

## Timbre Link

The running Build 54 sent a four-symbol alphabet through the instrument.
We used the same guarded, multi-channel app for each trial, with a
synth-only recording on input 1. There were two alphabets.

* Pair uses LEFT and CENTER. Each plays key 60 or 63 for 840 ms per
  1120 ms symbol.
* Dial uses only LEFT key 60 at velocity 44. Each 560 ms strike is
  900 ms apart. Only resonator 1 moves, to 221, 327, 434 or 540, by
  fine edits at up to 10 Hz. Plans start and finish at 540.

Each alphabet has a calibration take of six examples per symbol.
The receiver averages the 80-band square-root power profiles by
symbol, then picks the nearest mean by Euclidean distance. Four
base-four digits give one byte, most significant first. The decoder
uses an untrimmed WAV, the known cadence and the calibration, without
the message manifest. It recovered PS3300 on the pair take and ANALOG
on the dial take, including after conversion to mono 48 kHz PCM with
12 dB gain. This demonstrates two local packets. There is no clock
recovery, error correction, or rejection of arbitrary unrelated audio.
These symbols could annotate a performance audibly. They are public.

```sh
cd scripts/measure
python3 -B timbre_link.py dial --train --left-r1-readback 540
python3 -B timbre_link.py dial --send ANALOG --left-r1-readback 540
python3 -B timbre_link.py dial --calibration "$train" --decode "$wav"
python3 -B timbre_player.py dial "$train" "$wav" "$new_html"
```

The first two commands only print dry runs. Use a matching patch and
route, independently read the starting value, review the dry run and
speaker protection, then record each performance separately through
the app. Keep any interruption under operator control. A planned
endpoint cannot verify all low bits on the instrument. The page embeds
the WAV, so keep it private. For pair mode omit the readback argument.

### A voice on one held key

On this patch we measured the spectral centroid of six strikes at each
position. The lowest two settings overlapped, so the relative contour
mode kept 221, 434 and 540. We used 250 ms windows and the 10th and
90th percentiles of log centroid of active reference frames to assign
settings. With one key held, the available range is far narrower than
speech. This mapping aims to follow changes of brightness.

```sh
python3 -B timbre_link.py dial --calibration "$train" --speech "$voice" --start 11 --contour --left-r1-readback 540
python3 -B timbre_link.py dial --calibration "$train" --speech "$voice" --start 11 --contour --check "$take"
```

We compared the raw hardware output against two 12-second passages
of the same saved voice. Use the requested trajectory offset plus
600 ms and fixed 250 ms frames. Pearson correlations are over log
centroids from the same active frames of both recordings. No lag fit.

| Passage | Control | Active frames | First / repeat | Reversed reference |
| --- | --- | --- | --- | --- |
| 11 s | Best static spectrum | 47 | -.080 / .246 | .148 / -.127 |
| 11 s | Direct shape matching | 47 | -.123 / -.018 | -.076 / -.335 |
| 11 s | Relative contour | 47 | .806 / .794 | -.082 / -.072 |
| 31 s | Relative contour | 45 | .776 / .804 | .043 / .148 |

One playback grid position was missed on the first 31 s passage.
The timer recorded 20.194 ms in the kernel on a 9.814 ms request.
The repeat after the workspace tests missed none. No lost stem
samples. This does not establish why the wait returned late.

Separately, the new speech renderer uses more of the low voice and
fricative spectrum in the synth-only detail path. The instrument
supplies phase. The 60 s saved pair scored .6157 then .6244 ESTOI
for neutral, .6040 then .6134 for warm. On the first 12 s passage
with fresh 48 kHz carriers, neutral scored .6300 / .6411 fixed,
.6383 / .6393 direct, .6410 / .6428 relative. The fixed and direct
order reversed on repeat. These are small differences, with no
listener verdict. Speech rendering was offline. The carrier alone
followed the contour without reconstructing words.

### Controls and negative results

Run `afterimage.py --compare "$a" "$b" "$tail"` for the preceding-key
test. With different balanced training and test orders, LEFT 48 or
55 decoded 20/20 during the strike but only 11/20 in each of two
windows during a following RIGHT 64. There is no useful memory
demonstrated here. With `--report "$pair_a" "$pair_b"`, none of
concentration, level spread, level motion or mean level decoded
agreement between panels reliably (9, 10, 10, 14 correct of 24).
Four-state decoding on spectral shape uses a different task.

Run `afterimage.py --high-report "$high"` for the high-key control.
Ten RIGHT strikes per key in interleaved order, at 10% of each
strike's peak millisecond RMS, gave median onset offsets of 18, 16
and 18 ms for MIDI 94, 95 and 96. Scheduling and input delay are
included. No damper test. No basis yet for a special C7 offset.

## Speech on the instrument

Two questions guide the test. Can the main output alone carry words?
How much more can a computer recover by shaping that same signal without
mixing microphone audio into the output?

### What to play

Use a private spoken recording. Start with a neutral patch, Multi-channel
MIDI, the synth input open, Speaker saver on, Call private, computer
monitoring off and all keys released. Save the starting sound. The
following JSON files are custom policies for `run_policy` and
`replay_voice`. Review each plan with `run_policy`, `dry_run: true`
before any audition. A policy controls only the fields it names, so its
sound also depends on the initial patch and physical cords.

| Setup | Replay hold_keys | What moves |
| --- | --- | --- |
| [Pitch and vowels](../crates/ps3300-app/src/app/stage_switch/analog_speech.json) | [] | LEFT and CENTER follow pitch, including FINE. A triangle carries the lower band. CENTER follows the second and third vowel peaks. RIGHT follows the high band on a cluster with pink noise modulating pitch. |
| [Three peaks](../scripts/measure/probes/three-peaks.json) | [81] | CENTER mirrors the held key. RIGHT holds 89. Each triangle's COARSE and three resonators follow one spectral peak. |
| [Two peaks and air](../scripts/measure/probes/two-peaks-and-air.json) | [81] | LEFT and CENTER follow vowel peaks. RIGHT articulates consonants on a high cluster. |
| [Pitch, peak and air](../scripts/measure/probes/pitch-peak-and-air.json) | [] | LEFT sings. A level switch holds 81 on CENTER for the second peak. RIGHT carries air. |
| [Independent vowel](../crates/ps3300-app/src/app/stage_switch/independent_vowel.json) | [] | The same split with more of LEFT's harmonics, less CENTER and wider bends before a key change. |
| [Harmonics](../crates/ps3300-app/src/app/stage_switch/harmonics.json) | [] | LEFT and CENTER share the keys. CENTER sounds an octave higher. Its resonators move with the upper vowel. |
| [Shared voice](../crates/ps3300-app/src/app/stage_switch/shared_voice.json) | [] | LEFT carries the lower vowel and CENTER follows the strongest upper tone. Set `setup.panel_2.scale` to `ft4` for the raised version. |

The first is **Start here → Transform → Sing or speak → Start analog speech on Stage**
in Build 56 at the initial sensitivity of 6 dB. Build 57 calls it Follow pitch
and adds Independent vowel and Harmonics. Build 59 adds Shared voice.
The two peak experiments with key 81 held by the player rely
on the input level of this recording.
Each COARSE control stops at seven semitones either side, so peaks beyond
that range cannot be reproduced faithfully. The oscillators are triangles,
with other partials still audible. The three moving tones were inspired by
[Remez et al.](https://pubmed.ncbi.nlm.nih.gov/7233191/).
We also tried broad noise textures on the three units, inspired by
[Shannon et al.](https://pubmed.ncbi.nlm.nih.gov/7569981/).
The panel filters overlap. Three independent mixer controls alone do
not supply three isolated spectral bands.

### Raw return

Build 55 ran the policies on this instrument using two non-overlapping
13 and 11 second passages of one saved source. The input file played the
part of the mic. The interface captured the instrument at 192 kHz.
No software vocoder ran for these takes. Resample both saved tracks to
16 kHz by polyphase filtering. Trim the common length down to whole
10 ms frames, including the release. Compare the reference without the
last 640 samples to the return without the first 640 samples. This gives
one fixed 40 ms allowance across all takes. Scores are extended STOI.
They are experimental comparisons, not percentages of words understood.

| Hardware setup | Passage 1 | Passage 2 |
| --- | ---: | ---: |
| Early pitch-following saws | .1614 | .1355 |
| Noise with three moving levels | .1007 | untested |
| Three moving peaks | .2229 | .1498 |
| Two peaks and air | .2324 | .1740 |
| Pitch and vowels | .1999 | .1576 |
| Pitch and vowels, repeat | .2012 | .1540 |

An interrupted repeat of two peaks and air is excluded. The window took
control when LEFT sustain moved. The held notes stopped. A single higher
score does not establish a better voice. In particular, the two moving
peaks do not preserve the speaker's fundamental. No raw version produced
reliable automatic transcripts.

An earlier pitch-following setup on passage 1 scored .1869 with the
original tuning, .1775 with LEFT and CENTER at -2.5 and +2.5 cents, and
.1663 at calibrated unison. One pass each. Keep the tuning choice
optional. For both retunings the app reported restoring all three
panels' 10-bit pots. Dry-run comparisons of the tracked edit buffer
matched the starting 36 pots and three FINE controls. This checks
software state. No acoustic pitch verification was made.

### Separate level and vowel motion

Use `scripts/measure/speech_return.py` with pairs of aligned mono files.
Give it the mic and the synth input for each take in that order. It reads
both at 16 kHz, measures log energy in three bands every 5 ms with a
20 ms Hann window, and tries one shared delay between 0 and 100 ms on
the first pair. It freezes that delay for every remaining pair. Use
`--delay-ms 25` to repeat the following comparison with no fit.

Bands span 100 to 900, 900 to 3000 and 3000 to 7900 Hz. For each band,
compare the energy curve to the same band in the source. Then compare
the differences between adjacent bands in dB. The differences remove
common loudness motion. This separates a syllable getting louder from a
vowel changing shape. The return is mono, so none of these measures
identifies an individual panel's response in isolation.

| Setup | Passage | Low | Mid | High | Mid minus low | High minus mid |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| Pitch and vowels, fit at 25 ms | 1 | .803 | .783 | .675 | .632 | .652 |
| Pitch and vowels, repeat | 1 | .770 | .759 | .645 | .630 | .643 |
| Pitch and vowels | 2 | .859 | .867 | .862 | .414 | .426 |
| Pitch and vowels, repeat | 2 | .843 | .857 | .857 | .417 | .403 |
| Two peaks and air | 1 | .790 | .877 | .801 | .625 | .682 |
| Two peaks and air | 2 | .880 | .887 | .830 | .567 | .484 |

The second passage is the revealing one. Although all three levels track
well, their balance tracks much less closely. Try preserving the pitch
on LEFT, steering only CENTER by the second speech peak, and keeping
RIGHT on breath. Test on new speakers and phrases before deciding.
These are correlations within one pair at a time. The overlapping
frames are not independent trials.

### Following a voice's pitch

Run the same pairs through `speech_return.py --pitch`. The pitch reading
uses the repository's autocorrelation estimator from 60 to 350 Hz at
8 kHz. A 60 ms frame must exceed 5 percent of the take's maximum frame
RMS and have normalized autocorrelation above 0.5 at the chosen period.
Count the reference frames that have a return within one semitone.
Missing pitches and octave errors count as misses. This measures
periodicity in the sum of three panels. It cannot identify which
oscillator made a tone or distinguish the intended pitch from a partial.

Fit the delay only on the first pitch and vowels take. The best match
was 65 ms. Repeat with `--pitch --delay-ms 25` to check against the
level alignment above. A 5 ms hop gives many overlapping readings.

| Pitch and vowels | Reference frames | Matches at 25 ms | Matches at 65 ms |
| --- | ---: | ---: | ---: |
| Passage 1, fit | 1578 | 1003 | 1130 |
| Passage 1, repeat | 1578 | 982 | 1067 |
| Passage 2 | 1229 | 847 | 898 |
| Passage 2, repeat | 1229 | 801 | 862 |

Two peaks and air gave only 2 and 0 matches at 65 ms. Its fixed
key sacrifices the speaker's pitch even when vowel motion improves.
The 40 ms difference in alignments includes the different analysis
windows, note decisions and the physical return. It is not a direct
measurement of USB latency or evidence of a dropped MIDI message.

### Check a new mapping before playing it

The pitch, peak and air probe separates these jobs without adding
a software voice. LEFT alone bends FINE with the sung pitch. CENTER
opens key 81 at -54 dBFS and closes it at -60 dBFS. Its COARSE and
three resonators follow the second peak. RIGHT retains its five keys
behind a moving level. The policy test checks the release messages
both mid-phrase and after silence.

For a private dry check, put one local mono WAV path on each line of
`takes.txt`. Use a new private output directory for each run. The
logger writes control readings and can save a voice profile. Leave
`TAKES_KEYS` unset for this probe. The custom logger defaults to no
keys. The rows show policy decisions before MIDI scheduling, and
do not predict what the instrument will sound like.

```sh
TAKES_MODE=custom TAKES_POLICY="$PWD/scripts/measure/probes/pitch-peak-and-air.json" \
TAKES_LIST="$PWD/takes.txt" TAKES_OUT="$private_dir" \
cargo test -p ps3300-mcp --lib -- --ignored --exact policy_tools::tests::log_every_tick_of_each_take
```

Compare a reference with its finished log using
`python3 scripts/measure/speech_return.py --plan --delay-ms 40 voice.wav 0.tsv`.
Use this only with the single LEFT voice on 8 foot, centered COARSE,
as in these probes. The logger has no physical pitch or device feedback.
Decode LEFT's key and FINE, subtract the footage octave, and compare
to the reference pitch every 10 ms. Count runs of a single LEFT key
under 50 ms separately. The first passage of the original plan gave
the 40 ms alignment. This comparison ends at the control decision.
The 65 ms acoustic comparison above includes the instrument.

| Plan | Starts on all panels | Short LEFT notes | LEFT matches under one semitone |
| --- | ---: | ---: | ---: |
| Pitch and vowels | 117 / 73 | 1 / 3 | 626 / 516 |
| Pitch, peak and air | 62 / 40 | 1 / 3 | 626 / 516 |
| Pitch, peak and air with no onset or change wait | 196 / 122 | 108 / 53 | 678 / 537 |
| Pitch, peak and air with a wider change threshold | 56 / 40 | 1 / 3 | 685 / 543 |

Each cell gives passage 1 then passage 2. They had 793 and 618
eligible pitch frames. The second plan moved all nine resonators.
CENTER used one key press and release per passage, and moved COARSE
329 and 234 times. All runs ended with RIGHT's five keys awaiting
the normal stop release. The test verifies the required note-offs.

For the last row, change `sung_notes.change_cents` from 82 to 150
and `change_ms` from 22 to 20. Keep `onset_ms` at 20. This lets
FINE cover small inflections before choosing a different key. Of the
20 ms thresholds tried in 10 cent steps from 90 to 200, 150 was the
first to keep the short note count at one on passage 1. It tied 160
for most matches among those with at most one short note. The app
accepted the settings in a dry run. Both passages came from the same
recording. The comparison is exploratory and does not establish
better speech, a shorter hardware delay or fewer audible artifacts.
Keep the original settings available for a listening comparison.

### Separate offline listening test

Use `check_speech --puppet` on the pitch-and-vowels pair at 48 kHz.
Keep the first 14 or 12 seconds. Compare the first (neutral) output
with and without advancing the captured return 1,440 samples and
padding its tail with zeros. Compare whole files with
`scripts/measure/speech_focus.py`, without the extra 40 ms allowance.
Advancing a recorded signal here would require delaying the control
signal in a live implementation.

| Recorded hardware source | Passage 1 | Passage 2 |
| --- | ---: | ---: |
| Original timing | .6645 / .6689 | .6347 / .6401 |
| 30 ms alignment | .6918 / .6901 | .6720 / .6715 |
| Aligned return reversed, first take | .6406 | .6183 |

Use two negative controls. A digital zero carrier produced zero nonzero
samples over both passages in both tone settings. A reversed carrier
still gave a readable short passage. The computer supplies much of the
linguistic detail. No direct mic mix does not imply anonymity.
These results are offline. Neither the word accuracy of the hardware
alone nor that of a remote call follows from this test.

To compare privately, trim the three files to matching durations and
match their integrated loudness with fixed gain, leaving peak headroom.
Use mono 48 kHz audio. The page embeds all three recordings and starts
paused. Keep it as private as the original files.

```sh
python3 -B scripts/measure/speech_player.py pitch.wav peaks.wav shaped.wav --split 14 --out comparison.html
```

### Independent vowel on the instrument

Replay the two passages above in Build 56 using custom policies, without
the software vocoder. Each row gives passage 1 then passage 2. Use the
40 ms extended STOI and 65 ms pitch tests above. Starts include all
panels. Letter codes refer to recordings, independent of listening order.

| Recording and change | Starts | Extended STOI | Pitch matches (%) |
| --- | ---: | ---: | ---: |
| A. Follow pitch | 119 / 73 | .2151 / .1513 | 68.4 / 71.6 |
| C. Repeat A | 117 / 77 | .2217 / .1647 | 70.9 / 72.7 |
| T. A with 150 cents and 20 ms change | 101 / 71 | .2122 / .1482 | 73.8 / 72.1 |
| B. Pitch, peak and air with the same wider threshold | 53 / 37 | .2056 / .1409 | 54.1 / 50.0 |
| D. Repeat B | 55 / 35 | .2049 / .1465 | 52.8 / 48.7 |
| E. B with CENTER level limited to .10 | 53 / 39 | .2147 / .1426 | 74.8 / 72.1 |
| F. E with a saw on LEFT, cutoff .43, intensity .68, level up to .26 | 56 / 40 | .2304 / .1598 | 72.1 / 72.9 |
| G. Independent vowel, F with CENTER up to .175 | 58 / 36 | .2242 / .1665 | 72.6 / 70.7 |
| I. Repeat G | 50 / 38 | .2374 / .1735 | 70.0 / 71.8 |
| H. G with consonants alone driving RIGHT | 54 / 38 | .1999 / .1296 | 72.9 / 70.7 |
| J. G with RIGHT starting at -36 dB relative to the loud level | 55 / 34 | .2333 / .1577 | 72.4 / 71.2 |

A quieter CENTER brought pitch matches back even though LEFT's note
logic stayed the same. The combined recording can hide LEFT. On the
first passage the 1250 to 1900 Hz band carried -6.9 dB of total power
in B, -15.9 in G and -18.9 in the source during vowel-like frames.
Use 40 ms Hann windows, 10 ms hop, 30 ms delay, power from 50 to
7900 Hz within 30 dB of peak in the source and under 2% above 3 kHz.

For a hardware-only comparison, concatenate the two passages for each
setup, match integrated loudness by fixed gain and use the player below.
Buttons A, B and C correspond to recordings A, W and G respectively.
No mic samples or post-vocoder sound belong on this page.

```sh
python3 -B scripts/measure/speech_player.py original.wav harmonics.wav balanced.wav --hardware --split 14 --out hardware.html
```

On all three returns a local recognizer required 18 and 5 word edits
against its readings of the two source passages (18 and 5 words).
The separate neutral offline treatment with 30 ms alignment on G
gave .7355 and .6940 on whole files, but required 5 and 0 edits,
versus 3 and 0 for A. Zeroing the carrier gave digital silence on all
eight checks across A, B, G and I. The offline result measures what
the computer can recover. Judge the instrument from its direct output.

### What made the whistle

Record G three more times on the first passage. Leave only one mixer
channel enabled per pass and remove the other two level rules. Compare
each return with its own reference using
`python3 -B scripts/measure/speech_return.py --motion voice.wav synth.wav`.
The check uses 30 ms Hann windows at 10 ms intervals. A peak and the
two adjacent bins must carry over 55% of the band at both ends of a
40 ms interval. Count changes of at least 200 Hz with the band active
throughout. Activity requires energy within 22 dB of that band's 99th
percentile and within 50 dB of peak full-band power. Peaks can trade
places. Counts are overlapping windows, not individual sounds.

In the 1100 to 2500 Hz band the source had 4 such windows. LEFT, CENTER
and RIGHT alone had 0, 72 and 0. The mixed G had 10. Raising RIGHT
one octave and narrowing its pitch modulation moved some overlap
away from CENTER. With LEFT cutoff .22 and CENTER cutoff .29, trial
N scored .2431 / .1890 but had 50 fast windows on passage 1. Making
LEFT cutoff follow the lower vowel instead dropped the first score
to .1832. The listener described chirping, fuzz and a thin radio sound.

**Harmonics** removes the moving COARSE tone. It plays the sung keys
on both panels, with LEFT at 8 foot and CENTER at 4 foot. The second
peak moves CENTER's three resonators. RIGHT uses a higher cluster
with shallower pitch modulation. Trial W scored .2702 / .1970,
with 99 / 69 starts and 72.9% / 71.4% pitch matches. There were no
fast windows in either band on passage 1. The listener still heard
a horn-like quality and hum during this series. The captured W1 peak
was -34.9 dBFS and the last 650 ms measured -82.6 dBFS at 16 kHz.
Neither a clipped digital input nor strong 50 or 60 Hz in the tail
explains the report. Analog stages and the speaker path remain open.

### Other voices

Use the local VocalSet spoken row excerpts. At 48 kHz begin 100 ms
before the first sample above 4.5% of peak, stopping at 10 seconds
or end of file. Set peak to .15. Apply the control log comparison
above at 40 ms with Follow pitch and Harmonics. Across 20 recordings,
the number of starts fell from 1618 to 1120. LEFT had 22 then 16
notes shorter than 50 ms. Of 15059 reference frames, 14347 then
14397 matched the planned pitch. Twelve voices improved on that test.
This is an offline comparison of decisions. It cannot measure clarity.

Play both policies through the instrument using the same excerpts,
alternating the order of each pair. Begin with F01, M01, F09 and M11.
The other 16 came after the first comparison with the policies frozen.
No speech sample was mixed into the output. Each input pair was checked
against the intended reference to within one sample at 16 kHz.

Across the 20 physical pairs, mean extended STOI rose from .3466
to .4438. Harmonics scored higher on 19 voices. On the later 16 the
means were .3474 and .4428. The fraction of reference pitch frames
matched rose from 87.7% to 89.5%. Actual starts fell from 1656 to
1066. The median best delay for the three level bands was 25 ms for
both settings. Harmonics was 5.6 dB quieter by mean difference of
whole-file RMS in dB. Match listening levels before judging.

The two score columns use a fixed 40 ms allowance. The last column
counts rapid windows in both bands for source / Follow pitch / Harmonics.

| Voice | Follow pitch | Harmonics | Rapid windows |
| --- | ---: | ---: | ---: |
| F01 | 0.4513 | 0.5234 | 50 / 2 / 10 |
| F02 | 0.4783 | 0.5229 | 44 / 3 / 11 |
| F03 | 0.3478 | 0.5013 | 89 / 0 / 8 |
| F04 | 0.4017 | 0.5130 | 94 / 0 / 16 |
| F05 | 0.4426 | 0.5195 | 29 / 0 / 4 |
| F06 | 0.4278 | 0.5463 | 49 / 0 / 3 |
| F07 | 0.4486 | 0.4399 | 51 / 3 / 41 |
| F08 | 0.3161 | 0.3665 | 13 / 0 / 2 |
| F09 | 0.4323 | 0.4727 | 43 / 1 / 23 |
| M01 | 0.2247 | 0.3987 | 7 / 0 / 0 |
| M02 | 0.2535 | 0.4118 | 1 / 0 / 0 |
| M03 | 0.3082 | 0.3757 | 5 / 0 / 0 |
| M04 | 0.2849 | 0.4133 | 9 / 0 / 1 |
| M05 | 0.2739 | 0.4183 | 14 / 0 / 0 |
| M06 | 0.2930 | 0.3700 | 4 / 0 / 0 |
| M07 | 0.2613 | 0.3175 | 2 / 0 / 0 |
| M08 | 0.3607 | 0.4445 | 1 / 0 / 0 |
| M09 | 0.3740 | 0.4904 | 16 / 0 / 1 |
| M10 | 0.2856 | 0.4332 | 2 / 0 / 1 |
| M11 | 0.2665 | 0.3976 | 6 / 0 / 4 |

F07 again favored Follow pitch on repeat (.4533 vs .4495). Limiting
CENTER to .156 and reducing its resonator intensity to .74 gave .4383
on F07 and .4943 on F09. The original speech itself contained many
rapid windows, including 51 on F07. Counting more such windows in
Harmonics than Follow pitch does not establish an artifact. Listen for
whether the events coincide with the same changes in the source.

To check timing and frequency together, supply a fixed delay to the
motion comparison. Omit the delay for the independent counts above.

```sh
python3 -B scripts/measure/speech_return.py --motion --delay-ms 40 voice.wav synth.wav
```

This keeps the same reference interval across delays by excluding the
last 100 ms from the common duration. It shifts the return by the
requested number of samples before taking 10 ms hops. A 5 ms offset
can change which peaks qualify. `together` counts rapid windows that
start at the same aligned time in the same band. `match` also requires
the same direction and peaks within 100 Hz at both ends. Each window
is used once. No search for a more favorable time or harmonic is made.

Across the same 20 speakers, the 40 ms comparison gave 529 rapid
source windows. Of the 125 in Harmonics, 20 coincided and 3 matched.
Of the 9 in Follow pitch, 6 coincided and 5 matched. At fixed delays
of 25 and 65 ms, Harmonics had 127 rapid windows and one match at each
delay. On F07 at 40 ms, the lower band had 40 rapid source windows
and 41 on the return, yet only 7 coincided and 2 matched. The repeat
had 21 on the return, 4 coincident and no matches. A similar count
can hide a different sound. Movement between adjacent harmonics can
fail this strict comparison even when a vowel is recognizable. Use
these readings to select listening cases, not as a word score.

One repeatable example is F07. Use 30 ms Hann windows centered at
4855, 4895 and 4935 ms on the return and 40 ms earlier on the input.
In the 1100 to 2500 Hz band the input's strongest bins were at 1700,
1700 and 1367 Hz. Both Harmonics returns went from 1367 to 2033
and back to 1367 Hz. Their measured fundamentals stayed between
338 and 341 Hz at those instants. This looks like the fourth and
sixth harmonics trading strength around the missing peak at the
fifth. Neither recording shows the fundamental making that jump.
The lighter CENTER take kept 1367 Hz at all three instants but
also missed the 1700 Hz peak. For this case, check whether LEFT
can carry the fifth while CENTER supplies the even harmonics.
The summed signal cannot establish which panel produced a peak.

Check the planned controls before assigning this change to timing.
The offline Harmonics log used the same input samples as both F07
returns. From 4820 through 4940 ms, LEFT and CENTER held key 76
without a note change. The estimated second formant moved between
1035 and 2476 Hz. CENTER's second resonator control went from 70
to 82, 91, 71, 82 and back to 70. The log includes every 10 ms
decision, so large excursions are possible even with no missed reads.
The offline log does not establish which writes reached the instrument
during either recording.

The listener picked out the familiar phrase during the first series
and still heard an artificial voice. The local automatic transcript
often repeated itself or missed almost every word. One known passage
across 20 speakers cannot establish comprehension of unfamiliar words.
Both saved conversational excerpts still scored far lower. On passage
1 a tighter gate with shorter release and reduced low-level gain
dropped the score from .2702 to .2119. Restricting the lower control
band to 240 through 900 Hz dropped it further to .1844. Neither
change was kept in the window.

### Shared voice on the instrument

The measured fifth can fall between two prominent harmonics of the
octave panel. A fixed boost there is risky. In a Build 57 trial on F07,
driving one LEFT resonator at five times the pitch while opening the
filter raised the missing component in one window but lowered extended
STOI over the excerpt from .4051 to .3005. Using the second rectangle
wave on CENTER in LEFT's register produced a peak at 1667 Hz twice at
the first two checkpoints, then held it into the third in both takes.

Build 58 added `voice_upper_peak_hz`. Reuse the pitched frame's 40 ms
Hann spectrum. Find the strongest bin from 1100 Hz to just below
2500 Hz. Skip it if its power is at least 40 dB below the strongest
bin in the spectrum. This reads an individual tone even when the
formant estimate alternates between harmonics. On the same F07 input,
from 4820 to 4940 ms, the planned middle CENTER control held 83 then
moved to 77 at 4900 ms. LEFT kept tracking the first formant.

In Build 58 compare Harmonics, Shared voice and Shared voice with
CENTER raised one octave as custom policies on the same recorded
input. No keys or vocoder. The app captures a direct return and the
source together. Use the raw return method above for extended STOI.
For a second comparison run
`python3 -B scripts/measure/speech_return.py --peaks --delay-ms 40 voice.wav synth.wav`.
The reference and response use the same 30 ms analysis and activity
test as the motion check. Every tonal reference frame counts, including
steady vowels. A match requires a tonal response in the same band
within 100 Hz. Missing tones count against the result.

| Input | Harmonics | Shared | Raised | 1100 to 2500 Hz matches in the same order | Reference frames |
| :--- | ---: | ---: | ---: | :--- | ---: |
| F07 | .4250 | .4715 | .4534 | 127 / 156 / 156 | 324 |
| Passage 1 | .2457 | .2636 | .2641 | 7 / 0 / 61 | 235 |
| Passage 2 | .1961 | .1673 | .1822 | 10 / 0 / 67 | 125 |
| F02 | .5113 | .5204 | .5062 | 76 / 77 / 94 | 200 |
| M03 | .3372 | .3461 | .3261 | 16 / 1 / 35 | 142 |

At 4855, 4895 and 4935 ms the strongest F07 peak in this band was
1333 Hz at all three points for Harmonics, and 1333, 1667 and 1333 Hz
for Shared voice. The reference 40 ms earlier was 1700, 1700 and
1367 Hz. Listen for the fifth at the middle point. The first window
still missed it. Raised CENTER gave 1333 Hz at all three.

Over these five comparisons the raised setting matched 413 of 1026
tonal frames against 236 for Harmonics and 234 for Shared voice.
In the higher band from 2500 to about 6667 Hz the counts were 40,
31 and 1 of 305 respectively. The same-register option lost a lot of
high detail. Scores across passages changed in both directions. These
are single passes with F07 used for development. They do not establish
listener comprehension or a preferred setting for a new speaker.

Across 31 Build 57 and 58 replays including exploration, the job reports
counted 35,825 voice reads, two skipped reads, no late ticks and no
speaker warnings in 358.3 seconds. Both skips were on F07 after the
9.757 second input ended. The waits before reads 1032 and 1008 ended
8882 and 5994 microseconds late. Neither pass reported a skip during
work. The cause of the timer delay remains open.

The run's 7-bit comparison can miss a tuning change. A fresh pull after
the first test reported no changed CCs, yet the FINE values on LEFT and
CENTER had moved from 3.968 and 8.730 cents to 4.762 and 9.524 cents.
Restoring the original two values in a silent fine trajectory and reading
the edit buffer again verified FINE. The builds in this comparison
restored those fields at CC resolution.

### Can a listener recover words?

Build 59 repeated F07 on the instrument with Harmonics and Shared
voice. At the same three checkpoints Harmonics returned 1333, 1367
and 1367 Hz. Shared voice returned 1700, 1700 and 1333 Hz. It reached
the fifth and moved down again. Extended STOI rose from .4383 to
.4835. The 1100 to 2500 Hz matches went from 127 to 158 of 324.
Above 2500 Hz the count fell from 24 to 3 of 153. Neither run
reported a skipped read or a late tick. The new setting is optional.

For a word check, use the five Build 58 sources and their three
direct returns each, plus the two Build 59 repeats. Resample both
sides to 16 kHz, take the source duration, delay the start of the
return by 40 ms and scale each peak to .25. Transcribe separately
with local Whisper base in English at temperature zero with previous
text disabled. Compare lowercase word sequences by edit distance.
The reference here is the recognizer's own source transcript.
All 17 returns needed at least as many edits as deleting every
reference word. Some decodes were empty and others repeated words.
This recognizer failed even on the improved fifth. A person may
still hear words. Ask listeners to write what they hear before
showing the phrase or the setting. Reserve unfamiliar sentences for
that test and separate first listens from repeats.

Check band balance on the two conversational passages together
using the three bands in `speech_return.py`. At a 40 ms delay the
900 to 3000 Hz band led in only 7 of 4760 active source frames.
Picking the loudest band is too coarse to diagnose missing speech
sounds in these takes.

### Does the upper band arrive with the voice?

Measure the timing of energy from 3000 to 7900 Hz separately from
matching a particular tone. Use the 20 ms frames and 5 ms hops from
`features` and the active frame mask from `aligned`. On passage 1
with Harmonics, subtract the low band level in dB from the middle
and high levels. Find the delay that maximizes the sum of the two
source to return correlations over 0 to 100 ms. Freeze this 25 ms
delay for the following comparison. It estimates the timing of these
level changes and does not replace the 40 ms peak measurement.

Count active frames whose source upper band is within 30 dB of
the peak total power. Select that same number of frames with the
highest returned upper band power. Count how often the two sets
overlap. The counts are overlapping windows, not independent sounds.

| Input | Strong source frames | Harmonics | Shared | Raised |
| :--- | ---: | ---: | ---: | ---: |
| Passage 1, Build 58 | 69 | 40 | 38 | 41 |
| Passage 2, Build 58 | 292 | 214 | 219 | 218 |
| F07, Build 58 | 281 | 195 | 253 | 237 |
| F07, Build 59 | 281 | 189 | 244 | untested |

On passage 2 with Shared voice the high band was over 10 dB above
its median in the final 50 frames for 270 of the 292 strong source
frames. A global lack of high energy is a poor explanation on its
own. That energy could come from any panel. Repeat with isolated
panels to separate intended breath from pitched harmonics. Check
consonant onsets and offsets against the source before raising gain.

[Shannon et al.](https://pubmed.ncbi.nlm.nih.gov/7569981/) used
separate noise bands with matching speech envelopes. Three overlapping
panels do not guarantee this separation. Use unfamiliar phrases with
little contextual information for word checks, following the reasoning
of [Benoît et al.](https://www.isca-archive.org/eurospeech_1989/benoit89_eurospeech.pdf).

### Does RIGHT put the high energy in the right place?

Run `python3 -B scripts/measure/speech_return.py --brightness --delay-ms 25 voice.wav synth.wav`
on paired mono WAVs recorded at 24 kHz or above. Resample both to
24 kHz. Use a 20 ms Hann window every 5 ms and leave the same 100 ms
margin as the level test. A bright window has at least half the 50 to
10000 Hz power from 2000 to 10000 Hz, excluding the upper endpoint.
That band must also exceed -30 dB relative to the track's peak total
power. Count a match when both windows qualify and the high band's
power centroids differ by at most 500 Hz. Count a missing return as
a miss. Bias is the median signed difference in Hz on paired windows
only. These windows overlap. They can include bright pitched sounds.
The tolerance is a diagnostic choice, not a perceptual threshold.

Across the 20 Build 56 Harmonics returns, 1287 of 1515 bright source
windows had a bright response. Only 132 matched. Bias was negative on
every voice and -1184 Hz pooled. At 15 and 40 ms the pooled biases were
-1226 and -1163 Hz. Repeating at the native sample rates gave -1182 Hz
at 25 ms. On passage 1 the older Independent vowel isolation gave five
bright responses on RIGHT and none on LEFT or CENTER for the same
five qualifying source windows. RIGHT alone measured -1161 Hz and
the combined return -1293 Hz. This short interval cannot establish
how the new panel combination behaves in isolation.

The existing three RIGHT maps reach their last knob position at
6500 Hz. The [Bright air probe](../scripts/measure/probes/bright-air.json)
changes only those maps in Shared voice. Use `follow` with scales
1.075, 1 and .925. Each resonator uses its own Hz curve. The curves
come from LEFT on a low saw. They are a starting estimate for RIGHT.
Run as a custom policy with no held input keys. Leave the software
vocoder off. Use the same replay source and starting patch for both.

The source after Build 59 exposes this setting under
[Shared voice → Bright air](find-a-sound.md#hear-the-instrument-alone-with-analog-speech).
Standard stays selected when entering Shared voice. With Keep tuning
and sensitivity at +6 dB, the
[Stage test](../crates/ps3300-app/src/app/stage_switch/analog.rs)
compares the entire parsed policy with the probe after changing its
display name. This retains the 20 ms onset. The
[window test](../crates/ps3300-app/src/app/stage_view/tests.rs)
clicks through Transform and Stage with a synthetic input and a
fake instrument. Verify the new window path with an attended
recording before drawing conclusions about live speech.

Build 59 ran the two policies through the physical instrument. A is
Shared voice and B is Bright air. Compare the direct hardware returns
at 25 ms for brightness and 40 ms for extended STOI.

| Source | Order | Bright windows | Matches A / B | Bias Hz A / B | Extended STOI A / B |
| :--- | :--- | ---: | ---: | ---: | ---: |
| F07 | AB | 94 | 2 / 14 | -1846 / -1371 | .4980 / .5143 |
| F02 | BA | 103 | 4 / 24 | -1257 / -974 | .5314 / .5534 |
| Passage 2 | AB | 17 | 0 / 10 | -1093 / -423 | .1750 / .1816 |
| M06 | BA | 68 | 11 / 32 | -885 / -457 | .3776 / .3839 |
| Passage 2 repeat | BA | 17 | 0 / 12 | -1106 / -422 | .1890 / .1980 |

Recomputing at native sample rates gave the same match counts on
these ten takes. F07 retained 1700, 1700 and 1367 Hz at the three
vowel checkpoints in both versions, but 1100 to 2500 Hz matches
fell from 162 to 150 of 324. The repeat on passage 2 exceeded the
first pair's scores for both settings. Neither score establishes
that a person heard more words. Check unfamiliar speech by ear
before adopting this setting.

The app reported four skipped reads during input and no late ticks
or speaker warnings. The skipped reads followed wakes 5955, 5975,
5104 and 8047 microseconds late. None occurred during the measured
work of a read. The workspace suite was running in parallel. Repeat
at idle before assigning cause. B sent more CCs in every pair.
Across the 20 recorded voices and both passages in the offline logger,
mean planned writes per tick rose from 3.24 to 3.65. Setting only
the three RIGHT resonator rules to two steps of hysteresis reduced
that to 3.41. That alternative has no acoustic result yet.

### Three additional speakers

These takes were made on Build 59. Keep both policies unchanged. Use the spoken tracks from the local
GTSinger English collection. In catalog order, keep mono 48 kHz
`Paired_Speech_Group` entries longer than 3.8 s and shorter than 5.2 s.
Shuffle the 570 candidates with Python `random.Random(330059)`.
Take the first eligible file per speaker in the order below with a
different song each time. Require a peak from .01 to below 1, scale
it to .15 and require over 10% of samples above .005 in magnitude.
Add 200 ms of silence at either end. Use the source as controller
input only. Check the saved reference against the intended excerpt
before using its paired 192 kHz direct recording.

| Speaker | Order | Bright matches A / B | Extended STOI A / B | Word edits A / B | Reference words |
| :--- | :--- | ---: | ---: | ---: | ---: |
| Alto 1 | AB | 0 / 3 of 140 | .3304 / .3216 | 9 / 4 | 8 |
| Tenor 1 | BA | 4 / 13 of 92 | .3839 / .3928 | 9 / 8 | 10 |
| Alto 2 | AB | 5 / 36 of 64 | .3871 / .3968 | 4 / 3 | 9 |

Use the same brightness, delay and word checks as above. A is Shared
voice and B is Bright air. The reference is a machine transcript.
The tenor's A transcript was equally close to the other two sources.
Adding 100 ms of silent padding to each end of Alto 1 changed the
edit counts to 7 / 6. Reversing each B return gave 10, 12 and 9
edits respectively. Listeners may recognize a familiar line. Keep
the words hidden until after listening. These scores do not establish
how many words a person understood.

The workspace suite was idle. Alto 1 B skipped a read after a wake
5809 microseconds late at read 22. The other five takes had no
skipped reads. All six finished without late ticks or speaker
warnings. A separate silent correction and edit-buffer readback
were still needed to restore the starting FINE settings.

### Does the contrast between speech bands survive?

Use the original paired files from each run. The listening page crops
and adjusts peak level for a different purpose.

```sh
python3 -B scripts/measure/speech_return.py --contrast --delay-ms 25 take_mic.wav take_synth.wav
```

Use the same active source frames and the 25 ms delay from the upper
band timing check. Subtract adjacent log levels for each frame. The
middle band is 900-3000 Hz, the low band 100-900 Hz and the high band
3000-7900 Hz. For a given ratio, find the source frames at or above
its 75th percentile and those at or below its 25th. Subtract the
median in the lower group from the median in the upper group. Use
those same two groups on the aligned return. A negative value means
the contrast reversed. Overlapping quartile thresholds give no estimate.
Correlation uses every active source frame and measures how closely
the ratio follows the source over time. A constant return has no
defined correlation.

These are direct Build 59 recordings. A is Shared voice and B is
Bright air. The contrast column is high relative to middle, in dB.

| Input | Active frames | Contrast source / A / B | High to middle correlation A / B | Middle to low correlation A / B |
| --- | ---: | ---: | ---: | ---: |
| F02 | 1420 | 26.0 / 17.1 / 21.5 | .795 / .835 | .749 / .763 |
| F07 | 1578 | 18.6 / 9.4 / 12.9 | .805 / .833 | .839 / .854 |
| M06 | 1583 | 14.9 / 11.2 / 15.1 | .714 / .748 | .766 / .778 |
| Passage 2 | 2189 | 16.2 / 4.7 / 6.5 | .394 / .464 | .537 / .509 |
| Passage 2 repeat | 2189 | 16.2 / 5.3 / 7.2 | .432 / .511 | .527 / .509 |
| Alto 1 | 573 | 37.8 / 37.7 / 34.7 | .918 / .928 | .888 / .897 |
| Tenor 1 | 601 | 29.3 / 38.9 / 38.7 | .801 / .814 | .811 / .809 |
| Alto 2 | 478 | 23.3 / 23.1 / 26.0 | .756 / .794 | .895 / .885 |

The high-to-middle ratio followed the source more closely in all
eight comparisons at 25 ms and again at 15 and 40 ms. Its contrast
was closer to the source in six at each delay. Middle-to-low
correlation improved in only four at 25 ms. Passage 2 still had
less than half its original high-to-middle contrast on both B takes,
while the tenor exceeded the original by over 9 dB on both settings.
Raising the high band across the board could worsen the excess.
Check the attack and release of individual bright sounds next, with
isolated panels to distinguish the intended noise from harmonics.
The repeat uses the same phrase and the frames overlap. Only listeners
can tell us whether the changing band balance helps them hear words.

### Prepare a private word check

The [listening page](find-a-sound.md#check-what-someone-actually-understands)
keeps the synth settings and reference words out of the first listen.
Use existing, approved recordings. Reserve new phrases until the
listening protocol and the instrument settings are fixed. Each
pair needs a different phrase. Different people saying the same
words would give the listener clues.

Use two to eight pairs of local reports from completed
[`replay_voice` runs](tools/voice-and-stage.md#test-a-mode-on-a-recorded-voice).
Each report is a JSON object with `input` holding the original tool
arguments and `job` holding the full final `get_job` result, read by the
session that started the replay. Another session reads file names and no
folders, and the tool could not find the tracks. Use two
differently named custom policies in the same order across pairs,
at the same sensitivity, without held keys or a software vocoder.
The controller WAV and both saved tracks must be under the selected
recordings directory. Use the original output filenames, mono at
48 kHz or higher, with a controller lasting 1 to 20 seconds.

Run the [preparation tool](../scripts/measure/word_check.py) with
Python, NumPy and SciPy. Choose a new directory outside any shared
folder. These commands do not play sound or open the instrument.

```sh
python3 -B scripts/measure/word_check.py prepare --recordings "$recordings" \
  --pair first-a.json first-b.json --pair second-a.json second-b.json \
  --pair third-a.json third-b.json --out "$private_dir/check"
```

The tool compares the replayed controller against its source and
checks for trailing silence. Only the live synth track contributes
samples to the listener file. A correlation check rejects near
copies of the controller, including copies hidden by unrelated audio
outside the excerpt. It cannot detect every blend or establish the
physical routing. Verify a direct return at capture time.

The tool resamples the instrument to 48 kHz, starts 40 ms into the
return and keeps the original phrase duration. Each excerpt has
peak amplitude 0.25 before 16-bit rounding. Loudness can still
differ. Keep the generated page local because it contains the audio.
Keep `private/key.json` separate from the listener until both rounds
are complete. The first round shuffles the phrases, balancing the
settings to within one take. The second presents each alternate in
the same phrase order. Reloading starts a fresh form. Reusing a
phrase with the same person counts as a repeat across sessions too.

For optional scoring, prepare `phrases.json` as a JSON array of
human-verified reference strings in the original command's pair
order. Keep it away from the listener. Use one answer file per
listener. The two-round download includes the first answers.

```sh
python3 -B scripts/measure/word_check.py score --key "$private_dir/check/private/key.json" \
  --answers both-rounds.json --phrases phrases.json --out "$private_dir/scores.json"
```

The scores give the setting, original pair number, round, exposure
group, reference length and word edits. A blank answer costs the
whole reference. Insertions can bring the count above that length.
Use only the `first` group to assess unfamiliar speech. Count
interruptions and familiar phrases separately. Never count a repeat
as another independent first exposure.

#### Four listeners, first exposures only

After a candidate clears the [acoustic comparison](speech-decision.md),
freeze the two policies. Select eight previously unheard phrases with
verified text. Prepare the same way as above with eight `--pair` options,
adding `--panel-phrases phrases.json`. The JSON array follows pair order.
Preparation rejects repeated text before writing a page. Keep the new
folder private. Give each of four listeners a different local page
(`listen-1.html` through `listen-4.html`). Each contains only the eight
assigned instrument excerpts, with no alternative takes, transcripts,
policy names or reveal button. Each listener saves one answer file.
Assign seats before opening pages. Do not reload for a second attempt.

Listeners 1 and 2 hear complementary settings for each phrase. Listeners
3 and 4 do the same under an independent draw. Each hears four of each
setting in shuffled order. Excerpts use a fixed gain per recording to
match full-phrase RMS to the quietest peak-limited excerpt. This keeps
the original dynamics. Equal RMS does not guarantee equal perceived
loudness. Keep the same quiet listening setup throughout.

```sh
python3 -B scripts/measure/word_check.py panel-result \
  --panel "$private_dir/check/private/panel.json" \
  --answers one.json two.json three.json four.json --out "$private_dir/result.json"
```

An interrupted or familiar response makes the panel incomplete.
Blanks count as missed words. The private result gives absolute
word accuracy (100 minus word error percent, possibly negative with
insertions), A minus B edits by pair and a one-sided exact probability.
Under the sharp null, fix the answers and enumerate all 70 balanced
allocations for each pair, 4,900 combinations. Count ties against B.
Require at least 15 percentage points of gain, fewer errors in both
pairs and probability at most 0.05. Do not use the same phrases to
select another candidate. A positive result would apply to this panel
and material. It would not establish conversation quality.

The offline check used the six existing Build 59 direct returns
from the three additional speakers above. Every embedded clip matched
the independently cropped, scaled and quantized instrument recording
sample for sample. The [browser exercise](../scripts/measure/check_word_page.py)
used a fake audio output and synthetic answers. It checked the sample
data handed to the player, Stop during startup, hiding the page, a
late completion, both downloads and revealing settings with the correct
key at 1090, 390 and 320 pixels wide. It cannot establish audible
playback or how many words anyone understood.

### FINE after a voice replay

Build 59 could finish at LEFT CC 67 and CENTER CC 70 with both pitches
sharp. The [worker regression](../crates/ps3300-midi/src/engine/tests/fine_return.rs)
uses the 66 changed controls in the F07 Bright air stop report, with
the starting FINE settings at 536, 560 and 536. With the correction
disabled the simulated return passed the CC comparison and LEFT read
540. A separate CENTER check returned 564. With the correction, the
fake instrument received the original FINE values in one current
edit-buffer dump after the controls drained. A threaded test checks
that the last policy note-off precedes the dump.

The [worker](../crates/ps3300-midi/src/engine/fine_return.rs) saves
only FINE values between CC steps seen in its current image under
the run's own writes. It uses the latest image for the return. It
allows up to ten more grid ticks for the CCs and policy note-offs.
A newer edit wins. A replacement run, PANIC, playback takeover, new
sound, route change, missing image or conflicting activity can leave
only the ordinary CC restore. The speaker saver must accept the image.
There is no slot write or resend on refusal.

On Build 60 all 24 completed replays in the check below matched on
every reported CC and all three FINE values after fresh edit-buffer
requests. Decode the returned cents with the FINE ladder in
`codec.rs` to recover 536, 560 and 536. A separate run cancelled
during a private input handoff left 540, 564 and 536. PANIC
invalidated the deferred send. CC changes still read zero. A separately
reviewed silent FINE trajectory on the same route and patch restored
536 and 560. A new pull confirmed them. Never replay a stale buffer
after a takeover. These readings cannot certify other continuous fields.

From Build 61, use the `pull_edit_buffer` result's `ten_bit.panels`
in LEFT, CENTER, RIGHT order and `ten_bit.mixer`. Keys are decimal
CC numbers, for example "34" for each panel's FINE. Use fresh pulls
on the same route within one app launch. The generation counter
can repeat after a restart. A route change during a pull
invalidates the result. Like any current-buffer request, the reply
has no request identifier. Keep other dump traffic idle.

### Returning from a held key

On one PS-3300 FS, both of Chirp's characters Bright and Low
finished with zero reported CC changes. A fresh edit-buffer request
found FINE at 540, 564 and 540 instead of 536, 560 and 536. Pitch
setup could resend the coarse value before the policy had saved
the original low bits. We verified the exact starting values again
after a separate silent FINE correction for each run.

Since then the policy tracks that setup send as part of its own
edits, including when the MIDI value is unchanged. On the signed app,
we ran Bright, Low, Low and Bright through
`replay_voice` with C6 held, the microphone closed and Call muted.
Both note releases were reported on each run. Fresh pulls on the same
route matched every reported 10-bit panel and mixer field before and
after each run. There were no skipped ticks during the four takes.
These checks cover a normal finish. They do not establish return
after a takeover or a route change.

Listen to [the first take of each character](audio/README.md#4-how-many-sounds-fit-inside-one-key).

#### Playing after Measure

After that change the two characters again returned exactly on a fresh
launch. After four measurement runs, the next take of Bright returned
the right CCs but lost the low bits of 38 controls, including all three
mixer levels. The log reported another player. Measure’s last timed
audition was still in the status history after its notes had ended.

The return check now tests the hold deadline and the actual worker
queues separately. An expired history entry alone permits a return.
An admitted hold or an outstanding note release still blocks it. To
check a build, play a timed measurement, let its last note end, then
play the same character and compare fresh 10-bit pulls. Include a
second run with a pending note-off in the worker test. The first should
restore the starting image and the second must withhold the dump.

### Brightness and a drop in lower frequencies in passage 2

Recheck the two Build 59 tables above using all eight pairs, including
the repeat. Each recorded replay input matched its source within
0.000001 per sample and had only zeros after it. Use the same bright
window definition, 25 ms delay and 100 ms end margin. Also count a
bright return outside a bright source window, then exclude any within
25 ms of even one bright source window. These counts describe spectral
balance. They do not label phonemes or measure word recognition.

| Return | Bright source windows | Both bright | Within 500 Hz | Extra bright windows | Extra beyond 25 ms |
| :--- | ---: | ---: | ---: | ---: | ---: |
| Shared voice | 595 | 568 | 26 | 89 | 12 |
| Bright air | 595 | 569 | 144 | 157 | 54 |

More bright replies matched the target frequency. The share of energy
at high frequencies can also rise when the lower band falls. Check
the transition just after
the bright stretch at 1860-1915 ms in passage 2. Use
`speech_return.features` on the direct PS-3300 and reference files.
Sum the 100-900 and 900-3000 Hz powers in linear units, relative to
each track's peak total across the three bands. Take median dB for
20 ms windows centred every 5 ms from 1980 up to but excluding 2060 ms
on the reference. Shift the return windows by the delay shown.

| Recording | 25 ms | 40 ms | 55 ms |
| :--- | ---: | ---: | ---: |
| Source at zero delay | -6.8 | -6.8 | -6.8 |
| Shared voice | -37.0 | -38.4 | -39.5 |
| Bright air | -36.8 | -37.5 | -38.6 |
| Bright air repeat | -6.5 | -6.8 | -6.8 |
| Shared voice repeat | -9.1 | -11.4 | -12.8 |

Both settings lost the lower band on the first pass and recovered on
the repeat. The corresponding three earlier passage 2 comparisons
(Harmonics, upper line and octave line) measured -8.1, -9.3 and -7.2
dB at 40 ms. The first Shared voice take reported no skipped reads.
The other three Build 59 takes each reported one, at read 18, 174 or
772. A skipped read alone does not explain this difference.

One candidate is the timing of the first pitch confirmation after a
consonant. Run the [offline logger](#check-a-new-mapping-before-playing-it)
with Bright air on the first three seconds of passage 2, adding 0 to
9 ms of leading silence in 1 ms steps at 48 kHz. Subtract the added
time from each tick before checking the same 1980-2060 ms interval.
With 1 or 2 ms added, LEFT and CENTER both had no key through that
interval. With zero added they restarted at 2000 ms. With 3 to 9 ms
added they both stayed on. This is sensitivity to sampling phase in
the control plan. The recordings lack timestamped live key decisions
to establish why the PS-3300 sounded different across takes.

Changing only `sung_notes.onset_ms` from 20 to 10 kept both keys on
for at least seven of the eight reads in every alignment. Increasing
only `release_ms` from 185 to 240 covered all eight but could hold
the preceding pitch. Check both changes separately across the same
20 Reeds56 spoken excerpts. Freeze the selection on the original log
at LEFT volume CC 10 or higher, level at least -56 dBFS, pitch at
least 36.14 MIDI and high frequency share below 0.5. Count consecutive
runs of the same LEFT key shorter than five ticks across all rows.

The default is 20 ms onset and 185 ms release. Change one setting
at a time in [Bright air](../scripts/measure/probes/bright-air.json)
before trying the two combinations at the bottom of the table.
The unmodified logger output matched the earlier baseline byte for
byte on all ten alignments and twenty spoken excerpts. The passage
column counts missing paired keys over eight reads at each alignment.
The last two columns count changes on the twenty excerpts. Count
every tick where LEFT now has a key and the original had none, then
count just the selected ticks where both have a key but it differs.

| Offline setting | Missing pair in 80 passage reads | No LEFT key in 14738 selected reads | Short LEFT notes | Extra keyed ticks overall | Different LEFT key in selection |
| :--- | ---: | ---: | ---: | ---: | ---: |
| Original | 18 | 278 | 16 | 0 | 0 |
| 10 ms onset | 1 | 115 | 18 | 185 | 2260 |
| 15 ms onset | 2 | 177 | 17 | 106 | 1255 |
| 195 ms release | 18 | 269 | 16 | 96 | 230 |
| 205 ms release | 16 | 264 | 16 | 171 | 317 |
| 215 ms release | 0 | 255 | 16 | 270 | 455 |
| 240 ms release | 0 | 217 | 17 | 458 | 960 |
| 10 ms onset and 215 ms release | 0 | 103 | 18 | 444 | 2390 |
| 15 ms onset and 215 ms release | 0 | 159 | 17 | 371 | 1342 |

At 215 ms the plan bridged the weak passage at all ten alignments,
as it also did at 225 and 235 ms. It held key 49 at four alignments
and 62 at six. A longer release can carry a different pitch through
the whole passage. At 15 ms onset the plan recovered 101 selected
ticks and added one short note overall. Changes of key can move the
entire line, so check the new choices as well as the missing ones.
These comparisons used known development recordings only. Keep the
defaults until a listener can compare the PS-3300 returns.

#### Does the planned pitch also follow the speaker?

Run `python3 scripts/measure/speech_return.py --plan --delay-ms 40` with each
Reeds56 speech input and its full TSV. This is a second measure with
its own reference selection. It uses the single LEFT note on 8 foot
with centered COARSE and the actual planned FINE value. It counts a
missing note as a miss. Repeat at 30 and 50 ms without fitting a new
delay to each candidate. Of 15059 pitched reference frames, count
matches within a semitone. The last column compares the match count
to the original per excerpt at 40 ms.

| Onset and release in ms | 30 ms | 40 ms | 50 ms | Better / same / worse |
| --- | ---: | ---: | ---: | ---: |
| 20 and 185 | 14366 | 14397 | 14260 | 0 / 20 / 0 |
| 10 and 185 | 14540 | 14549 | 14335 | 20 / 0 / 0 |
| 15 and 185 | 14476 | 14504 | 14328 | 19 / 1 / 0 |
| 20 and 215 | 14393 | 14420 | 14278 | 6 / 14 / 0 |
| 20 and 240 | 14414 | 14434 | 14279 | 15 / 4 / 1 |
| 10 and 215 | 14543 | 14548 | 14335 | 20 / 0 / 0 |
| 15 and 215 | 14485 | 14508 | 14328 | 19 / 1 / 0 |

At 40 ms the 10 ms onset gained 1 to 25 frames per excerpt. Adding
the longer release covered the last missing passage read but gave
259 more keyed ticks across the excerpts and one fewer pitch match
in total. Check the faster onset by itself first. Neither score
measures the physical volume envelope or word recognition.

### Find weak spots in other hardware returns

Use a replay input and its unprocessed, time-aligned instrument recording.
The check reads local files and produces no sound.

```sh
python3 -B scripts/measure/speech_return.py --weak-returns voice.wav synth.wav
```

The output gives the number of strong reference windows, how many had
a weak return, then ranges of window centres in milliseconds. A range
includes its start and excludes its end. Use the same lower band and
normalization as above. Require at least -12 dB on the reference and
less than -25 dB on the return at **every** delay from 25 to 55 ms in
5 ms steps. Omit the last 100 ms of reference. Report ranges of at
least ten consecutive windows. This is a listening aid. The thresholds
were chosen after inspecting passage 2. A quiet response could also
be an intended effect.

Check the 40 original Reeds56 A and W speaker returns, the 33 Duet
runs, the ten air comparisons and the six additional speaker returns.
All 89 replay inputs matched their source to within 0.000001 per
sample with zero padding at the end. Of 85911 strong windows, 299
were weak on the instrument. Six recordings had a sustained interval.

| Recording | Start to end in ms |
| :--- | ---: |
| Reeds56 M10 Harmonics | 90-150 |
| Duet58 M03 Harmonics | 2620-2670 |
| Duet58 M03 Shared and Raised | 3895-3965 in both |
| Build 59 passage 2 first Shared voice and Bright air | 1965-2040 in both |

The shorter onset also changed the Bright air **plan** on M03.
LEFT and CENTER started at 3930 instead of 4010 ms at the second
gap. At the first, they moved only from 2710 to 2700 ms. The recorded
M03 runs used earlier policies. Check both transitions separately.

For an attended comparison, try 10 ms onset alone on passage 2 and
M03 against the original, with repeated passes in both orders. If
short wrong notes appear, compare 15 ms onset. Separately try 215 ms
release alone on passage 2 and listen for an old pitch hanging on.
Capture the note events with their timestamps. See the
[hardware comparison](#quick-speech-on-the-instrument) for the results.
Keep unseen conversations out of tuning.

#### What would distinguish a missing onset from a late send?

The saved audio is the combined return. It cannot identify which
panel failed to sound. For the next attended replay, line up these
observations against the same input sample and monotonic clock.

| Observation | What it can establish |
| --- | --- |
| Replay sample time, read time and pitch confirmation | A read arriving late and a decision to wait for another pitch reading are different events. |
| Intended panel and key, note on or off, and whether the engine accepted that batch | If no note was requested, check the pitch decision first. A rejected batch can indicate a stop or a change of owner. |
| Timestamp and outcome of the matching MIDI message | A queued note can wait before port handoff. Match the channel, key and direction. A missing entry in an incomplete log is inconclusive. |
| Recorded response across the same delay range, then isolated panel repeats | A port acceptance alone cannot show the sound arrived. Check for energy moving between bands as well as a missing attack. |

The live [Stage trail](../crates/ps3300-midi/src/run_ticks.rs) is
short, optional and can drop records. For an attended replay, use
[`note_trace_ms`](tools/voice-and-stage.md#find-where-a-note-went-missing)
at 1800 and keep the paired reference and raw return with the final
job report. The old Build 59 jobs have no such trace. Checking their
files again gave 32, 41, 9 and 2 weak windows out of 1175 strong ones
per file, in Shared, Bright, Bright, Shared order. Only the first two
had a sustained gap at 1965-2040 ms.

The [policy loop](../crates/ps3300-mcp/src/policy_tools.rs) keeps
decisions at `runner.take_notes()` and the result of the guarded write.
The [MIDI worker](../crates/ps3300-midi/src/engine/note_trace.rs)
gets a distinct slot per note. It reports a port attempt only if
the send log gained one entry with the expected bytes during that
dispatch. Adjacent notes with identical bytes can belong to someone
else. The report is built after restoration, without waiting for
late receipts. Check all drop counters and any missing receipts,
including those for notes outside the selected window.

#### Trace a replay without the instrument

For a local recording already used in development, set `voice` to the
input WAV and `private_dir` to a private directory. Use a fresh filename
for each run. This exercise runs the actual replay handler, clock and
worker with a file as controller and fake MIDI. It produces no sound,
needs no app and writes only the diagnostic report.

```sh
TRACE_REPLAY_WAV="$voice" TRACE_REPLAY_FROM_MS=1800 \
TRACE_REPLAY_POLICY="$PWD/scripts/measure/probes/bright-air.json" \
TRACE_REPLAY_REPORT="$private_dir/first.json" \
cargo test --offline -p ps3300-mcp --lib -- --ignored --exact policy_tools::tests::trace_one_replay_on_fake_midi
```

For a separate 500 ms [RIGHT decision window](tools/voice-and-stage.md#did-right-open-on-a-short-consonant),
also supply `TRACE_REPLAY_ATTACK_MS` in milliseconds inside the same
file. For the M03 diagnostic use 1350 for the note window and 8200 for
the attack window with the Linked CENTER policy. This fake-port report
does not qualify as a hardware return.

Replay the original controller for Build 59 passage 2. Alternate the
original Bright air onset and a private copy with only `onset_ms`
shortened, in 20, 10, 10, 20 ms order. Three such blocks gave twelve
windows from 1800 to 2300 ms. All had zero skipped reads inside the
window and both overflow counters at zero. Outside the window the
number of skipped reads varied from zero to eight.

| Onset | Both panels held key 62 for all eight reads at 1980-2060 ms | Both held 49 throughout | Both had no key throughout |
| --- | ---: | ---: | ---: |
| 20 ms | 5 | 0 | 1 |
| 10 ms | 5 | 1 | 0 |

In the first 20 ms replay both panels released key 62 at input
1948.98 ms. The fake port accepted the two releases 8.948 and
8.962 ms after the read began. **No new note was requested** before
the trace ended. There was no late attack in the MIDI queue to explain
that gap. At 1978.98 ms the pitch streak had lasted 20.424 ms. The
last three estimates were 37.147, 49.436 and 49.403 MIDI. Their spread
exceeded the 0.5 semitone limit. The next three windows also exceeded
it at 0.650, 0.617 and 12.297 semitones, then the streak broke.
These spreads were reconstructed from that first trace using the
runner's 1 ms tolerance. Later traces include the check directly.

All eleven other replays already held a key before that interval and
kept it. In one later 20 ms replay the key survived a 182.734 ms gap
with release set to 185 ms. These runs show why counting active keys
alone can mislead. The faster onset did not have to restart a note
in any of its six comparisons, and one held a key 13 semitones below
the usual one. These are control decisions. They cannot establish
the cause of the original hardware loss, the pitch that sounded or
what a listener understood.

### Quick speech on the instrument

Build 60 replayed saved speech through the open workstation. The
controller was a WAV. Only the PS-3300 played. Call stayed private.
Record the synth in mono through microAUDIO 722 input 1 at 192 kHz.
Check that the saved controller agrees with the reference to 0.000001
per sample, followed by silence. Use the lower-band measure above at
40 ms and `speech_return.pitches` at the same delay. The pitch medians
use only confident frames. Brightness uses 25 ms as above.

**Why both panels disappeared.** In the second Bright air replay of
passage 2, LEFT and CENTER released at input 1929 ms and never
restarted inside the 1800-2300 ms trace. RIGHT still held its five
keys. At 1979, 1989, 1999 and 2009 ms the wait had elapsed but the
pitch spreads were 12.98, 1.34, 0.62 and 12.27 semitones. Each
exceeded the 0.5 limit. The next reading broke the streak. There
was no missed MIDI deadline in this trace. In the first replay both
panels restarted at 2000 ms. The port accepted both within 2 ms.
That timing describes the handoff, not when the sound emerged.

Shortening onset alone from 20 to 10 ms gave 139.9 and 68.7 Hz
against 135 Hz. The second kept an old low key. Extending release
alone to 215 ms also left key 49 in one trial. In the offline phase
check, use 0 through 9 ms leading silence on passage 2 as above.
With 15 ms onset and 75 ms release, 76 of 80 decisions in the
1980-2060 ms interval were within one key of 61. The other four had
no key. The original gave 38 near and 62 sounding. This check chose
settings for a physical comparison. It cannot establish an improvement
on other speakers.

**What RIGHT adds.** On M03 with 10 ms onset, 185 ms release and
Bright air, repeat with the other mixer switches off. Use the
same rules and level ranges each time. Of 65 bright source windows,
LEFT and CENTER each had zero bright replies alone and zero together.
RIGHT alone gave 64, with a median high-band centroid error of
−985 Hz. All three gave 61, with an error of −1100 Hz. Only 14 were
within 500 Hz in each of those two runs. During the source's bright
windows, median 3000-7900 Hz power was −76.8 dBFS for the pair and
−57.4 dBFS for all three. Compute mean square with the same Hann
frames as `features`, correcting for window power, without scaling
each track to its peak. These are separate takes.

**Hardware comparison.** Start from Bright air (B). Change onset
and release to 15 and 75 ms (C). For [Quick speech](../scripts/measure/probes/quick-speech.json)
(Q), also multiply the three RIGHT follow scales by 1.20 and set
their hysteresis to two steps. The C to Q comparison tests those
two changes together. Play C, Q on passage 2, then Q, C, C, Q on
M03 and Q, C on passage 2. The earlier B runs are baselines. Use
no held input keys and Keep tuning. The app test compares the full
policy at +6 dB sensitivity with the replay recipe.

| Source and setting | Lower band dB at 40 ms | Pitch Hz there | Bright matches | Extended STOI at 40 ms |
| --- | --- | --- | --- | --- |
| Passage 2 B | −14.7 / −38.5 | 136.4 / weak | 14 / 15 of 17 | .1926 / .1832 |
| Passage 2 C | −7.1 / −4.6 | 137.0 / 137.4 | 13 / 14 of 17 | .1860 / .1744 |
| Passage 2 Q | −6.7 / −8.7 | 137.2 / 137.2 | 15 / 17 of 17 | .1705 / .1662 |
| M03 B | −38.6 / −38.7 | weak / weak | 13 / 13 of 65 | .3138 / .3779 |
| M03 C | −7.9 / −9.0 | 92.4 / 94.5 | 13 / 13 of 65 | .3877 / .3871 |
| M03 Q | −9.4 / −7.4 | 92.4 / 93.0 | 34 / 44 of 65 | .3832 / .3855 |

Use 3895-3965 ms on M03 (source −9.4 dB, 92.9 Hz) and 1980-2060 ms
on passage 2 (−6.8 dB, 135 Hz). The eight C and Q returns had no
sustained weak interval by the test above. They still differ in ways
this window misses. Extended STOI fell on passage 2. Keep the earlier
choices available and judge words separately on unfamiliar speech.

Across 24 completed Build 60 runs, 27510 reads included four skipped
places after wakes 5600, 6448, 6056 and 6954 microseconds late. All
four were in the first 64 reads. None was in the selected traces.
The trace reported no overflow, and the jobs reported zero late
ticks and zero speaker warnings. Timing skips remain open.

#### A repeat and another speaker

The signed Build 61 ran the same Q recipe on M03 and passage 2,
then Q, B, B, Q on F07. The first six runs covered 6604 reads with
zero skipped reads, late ticks or speaker warnings. The longest
reported wake delay was 2720 microseconds. The six before/after
edit-buffer pairs matched on every CC and all 112 mapped continuous
values (35 per panel and seven mixer controls). LEFT, CENTER and
RIGHT FINE read 536, 560 and 536 directly. This covers normal
completion from this starting patch.

| Input | Pitch in the gap, Hz | Bright matches | Median centroid error, Hz | Extended STOI |
| --- | --- | --- | --- | --- |
| M03 Q | 92.5 | 38 of 65 | −261 | .3889 |
| Passage 2 Q | 136.0 | 14 of 17 | +194 | .1699 |
| F07 B | not read | 17 / 19 of 94 | −1262 / −1190 | .5059 / .4884 |
| F07 Q | not read | 45 / 43 of 94 | −359 / −417 | .4822 / .4973 |

F07 was already development material. The centroid moved closer
while high-to-middle correlation dropped from .84 and .83 to .79
both times. All six controller tracks matched the reference before
trailing silence. A private word check used the first B and Build 61
Q recording of each phrase. The six embedded excerpts matched the
direct synth tracks sample for sample after resampling, cropping and
level scaling. The phrases are familiar. There is no listener score.

The lower voice still lacks narrow tones. Use the 1100-2500 Hz
test above at 40 ms. Trim the return to source duration **before**
the common 100 ms end margin, excluding the replay tail from both
tracks. This changes the frame counts from some earlier comparisons.
On the M03 solo run CENTER alone had 524 active frames but zero
passing the tonal test. LEFT and CENTER together matched two of
141 target peaks. All three matched zero. The Build 61 Q repeat
also matched zero. RIGHT masking CENTER cannot by itself explain
the loss. Check CENTER's octave independently of RIGHT's brightness.

#### When does a higher CENTER help?

Keep Quick speech unchanged on LEFT and RIGHT. Change only
`setup.panel_2.scale` from `ft8` to `ft4` in a custom replay. This
combination is experimental. The separate Raise CENTER one octave
choice in the window starts from Shared voice. Use the Build 61
source-duration cropping convention above at 40 ms. Include the
first Quick speech runs and repeat the low voices in the order
normal, raised, normal, raised. F07 had both normal takes first.

| Phrase | 1100-2500 Hz matches, normal → raised | 2500-6667 Hz matches, normal → raised | Extended STOI, normal → raised |
| --- | --- | --- | --- |
| M03 | 0, 0 → 27, 28 of 141 | 0, 0 → 0, 0 of 73 | .3889, .3830 → .3716, .3807 |
| Passage 2 | 0, 0 → 46, 42 of 122 | 0, 0 → 0, 0 of 10 | .1699, .1588 → .1606, .1769 |
| F07 | 158, 176 → 158, 170 of 323 | 0, 0 → 22, 22 of 153 | .4822, .4973 → .4619, .4695 |

On passage 2 the raised panel also matched 45 and 42 at 25 ms,
47 and 46 at 55 ms. None of the twelve returns had a sustained
weak interval. The higher register restores narrow peaks but does
not consistently improve the whole phrase. A useful next comparison
is to select the register for a phrase using its measured pitch
and peak spacing. Limit changes to gaps with no CENTER key held.
Check for a new audible jump and compare to both fixed registers
on the same source before using such a rule in Stage.

All 14 Build 61 runs including these eight additional comparisons
matched all 112 mapped 10-bit values and the CCs after a fresh pull.
There were 15658 reads, zero skipped reads, zero late ticks, zero
speaker warnings and no trace overflow. Each of the eight additional
runs showed two different Call stream IDs during replay and return.
All sampled callback counts equalled their muted counts. The handoff
can happen without a skip. This is a short test on one instrument.

#### Which harmonics stop dominating when CENTER goes up?

Recheck the raw PS-3300 returns above with all three mixer switches
on. Each pair has identical policy settings except for CENTER's
footage. Use the original source and the direct instrument track.
The controller recording matched the source within 0.000001 per
sample before trailing silence. Run the following for each register.

```sh
python3 -B scripts/measure/speech_return.py --harmonics --delay-ms 40 source.wav direct-return.wav
```

Crop the return to source duration. Use the same 100 ms end margin
and peaks as the 1100-2500 Hz test above. Pair each peak with the
source pitch at the same window centre. Divide peak frequency by
pitch. Keep the median of these ratios for the whole phrase. For
odd and even counts, require pitch above 200 Hz and a ratio within
0.2 of an integer so adjacent partials are easier to distinguish.
A hit needs a tonal reply within 100 Hz that rounds to that same
harmonic number using the **source** pitch. Missing replies count
as misses. Low pitches often have no eligible windows.

| Saved source | Odd matches at 8′ → 4′ | Even matches at 8′ → 4′ |
| --- | --- | --- |
| F07 Quick speech, first pair | 65 → 0 of 133 | 92 → 157 of 188 |
| F07 Quick speech, repeat | 50 → 0 of 133 | 126 → 170 of 188 |
| F07 earlier Shared voice | 54 → 0 of 133 | 101 → 154 of 188 |
| F02 earlier Shared voice | 25 → 0 of 76 | 41 → 79 of 93 |

At 25 and 55 ms the raised Quick speech takes each matched at
most one of those 133 odd windows. One peak count can conceal the
exchange. The first pair had **158** matches at either setting in
the broader test. The physical return is a sum. These measurements
cannot assign a peak to an individual panel.

**Choose once per saved phrase.** As a retrospective check, pick
4′ for a median ratio of at least 10, otherwise 8′. M03 and both
conversational passages chose 4′. F07 and F02 chose 8′. Count
source windows across the chosen whole takes, using each repeat
once. Average extended STOI equally over takes at a fixed 40 ms,
using the full source and the same number of delayed return samples.
Use the Build 61 crop for both sets, so the earlier counts differ
from comparisons that included trailing silence.

| Returns and setting | 1100-2500 Hz | 2500-6667 Hz | Mean extended STOI |
| --- | --- | --- | --- |
| Six Quick speech pairs, fixed 8′ | 334 / 1172 | 0 / 472 | .34668 |
| Fixed 4′ | 471 / 1172 | 44 / 472 | .33686 |
| Phrase choice | 477 / 1172 | 0 / 472 | .34487 |
| Five earlier Shared voice pairs, fixed 8′ | 233 / 1019 | 1 / 300 | .35388 |
| Fixed 4′ | 411 / 1019 | 39 / 300 | .34643 |
| Phrase choice | 395 / 1019 | 3 / 300 | .35289 |

This rule uses the full source and familiar development material.
It loses high peaks and fails to beat fixed 8′ on mean extended
STOI in either set. Keep it out of Stage. No audio was spliced.
No mid-phrase switch was tested. For a future live change require
silence and a released CENTER key first, then check the transition
by ear. None of these scores establishes word recognition.

**Try sharing the upper peak.** The [Shared peak probe](../scripts/measure/probes/shared-peak.json)
starts from raised Quick speech. Leave the pitches, cutoffs, mixer
levels and all of RIGHT alone. LEFT keeps two resonators on the low
vowel. Its third follows the strongest upper tone alongside CENTER.
This tests whether the unraised saw can bring odd harmonics forward
without opening the filter or permanently boosting the fifth.

Run the [offline logger](#check-a-new-mapping-before-playing-it) on
F07, M03 and passage 2. Compared with raised Quick speech, the only
changed log columns were LEFT resonator 3 and the write count. All
nine resonator settings varied while all three panels had keys and
positive levels. On F07 the planned LEFT third control moved from
83 at 4890 ms to 77 at 4900 ms while LEFT held key 76. The raised
baseline went from 64 to 63. These are control decisions only.
**Signed Build 62, two physical F07 repeats.** The saved controller
matched the source within 0.000001 per sample. The recording of the
instrument came from microAUDIO 722 input 1 at 192 kHz. Use 40 ms
alignment and the same window margin as above. The two earlier
raised takes are a historical comparison, not an interleaved trial.

| F07 | Odd dominant | Even dominant | 1100-2500 Hz | 2500-6667 Hz |
| --- | --- | --- | --- | --- |
| Quick speech 4′, earlier | 0, 0 / 133 | 157, 170 / 188 | 158, 170 / 323 | 22, 22 / 153 |
| Shared peak 4′ | 0, 0 / 133 | 171, 169 / 188 | 172, 170 / 323 | 21, 22 / 153 |

All nine resonator CCs varied on both runs. All three mixer levels
were positive together at 12 and 14 of 30 sampled instants. Those
samples establish control activity. A summed recording cannot prove
how much of each oscillator reached the output. Neither attempt
restored odd **dominance**. Two equally strong partials can each fail
the 55% threshold. Measure each partial independently before drawing
conclusions about its presence. Keep the probe experimental. These
counts do not score understood words.

**Where the fifth sits.** For F07, restrict the 1100-2500 Hz source
test above to order five. Keep only windows where the independently
estimated return pitch is within 100 cents of the source pitch. Show
the retained count so this condition cannot hide a bad pitch track.
With the same 40 ms alignment, measure each recording at its own pitch.
In each 30 ms Hann window sum power in the nearest FFT bin and one
bin to either side, separately for the first, fifth and sixth
harmonics. Take the median of each within-window dB difference from
the first. This avoids picking a single winner.

```sh
python3 -B scripts/measure/speech_return.py --partial-levels --delay-ms 40 source.wav direct-return.wav
```

| F07 | Retained of 87 | Fifth relative to first | Sixth relative to first |
| --- | --- | --- | --- |
| Source, across the retained subsets | 84-87 | −10.2 dB | −21.7 to −21.6 dB |
| Quick speech 8′ | 87, 86 | −8.8, −7.4 dB | −13.4, −12.6 dB |
| Quick speech 4′ | 87, 86 | −23.0, −22.8 dB | −6.1, −7.8 dB |
| Shared peak 4′ | 84, 87 | −19.6, −19.0 dB | −6.3, −6.0 dB |

The fifth exceeded the sixth in 87 and 81 retained windows at 8′,
zero in all four runs at 4′. The change in the fifth relative to
the first is consistent with a partial recovery under Shared peak.
The sixth remains much stronger than in the source. These are relative
levels in a mixture, with possible contributions from other tones and
noise. Try reducing CENTER alone before raising LEFT's cutoff. Keep
the registers fixed within a phrase and compare on the same source.

#### Does a quieter CENTER reveal the missing fifth?

Signed Build 63 used the saved F07 controller in the order Shared peak,
quieter CENTER, quieter CENTER, Shared peak. Only the CENTER level cap
changed, from 0.19 to 0.095. All three panels played. Direct returns came
from microAUDIO 722 input 1. All four runs returned to the same 112 mapped
10-bit values on fresh reads, with no notes held. Across 4,304 reads
there was one late tick, no skipped reads and no speaker saver warnings.
That short result leaves the longer timing question open.

| F07, 40 ms alignment | Both within 6 dB of source, out of 87 | Fifth error (dB) | Sixth error (dB) | Middle matches | Upper matches | Extended STOI |
| --- | --- | --- | --- | --- | --- | --- |
| Shared peak A1 | 1 | 7.91 | 17.34 | 170 | 18 | 0.4360 |
| Quieter B1 | 7 | 8.49 | 4.45 | 140 | 0 | 0.4085 |
| Quieter B2 | 6 | 8.43 | 5.45 | 88 | 0 | 0.4059 |
| Shared peak A2 | 0 | 7.34 | 17.36 | 172 | 22 | 0.4426 |

The median absolute errors compare the harmonic levels relative to the
first on windows with a matched pitch in **both** returns. A1 and B1
shared 85 windows. A2 and B2 shared 87. The hit count keeps all 87
eligible source windows in its denominator, including missing answers.
The middle and upper counts use the tonal peak test above. Reduced
CENTER suppressed the sixth but did little to bring the fifth back.
Keep the baseline. Try a different waveform at 8′ with the levels held
constant. A recording with no matched upper tonal peaks may still
carry noisy consonants.

#### Repeating the speech comparison

Use one source for four runs. Start and end with A so a gradual change
in the instrument is less likely to favor one setting. Keep the same
route, input gain, alignment and starting patch. Confirm notes have
released and the fresh 10-bit readback agrees after **each** trial.
Keep the input and completed job together in each local report as
`{"input": request, "job": completed_job}`. Use the saved controller
as the reference and the direct synth track as the answer. Verify
the physical input separately. The reports cannot establish routing.

```sh
python3 -B scripts/measure/speech_return.py --paired-partials --delay-ms 40 source.wav baseline.wav candidate.wav
python3 -B scripts/measure/speech_trial.py "$recordings" A1.json B1.json B2.json A2.json
```

The second command uses NumPy, SciPy and pystoi. It reuses the word
check's replay validation, checks the order and four distinct takes,
and requires one changed policy parameter. It rejects interrupted runs,
skipped reads and retained edits. Keep the reports and all WAVs local.

Read the result as a screen for the next experiment. The two trials
must both beat the best baseline joint hit count. If both trials lose
to both baselines in fifth or sixth error, pitch matches, either tonal
band, high-band centroid matches or extended STOI, keep A. If evidence
is incomplete or the hit counts overlap, repeat with a more discriminating
source. This rule is a design choice for this experiment. Two repeats
do not establish statistical significance. Before a change enters
Stage, try other speakers and run the blind word check on unfamiliar
material. None of these measurements counts understood words.

#### Which CENTER waveform carries the vowel?

Build 64 tested the next two hypotheses on the physical instrument.
Each comparison used the same local F07 controller, Quick speech at
8′ and a fresh pair of sawtooth references. First, use the
[Odd reed probe](../scripts/measure/probes/odd-reed.json), changing
only CENTER to REC 1. Then try PULSE with the same starting Quick
speech policy by setting `setup.panel_2.sg_waveform` to `pulse`.
The two reference pairs are separate because the physical returns vary.
The file controls the instrument. The recorded answer is the direct
microAUDIO 722 input 1 at 192 kHz. Call stayed private.

| Setting in recording order | Both levels within 6 dB, of 87 | Fourth peak, of 126 | Fifth peak, of 87 | Middle peaks | Extended STOI |
| --- | --- | --- | --- | --- | --- |
| Saw I, first | 15 | 119 | 39 | 160 | 0.4711 |
| REC 1, first | 38 | 0 | 85 | 100 | 0.4534 |
| REC 1, second | 50 | 7 | 81 | 112 | 0.4545 |
| Saw I, second | 14 | 92 | 62 | 157 | 0.4577 |
| Saw II, first | 16 | 108 | 42 | 154 | 0.4788 |
| PULSE, first | 9 | 47 | 64 | 115 | 0.4825 |
| PULSE, second | 6 | 88 | 53 | 146 | 0.4833 |
| Saw II, second | 13 | 101 | 40 | 146 | 0.4610 |

For the columns labeled fourth peak and fifth peak, restrict
`harmonic_match` to the indicated source order. Require a tonal return
within three bins and the same rounded harmonic order. A failed
peak match does not establish that a harmonic disappeared.
For REC 1, the source windows from 7.47 to 7.58 s met the joint
level criterion on both repeats and neither saw reference. In contrast,
from 0.39 to 0.60 s both saw references matched the middle peak where
neither REC 1 repeat did. The intervals include the width of each
overlapping 30 ms frame. They are useful listening cues.

Keep saw as the default. REC 1 is useful on the odd harmonics but
loses too many fourth peaks. PULSE improves the speech estimate in
this phrase but the sixth error rose to 14.48 and 13.54 dB from
12.83 and 11.26 dB on the respective saw references. Test the
fourth and fifth on different material before designing a switch.
Try steering LEFT's third resonator toward the fourth with CENTER
on REC 1. Compare that one change against unchanged REC 1 first.
Require recovery on the fourth without giving up the paired fifth
and sixth. Keep register and waveform changes out of sustained notes.

All eight takes used three panels. All nine resonator readings
varied. Across 8,611 reads there were zero skipped reads, late ticks,
trace losses or speaker warnings. The largest reported wake delay was
1,566 μs. Each ended with no notes held and a fresh matching read of
all 112 mapped values on the same route. Call remained on one muted
stream without underruns. The final saw repeat reported 49 note starts
versus 47 on each of the other seven. All eight traces over the
selected half second from 1.8 s had the same two note events by count.
The extra starts remain unlocated. Compare longer note traces before
attributing that difference to the analog instrument or the scheduler.

#### Which skips cluster around startup?

Of 24 Build 60 runs, the four single skips were at reads 9, 9, 11
and 64. The preceding timer calls took 15.91, 16.89, 15.53 and
16.05 ms. Each returned one event without fallback. The ten prior
air reports also include skips at reads 174 and 772. Two of the 33
earlier Duet reports had skips past read 1000. Do not treat startup
as the only cause. One possible variable to log is the private
Call stream generation. During replay the saved voice replaces the
mic input, and the [Call watcher](../crates/ps3300-audio/src/call.rs)
can reopen the output. The control monitor saw input changes while
the output stayed muted. The job reports do not timestamp those
reopens against the timer. No causal link has been established.

Build 62 tags the saved controller so a healthy muted Call output
can keep the same stream while the mic role changes. The default and
minimum window tests exercise the replay display, distinct mixer
positions, all nine resonators and the return to the mic check. The
signed workstation reconnected and the initial pull matched all 112
mapped values. With Transform open, the two F07 runs above kept the
same muted stream. The callback and muted-buffer counts advanced by
4,380 and 4,267 respectively with no underruns. Both jobs started 47
notes and released five remaining notes at stop. No notes remained
held. Fresh pulls before and after each run matched all 112 mapped
values on the same route. No speaker warnings or late ticks.

There were zero skipped reads in the first 1,076 reads and two
skipped places in the second run (1,074 reads). Neither expired
during measured work. The second report kept only the last incident,
at read 1,041. Its preceding timer wait took 16.269 ms with one
event, no interrupt, timeout or fallback. Wake delay was 6.358 ms,
work 96 µs and bookkeeping 2 µs. A Call reopen is not necessary for a
skip. This observation does not separate timer expiry from scheduling
delay, diagnose the first skip or demonstrate a dropped audio frame.

### Holding a vowel through an isolated peak

Use the [offline logger](#check-a-new-mapping-before-playing-it) twice
on the same 20 spoken excerpts. Start with
`crates/ps3300-app/src/app/stage_switch/harmonics.json`. In a private
copy change only `map.kind` from `follow` to `median_follow` on the three
`voice_f2_hz` rules. Leave the 3 ms smoothing and 50 Hz send limit alone.
The original log reproduced exactly. Across 19,621 ticks only the three
CENTER resonator columns and the write count differed between plans.

For each adjacent pair of readings, require a finite F2, a sounding
CENTER key and zero starts and releases on both rows. Across 13,189
such pairs, changes of at least eight CC steps in `c2` fell from 683
to 420, with fewer on every voice. Among them, 132 and 55 respectively
came back within two steps of the old value in the next four readings.
For this return count require the same conditions through all four.

Check the cost on sustained changes. Select jumps in the original log
with three readings on the old side and five on the new, each within
two steps of its side of the jump, under the same conditions. Of 59
cases the filtered control first came within two steps of the new
target on the same tick in 6, after 10 ms in 49, 20 ms in 3 and 30 ms
in 1. At 40 ms it was still within two steps in 58 cases. These are
controller targets. A brief real vowel can also be lost.

On F07 from 4820 through 4940 ms the filtered sequence was 83, 70,
82, 83 and 71. The first 83 carried over from before the window.
The excursion to 91 disappeared. At the fixed 40 ms alignment the
2033 Hz peak at 4895 ms corresponds to 4855 ms on the input, before
the original control reached 91 at 4880 ms. That later excursion
alone cannot explain the peak at this alignment. Both saved returns
used the original mapping. Keep the window on the original until the
alternative has been recorded and compared for speech clarity.

### Keeping a quiet vowel after a loud one

The room estimator learned every reading without pitch or hiss, even
when the voice detector treated it as a brief gap in the same vowel.
In a Talkbox test without keys, remove the pitch for three of every
ten readings during 1.2 s at -30 dBFS. Keep the level intact. Then
give it a steady pitch at -46 dBFS. At 1.6 s LEFT volume was 0 with
the gaps and 35 without them. Omitting the first three missing reads
after a confirmed voice from room learning restored the same volume.
The guard expires by 40 ms. With a -50 dBFS background after the
vowel, LEFT returned to 0 and the estimated noise ceiling to -44 dBFS.

Compare the original Harmonics policy before and after this change
with the [offline logger](#check-a-new-mapping-before-playing-it).
Use the original excerpt lengths for pitch scoring and the matching
recorded pairs for level checks. Keep the 40 ms allowance and the
10 ms spacing of `--plan`. Among reference frames whose LEFT pitch
matched within a semitone, count those with a nonzero LEFT volume.
Across the 20 voices this rose from 13,995 to 14,006 of 14,397. On
the two conversational excerpts it rose from 1,154 to 1,160 of 1,228.
Only mixer levels and total writes differed in the logs.

All three volumes stayed at zero on both plans in the 1,122 and
154 quiet frames respectively. For this check all three source bands
must stay below -40 dB relative to the take's peak summed band power
at the frame and the five readings on either side. The numbers are
overlapping frames. A nonzero volume can still be too quiet to hear.
On the first conversational passage at 4,990 ms the original low band
was -15.8 dB and the saved return 40 ms later was -41.4 dB, each
relative to its own take. LEFT's planned volume changed from 0 to 12.
Listen there on the next comparison. The saved hardware takes all
predate this change, so its effect on intelligibility is still open.

### Timing during the comparison

The first 22 Build 56 runs covered 286 seconds. Nine resonator controls
moved in each run. The app reported no synth stream faults or speaker
warnings. The tracked raw CC state matched after each run. This does
not verify every physical knob by readback. There were 240 skipped
input reads, four late cycles and two skipped MIDI grid positions.
The last four runs alone had 216 skipped reads and no skipped MIDI
grid positions. Both missed MIDI positions were in T1. The last trace
showed a 23.49 ms kernel wait against 9.96 ms requested. No missed
note was established.

In a separate test without ports, three threads each scheduled 30000
absolute 10 ms waits on the same Mac. The 95th percentile wake delay
was 4206 microseconds with ordinary sleep, 592 with the worker timer
and 562 with another timer offset by 3 ms. All three had outliers
over 10 ms. Load and shared scheduling influence these numbers.
Build 57 gives the policy its own timer and measures work from the
actual read start. With 1 ms of work and a 3 ms late wake, a regression
test now retains the next read. Validate with the new
[`read_timing` report](sound-lab.md#check-a-performance) on hardware.
All acoustic measurements above used the previous timer.

To isolate the scheduling decision, take the 1163 wakes at least 1 ms
late from the worker-timer trace. Feed each delay independently to the
old and new pacing calculations starting 2 ms before a grid tick with
1 ms of estimated and actual work. Count bypassed worker targets from
the next read plus its lead. The old calculation bypassed 484, the new
106. The explicit skip counter alone gave 378 and 106. Realignment
can move the target a whole tick before the minimum-gap check runs.
This experiment resets state between events. It does not estimate
the number of skips in a continuous show.

The 40 VocalSet runs had 781 skipped input reads and five late cycles,
with no skipped playback grid positions or reported audio stream faults.
The first 23 runs had 25 skipped reads and the last 17 had 756.
During that later period a separate 6000-wait probe gave 95th percentile
wake delays of 4415, 75 and 91 microseconds in the same order as above.
This supports testing the dedicated timer during an extended run.
Only the new build can separate wake delay from work in the live report.

Across all 84 runs, including the isolation and repeat takes, the
app reported restoring the starting raw CC values, releasing the
five held notes at stop and no speaker warnings. Recorded totals
were 1218 skipped reads, 15 late cycles and two skipped playback grid
positions in about 1008 seconds. These events overlap.

### Recovery after a slow read

The 33 saved Duet reports, ten Bright air comparison reports and six
additional speaker reports cover 52769 reads. Each of the seven
skips was a single place. In all seven, the preceding timer wait
reported one event, no fallback, no interrupt and no timeout. Time
inside the wait ranged from 14.873 to 18.765 ms. No place was skipped
during measured work. These timings include time the thread may have
spent descheduled. They cannot separate timer expiry from the time
to resume running, or show that a key went missing.

The Build 57 loop reset its deadline to the end of a late read. A
deterministic regression starts a read at 0 ms, writes at 1 ms and
stalls until 45 ms, with worker targets at 2, 12, 22 ms and so on.
Both versions resume immediately at 45 ms. The reset then scheduled
the following read at 60 ms even though a read at 50 ms would fit
the 5 ms minimum gap and reach the 52 ms worker target.

The revised loop keeps the 40 ms place for the immediate read, counts
the expired places at 10, 20 and 30 ms, then schedules 50 ms. It
does not replay old inputs. A second check finishing at 45 ms and
starting again at 46 ms attributes 1 ms to wake delay. The other
5 ms since the 40 ms place elapsed while the previous read was busy.
These are scheduler checks. The saved recordings cannot identify
which live delays were caused by this path.

### Sung notes after a missed read

The note tracker used to count time without a voice reading toward
confirmation of a new pitch. A stall could leave just one reading in
the onset window. That pitch passed the spread check by itself and
the old timer had already expired. A similar timer could change a
held note on the first reading back.

The Harmonics regressions in `speech_probes` use pitch readings from
two Reeds56 excerpts. Both saved mic tracks matched the source
samples at zero offset. Hold voiced level at -30 dBFS, remove selected
readings from the 10 ms grid and compare the resulting LEFT and CENTER
MIDI events with the complete grid. These gaps are injected. The saved
audio cannot establish which reads the original performance missed.

| Excerpt | Omitted times (ms) | Old decision after gap | Revised and complete grid |
| :--- | :--- | :--- | :--- |
| M03W | 2650, 2660 | Start key 56 at 2670 ms | Start key 57 at 2710 ms |
| W1 | 9580, 9590, 9600 | Replace key 60 with 62 at 9610 ms | Hold 60 until release |

The first pitch after a gap longer than the confirmation time starts a
fresh wait. Allow at least one 10 ms interval and 1 ms of tolerance.
This can delay a real change. After a simulated stall from 40 to 160 ms,
a sustained two-semitone change reaches the output at 180 ms and an
octave change at 260 ms. The old version took either at 160 ms.

With the full grid, all 22 Harmonics control logs and their voice
reports matched the preceding version byte for byte across 22,221
rows. This checks the controller decisions offline. Audible differences
and the frequency of these events on the instrument remain unmeasured.

### Cost of showing live latency

Every 25 policy ticks, Stage and the job each copied and sorted the
same history, up to 20,000 samples, on the thread that reads the voice.
That work falls inside `after_write_us`. They now share one median.
The policy reserves space at startup and copies the samples once per
refresh. It selects the median, then finds the 95th percentile in the
upper partition. The circular history stays in arrival order. The final
report still sorts after the run, providing a check on both ranks.

For a repeatable load, use the original F07 Harmonics log above. Both
saved mic tracks matched its input samples. Repeat the 975 rows eight
times without clearing the history. For each planned write in row
`k`, append the same invented delay `((k * 8191) % 20000) / 1000` ms,
counting rows from 1 across repetitions. Refresh on `k % 25 == 1`.
This uses the timing of control decisions only. No actual MIDI send
time can be recovered from those audio tracks.

The two calculations agreed on all 312 snapshots across 27,408
samples. Over the 86 refreshes with a full history the two sorts took
51,556,404 comparisons and selection took 5,165,297. In three optimized
local runs alternating which went first, median time per full refresh
was 335.8 to 349.6 microseconds for both sorts together and 25.7 to
27.5 for selection. These timings cover the statistics alone. Check
`max_after_write_us` and skipped reads on a long instrument run before
attributing any reduction in live skips to this change.

## Next listening experiment

1. Use a private reference phrase and retain its time-varying pitch,
   vowel peaks, breath and stress. Review the contour before sending notes.
2. Reproduce the survey settings on the connected unit and verify the
   three single notes first. Record their combination with the mic
   excluded. Compare the three peak regions and the unintended energy
   between them with the ordinary vocoder on the same phrase.
3. Compare against the best fixed three-key chord. Penalize unnecessary
   key changes and keep a key when the improvement falls below repeat
   variation. Use the measured response lag for each panel.
4. Keep Metal work outside the audio callback. Drop obsolete answers.
   Invalidate pending results on PANIC, instrument edits and route changes.
   Send only an admitted, bounded performance through the MIDI worker.
5. Let a listener choose which rendering is clearer and which feels
   more expressive. Track those preferences separately. Preserve the
   unmodified take for repeated comparisons.
