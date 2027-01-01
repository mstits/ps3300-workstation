# Patch cords

**USB cannot connect or identify a physical cable.** Treat the source
and destination in `virtual_cables` as the user's plan. A matching
MIDI setting, a tick and a detected signal are three different facts.

| What you see | What you can conclude |
| --- | --- |
| Pulsing line | A person, preset or assistant proposed a route. |
| `acknowledged_by_user` | The checklist is marked. Confirm older drawings with the player. A previous app version marked a drag automatically. |
| `verify_cords` result | A controlled audio comparison looked for the expected effect at the named destination. It cannot trace a cable back to its source. |

If a player asks what's connected, report the plan and which rows
are marked. Ask the player to inspect the jacks if the exact wiring
matters. Running a probe changes the sound and plays notes.
Use [built-in modulation](../hardware.md#which-modulation-paths-work-without-patch-cords)
for a same-panel alternative where available.

| Tool | What it does |
| :--- | :--- |
| `suggest_patch_cables` | Draws cords between front-panel jacks and asks the person to plug them in |
| `verify_cords` | Starts an optional [job](../glossary.md#job) that plays notes and estimates whether there is an effect at each supported input |

Neither tool is in the [core profile](../glossary.md#core-profile) (`--tools core`).

## Suggest cords

```json
{
  "cables": [{"from": "sample_hold_out1", "to": {"ext_freq_control": 2}, "purpose": "random pitch"}],
  "instructions": "Patch S/H OUT 1 into CENTER's EXT FREQUENCY.",
  "await_human": true
}
```

This draws one cord from the sample and hold into CENTER's pitch input, shows the instructions on
the checklist banner, and waits for the person.

- `from` must be an output and `to` an input. A junction works as either end.
- Each cord takes an optional `id` (assigned when empty, such as `cable-3`), `color_hex` (default
  `#e0533a`) and `purpose`.
- Proposals always start pending. Supplying `acknowledged_by_user` or
  the older `acknowledged` field cannot tick a new suggestion.
- `replace_existing: true` replaces the drawing. The default adds to it.
  Send a replacement and a confirmation as separate requests.
- With `await_human`, a client that supports asking the person directly gets their answer back, up
  to 10 minutes. Otherwise the cords stay pending: ask the person, then send `confirm_cable_ids`.
- A reply to `await_human` applies only while the checklist stays the
  same. If any row or tick changes, including a change that gets
  reversed, review the refreshed `checklist` and `awaiting` list.
- A separate `confirm_cable_ids` call refers to the IDs on the current
  patch. A different preset can reuse an ID. Read the drawing again,
  compare both jacks and ask again if either changed. The player can
  also [click a jack](../gui.md#patch-bay) and tick just that row.
- [Session replay](sessions.md) skips recorded confirmations. A preset
  or undo can still recall saved marks. Recheck them on the instrument.

For external pitch or cutoff control, check the matching modulation
switch and EXT depth (`sg_mod_ext` or `cutoff_mod_ext`). Other
destinations have different controls. Inspect the
[window checklist](../gui.md#patch-bay) before changing a patch.

### Jack names

Names follow the panel silkscreen. Numbered jacks are objects, such as `{"mg2_out": 1}`; single
jacks are strings.

| Module | Outputs | Inputs |
| :--- | :--- | :--- |
| PSU-3301, per [panel](../glossary.md#panel) 1 to 3 | `signal_out`, `mg1_out`, `mg2_out` | `ext_freq_control`, `ext_pwm_control`, `ext_cutoff_control`, `ext_attack_control`, `ext_release_control`, `ext_mg1_level_control`, `ext_mg1_freq_control`, `ext_peak_freq_control` |
| PSU-3302 | `channel_out` (1 to 3), `sample_hold_out1`, `sample_hold_out2`, `geg_out` (1 to 3), `voltage_processor_out` | `mixer_ext_input` and `ext_switch_input` (1 to 3), `channel_level_control`, `total_level_control`, `sample_hold_in`, `geg_trigger_in` (1 to 2), `voltage_processor_in` |
| PS-3010 keyboard | `kbd_trig_out` and `kbd_switch_out` (1 to 3), `momentary_out`, `aftertouch_out`, `xy_manipulator_x`, `xy_manipulator_y` | none |

`junction` (1 to 8) are passive multiples, usable at either end.

## Check cords by ear

```json
{"cable_ids": ["cable-1"], "takes_per_side": 3}
```

**Before starting**, check both plugs with the player. This test
changes the sound and plays notes. Leave speaker saver on and let
other performances finish. Check the plugs by hand if this sound
must stay untouched.

The job reads the instrument before the first
note and checks every planned change. Some controls sit between MIDI
steps. A 7-bit control change could bring a 10-bit cutoff back at 516
instead of 517. If that would happen, the job stops before the first
probe and names the cord, the control and the two values. Try a
different sound or check the physical connection by hand. An unrelated
control between steps can stay where it is.

Without IDs the job considers marked rows. Explicit IDs select rows
even if unmarked. Each comparison uses a plain sawtooth probe voice,
2 to 4 takes per side. Each take is measured as `measure` measures
a note. Poll `get_job` until the job ends. Read the job's `reason`
and the result's `live_patch` and `restore_scope` when present.

The job checks the last probe against the instrument before returning
the controls, then requests a fresh edit buffer. **Only
`return_verified: true` confirms that all the bytes matched** at
that check. This says nothing about which cable is plugged in. A
missing reply, mismatch or loss of control can leave a probe active.
If the return is unverified, stop and review the sound. Save any edits
you need before using PULL. The job never sends a saved dump as a repair.

Changing a tick or route invalidates the whole comparison, including
earlier results. The current take can finish. The job checks the
whole plan because another line can feed a junction or affect a
comparison panel. A tick alone can let the job restore the sound
while keeping the new tick. PANIC, cancellation, loss of control,
a MIDI connection change, playback or a later sound edit can prevent
that return. A hand movement can stop a return even if the displayed
value looks the same. Check the patch and history before trying
another edit.

| Jack | How it is probed | Evidence for an effect |
| :--- | :--- | :--- |
| EXT FREQUENCY | Its depth knob `sg_mod_ext` at 0, then at the probe depth | pitch moves 25 cents, or its wobble rises 10 cents |
| EXT CUT OFF | Its depth knob `cutoff_mod_ext` at 0, then at the probe depth | brightness moves 100 cents, or its spread rises 100 cents |
| EXT PEAK FREQUENCY | Resonators out, then in | brightness spread rises 100 cents |
| EXT ATTACK | The same note on a panel with no cord in that jack | attack changes by 0.5 on a log2 ms scale |
| EXT RELEASE | The same note on a panel with no cord in that jack | release changes by 0.5 on a log2 ms scale |

EXT PWM, EXT MG1 LEVEL, EXT MG1 FREQ and the PSU-3302 and keyboard jacks are listed as not probed.

A feature counts only when it clears its threshold by more than a margin. The margin is twice the
pooled standard deviation of the takes times sqrt(1/n + 1/n), for n takes a side. A cord is:

- plugged when any feature clears its threshold by more than the margin
- unplugged when every feature falls short by more than the margin and the source always moves
- unclear otherwise, with the features that were inside their margin

An MG1 or MG2 source is set to 7.1 or 5.8 Hz for the probe. Any other source may sit still, so a
null from it reads unclear, not unplugged.

| Option | What it does | Default |
| :--- | :--- | :--- |
| `cable_ids` | The cords to check, at most 6 | every marked row |
| `takes_per_side` | Takes for the control and for the probe, 2 to 4 | 2 |
| `depth` | The depth knob a probe of EXT FREQUENCY or EXT CUT OFF sets, 0.05 to 1 | 0.5 |
| `key` | The key each take holds, 48 to 96 | 60 |
| `hold_ms` | How long each note is held, 800 to 3000 ms | 1000 |

It also takes `input_device` and `input_channel`, as `measure` does.

## Limits

What can be probed:

- Only cords into a PSU-3301 input can be probed. A cord into a junction is refused: check the
  cord out of the multiple instead.
- EXT PEAK FREQ, EXT ATTACK and EXT RELEASE have no separate EXT depth knob.
  Check whether the source is active and the effect is audible.
- An EXT ATTACK or EXT RELEASE probe plays its control on another panel with no cord in the same
  jack. With that jack patched on all three panels, the cord is refused.

How far to trust a verdict:

- The EXT jacks' response is not measured on this unit. The thresholds and the default probe depth
  of 0.5 are design values: lower the depth if the probe loses the note.
- How much the envelopes differ from panel to panel is not measured. The EXT ATTACK and EXT
  RELEASE thresholds have to cover it.
- The measurement record holds no `verify_cords` run yet.

Takes:

- The probe voice is at 8', so it sounds an octave below `key`.
- The first probe edit creates a **Verify cords** undo entry. An
  interrupted check may leave the probe active. Inspect recent undo
  labels first. A newer edit may be at the top of the stack.
- Every take needs [control](../glossary.md#control) and counts against the
  [governor](../glossary.md#governor). More takes narrow the margin.

## Sources

- Current measured figures: [Hardware facts](../hardware.md).
- The dated runs behind them: [the measurement record](../../reference/measured-response.md).
- Control and the governor: [Control and safety](../control-and-safety.md).
