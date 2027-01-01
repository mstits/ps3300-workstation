"""Speech clips planned for a Korg PS-3300, as a phrase to play from the keys or as a control file. See
docs/planned-speech.md.

analysis  what a clip holds every 10 ms: level, voicing, pitch, formants, harmonics, periodicity
voiced    the voiced part, fitted to LEFT and CENTER
noise     the unvoiced part, fitted to RIGHT and CENTER
hiss      noise in frames classed voiced: made noise alone, or RIGHT's noise laid over the voice
plan      the plan of a clip, its events, the setup patch and the finished file
phrase    the plan of one clip as a phrase file, which the app plays from a key
midi      events as a Standard MIDI File, the check on controls that trail a note, the guard on
          protected controls, the file scan
laws      what the synth does, as measured on one instrument, and the measurements in data/
"""
