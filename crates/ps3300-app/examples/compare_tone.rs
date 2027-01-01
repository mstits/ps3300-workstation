//! Compare static envelopes offline. First file is the reference.
use ps3300_audio::wav::reference_shape;
use ps3300_core::voice_match::reference::{distance, fit};
fn main() -> Result<(), String> {
    let mut args = std::env::args_os().skip(1);
    let (goal, n) = reference_shape(std::path::Path::new(
        &args.next().ok_or("Provide reference WAV")?,
    ))?;
    let (cc, err) = fit(goal);
    eprintln!("frames {n}, controls {cc:?}, predicted {err:.2} dB");
    for arg in args {
        let path = std::path::Path::new(&arg);
        let (result, count) = reference_shape(path)?;
        eprintln!(
            "{:?} {count} frames {:.2} dB",
            path.file_name(),
            distance(goal, result)
        );
    }
    Ok(())
}
