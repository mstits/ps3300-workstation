# Speech source

This program makes spoken and sung lines as WAV files from written scores. The phrase planner
(`scripts/measure/planned_speech`) reads such a file and works out what the PS-3300 must do to say
the same.

It is no text-to-speech. It knows no spelling and no rules of rhythm or melody: every sound, length
and pitch stands in the score. No recorded voice went into it. It works from published averages and
from values chosen here.

## Run it

It needs Python 3 with numpy. From the top of the repository:

    python3 -IB scripts/speech_source scripts/speech_source/scores/row-sung.score --out row-sung.wav

Several scores take a folder that exists after `--out`, and each gives one WAV there. A file is 48 kHz, 16-bit, one
channel, with its peak 3 dB under full scale. The same score gives the same bytes on the same machine
with the same numpy. Another machine may round a few samples the other way, which gives the file
another sha256 and no other sound.

To plan a phrase from a recording, which also needs scipy:

    cd scripts/measure
    python3 -B -m planned_speech ../../row-sung.wav --out "Row sung.phrase.json" --says "row, row, row your boat"

To make the four phrases the app carries again, each from its score, and compare them with its files:

    python3 -IB scripts/speech_source/phrases.py --check

With `--out FOLDER` it writes them to a folder instead. It takes a few minutes and needs scipy. It
compares byte for byte, so on another machine it may name a file that holds the same plan.

After a change to a score or a sound, write what the tests keep of the recordings again too:

    python3 -IB scripts/speech_source/phrases.py --recordings scripts/speech_source/recordings.json

To draw a recording's spectrogram with the score's sounds and formants over it, which needs matplotlib:

    python3 -IB scripts/speech_source/look.py SCORE WAV PICTURE.png

`--plain` leaves out the sounds and the formants, for a recording that someone is to hear blind.

## Files

| File | What it holds |
|---|---|
| `score.py` | how a score is written, at its top, and its reader |
| `sounds.py` | the sounds a score may name and their numbers |
| `voice.py` | the score as sound |
| `phrases.py` | the app's phrases, each from its score |
| `recordings.json` | of each of the app's recordings its sha256, its length and how loud each 50 ms is |
| `look.py` | the spectrogram |
| `scores/` | three sentences, and one rhyme spoken and sung |
| `test_speech_source.py` | the tests |

## How it makes the sound

The voice is a sum of sines, one for each harmonic of the pitch. Every millisecond each harmonic gets
the level and phase that eight resonances and the nose give a tone at its frequency. Three of the
resonances move with the sounds. The other five stand still.

Hisses, bursts and breath are white noise cut into 50 bands of an eighth of an octave. Each band is
turned up and down by a curve. The seed in the score picks the noise.

Nothing feeds its output back, so a rest is digital silence.

## Where the numbers come from

| Numbers | Source |
|---|---|
| F1, F2 and F3 of the ten steady vowels | Peterson and Barney 1952, the averages for men |
| Both ends of the gliding vowels, and the bandwidths of all vowels but "ax" and the second and third of "iy" | Klatt 1980, Table II |
| F1, F2, F3 and bandwidths of the consonants but "ng", and the nose's resonance and gap | Klatt 1980, Table III |
| The tune of `row-sung.score` | "Row Your Boat" by E. O. Lyte in the Franklin Square Song Collection of the 1880s, page 69, moved from D to A |
| 1852 as the year its words were first printed | an encyclopedia page. The print itself was not read |

- G. E. Peterson and H. L. Barney, "Control methods used in a study of the vowels", J. Acoust. Soc. Am. 24 (1952), 175 to 184.
- D. H. Klatt, "Software for a cascade/parallel formant synthesizer", J. Acoust. Soc. Am. 67 (1980), 971 to 995.

A gliding vowel keeps the bandwidths of its start.

## What was chosen here

These values are this project's own:

- **Levels and times.** Every level in dB and every time in ms.
- **Noise curves.** Table III says how strong each hiss is in each resonance, but not where the fourth
  and higher ones lie. The curves follow it loosely. "b", "d" and "g" borrow those of "p", "t" and "k",
  and "ch" and "jh" that of "sh".
- **The resonances over F3.** They stand at 3900, 4800, 5700, 6600 and 7500 Hz. An even tube 17.5 cm
  long has its fourth at 3500 Hz. The planner looks for a third formant up to 3800 Hz and took that one
  for it.
- **The second and third bandwidths of "iy".** They are 110 and 180 Hz, and Table II has 200 and 400.
  With those its F2 and F3 stand 31 and 38 dB under its F1, and with these 26 and 31.
- **"ax" and "ng".** Neither has a row in the tables. "ax" has the resonances of the even tube.
- **The nose's width.**
- **How far the formants have moved** toward the vowel when a consonant lets go, and how long they take.
- **The hum of "b", "d", "g" and "jh".** It sounds while the mouth is shut and lasts to the burst. It
  needs an open sound or a voiced hiss before it. After a rest, another stop or a voiceless hiss the
  closure is silent.
- **The voice's colour.** A strong sound is brighter and louder than a weak one, and vowels are brought
  part of the way to one loudness.
- **Vibrato** on sung vowels over 350 ms long.

## Tests

    python3 -IB scripts/speech_source/test_speech_source.py

There are 21, and they need scipy for the planner. They take about 40 seconds, most of it planning one
sentence. They check that:

- a score is read as written, and a line that cannot be read is named with the reason
- the same score gives the same bytes in another process, and another seed changes the noise alone
- every recording peaks at -3 dB, starts and ends silent, and has no step as large as a click
- each steady vowel, and both ends of each gliding one, measure within 8 percent of the table
- no harmonic goes over the top of the range, and a strong vowel is brighter than a weak one
- "b", "d" and "g" have the formants and widths of their own rows of Table III
- "p", "t" and "k" have a silent gap and then a burst
- "b" hums low through its gap, and "b", "d" and "g" hum up to the burst, and after a voiced hiss but
  not after "s"
- "s" and "sh" have their energy in their own bands
- the planner tracks the third formant near where the score asks for it in one sentence
- each of the app's phrases names the score it was made from, with the words, the seed and the recording
  that score gives, known by its length and the level of each 50 ms and not by its last bits
- the sung notes measure within 30 cents of the tune, and the verse fits the length and range of a phrase

The formants, the pitch and the plan come from the planner's own code, which shares none with this
program.

No test says whether a word is understood. The planner's error figures do not say it either. Only a
listener can.
