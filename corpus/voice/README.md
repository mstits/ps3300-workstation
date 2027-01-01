# Voice corpus

Four synthetic voice takes. `replay_voice` feeds one to a Stage mode in place of the mic, and
the test suite replays them offline. No recording of a person is kept in this repo.

Rebuild them with numpy installed. Each run writes the same bytes:

```bash
python3 scripts/synth_voice_corpus.py
```

| File | Content |
| :--- | :--- |
| sing1.wav | one held "ah" near A#2 from 18.6 s, 5.8 s, falling slightly at the end |
| sing1b.wav | three notes a little over 1 s apart: A#2; G#2 moving up to A#2; A#2 sliding up to C3 |
| sing2.wav | a swoop up and back over about an octave, "sss" for 3.2 s from 10.9 s, then "ah" near B2 |
| paired_A.wav | Voice mode pairs: "ah" near C3 for 1.2 s then "sss" for 1 s, seven times from 6 s |

## How the takes are built

- Voiced sound: harmonics on a wandering pitch (5.2 Hz vibrato, slow jitter, slight shimmer),
  shaped by an "ah" formant envelope.
- "sss": noise band-passed to 4 to 9 kHz.
- Noise floor: -58 dBFS RMS under every take.
- Format: 48 kHz, 16-bit mono, 25 s each.
- Seed: one fixed seed per take, so adding a take does not change the others.

## Where they come from

The script draws every sound from numbers. The level, pitch and timing follow earlier test takes
that are not in the repository. Runs in the [lab notebook](../../reference/measured-response.md)
dated before these files name those earlier takes.

## Limits

- One edge in Voice mode's duck on paired_A is not yet explained. It is listed under
  [Open questions](../../docs/hardware.md#open-questions).
