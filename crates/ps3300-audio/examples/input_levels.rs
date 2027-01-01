//! Prints the level on each channel of an audio input, to find where the synth is patched.
//! Usage: cargo run -p ps3300-audio --example input_levels [device-name] [seconds-per-channel]

use std::time::Duration;

use ps3300_audio::capture::{Recorder, input_devices};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let hint = args.get(1).map(String::as_str);
    let secs: f32 = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(1.5);
    eprintln!("inputs: {:?}", input_devices());
    for ch in 0..8u16 {
        let rec = match Recorder::start(hint, ch) {
            Ok(r) => r,
            Err(e) => {
                eprintln!("channel {}: {e}", ch + 1);
                break;
            }
        };
        std::thread::sleep(Duration::from_secs_f32(secs));
        let Ok(r) = rec.stop() else { continue };
        let rms = (r.samples.iter().map(|v| v * v).sum::<f32>() / r.samples.len().max(1) as f32).sqrt();
        let peak = r.samples.iter().fold(0.0f32, |m, v| m.max(v.abs()));
        eprintln!(
            "{} channel {}: {} Hz, RMS {:.1} dBFS, peak {:.1} dBFS",
            r.device,
            ch + 1,
            r.sample_rate,
            20.0 * rms.max(1e-9).log10(),
            20.0 * peak.max(1e-9).log10()
        );
    }
}
