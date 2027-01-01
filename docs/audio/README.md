# Hear the PS-3300 FS

These twelve recordings came from the audio output of one physical instrument.
Start at low volume. Follow the WAV links here, or open [index.html](index.html)
in a browser **from your downloaded copy** to switch takes without leaving the page.
The player works offline. It never opens MIDI, the microphone or the app.

## 1. How long does a note last?

Listen to the space **after** the finger lifts. The key, hold time and
held level stayed the same. Only the LEFT release control changed.

| Original | Gentle fade | Returned |
| --- | --- | --- |
| [717 · listen](release-home.wav) | [870 · listen](release-long.wav) | [717 · listen](release-return.wav) |
| 1.21 s | Still above the threshold at 5 s | 1.19 s |

Time here is the measured drop of 40 dB after release. All three takes
used MIDI 60 for 620 ms on LEFT. The full edit buffer matched on return.
[Try Linger on your own patch](../find-a-sound.md#play-with-the-panel-in-view)
or [read the measurements](../find-a-sound.md#linger-on-the-instrument).
Your envelope settings, patch cords and panel response will affect the result.

## 2. Move one resonator

| Original | Lower Resonator 1 | Returned |
| --- | --- | --- |
| [540 · listen](resonator-home.wav) | [221 · listen](resonator-low.wav) | [540 · listen](resonator-return.wav) |
| 514 Hz | 418 Hz | 515 Hz |

Listen for the darker middle take. The numbers in Hz describe the
power-weighted center of the sound from 0.50 to 0.90 s. They do not
measure the resonator frequency. [A later run](../find-a-sound.md#exact-edits-on-the-instrument)
used the same note and hold time on a separate series of LEFT trials.

## 3. Can three panels follow a spoken phrase?

The controls followed two spoken excerpts from
[VocalSet](../credits.md#vocalset). These are
direct recordings of the synth. No voice reference, mic track or
software vocoder has been mixed into them. Allow about 2.4 seconds for
the first note. Listen for pauses and changes in the vowel.

| Reference used to steer the instrument | A · Standard | B · Personal survey |
| --- | --- | --- |
| Soprano f1 | [Listen to A](spoken-f1-a.wav) | [Listen to B](spoken-f1-b.wav) |
| Baritone m1 | [Listen to A](spoken-m1-a.wav) | [Listen to B](spoken-m1-b.wav) |

These are the first A and B from each [series of six takes](../find-a-sound.md#spoken-phrases-on-the-instrument).
The baritone series started with B. Across all twelve takes, the
survey slightly improved the average spectral shape and worsened
motion. Both differences were within repeat variation. We kept A.
Word recognition remains unproven. These are separate from the
[keyboard characters](../voice-designs.md#play-the-two-characters).

## 4. How many sounds fit inside one key?

| [Bright · listen](bright.wav) | [Low · listen](low.wav) |
| --- | --- |
| Listen for a quick succession of short chirps. | Follow the longer bends and pauses. |

Both performances start from the same edit buffer and hold C6 (MIDI 84).
The character steers the synth through control changes. No speech or
vocoder audio is mixed in. [Try both characters from the keyboard](../voice-designs.md#play-the-two-characters).

The app's `replay_voice` tool
held the key for a 3.6-second input, using the quiet synth input as a
clock with the microphone closed. The Chirp policy reported 24 syllables
and 725 control changes for Bright, 11 and 714 for Low.
Those are controller events. Listen for how the analog envelopes join
or separate them. [See the readback check](../performance-research.md#returning-from-a-held-key).

## Terms

The twelve recordings were made with this app on the author's own instrument. They are offered under the
repository's [MIT licence](../../LICENSE), like everything else in it. Excerpts from
[VocalSet](../credits.md#vocalset) steered the four spoken ones.

## About the files

Each WAV keeps the full duration, including lead-in and tail. The
192 kHz mono float captures were low-pass filtered and downsampled
with `scipy.signal.resample_poly(x, 1, 4)`. Each group has a fixed
listening gain before rounding to 48 kHz mono 16-bit PCM. Linger uses
+12 dB, Resonator 1 uses +18 dB, the four speech returns use +26 dB
and the two keyboard takes use +12 dB.
There is no compression or per-take level matching. Compare relative
levels within a group only. The tables report the original measurements.
Use the original recordings and logs for [Compare takes](../find-a-sound.md#compare-saved-takes).

The [practice vowels](../../corpus/voice/README.md) are synthetic inputs.
For comparisons with people singing or speaking, use your own authorized
[local references](../player-guide.md#compare-the-same-singer-three-ways).
To make your own examples, [record the instrument](../recording-guide.md#save-a-performance).
