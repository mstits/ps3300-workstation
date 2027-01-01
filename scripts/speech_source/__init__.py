"""Speech from a written score: the recordings that teach the PS-3300 its phrases.

The app's phrases are planned from recordings (docs/planned-speech.md). This package makes such a
recording from code. A person writes a score, a text file that lists the sounds of a line with their
lengths and pitches, and the program adds up sines and bands of noise to match. The planner reads
the result and works out what the synth must do to say the same. The recording itself is not
part of the app.

It is no text-to-speech. It knows no spelling, no words and no rules of rhythm or melody: every
sound, length and pitch is in the score because someone wrote it there. No recording of a voice went
into it. Its numbers are published averages and choices of its own, and sounds.py says which is
which.

    python3 -IB scripts/speech_source scripts/speech_source/scores/row-sung.score --out row-sung.wav

makes one recording, and a folder in place of --out's file takes one WAV for each score named. The
same score gives the same bytes on the same machine with the same numpy. To plan a phrase from it:

    cd scripts/measure
    python3 -B -m planned_speech ../../row-sung.wav --out "Row sung.phrase.json" --says "row, row, row your boat"

phrases.py does both for the phrases the app carries, and compares them with the files it has:

    python3 -IB scripts/speech_source/phrases.py --check

look.py draws a recording's spectrogram with the sounds of its score under it:

    python3 -IB scripts/speech_source/look.py SCORE WAV PICTURE.png

  score.py    how a score is written, and its reader
  sounds.py   the sounds there are, their numbers and where those come from
  voice.py    the score as sound
  phrases.py  the app's phrases, each from its score
  scores/     black-cat, fresh-bread, wash-cup, and the rhyme row-spoken and row-sung

It needs numpy. look.py also needs matplotlib. phrases.py and the tests need scipy, which the planner
uses. Tests: python3 -IB scripts/speech_source/test_speech_source.py
"""


def load_tests(loader, tests, pattern):
    """A search of scripts for tests comes through here and stops. These are a suite of their own."""
    return tests
