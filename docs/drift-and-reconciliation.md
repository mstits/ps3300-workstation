# How much has my PS-3300 moved since I turned it on?

Open **Sound Lab → My PS-3300 → Drift**. History shows earlier calibration sessions. Drift starts a separate series of short checks. Opening the page is silent.

1. Use a quiet, sustained patch on all three panels with short releases and no pitch modulation. Check the synth input, lower the monitors, mute PS-3300 Call and enable Speaker saver. Stop playback and release the keys. Keep this setup for the session.
2. If you know the power-on time, enter the elapsed minutes just before the first check. To contribute a cold reference, start within five minutes of power-on after a genuine cool-down. The application cannot detect temperature or verify that the instrument was cold.
3. **Play and set reference** sounds MIDI keys 60, 67 and 72 separately on each panel. Allow about 30 seconds. **Stop · PANIC** ends the check and invalidates that reference. Leave the controls and keys alone during capture.
4. Use **Play and compare** about every ten minutes through the first hour. Each check requires a click. The target is the tuning at your first check. A deliberate offset between panels belongs to the sound.
5. After the baseline and a comparison, you can opt into **Automatically correct drift on this check**. Review the result and check again later. **Undo** reverses a correction. Changing the patch, reconnecting or using PANIC can require a fresh reference.

## What the numbers mean

For each key, subtract the first reading from the current one. For each panel take the median of those three differences and remove the estimated effect of earlier FINE changes using the nominal CC law. The display reports estimated drift in cents. The estimate inherits any error in that law. An edit changes the local live patch. A later measurement is needed to verify the acoustic result.

Corrections require two comparisons with a consistent direction, checks spaced by at least a minute, within-panel agreement to 1.5 cents and estimated drift within six cents. Below 1.1 cents of residual error a panel stays put. One step must improve both comparisons. The limit is one ordinary CC per panel per check and six nominal cents from the reference. Off-grid FINE values block the check to preserve higher resolution. There is no stored-program write or unattended playback.

The local atlas stores up to 64 sessions in warmup-v1.json, including patch, input name and channel, timestamps and numeric measurements. This check saves no WAV. Comparisons with earlier sessions require three compatible starts separated by at least three hours, comparable initial times and a reading within two minutes of the current elapsed time. The median is informational. Device names cannot identify an individual synth, and a time gap cannot prove a power cycle. Keep different instruments' data separate. The older calibration log and keyboard map use different sampling protocols and stay separate.

## What is not measured yet

The [drift tests](../crates/ps3300-mcp/src/server/drift_check.rs) use made-up numbers. How well a check follows a real warm-up, and what a correction does to the sound, still needs paired readings on an instrument.

Straight after power-on the synth can [drop the sound the app sends it](hardware-findings.md#midi-and-sysex) until you select a stored program. Check that your quiet setup is the one you hear before the first check.
