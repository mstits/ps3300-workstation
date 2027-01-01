//! Read-only diagnostics. Pass voice WAVs or use --probe for Find 17's
//! isolated 380 ms MIDI 60 takes with approximately 250 ms of pre-roll.
//! No audio device, MIDI or playback. Output omits pitches and sample data.
use ps3300_audio::{
    analysis::{Analyzer, NoteWindow},
    voice, wav,
};
use std::io::Write;
use std::path::PathBuf;

fn main() -> Result<(), String> {
    let mut args = std::env::args_os().skip(1).peekable();
    let probe = args.next_if(|v| v == "--probe").is_some();
    if args.peek().is_none() {
        return Err("Expected one or more WAV files".into());
    }
    let mut out = std::io::stderr().lock();
    for arg in args {
        let path = PathBuf::from(arg);
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let (samples, rate) = wav::read_mono(&path, None)?;
        if samples.is_empty() || rate == 0 || samples.iter().any(|s| !s.is_finite()) {
            return Err(format!("Invalid input {name}"));
        }
        let seconds = samples.len() as f32 / rate as f32;
        if probe {
            if seconds < 0.7 {
                return Err("Probe too short".into());
            }
            let a = Analyzer::new(rate).analyze_note(
                &samples,
                &NoteWindow {
                    expected_midi: 60.,
                    start_s: 0.25,
                    off_s: 0.63,
                    end_s: seconds,
                },
            );
            writeln!(
                out,
                "{name}\t{}\t{}",
                a.verdict,
                a.verdict_detail.as_deref().unwrap_or_default()
            )
            .map_err(|e| e.to_string())?;
        } else {
            let a = voice::analyze(&samples, rate);
            let active = a.frames.iter().filter(|f| f.level_dbfs > a.gate_dbfs);
            let n = active.clone().count();
            let tracked = active.filter(|f| f.midi.is_some()).count();
            writeln!(
                out,
                "{name}\t{seconds:.2}\t{n}\t{tracked}\t{}\t{}",
                a.notes.len(),
                a.warnings.len()
            )
            .map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}
