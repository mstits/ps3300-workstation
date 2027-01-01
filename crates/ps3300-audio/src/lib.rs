//! Audio side of the closed loop. The always-on hub (`hub`) keeps the synth
//! input and a microphone open, each filling a 60 s rewind ring (`ring`) from
//! a lock-free callback; takes record from it (`capture`, or `file_take` for long session
//! takes streamed to disk), and the measured
//! level guard (`guard`) watches it. WAV files are read and written by `wav`.
//! Held notes are measured as their reference is (`analysis`): frame
//! by frame, pitch-tracked, with content below the fundamental, and a take
//! whose pitch is not the expected note rejected rather than averaged in.
//! Gestures that do not hold one note (sweeps, steps, blips, swoops) are
//! followed as a 5 ms pitch and level path instead (`gesture`). A hum or a
//! sung line is read as notes, articulation and formants (`voice`), with the synth playing from
//! speakers taken out of the microphone first (`echo`), and any
//! take can be drawn as a spectrogram PNG (`render`). The GUI's Listening Glass scrolls a live
//! spectrogram of a hub input (`live`). The beat rate of two partials in one narrow band is read
//! as it streams from a hub input (`beat`). The sidebands of audio-rate FM on a held carrier are
//! read for their spacing, levels and ratio (`fm`). Five synthetic WAVs with known content
//! (`fixtures`) hold the analysers to numbers they did not produce. The call output plays the
//! synth input, and the voice under it, out to a device a video call takes as its microphone
//! (`call`). What the synth plays is looped and layered, in time to the sample (`looper`).
//! Tests can supply synthetic input through `model`. A recording is read as
//! the syllables a character is learned from (`syllables`). What a running mode shows of itself goes
//! to the window without holding up the thread that makes the sound (`look`). A sound's octave levels
//! over time, and one sound's against another's, are read in `over_time`. Every call that lists
//! or opens a device goes through one door, so a CoreAudio that hangs holds up one of them (`door`).

pub mod analysis;
pub mod beat;
pub mod call;
pub mod capture;
pub mod door;
pub mod echo;
pub mod consent;
pub mod file_take;
pub mod fixtures;
pub mod fm;
pub mod gesture;
pub mod guard;
pub mod held_pitch;
pub mod hub;
pub mod live;
pub mod look;
pub mod looper;
#[cfg(any(test, feature = "test-support"))]
pub mod model;
pub mod over_time;
pub mod render;
pub mod ring;
pub mod syllables;
pub mod texture;
pub mod vocoder;
pub mod voice;
pub mod wav;

pub use analysis::{
    Analyzer, ExactCell, NoteAnalysis, NoteComparison, NoteWindow, PREFLIGHT_MIN_DBFS, PREFLIGHT_MIN_SNR_DB, Vibrato, compare, exact_cells, floor_dbfs,
    loudest_dbfs, median_window_dbfs, reached_dbfs,
};
pub use gesture::{GestureComparison, GesturePath, PitchTracker, compare_paths};
pub use capture::{Recorder, Recording};
pub use file_take::{FileTake, FileTakeSummary};
pub use guard::{GuardPolicy, GuardWatch, Trip};
pub use hub::{AudioHub, HubInput, HubStats, REWIND_SECONDS, Role};
