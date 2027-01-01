//! Play this sound, with no app and no synth.
//!
//! Fit WAVs of one sound each (a tap, a call, a machine) as voice_to_gesture's play_from_a_key does.
//! Writes the phrase files into a folder and what was heard, with the predicted errors, to stderr:
//!   cargo run -p ps3300-mcp --example fit_sound -- FOLDER NAME=FILE.wav [NAME=FILE.wav ...]
//! Hold recorded takes against the recording they were made from, by the measure the predictions use and
//! by compare_gesture's level figures:
//!   cargo run -p ps3300-mcp --example fit_sound -- --against RECORDING.wav TAKE.wav [TAKE.wav ...]
use std::io::Write;
use std::path::{Path, PathBuf};

use ps3300_audio::gesture::{GesturePath, PitchTracker, compare_paths};
use ps3300_audio::wav;
use ps3300_core::phrase::{FRAME_S, Store};
use ps3300_core::play_sound::{self, ErrorDb};

fn shown(e: &ErrorDb) -> String {
    format!("all {:5.1} attack {:5.1} body {:5.1} movement {:5.1} release {:5.1} dB", e.all, e.attack, e.body, e.movement, e.release)
}

fn fit(folder: &str, args: impl Iterator<Item = String>, out: &mut impl Write) -> Result<(), String> {
    let store = Store::new(PathBuf::from(folder));
    for arg in args {
        let (name, path) = arg.split_once('=').ok_or(format!("{arg}: give NAME=FILE.wav"))?;
        let (samples, rate) = wav::read_mono(path.as_ref(), None)?;
        let fitted = play_sound::fit(&samples, f64::from(rate), [false; 3])?;
        writeln!(out, "{name}: {:?}", fitted.heard).map_err(|e| e.to_string())?;
        for way in fitted.ways.iter().chain(&fitted.still) {
            store.save_new(&format!("{name} {}", way.kind.name()), &way.file)?;
            let seconds = way.file.frames.class.len() as f64 * FRAME_S;
            writeln!(out, "  {:9} {}, {seconds:.2} s, key {}", way.kind.name(), shown(&way.error), way.file.key).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

fn against(recording: &str, takes: impl Iterator<Item = String>, out: &mut impl Write) -> Result<(), String> {
    const BAND_HZ: (f32, f32) = (60.0, 2500.0);
    let (source, rate) = wav::read_mono(recording.as_ref(), None)?;
    let path = |x: &[f32]| {
        let seconds = x.len() as f32 / rate as f32;
        GesturePath::new(PitchTracker::new(rate, BAND_HZ.0, BAND_HZ.1).track_with_level_bands(x, 0.0, seconds))
    };
    let of_source = path(&source);
    for take in takes {
        let (x, take_rate) = wav::read_mono(take.as_ref(), None)?;
        if take_rate != rate {
            return Err(format!("{take} runs at {take_rate}, the recording at {rate}: convert one"));
        }
        let (error, heard) = play_sound::apart(&source, &x, f64::from(rate))?;
        let levels = compare_paths(&of_source, &path(&x), BAND_HZ)?;
        let name = Path::new(&take).file_name().unwrap_or_default().to_string_lossy();
        writeln!(out, "{name}: {}\n  level_rms_db {:?} band_level_rms_db {:?}\n  {heard:?}", shown(&error), levels.level_rms_db, levels.band_level_rms_db)
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn main() -> Result<(), String> {
    let mut args = std::env::args().skip(1);
    let first = args.next().ok_or("give a folder, then NAME=FILE.wav, or --against RECORDING.wav TAKE.wav")?;
    let mut out = std::io::stderr().lock();
    if first == "--against" {
        let recording = args.next().ok_or("give the recording, then the takes")?;
        against(&recording, args, &mut out)
    } else {
        fit(&first, args, &mut out)
    }
}
