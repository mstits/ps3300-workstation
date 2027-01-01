# Pulse on Stage

Open **SET UP → MODE → DISPLAY → PULSE**, then close SET UP. Two notes held a little apart beat against each other. Pulse holds such a pair, so its beat becomes a slow rhythm under what you play.

Planning is silent. Only **START** plays notes, and only START and the tuning keys change the synth. The keyboard, mode switches and PANIC keep their usual functions.

## Hold a pulse

1. Set the synth to multi-channel MIDI mode and choose its audio input in Settings. The pulse is read from the sound itself. START reads that input and never opens one, so with none chosen, or with a microphone in its place, it plays nothing and says so.
2. Press **START**. The two notes are struck once, on CENTER and RIGHT, and held. LEFT is free: the synth's own keyboard plays it. When an assistant is playing, START ends that first and strikes the notes as soon as it has let go. A mode or a sentence of your own you stop yourself: START waits until then.
3. Play a melody on LEFT. The page shows the rate it measures, how sure that reading is, and the rate predicted from the calibration.
4. Press **STOP**. The notes are let go and FINE goes back to its value from before.

While the pulse is held, the page moves FINE on RIGHT to keep the rate. It stops adjusting when it cannot trust the beat: a key on CENTER or RIGHT, a melody note whose sound falls near the pulse, two rates at once, or a weak reading. It says why. The notes sound on, and it adjusts again once the beat has read clean for 8 seconds.

A pulse lasts 20 minutes at most. These also end it: PANIC, a lost connection, the level guard, a movement, a file that plays on its panels, a change of its tuning by hand, another sound you load, keeping the panel it trims under **Keep**, turning the synth's audio input off or choosing another, and closing the window. The page then says which one did. Leaving the page does not end it.

However it ends, FINE goes back to where it was, also under a movement or a file that plays on. It stays only where something else has set it: your hand, a movement that moves that knob, a sound you loaded. START waits while a movement plays, or a file on either panel of the pair. It does not start on a panel you keep: let that one go under Keep first.

What it cannot do:

- It holds a rate. It is not locked to a clock, a song or a DAW, so it will not stay on the beat of one.
- Notes on one panel share that panel's FINE, so they cannot be tuned apart from each other. A pulse always takes two panels.

The page may say "2.1 cents flatter than at 09:55, the synth has been on for 1 h 40". It says what was measured and when, and compares only readings of the same two keys, since each key has an error of its own. No temperature is measured, so it never says why. Time since power-on shows only when it was given to the tuning tools.

## Choose how it is tuned

| Key | What you hear |
| :--- | :--- |
| **NATURAL** | The instrument as it is. |
| **STEADY** | Every key at its equal-tempered pitch, corrected by the calibration. It needs a calibration of all three panels. |
| **SPREAD** | Up to SPREAD AMOUNT cents added to what the instrument already does, a different amount on every key. |

The three keys wait while a mode, a sentence, a movement or a file plays, since the pitch it moves is not the instrument's own. They say so. A choice is your own change, so it also moves a panel you keep, and that panel stays kept.

NATURAL puts back the tuning from before STEADY or SPREAD. Pots that go by control change return to the nearest step, about 1.57 cents apart. A knob you turn yourself after a choice stays yours: nothing is put back over that one, and the others go back. A sound you load starts from its own tuning. The 12 tuning pots of a panel each serve every octave, so C2 and C3 always share an offset.

The same calibration serves the plan, the held pulse and STEADY: this session's when there is one, else the one saved for this synth. The page names which, and its age.

## Find a pulse

1. Set REFERENCE and TRIM to two different panels using the buttons under their notes. A press selects the free panel. Turn the dials or use the arrow keys to change notes within C3 to C7 (48 to 96).
2. Try 120 BPM with 1.00 pulse per beat for 2 Hz. Half a pulse per beat gives 1 Hz. This matches a rate without synchronizing phase to a DAW. The planner accepts 0.2 to 8 Hz.
3. **NEXT** holds the reference, panels and tempo still. It steps through higher eligible TRIM keys with FINE headroom and wraps at C7. Compare the partial numbers and the predicted rate. A fifth can put two upper partials together where the fundamentals are far apart. If no key qualifies, check the mixer, interval, target and multi-channel mode.
4. Press **TRIM SHARP** to switch the trimmed partial below the reference. **TRIM FLAT** switches it back above. Compare FINE and available headroom for both sides. A beat rate alone cannot identify which partial is higher. Changing sides clears the reading and updates the dry-run recipe.
5. While a mode runs, Pulse plans with the player's channel volume settings. A mode can fade to zero without invalidating the plan. Changing the setting yourself updates the plan. Other controls are sampled as they stand, so a moving sound can still change the prediction. A copied request recalculated by MCP can see different live levels.
6. FINE is a proposed absolute setting in cents, rounded to the 10-bit grid. The headroom is the smaller margin left inside ±95 cents. Planning leaves the live patch alone. A calibration applies only when both panels have one. The window cannot verify that a saved calibration still fits this unit, so it shows its age. With no confirmed buffer, precision is assumed. The displayed patch and mode are sampled separately.

## Check the input

**READ** examines one recent window already in the synth input buffer. It never connects, records, arms a guard, adjusts FINE or starts an audition. With no input, planning and copying still work. Settings controls the input separately. Check the channel and device shown on the reading. Even with MIDI disconnected, you can compare the plan with an independently routed audio signal.

The reading describes modulation in the indicated frequency band. It may include other notes, effects or a different source entirely. A reported third-panel partial in the band blocks a reading. Historical notes and all possible interference cannot be identified. Confidence describes periodicity and modulation depth, with no claim of a lock. The rate difference is relative to the target. The 4 to 10 second analysis needs an additional 0.32 seconds of earlier samples for filter settling. A reading expires five seconds after the window ends. Press **AGAIN** to check the latest buffer without returning to the plan. Windows may overlap or contain the same samples. To compare separate passages, wait for a whole new window. **PLAN** brings back NEXT.

**COPY** puts a JSON recipe on the clipboard. It includes the sampled semantic patch, volume source and policy status, tuning corrections, pot-law type, model prediction, and a nested `hold_beating_drone` request with `dry_run` set to true. A usable reading also includes its estimate, age at copy, device name and channel. Review this data before sharing. No samples, saved scenes, slot writes or executable recall are included. The dry run recalculates against the then-current patch. Reproducing the prediction requires the same tuning, pot tables, patch and routing. Keep the recipe with the relevant scene and take.

## Stage setup and stops

Leaving Stage cancels a pending mode choice, including one waiting for the microphone. An existing running mode continues as before. PANIC invalidates a waiting choice even when the synth stayed connected during the microphone open. The settings worker may finish opening an input independently. The level guard treats invalid samples observed in its window as lost monitoring. Its input peak threshold cannot establish listening-room safety.

**START was tested against a stand-in synth only.** It has not yet been run on a real one.
