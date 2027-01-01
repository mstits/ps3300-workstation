# Hyper-modulation engine for the Korg PS-3300 FS: technical blueprint

**A design study of 2026-12-22, for engineers. Most of it is a proposal.** The measured figures stand. Of the packages it plans, the tree now holds the [send log](../crates/ps3300-midi/src/send_log.rs), the [spline curves](../crates/ps3300-core/src/spline.rs) and the [corner blend](../crates/ps3300-core/src/morph.rs) as code. No trajectory plays a spline lane yet. Where the text says "today", it means the code of that date. For what the program does now, read the [architecture](architecture.md) and the [tools](tools/README.md).

## The answer

**The engine can be built on the code that exists, and its first piece is a 1 ms pitch lane.** The synth follows a pitch control change in under a millisecond at full depth. The app holds it back today by sampling most motion on a 10 ms grid.

What the hardware allows:

- Pitch curves at one value a millisecond. Moves closer than 5 ms are sometimes not heard, so patterns that need every value stay at 5 ms or slower.
- Filter and resonator motion sent every 2 to 5 ms. Faster motion is smoothed away inside the synth: half power at 25 Hz for a resonator and near 39 Hz, provisionally, for the cutoff.
- Edit-buffer dumps at 20 a second land. 10-bit steps are measured for FINE, CUTOFF and the pots. Whole-frame use waits on `ten-bit-per-field` and on the open question in `docs/hardware.md`.
- Three independent voices, one a panel, from an outside controller or the app. The built-in keys sound LEFT only, and the responses of CENTER and RIGHT are not yet measured.
- A closed loop: the app already hears the synth and can score it.

What it rules out:

| Asked for | Fact | Nearest thing |
| :--- | :--- | :--- |
| MIDI 2.0 resolution | macOS lists every port as MIDI 1.0 | 10-bit fields inside the 41h dump |
| Property Exchange | Korg documents none. It could run over SysEx, so one probe settles it | Edit-buffer and program dumps, with Korg's published byte tables as the schema |
| 14-bit NRPN | Korg documents the data entry MSB only | The same dump |
| Every parameter every 1 to 5 ms | 112 continuous controls at 1 ms is 112,000 messages a second. The app's budget is 3,500 | Send a control only when it crosses a step |
| MPE or per-note filters inside the synth | Velocity, bend and pressure are ignored, and a panel has one setting for all its keys | The app receives MPE and deals each note to a panel |
| Speech or single high partials from the resonators | Q is about 4 | Vowel colours, moving peaks and, if a probe confirms them, notches |
| Audio to resonators "within milliseconds" | The voice analysis window alone is 15.4 ms | Level to volume in about 7 ms plus the microphone's delay, computed |

**Build first, in this order:** a log of every message sent, then the probes that decide the scheduler's constants, then the 1 ms spline lane, then the four-corner morph on perceptual axes. Pillar 5 breaks this into work packages.

## How to read the figures

Figures carry a source tag. An untagged one is arithmetic on tagged figures, a target or a proposed value.

- **[follow]** and **[1 ms]**: `reference/measured-response.md`, sections "How fast the synth follows a message (2026-12-22)" and "A control change every millisecond (2026-12-22)".
- **[NB]**: another section, named. **[HW]**: `docs/hardware.md`.
- **[22 Dec]**: read from this synth or this Mac on 2026-12-22 and not yet in the notebook. Package 0 adds these readings.
- **[Korg]**: Korg's MIDI Implementation, Revision 1.00 ([download page](https://www.korg.com/us/support/download/manual/0/991/5695/)). **[Chart]**: its MIDI Implementation Chart 1.00 ([download page](https://www.korg.com/us/support/download/manual/0/991/5378/)). Both were read from saved copies.
- **[code]**: the named file. **[computed]**: arithmetic. **[inference]** and **[unmeasured]** mean what they say.

A "span" is the app's 10 ms budget window. "CC" is a control change. "Dump" is the 41h edit-buffer SysEx.

---

## Pillar 1. Transport, ceiling, smoothing, scheduler and profiler

### 1.1 The link

**The bus is not the bottleneck. The app's CCs use 1.15% of it, and about 2.8% with dumps at 20 a second [computed].**

The synth enumerates as USB full speed, 12 Mb/s, on Apple's class driver, with every endpoint MIDI 1.0 [follow]. USB-MIDI 1.0 puts each CC in one 4-byte event packet and carries SysEx three bytes to a packet ([USB-MIDI 1.0 class definition](https://www.usb.org/sites/default/files/midi10.pdf), section 4, not reopened for this document). A full-speed bulk pipe moves at most 19 packets of 64 bytes, 1,216 bytes, in each 1 ms frame.

| Item | MIDI bytes | USB bytes | Bus limit a ms | App today a ms |
| :--- | ---: | ---: | ---: | ---: |
| One CC, multi-channel mode | 3 | 4 | 304 | 3.5 |
| One NRPN edit, single-channel mode | 9 | 12 | 101 | 1.1 |
| One 41h dump, all 141 controls | 740 | 988 | 1.23 | 0.02 (20 a second) |
| One MIDI 2.0 control change, not offered by this synth | 8 | 8 | 152 | none |
| 112 continuous controls by CC | 336 | 448 | 2.7 frames | 1 frame every 32 ms |

[computed from Korg's message layouts and `crates/ps3300-midi/src/scheduler.rs`. The 64-byte packet is assumed; the endpoint's own was not read.]

**MIDI 2.0 would buy resolution, not rate.** Its control change is a 64-bit packet with a 32-bit value ([MIDI 2.0 protocol specification](https://amei.or.jp/midistandardcommittee/MIDI2.0/MIDI2.0-DOCS/M2-104-UM_v1-1-1_UMP_and_MIDI_2-0_Protocol_Specification.pdf)), so at full speed it halves the message rate, 152 a ms against 304 [computed, before any framing]. It also adds host timestamps ([MIDI Association](https://midi.org/details-about-midi-2-0-midi-ci-profiles-and-property-exchange-updated-june-2023)). This synth offers no such endpoint, and its edit buffer holds 10 bits a control in any case [Korg].

The synth may take far less than the bus carries. A dump fills 16 packets and is heard 12 to 15 ms later than a CC, which fits about one 64-byte packet a millisecond [22 Dec, inference]. That ceiling would be 64 bytes a ms, not 1,216, and today's 33.8 (14 of CCs, 19.8 of dumps) would be about half of it. The `intake` probe tests this.

The app's limits are choices: 35 CC messages a span (`MAX_PER_TICK`), 20 dumps a second in a fine stream (`MAX_RATE_HZ` in `crates/ps3300-midi/src/fine_stream.rs`) and one dump every 50 ms for a pot that follows the live patch (`POT_FOLLOW_EVERY` in `crates/ps3300-midi/src/engine.rs`). The synth's own total ceiling is **unmeasured**. It followed 2,300 planned CCs a second beside a toggling control with no flip lost [follow].

### 1.2 What the synth does with a message

| Control | Smoothing in the synth | Heard against a note-on sent at the same instant | Send it |
| :--- | :--- | :--- | :--- |
| FINE, COARSE | None seen: a step lands inside the reader's 1.6 ms floor [follow] | 3 to 7 ms sooner [follow] | 1 ms for curves, 5 ms or slower for patterns |
| Mixer volume | Disputed: a 4.9 to 5.4 ms rise in one test, a pure delay in another [1 ms] | 3.6 ms sooner [22 Dec] | 5 ms, ramped by the app. No patterns yet |
| CUTOFF | About 4 ms from a rate ladder. Single steps do not fit one pole, so this is provisional [1 ms] | 5.9 ms sooner [22 Dec] | 2 to 5 ms |
| Resonator 1, LEFT | One pole, 6.3 ms [1 ms] | 3.4 ms sooner [22 Dec] | 2 to 5 ms |
| TEMPERAMENT pot, by dump | None seen [follow] | 8.5 to 9.8 ms later [follow] | One dump every 50 ms |
| WAVE FORM | To sawtooth at once; to triangle about 15 ms late over 11 ms [follow] | Not read | Event, with a lead |
| EM SUSTAIN | Acts on the next note, never on a held one [1 ms] | n/a | Before the note-on |

Everything else is **unmeasured** and stays on the 10 ms grid until profiled.

For a one-pole lane the share of a swing that survives is `1 / sqrt(1 + (2 pi f tau)^2)`. At tau 6.3 ms that predicts 0.95 at 8 swings a second, 0.84 at 16, 0.71 at 25 and 0.53 at 40 [computed].

Two hazards shape the design:

1. **Lost moves.** With FINE toggled every 5 ms or slower, every flip was heard. At 3, 2 and 1 ms, 19%, 26% and 32% went unheard [1 ms]. **Where they are lost is not known.** The app may have lost many itself: it counted 4,347 deadline wakes live, against 4,717 and 4,807 in two logged replays into a fake synth, and two toggles served by one wake cancel and send nothing [22 Dec]. The live run kept no send log. The mixer also missed moves at 10 ms, 34 of 60 heard, in one unexplained stretch [1 ms].
2. **A lost last value stays lost.** `OutputScheduler::stage` drops a value equal to the last one sent. If the lost message was the final one, nothing repeats it. No take has shown this happening [inference].

### 1.3 Smart Delta and the Priority Scheduler

**Decision: extend `OutputScheduler` in `crates/ps3300-midi/src/scheduler.rs`.** Its dirty matrix, dedupe and per-span budget stay. The 40 ms echo guard changes (d). Five additions:

**a. Step crossings.** A curve is a function of time. A lane sends when the curve crosses into a new 7-bit value, and at most once per its rate class. A curve can afford a skipped step.

**b. Reserved lanes.** The grid flush can spend the whole budget at the start of a span and starve a fast lane. So each 1 ms lane reserves 10 CCs and the grid drains only what is left:

```
grid_budget = max(0, tick_budget(layout) - 10 * (lanes at 1 ms) - 2 * (lanes at 5 ms))
```

`tick_budget` is 35 CCs in multi-channel mode and 11 in single-channel mode, where a panel CC costs three messages [code]. Phase 1 admits two 1 ms lanes in multi-channel mode, which leaves 15 a span for the rest. In single-channel mode one would leave 1, so the dry run refuses 1 ms lanes there.

**c. An age bound.** `take` sorts by priority, then channel, then CC number, and cuts at the budget. When more than 35 cells change every span, RIGHT's high-numbered controls can wait without limit [code, not observed]. The new sort key is:

```
(class 0 first, overdue before not overdue,
 if overdue: furthest past its limit first, then class
 if not:     class, then waiting longest,
 channel, cc)
```

| Class | Controls | Limit |
| ---: | :--- | ---: |
| 0 | Switches, selectors, channel on | always first |
| 1 | Channel volume | 10 ms |
| 2 | CUTOFF, PEAK, RESONANCE INT, FINE, COARSE, resonators | 10 ms |
| 3 | Other depths, rates and balances | 40 ms |
| 4 | SUSTAIN, and other envelope knobs once shown to act on the next note only | 40 ms, and before any note the engine itself schedules |

Overdue cells must go by age, not class: sorted by class, classes 1 and 2 refill a budget of 15 every span and some class 3 cells never leave [simulated].

**The bound, in spans, is the class limit plus `ceil(changing cells / budget)`,** plus any span that switches fill. With the pots on dumps, 76 continuous cells can change at once:

| Budget | Classes 1 and 2, bound | Classes 3 and 4, bound | Worst simulated, 3,000 spans |
| ---: | ---: | ---: | ---: |
| 35, no lane | 40 ms | 70 ms | 60 ms |
| 25, one 1 ms lane | 50 ms | 80 ms | 70 ms |
| 15, two 1 ms lanes | 70 ms | 100 ms | 90 ms |

A load over budget is coalesced: it refreshes slower and loses no final value. The dry run reports the bound for its load, and refuses a lane whose reserve does not fit.

**An exit check runs before the sort.** `SafetyLimiter::enforce` checks the patch being aimed for, not the values on the way there. The scheduler therefore checks each message against the values last sent for PEAK, RESONANCE INT, volume and channel switch on all three panels:

- A volume cut leaves before the PEAK or INT rise, or the channel on, that makes it necessary.
- A volume rise waits until the PEAK or INT fall, or the channel off, that allows it has left. That message moves to the front, so the rise cannot wait forever.

**d. Settle resend.** When a control has moved with gaps under 5 ms and then rests, its last value goes out once more on the first grid tick at least 5 ms later, past the dedupe and inside the budget. A newer value replaces it, and a hand on the knob cancels it. The mixer gets the resend at every rate until its losses are explained.

The hand needs a new echo guard. Today `accept_incoming` drops any CC within 40 ms of our own write to that cell, so a knob turned during the wait would be discarded and the resend would go out over it. The guard must compare values: an incoming value that matches one we sent on that cell in the last 40 ms is an echo, and any other is a hand. It is accepted, cancels the resend and updates the live patch. A hand that lands on a value we just sent is missed until its next step.

**e. A path rule for dumps.** A gliding field goes by whichever path has the smaller step. At 20 dumps a second the dump is finer only below 20 CC steps a second [computed]. The path never changes mid-move, because the two arrive 11 to 16 ms apart [22 Dec].

A dump carries every control, so a CC sent just behind one may be delayed or overwritten by the older value inside it [unmeasured]. **Until the `cc-behind-dump` probe passes, no 1 ms lane runs beside a dump stream.** Under this unit's pot table every pot move is a dump, so pots hold still while a 1 ms lane runs.

`MAX_PER_TICK`, the dump rate and the pot interval move into the unit profile. Until the profiler sets them they stay at 35, 20 and 50 ms. Afterwards each becomes half the highest rate that passed.

**Send-ahead.** Replace the single `ONSET_LEAD_MS` in `crates/ps3300-mcp/src/server.rs` with a table: none for pitch, mixer and WAVE FORM to sawtooth; 10 ms for a cutoff opening; 20 ms for a resonator and for WAVE FORM to triangle; 25 ms for a dump, which every pot move is; 30 ms for a large cutoff closing. The dump's figure is up to 12.5 ms later than a note [22 Dec] plus up to 10 ms of waiting for the next grid tick, rounded up. A resonator is 95% there after 18.9 ms [computed], and a full cutoff close took 20.3 to 21.9 ms [follow].

### 1.4 The hardware profiler

**Runnable today, with no new build.** `play_midi_file` with `channel_routing: true` sends each CC in a file at its own millisecond [1 ms]. Two scripts in `scripts/measure/` use it.

- `rate_ladder.py` writes the MIDI file and its plan. Each lane, FINE or CH 1 VOLUME, is toggled between two values for about 0.5 s a rung, slowest rung first, under one held key, and rests for 250 ms after each rung. By default both lanes run at 10, 5, 4, 3, 2 and 1 ms: 2,382 CCs over 10.0 s, never more than 10 in a span. `--lanes` and `--rungs` choose others.
- `rate_read.py play` plays the ladder and saves the take. It refuses unless two status reads 10 s apart show nobody playing. It keeps the patch from the status, sets LEFT to a plain sawtooth, and applies the kept patch again when it ends, fails or is stopped by a signal, never a preset by name. It saves no take when a key was played, control was lost or the playback stopped early; it last looks for the playback 0.2 s before the end, inside the last rung's rest. It cannot put the patch back after `kill -9` or once the person has taken control in the window; the kept file then holds it.
- `rate_read.py read` prints sent, heard and rest for each rung. Pitch is read once a cycle and level over one cycle, 0.48 ms on the ladder's key. A move is heard when the reading crosses between the two values. "Rest NO" means the rung's last move was lost. It refuses a take whose note stops before the ladder ends. "Not read" means no rung of the lane shows the control moving, so its loss is not known.

**What a count means.** A lost message also hides the next one, which sets the value already there, so one loss inside a rung takes two from the count.

**How accurate the counts are**, on synthetic takes (`test_rate_read.py`, both lanes, all six rungs, a slowly drifting pitch). Each row is 30 takes, seeds 1 to 30, and gives the least and the most missed in any one rung of a take, so another take can fall outside it:

| Moves lost | Timing of the rest | Noise under the note | Audible moves not counted |
| :--- | :--- | :--- | :--- |
| None | On the millisecond | 25 dB | None: every count exact |
| 30% at random | On the millisecond | 25 dB | None: every count exact |
| 30% at random | 0.3 ms rms off | 36 dB | None from 10 to 2 ms, 4 to 14% at 1 ms |
| 30% at random | 0.6 ms rms off | 36 dB | None from 10 to 4 ms, 0 to 2% at 3 ms, 0 to 11% at 2 ms, 23 to 39% at 1 ms |

A lost last move is reported in both lanes, and a rung that lost most or all of its moves does not stop the others from being read. No count in these 120 takes came out high. Two moves closer than one cycle read as none, so **a low count at 1 to 3 ms is loss, uneven timing, or both.** Noise 11 dB under the note is refused, not miscounted.

On the two kept takes of 2026-12-22 the reader gives the notebook's count on every FINE rung, 20 to 1 ms (134 of 166 at 3 ms, 342 of 500 at 1 ms), and on the mixer rungs at 40, 20, 10 and 5 ms. At 3 ms it hears 116 of 200 mixer moves where the notebook has 114, so allow a few moves there.

**`play` has been tested against a fake app only, and the ladder has not been played on the synth.** To run it, only while nobody is playing. A knob turned or a preset loaded in the window before the first status read leaves no time in the status, so ask first. A Stage policy or a take started in the window is not in the status either, but the app then refuses the set-up and nothing changes:

1. `python3 -I scripts/measure/rate_ladder.py ladder.mid`. The plan is `ladder.json` beside it.
2. `python3 -I scripts/measure/rate_read.py play ladder.mid ladder.wav`. The take lands in the app's recordings folder, and the command prints its path. If the patch could not be put back, it says so and names the file that holds it.
3. `python3 -I scripts/measure/rate_read.py read <the take> ladder.json`

This counts the moves that were not heard; only a send log can say where they went missing.

**The full profiler: `ps3300 --spike transport`.** It extends the existing spike in `crates/ps3300-app/src/spike.rs`, which already restores the edit buffer byte for byte and refuses to start while the app is up. Its sender must run on the worker's deadline wake, as MIDI-file steps do. `send_timed` cannot serve: it reports when a message left, but commands wait for the 10 ms grid. Package 2 adds an entry point, `send_at`, that takes messages with their times.

| Item | Sends | Passes when | Sets |
| :--- | :--- | :--- | :--- |
| `round-trip` | The edit buffer as 41h, 20 times at 1 a second, then 20 times at 20 a second | One 23h status per dump. Reports median and worst delay | Dump acknowledgement window |
| `repeat-loss` | FINE, then CH 1 VOLUME, at 10 to 1 ms, with the send log | Reports sent against heard per rung | Rate class per lane |
| `last-value` | 200 bursts of 5 moves at 1, 3 and 10 ms, each ending on a value held 200 ms | 200 of 200 rest where told | Whether the resend is needed |
| `cc-behind-dump` | FINE walking one step a ms on LEFT while RIGHT's pots move by dump at 20 a second | No pitch gap over 5 ms and no backward jump | Whether dumps and fast lanes may share the wire |
| `cc-latency` | 1,000 FINE flips and 1,000 note-ons, each timed from its send | A readout: the floor for every jitter target | Lead table |
| `cc-burst` | 15, 35, 56 and 112 different CCs at once, 20 rounds, read back by 11h | No field wrong | Span budget |
| `intake` | Growing blocks of CCs or dumps, then an 11h request | A reply every time. The slope is bytes a ms | Span budget |
| `dump-rate` | Dumps at 20, 40, 60 and 100 a second, alternating pitch | As many 23h as dumps, no 24h (busy), every step heard | Dump rate |
| `step` | Every continuous control at four step sizes | Every edge found | Smoothing table for all controls |
| `switch-settle` | Each switch and selector, 10 flips | Flips heard equal flips sent; clicks reported | Discrete rules in 2.2 |

The profiler stops on a key or knob from the synth, releases only its own notes and does not restore over the person's patch.

---

## Message format table

| Message | Bytes | Status | Probe if unverified |
| :--- | :--- | :--- | :--- |
| Panel CC, multi-channel mode | `Bm cc vv`, m = 0, 1, 2 for LEFT, CENTER, RIGHT | Documented [Korg]; measured here | |
| Mixer CC | `Bg cc vv`, g = Global channel less one | Documented; measured with Global at 1 only | None in Phase 1 |
| NRPN edit, single-channel mode | `Bg 63 uu`, `Bg 62 pp`, `Bg 06 vv`; uu = 0 RIGHT, 1 CENTER, 2 LEFT | Documented; measured [NB, "MIDI mode"] | |
| NRPN data entry LSB, CC 38 | `Bg 26 vv` after the triple | **Unverified.** Absent from Korg's text. In multi-channel mode it moved pitch at most 1.5 cents, with no trend [NB, "Phase 0 hardware spikes"] | `nrpn-lsb`: single-channel mode, LEFT COARSE at MSB 64, LSB 0, 32, 64, 96, 127, 11h after each. Honoured reads 512, 514, 516, 518, 519. Otherwise it stays 516 |
| Note on, note off | `9n kk vv`, `8n kk 00`, keys 48 to 96 | Documented; velocity ignored [Chart]; measured | |
| Damper | `Bg 40 vv`, Global channel | Documented; a longer release measured on LEFT | `damper`: one key a panel, 127, lift, then 0. Which panels sustain, and what clears it |
| All Notes Off, All Sound Off | `Bg 7B 00`, `Bg 78 00` | Documented on the Global channel. On channel 1, also this unit's Global channel, the kept 2026-12-12 records show all three panels silenced. The notebook and `docs/hardware.md` say LEFT only and need correcting | `notes-off-scope`: the pair on channels 1, 2 and 3 in turn |
| Channel pressure from the keyboard | `Dg vv` | Documented as transmitted. **Unverified here.** The app drops it | `key-pressure`: lean on one key three times and log channel, range and rate |
| Program change | `Bg 00 00`, `Bg 20 bb`, `Cg pp` | Documented; measured | |
| Device inquiry and reply | `F0 7E 7F 06 01 F7`; `F0 7E 0g 06 02 42 6E 01 01 00 03 00 01 00 F7` | Documented; measured [follow]. Third byte is the Global channel | |
| Edit-buffer request | `F0 42 3g 00 01 6E 11 F7` | Documented; measured | |
| Program request | `F0 42 3g 00 01 6E 1D bb pp F7` | Documented; measured: 2.4 to 2.9 ms [HW] | |
| Edit-buffer dump | `F0 42 3g 00 01 6E 41`, 732 packed bytes, `F7`: 740 bytes for a 640-byte image | Documented; measured landing at 20 a second [1 ms]. At 100 a second there were no clicks, but **whether each dump was applied is unverified** | `dump-rate` |
| Low bits of a dump's 10-bit fields | Two bytes a field, 112 fields | Documented. Measured for FINE, CUTOFF and pots. **Unverified for the other fields** | `ten-bit-per-field`: 16 neighbouring values under a held key; 12 or more distinct steps |
| Program dump | `F0 42 3g 00 01 6E 4D bb pp`, 732 bytes, `F7`: 742 bytes | Documented; the reply format measured. Side effect on the edit buffer **unverified** | `slot-write`: with the player's yes and the slot backed up |
| Status | `F0 42 3g 00 01 6E 2x F7`: 23 done, 24 busy, 26 parameter, 27 no data, 28 timeout, 29 data | Documented; 23, 27 and 29 seen. **24, 26 and 28 never seen** | `dump-rate` counts them |
| Modify flags, 7 bytes in the image | Korg recommends 0 when a computer sends | Documented; two seen set. Effect on a dump **unverified** | `modify-flags`: the same dump with flags at 0 and 1, read back |
| MIDI-CI Discovery, the door to Property Exchange | `F0 7E 7F 0D 70 02`, source MUID, `7F 7F 7F 7F`, identity, capability, size and path bytes, `F7`: 32 bytes | **Unverified.** Absent from Korg's text. This byte layout was not rechecked against the MIDI-CI specification | `midi-ci`: check the layout, send once, listen 3 s, compare the edit buffer before and after |
| USB MIDI 2.0 alternate setting | Descriptor, not a message | **Unverified.** macOS shows MIDI 1.0 only | `usb-descriptor`: read the full descriptor. No message is sent |
| Pitch bend, MIDI clock, Local Control | | Not recognized [Chart] | |

Korg's text gives 141 addressable controls: 43 a panel and 12 in the mixer, of which 112 are continuous. The code's CC numbers and dump offsets match it (`crates/ps3300-core/src/cc.rs`, `crates/ps3300-midi/src/sysex.rs`). Cords, TOTAL VOLUME and the voltage processor have no MIDI address. Phase 1 uses only documented rows.

---

## Pillar 2. Soft-synth paradigms on this synth

### 2.1 Sample-to-patch resynthesis

**Decision: solve on a model of this unit, then confirm on the synth.** Genopatch ([Sonic Charge](https://soniccharge.com/synplant)) and CMA-ES matching ([2026 paper](https://arxiv.org/abs/2603.15905)) search software synths. This synth yields at most 7,200 settings an hour: the take governor allows 1,800 s of sound an hour (`crates/ps3300-mcp/src/governor.rs`) at 250 ms a setting.

Data flow:

```
recording -> reader -> pitch and envelope in closed form
          -> waveform and footage by enumeration
          -> 15 to 21 knobs by least squares, then CMA-ES, on the unit model
          -> strips on the synth, one panel at a time -> whole-take confirmation
```

- **Model.** Grow `panel_power` in `crates/ps3300-core/src/voice_match.rs` into `unit_model.rs`: `P(f) = sum over panels of volume x source(f) x |dry - sum of 3 band-passes|^2 x lowpass(f)`. The fit behind it reproduced unseen settings on LEFT to 1.4 dB rms [NB, "Match: the voice's spectrum"]. The shipped constants have not been scored since, and the fit covers only sawtooth, C3, RESONANCE INT 1.0 and PEAK 0.
- **Nine resonators.** Fit the whole spectrum. Match does this and measured 3.6 dB rms on C3 against 6.8 dB for three formants repeated on each panel [NB, same section].
- **Score.** For each time slice, the mean absolute dB over 13 cells (harmonics 2 to 8, four bands above, and the octave and fifth below), averaged half and half with the level paths. A slice is the longer of 0.1 s and two analyzer frames.
- **Refinement.** Panel p aims at `T_p = T x M_p / (M_1 + M_2 + M_3)`. Candidates change every 250 ms inside a held note, each sent twice at least 5 ms apart. This needs a new job that writes live. Planned cost: 14 takes and about 227 s of sound for one target [computed, unmeasured].
- **Moving targets.** Factor the spectrogram into three spectra and three gains, one a panel, then solve the remainder frame by frame into lanes.

**Limits.** No per-key level, no cords, fixed resonator width. Chord targets are refused.

**Tests.** Recover a known patch from its own recording, scoring within two noise standard deviations of that patch replayed. Show that two panels add in power over 8 s takes. Compare the score's ranking of ten pairs of takes with a listener's.

### 2.2 Splines, MSEGs and 2D morphing

**Decision: monotone cubic segments on perceptual axes, evaluated at the moment of sending.**

For keyframes `y_k` at `t_k`, with secants `d_k`, Fritsch and Carlson's rule ([summary](https://en.wikipedia.org/wiki/Monotone_cubic_interpolation)) sets a tangent to 0 where the secants change sign. Elsewhere it limits tangents so that `alpha^2 + beta^2 <= 9`, where alpha and beta are the segment's two tangents over its secant. The curve passes through every keyframe and never leaves the range of its two neighbours. Catmull-Rom does: PEAK keyframes that top out at 0.74 reach 0.758, the speaker saver's line [computed]. A cubic Bezier ease with both handles inside the unit square gives hand-drawn segments with the same guarantee.

**Perceptual axes.** `blend_n` in `crates/ps3300-core/src/morph.rs` converts knob to physical, averages, and converts back:

```
knob = law_inverse( sum of w_i * axis(law(knob_i)) )     w_i >= 0, sum of w_i = 1
```

| Fields | Axis |
| :--- | :--- |
| Cutoff, resonators, MG rates | log Hz |
| Attack, decay, release | log ms |
| Volumes, SUSTAIN | dB, with a floor of -60 dB |
| FINE, COARSE, pots, MG1 pitch depth | cents |
| Fields with no measured law | knob units, and the dry run says so |

Zero needs a rule, or one silent corner breaks the blend: 0 is minus infinity dB, and a weight of 0 times that is not a number.

- For the mixer, CC 4 and under is the floor, -60 dB, as `VOLUME_DB` in `curves.rs` has it. For SUSTAIN, knob 0 is the floor; its law is read only down to 0.3, -13.2 dB [NB, "Envelope"], so the axis below that is extrapolated.
- A blend at the floor maps back to knob 0.
- A corner with zero weight is skipped, and a corner with all the weight passes through untouched but for the speaker saver and a switch still in its 50 ms hold.
- The time and rate laws need no floor: their curves stay above zero at knob 0 [code].

Halfway through a cutoff morph from knob 0 to 0.7, a knob-linear blend is 1.13 octaves off the octave midpoint. A knob-linear fade is still at -9.7 dB halfway [computed from `curves.rs` and the mixer table].

**Four corners.** Weights stay bilinear: `(1-x)(1-y)`, `x(1-y)`, `(1-x)y`, `xy`. A corner becomes a named snapshot that keeps its 10-bit values and survives a restart; today it is a 7-bit copy that dies with the app. Later: triangle weights for many points, and a vector envelope that keyframes the cursor.

**Discrete fields.** There are 29, and none can be blended:

- A switch or selector keeps its value until the heaviest other value outweighs it by more than 0.2, or until no patch with weight has it. It then takes the heaviest other value and holds it for at least 50 ms. Both figures are starting values.
- Between two values that means it flips over 0.6 and returns under 0.4. Among three or more, a value under 0.4 can stay: 0.3 stays against 0.4 and 0.3. Letting it go at 0.4 would let a shaking hand flip it again after every hold near the middle of the pad, where every weight is low.
- During the hold a value can stand that no patch with weight has. `Switches::waiting` says so, and `Morph::settled` stays false.
- A modulation switch folds into its depths and flips at zero. A channel switch folds into its volume and flips at silence.
- REVERSE is decided only by the patches that modulate the pitch, switch on and a depth above 0, by their weights scaled to sum to 1. When none does, all of them decide and it turns at once, with no lead and no hold, because it is not heard.
- SCALE and the sawtooth to triangle change showed no click on LEFT [22 Dec]. The other selectors wait for `switch-settle`.
- A continuous wave morph needs two panels crossfaded on the same notes.

**The speaker saver steps.** Every blend goes through it, and its caps are steps. It counts a panel as hot by its channel switch, PEAK and RESONANCE INT, never by its volume. When a third hot panel's channel comes on at silence, at the first weight above 0, the other two drop from the cap of CC 100 to CC 88 at once. They go back when the weight reaches 0. The saver is left as it is, because this errs on the quiet side. Gliding the cap over a few ticks is open.

**Tests.** A property test over 2,000 random keyframe sets finds no sample outside its neighbours. A dry run samples the curve and catches a saver hit that two calm keyframes hide: today `trajectory_dry_run` looks only at keyframes. On the synth, a morph's heard cutoff path matches the log Hz line within the reader's error.

### 2.3 Formant and pseudo-spectral animation

**Decision: drive the nine resonators from the existing policy runner (`crates/ps3300-core/src/policy.rs`), through the Match solver.**

| Animation | Method | Limit it respects |
| :--- | :--- | :--- |
| Vowel morph | A table of F1 to F3, interpolated in log Hz along a path, rendered as a 28-point envelope and handed to `VoiceMatch::follow` | A 7-bit step is 69.4 cents; one vowel to another is at most 25 steps on a band [computed] |
| Harmonic follower | Band k at `n_k x` the pitch that sounds, per panel | Single partials stand out only below the 8th [computed] |
| Peak sweep | Three bands at a fixed ratio, moved by one motion, with a phase per panel and a reset on a key | Half power at 25 Hz |
| Notch sweep | Bands 1.5 octaves apart | The model predicts a dip of about 30 dB. Its fit never saw below 28 dB, so **unmeasured** |

Bands for notes the engine plays leave 20 to 25 ms ahead of the note. Bands for keys the person plays land after the attack.

**Tests.** `reso-step-all`: every band on every panel, alone and all nine together. `reso-swing`: the predicted 0.84 at 16 swings a second. `notch`: a dip of at least 15 dB, before any notch preset ships.

### 2.4 Three voices, MPE and stacked modulation

**Decision: one panel is one expressive voice, and the workstation is the MPE receiver.**

Data flow: controller, inbox, key dealer, panel, lanes.

- **Dealer.** A new `crates/ps3300-core/src/deal.rs`, called where the worker reads keys. Rules: copy, split, top, bottom, rotate, free, by channel, and by tuning. Rotating 16th notes at 120 BPM leaves each panel 375 ms between its notes.
- **Inbox.** `crates/ps3300-midi/src/controllers.rs` drops note-off, bend and channel pressure today. A second queue keeps them. The mapper also reads the manager channel's bend and range messages ([MIDI Association](https://midi.org/community/midi-specifications/how-midi-mpe-pitch-bend-works)).
- **Bend.** FINE at 1 ms. A vibrato of 30 cents at 5 Hz peaks at 0.94 cents a millisecond, inside FINE's 1.5 cent step. COARSE carries more, up to 7 semitones each way, in steps of about 11 cents. MPE's default range is 48, so the mapper clamps.
- **Pressure** goes to volume or cutoff, **CC 74** to cutoff or resonators, **velocity** to cutoff and attack.
- **A fourth note** shares a panel, which follows its newest note.

The built-in keyboard always sounds LEFT, and Local Off is not recognized [Chart]. An outside controller can reach all three panels.

**Stacked modulation** takes CLAP's rule that the value heard is the parameter plus its modulation ([events.h](https://raw.githubusercontent.com/free-audio/clap/main/include/clap/events.h)):

```
heard = clamp( (owning Set, or base) + sum of Adds )     on the control's perceptual axis
```

- The base is what the person set. It is saved, shown and undone.
- A policy, clip, pad path or MPE finger is a source. Stopping one removes only its own part.
- Switches, pots and a pitch held by a beat servo have one owner and no sum.
- A hand on a synth knob silences the other writers on that control until 500 ms after its last move. Package 3's value-comparing echo guard is what lets the app see that hand.
- A person's drag on the pad commits to the base on release.

This grows from `RunRestore` in `crates/ps3300-core/src/policy.rs`.

**Tests.** Two sources on one control, then one stopping. A hand mid-run. The largest offsets, clamped.

### 2.5 Clip player and patch mutator

**Clip player.** A new `crates/ps3300-core/src/clip.rs`, played in the worker beside `SequencePlayer`.

- Polyphonic step lanes and Euclidean lanes: step i plays when `(i * k) mod n < k`, which gives `x..x..x.` for 3 in 8.
- Probability comes from the seeded generator already in `motion.rs`.
- A lock is a source in the modulation layer. It leaves with or ahead of its note by the lead table, and its return gets the settle resend. Trill and gate locks stay at 5 ms or slower.
- The compiler counts CCs per span and refuses, or spreads, a pass over its share, 16 a span by default.
- The synth has no MIDI clock. A clip follows the app's tempo, an outside clock or, later, a held beat between two panels. Launches use the scenes' next-beat rule.

**Mutator.** A new tool, `mutate_patch`, beside `crates/ps3300-mcp/src/region_tools.rs`. It proposes, checks, then auditions:

1. Operators work in axis units: random step, section crossover, panel swap, and toward or away from a rated sound.
2. Checks run before anything is sent: speaker saver, predicted level under the guard, tuning locked by default, attack that fits the audition, no channel-off patch, and no panel with both PEAK and RESONANCE INT at CC 96 or over. Self-oscillation is **unmeasured**.
3. A batch of eight lands on the morph pad. The person drags among them while playing, and keeps a blend as the next parent.

**Tests.** The Euclidean patterns, the worst span under the largest lock, and each event that ends a clip, mid-pass. For the mutator, one rejected candidate per check, with nothing sent.

---

## Pillar 3. Closed-loop calibration and auto-sampling

**State.** Pitch is the only quantity calibrated on this unit. Cutoff, resonator and envelope laws were read mostly on LEFT, no tool calls the per-panel curve fitter (`crates/ps3300-core/src/curve_fit.rs`), and the atlas is empty.

### 3.1 The loop

```
plan cells -> worker sends, time logged -> audio hub ring -> reader
   ^                                                          |
   +--- next cells where fits disagree <- fit per panel <-----+
                                              |
                               unit profile: laws, latency, limits
```

**Pitch.** Keep the spectral reader. Published bias for its Hann window and zero padding is at most 0.020% of a bin ([Abe and Smith, Table 1](https://ccrma.stanford.edu/files/papers/stanm114.pdf)), which is 0.016 cents at C4 [computed]. Two changes to `calibrate_tuning`:

- Read each key twice in mirrored order, so steady drift cancels.
- Refuse a correction smaller than the read's own error.

A single key cannot be set to 0.2 cents: its pot moves in levels of about 0.95 cents [NB, "Wide pot tables"]. FINE's 0.19 cent step moves the whole panel.

**Filter and resonators.** Hold a key, jump to random settings and fit the response over all harmonics. This method gave the 1.4 dB on LEFT. Run it on all three panels, then extend it to PEAK, RESONANCE INT and the six waveforms.

**Level.** The model predicts shape today, not level, which needs a new fit. An automatic loudness hold during morphs waits for that and for the mixer's lost moves.

**Drift.** A background reader takes tuning readings from steady notes the person plays anyway, with an offset and an uncertainty for each key. It needs 400 ms of held note when one panel sounds, and 1.15 s to tell two panels apart. It writes nothing unless the person switches it on in the window.

### 3.2 The sampling job

**Decision: one job and one store, shared by calibration, resynthesis and the mutator.** `explore_region` today spends one take on a point, at most 360 an hour. The new job packs many cells into one take of up to 120 s:

- A cell is 250 ms until the cell-length probe says shorter is safe. That is at most 7,200 an hour [computed].
- Each cell is timed from the logged send and read from 35% to 90% of its length.
- Every twelfth cell repeats the base patch, which measures drift and noise inside the take.
- Runs append to their own file and keep the audio.
- Later batches go where refits of the model disagree most, and stop when the error on a held-back take reaches the repeat noise.

One warm pass over three panels is planned at 33 takes and 24 minutes of sound [computed, never run].

**Tests.** The cell-length probe plays 40 settings at 100, 150, 250 and 400 ms against a 1 s read, and passes within 1 dB rms. The fit passes at 2 dB rms or better on a take it has not seen, on each panel. It must first recover the known laws of the demo synth in `crates/ps3300-audio/src/model.rs`.

### 3.3 Live audio to parameters

Today voice level reaches the volume in 31 ms and a vowel reaches the resonators in 46 to 54 ms [HW].

- **Level.** A follower that runs on each audio block, 2.67 ms at 192 kHz, with a 1 ms attack. Predicted: about 7 ms to the synth's output plus the microphone's delay [computed]. Test: a click to half duck in under 15 ms.
- **Vowels.** A 15.4 ms pitch window sets the floor.

---

## Pillar 4. Threads and queues

**Decision: keep the MIDI worker as the one owner of the port and of the synth's state, and migrate it in steps.**

Today `ps3300-midi-worker` runs a 10 ms grid with `std::thread::sleep`. Across four runs on this Mac, 36 to 63% of ticks woke 2 to 5 ms late [22 Dec]. The worker takes the state lock and several mutexes in each send step [code]. It already wakes between ticks for notes and MIDI-file steps.

```mermaid
flowchart LR
  subgraph CTRL["Control side: ordinary threads, locks allowed"]
    WIN["Window (egui)<br/>frame on demand"]
    MCP["MCP server and jobs<br/>tokio, 127.0.0.1:3300"]
    ST["Live patch, undo, scenes<br/>owner: control side, RwLock"]
    LAY["Modulation layer<br/>base + sources"]
  end
  subgraph ANA["Analysis"]
    POL["Policy runner<br/>100 Hz"]
    BLK["Block analysis thread<br/>one pass per 2.67 ms block"]
  end
  subgraph RT["MIDI worker: the only owner of port and synth state"]
    GRID["10 ms grid<br/>commands, incoming, morph"]
    WAKE["Deadline wakes<br/>notes, MIDI-file steps"]
    LANE["Spline lanes<br/>up to 1 value a ms, 2 lanes"]
    SCH["OutputScheduler<br/>dirty matrix, dedupe, 35 a span"]
    SET["Reserved lanes, age bound,<br/>settle resend, exit checks"]
    WIRE["wire(): last_dump, follow_cc"]
  end
  LOG["Q3: send log, counters<br/>atomic ring"]
  USB["CoreMIDI, USB full speed"]
  SYN["PS-3300 FS"]
  HUB["Audio hub ring<br/>60 s, atomics"]
  GRD["Level guard<br/>every 20 ms"]
  CTL["Other controllers"]

  WIN --> ST
  MCP --> ST
  WIN -->|"command queue (mpsc)"| GRID
  MCP -->|"command queue (mpsc)"| GRID
  ST -->|"read each flush"| GRID
  ST -.-> LAY
  LAY -.->|"Q1 latest-value matrix, atomics"| SCH
  WIN -.->|"Q2 timed events, ring"| LANE
  POL --> ST
  BLK -.->|"Q1, Q2 stamped with audio time"| SCH
  GRID --> SCH
  WAKE --> SCH
  LANE -.->|"on step crossings"| SCH
  SCH --> WIRE
  SET -.- SCH
  WIRE --> USB --> SYN
  WIRE -.-> LOG
  LOG -.-> WIN
  LOG -.-> MCP
  SYN -->|"audio"| HUB
  SYN -->|"MIDI in (mpsc)"| GRID
  CTL -->|"inbox"| GRID
  HUB --> POL
  HUB --> GRD
  HUB -.-> BLK
  GRD -->|"PANIC"| GRID

  classDef exists fill:#e8eef7,stroke:#34506e,color:#111
  classDef new fill:#fff1d6,stroke:#b36b00,stroke-dasharray:5 3,color:#111
  class WIN,MCP,ST,POL,GRID,WAKE,SCH,WIRE,USB,SYN,HUB,GRD,CTL exists
  class LAY,BLK,LANE,SET,LOG new
```

Solid lines and blue boxes exist. Dashed lines and amber boxes are new.

| State | Owner | Everyone else |
| :--- | :--- | :--- |
| Port, `last_dump`, `last_sent`, reserved budget | Worker | Published copies, read only |
| Live patch, undo, scenes | Control side | Worker reads. In the target it uses `try_read` and never waits |
| A field under a lane, stream or servo | That run, by claim | Refused, or a hand takes it back |

**Queues.** Q1 is a 16 by 128 matrix of `AtomicU8` with dirty words: the latest value wins, as `stage` works now. Q2 is a single-producer ring of timed events, one per producer; when full it refuses and counts the refusal. Dumps stay inside the worker. Q3 carries the send log and counters back. Standard atomics suffice, as in `crates/ps3300-audio/src/ring.rs`; no queue crate is needed.

**Migration.** Each step ships alone:

| Step | Change | Shows it worked |
| :--- | :--- | :--- |
| S0 | Send log, lateness buckets under 1 ms, time per tick stage: Package 0 | Baseline in the notebook |
| S1 | Staged sleep in `RealClock::sleep_until`: half of what is left, then the rest: Package 3 | 99% of ticks under 0.25 ms late over an hour |
| S2 | No lock waited on anywhere in a grid tick: Package 3 | A state lock held 50 ms delays no message already due |
| S3 | Timed CC events, the spline lanes: Package 4 | The same 50 ms lock with a lane playing |
| S4 | Q1, then an analysis thread on audio blocks, stamped with audio time plus a fixed delay | Spread from microphone sample to CC under 1 ms |
| S5 | A real-time thread class, then packets stamped ahead through `coremidi` 0.9.2 | Only if `cc-latency` shows jitter that S1 leaves behind |

A staged sleep needs no `unsafe`. Its probe woke at worst 0.046 ms late over 1,000 wakes; two other runs had single wakes of 0.55 and 1.1 ms [22 Dec]. A time-constraint thread's worst was 0.034 ms over 21,100 wakes [22 Dec], but it needs an exception to `unsafe_code = "forbid"` in `Cargo.toml`, which is not decided. Nothing is scheduled from the audio callback, which exists only while an input is open.

**Rules that must hold through every step:**

- One process owns the port, and every message updates `last_dump` through `wire`.
- The person comes before every job.
- The speaker saver is checked where values leave. It depends on nine values together, PEAK, RESONANCE INT and volume on each panel, plus the channel switches, so the order counts both ways: a cut before the PEAK rise that needs it, a volume rise after the PEAK fall that allows it. Section 1.3c has the check and Package 3 builds it.
- A lane wake waits on no lock and allocates no heap memory in the app's own code. Today `OutputScheduler::take` builds and sorts a `Vec` on each drain and `send_spaced` copies each message into one [code].
- PANIC, a lost port, a shutdown, a new playback and the window taking control each end a lane.

---

## The window and the MCP surface

### The window

**Decision: turn Stage's body into a deck of live figures drawn from this instrument's own shape.** The window of that date prints motion as numbers.

| View | What it shows | Needs |
| :--- | :--- | :--- |
| RINGS | Three rings of twelve for the 36 tone generators. A bead rides each spoke where two panels beat, and the hub shows target against heard rate | Nothing new in the engine |
| STREAMS | Every moving control as a live trace, with CCs a second against "app budget 3,500", dumps a second and late ticks | The live patch now, the send log next |
| NOTES | In plain words: what is running, what was measured, what just happened | Nothing new |
| PEAKS | Nine resonator peaks as asked, against the spectrum heard | The model made public. Model line hidden outside sawtooth, INT 1.0, PEAK 0 |
| MORPH | The four-corner pad, corners by name, the path just travelled and the spline lanes over time | Packages 4 and 5 |

Build RINGS first. Every feed it needs is already public on `Engine`. Three rules:

- Views add no height: they share Stage's three frames, and the first snapshot is at the 900 by 600 minimum.
- They stay read-only until armed, and an armed drag is one undo step.
- Asked and heard are drawn differently. RINGS draws its predicted beat as a band, because one cent between two panels at C3 is 4.5 BPM [computed] and calibration drifts.

### The MCP tools

The [tool list](mcp-tools.md) has what the server offers now.

| Change | What an assistant gains |
| :--- | :--- |
| `get_synth_status_and_patch` gains `wire` and `presence` | CCs and dumps a second, losses, unacknowledged dumps, and how long since a person touched the keys, a knob or the window |
| `play_trajectory` gains `lanes`, `smooth` and `bezier` | 1 ms splines, with a dry run that returns the worst span, every saver hit and every value it would skip |
| `morph_xy` gains named corners and a glide time | A pad that a second session can find again |
| New `mutate_patch`, `clips`, `resynth_propose` | A proposal with a predicted result and a reason for each field. All dry-run first |
| Every result separates asked, sent and heard | A sent message is never taken for a sound |

Sounding calls check `presence` themselves; window use leaves no time stamp today.

---

## Pillar 5. Phase 1 plan

**Phase 1 ends when a person can drag a four-corner pad while a 1 ms pitch spline runs, and the log and the recording agree on what happened.**

Every new test must first fail with the change switched off. Every package passes `cargo check --workspace`, `cargo test --workspace` and `cargo clippy --workspace --all-targets` with no warnings.

### Package 0. Send log and presence

- **Change** `crates/ps3300-midi/src/engine.rs`: record each message in `Worker::wire`, the last point before the port, with time, kind and bytes. A dump logs its length and a checksum. Add lateness edges at 0.1, 0.25 and 0.5 ms (`LATENESS_EDGES_MS` starts at 1 today) and the time each stage of a tick takes. Add a time stamp for window actions and one "idle for" answer covering keys, knobs and window.
- **Change** `crates/ps3300-mcp/src/server.rs` to report both, and `crates/ps3300-app/src/app.rs` to stamp window edits.
- **Add** the [22 Dec] readings to `reference/measured-response.md`. Correct the All Notes Off finding there and in `docs/hardware.md`.
- **Accept:** on the fake synth, a 2,382-CC ladder logs every message the fake received, in order. The log adds no tick lateness beyond the spread of three runs without it. A sounding call right after a window click is refused. A wake 0.3 ms late on the scripted clock counts in the 0.25 to 0.5 ms bucket. An hour's baseline of lateness and stage times is in the notebook before the staged sleep lands.
- **Depends on:** nothing.

### Package 1. The complete message map

- **Change** `crates/ps3300-midi/src/messages.rs` (parse channel pressure and bend), `engine.rs` (match each 41h to its status, warn on a refusal or silence, compare the Global channel with the identity reply) and `sysex.rs` (warn when a reserved byte is not 0 or the data revision is not 2).
- **Add** `docs/midi-messages.md`: the table above, kept current.
- **Accept:** a test asserts that all 55 CC numbers and all 112 ten-bit offsets match Korg's tables. A fake synth that answers 24h produces one warning naming the dump. A mismatched Global channel is reported and corrected.
- **Depends on:** 0. The silent probes `midi-ci`, `usb-descriptor` and `modify-flags` run here.

### Package 2. The stress-test harness

- **Change** `crates/ps3300-app/src/spike.rs`. **Add** `crates/ps3300-app/src/spike/transport.rs`. `scripts/measure/rate_ladder.py` and `rate_read.py` (section 1.4) are in place.
- **Change** `crates/ps3300-midi/src/engine.rs`: `send_at`, a list of messages with their times. The worker counts each as a deadline and sends it through `wire`, outside the span budget, for the harness only. It sends both messages when one wake serves two, so `repeat-loss` also runs through `play_midi_file`, where the app can cancel a pair. The difference is the app's share.
- **Run order:** `repeat-loss`, `last-value`, `cc-latency`, then `round-trip`, then `cc-behind-dump`. Those five set the scheduler's constants. The rest follow.
- **Accept:** a message due between two ticks leaves between them, on the scripted clock. Against a fake synth that drops every seventh message, the harness names each lost one. A key press in the 10 s listen, a key mid-run and a knob mid-run each stop it, with no restore. On the synth, each item writes a JSON result with the wake lateness of its own span.
- **Depends on:** 0 and the acknowledgement half of 1. The audio items need the synth warm and idle.

### Package 3. Scheduler: bounds, exit check and resend

- **Change** `scheduler.rs`, in this order: the value-comparing echo guard, the settle resend, classes with the overdue key, lane reservation, the exit check. Fixed arrays replace the `Vec`s in `take`.
- **Change** `engine.rs`: the staged sleep in `RealClock::sleep_until`, and no lock wait in a grid tick. A step that finds the state locked carries its work to the next tick.
- **Accept:**
  - 76 cells changing every span stay inside the stated bound at budgets of 35, 25 and 15, and so do 112 on a unit with no pot table.
  - In single-channel mode a 1 ms lane is refused, and the grid budget is never negative.
  - At a budget of 15 no message leaves a hot panel over its volume cap, with PEAK rising as volume falls and with PEAK falling as volume rises.
  - A burst whose last message the fake drops ends on the right value 5 to 20 ms later.
  - A knob CC 10 ms after our last write wins: no resend goes out and the live patch holds the knob's value. An echo of our own value changes nothing.
  - A state lock held for 50 ms delays no message already queued and no note already due.
  - 99% of ticks are under 0.25 ms late over an hour. The best run had 30.9% under 1 ms [22 Dec].
- **Depends on:** 0. `last-value` confirms whether the resend can later be narrowed.

### Package 4. The 1 ms spline modulator

- **Add** `crates/ps3300-core/src/spline.rs`: monotone cubic and Bezier segments, and a solver that returns the next time the rounded value changes. Each segment is monotone, so bisection finds it.
- **Change** `crates/ps3300-core/src/trajectory.rs`: an optional `lanes` list of panel, field and points. Saved gestures load unchanged.
- **Change** `crates/ps3300-midi/src/runner.rs`: `next_due` returns the earliest of the next note, the next crossing and the end. A crossing under 1 ms after the lane's last send waits for the 1 ms mark and takes the curve's value at that moment.
- **Change** `engine.rs`: a branch of its own for lanes in `between`. A crossing must not go through `trajectory()`, which takes the state write lock and updates the status, nor through `send_step` and `flush`.

```
on a wake at time now:
  for each lane due:
    v = round7(spline(now - start))          // the real time, not the time planned
    if v != last_sent(lane): send that cell past its hold, mark it sent, count it in the reserve
  next wake = min over lanes of max(next_crossing, last_send + 1 ms)
```

**The grid must not undo a lane.** `flush` stages the whole live patch every time, and a dump is built on it, so either would put the lane's field back to its old value.

- During the run, `OutputScheduler::hold` keeps the grid off the lane's cells. `release_held` clears every hold, so the lane's are set again at each flush, as the pots' are. Any dump built meanwhile takes the lane's current value.
- The run makes no undo step. The person's own sound is kept beside what sounds, with the value from before the run.
- However a lane ends, a value goes into the live patch before its claim and hold are released, on the first grid tick that gets the lock:

| Ending | Value the live patch takes |
| :--- | :--- |
| Normal end | The curve's final value, sent if it was not already |
| PANIC, a new playback, a lost port, a shutdown, the window taking control | The value last sent |
| A hand on that knob | The hand's value. Nothing more is sent |

Phase 1 lanes cover FINE, COARSE, CUTOFF and the three resonators, none of which the speaker saver reads. A lane drives one control; a glide split across COARSE and FINE waits for a probe.

- **Accept, on a scripted clock:** a wake 3 ms late sends the curve's value for that moment. Two lanes and a full grid load never pass 35 a span. PANIC, a new playback, a lost port, a shutdown and the window taking control each end a lane mid-run, and so does a hand on its knob. The value in the table above still stands 100 ms after the end and after a later pot dump. A state lock held for 50 ms does not delay a lane, and a counting allocator sees no allocation on a lane wake.
- **Accept, on the synth:** FINE walking a step a millisecond lands with a spread no worse than the MIDI-file player's 0.85 to 1.17 ms standard deviation [1 ms], and every lane rests on its final value. A tighter bar waits for `cc-latency`.
- **Depends on:** 0 and 3, whose lock-free tick comes first because grid ticks share the lane's thread. No dump stream beside a lane until `cc-behind-dump` passes.

### Package 5. The four-corner morpher

- **Add** `crates/ps3300-core/src/morph.rs`: `blend_n`, the axes and the switch rules. Move the mixer law into `curves.rs`.
- **Change** `crates/ps3300-core/src/state.rs` (`morph_xy`, `capture_corner`), `crates/ps3300-mcp/src/panel_tools.rs` and the XY window in `crates/ps3300-app/src/app.rs`. Corners get names, 10-bit values and a file beside the scenes.
- **Data flow:** the window or tool sets a target cursor. On each grid tick the worker moves the cursor `c += (target - c) * (1 - exp(-10 ms / 20 ms))`, blends, applies the speaker saver and stages. Within 0.001 of the pad's width the cursor snaps to its target, about 140 ms after a full-width jump [computed]. Both constants are starting values.
- **Budget beside one 1 ms lane:** 25 CCs a span are left for 76 knobs, so one pass takes four spans, 40 ms. While all of them keep changing, the worst wait is 70 ms simulated, against a bound of 80 ms. Pots hold still while a lane runs and go out in one landing dump when it ends. Otherwise they follow by dump.
- **Accept:**
  - At each corner, once the cursor has snapped, every field equals the corner's at 7 bits. After a landing dump it equals it at 10 bits, for the fields `ten-bit-per-field` has passed.
  - Every blended field stays inside its corners' range, over random corners.
  - One corner at volume 0, SUSTAIN 0 and the shortest attack gives a finite value everywhere on the pad, and has no effect where its weight is 0.
  - A cursor dithering within 0.03 of the middle flips no switch.
  - A corner survives a restart.
  - A blend that is hot between two calm corners is caught.
  - On the synth, the halfway point between two cutoffs is heard at their geometric mean, within the reader's error.
- **Depends on:** 3.

### Package 6. Make it visible

- **Add** `crates/ps3300-app/src/app/rings.rs` and `streams.rs`. **Change** `stage.rs` for the deck.
- **Accept:** snapshots at 900 by 600 and 1560 by 980 keep everything shown before. STREAMS shows the lane and the pad moving. The median frame is under a proposed 4 ms with all views open, and ticks over 5 ms late are no more frequent than with Stage closed.
- **Depends on:** 0 for the sent trace. RINGS can start at once.

### Closing proof

One recorded take: a chord on CENTER, a 1 ms pitch spline on LEFT and a drag across four corners. The take passes when:

- The pitch stays within one FINE step of the logged curve, allowing 2.5 ms of timing error, about the 95th percentile of today's MIDI-file walk [1 ms].
- Where the curve crosses a step every millisecond or faster, no gap between moves is over 5 ms. Slower stretches send less often by design.
- After the lane ends and the landing dump has left, all fields, pots included, rest on their targets in the edit buffer read back.
- PANIC silences everything.

### Order

```
0 -> 1 -> 2 (probes) -> sets constants for 3 and 4
0 -> 3 -> 4 -> closing proof
     3 -> 5 -> closing proof
0 -> 6 (RINGS may start before 0)
```

**After Phase 1:** the modulation layer with a single dump composer, the dealer and MPE, the sampling job and unit model, resynthesis, clips, the mutator.

## Open decisions and risks

| Item | Who or what settles it |
| :--- | :--- |
| An exception to the `unsafe` ban | Only if `cc-latency` shows a need |
| Where fast moves are lost | `repeat-loss` with the send log |
| Mixer moves lost at 10 ms | `repeat-loss`. Until then no gate or tremolo relies on every volume CC |
| Whether a preset loaded by dump is kept exactly | Open in `docs/hardware.md`. It blocks sending whole frames as one dump |
| CENTER and RIGHT behaving like LEFT | The `step` item. Almost every response figure here is from LEFT |
| Another unit | This unit's pot table loads for any synth today. It should load only for the one that measured it |
