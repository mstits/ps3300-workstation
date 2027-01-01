//! Compare two edits of aligned local speech and instrument recordings.
use ps3300_audio::{
    vocoder::{vocode_options,vocode_puppet,VoiceColor},
    wav::{read_mono, write_mono},
};
use std::path::Path;
fn main() -> Result<(), String> {
    let mut args: Vec<_> = std::env::args_os().skip(1).collect();
    let detail = args.first().is_some_and(|x| x == "--detail");
    let puppet = args.first().is_some_and(|x| x == "--puppet");
    let replace = args.first().is_some_and(|x| x == "--replace");
    if detail || puppet || replace { args.remove(0); }
    let [voice, carrier, standard, focused] = args.as_slice() else {
        return Err("Expected [--detail | --puppet | --replace] voice.wav carrier.wav first.wav second.wav".into());
    };
    let (v, sr) = read_mono(Path::new(voice), None)?;
    let (c, rate) = read_mono(Path::new(carrier), None)?;
    if sr != rate || v.len() != c.len() || v.is_empty() {
        return Err("Match lengths and sample rates first".into());
    }
    if standard == focused { return Err("Choose distinct output files".into()); }
    for path in [standard, focused] {
        if Path::new(path).exists() {
            return Err("Output already exists".into());
        }
    }
    for (path, on) in [(standard, false), (focused, true)] {
        // Equal character, identical carrier. Only the second admits mic consonants.
        let out = if replace && !on {
            vocode_puppet(&v, &c, sr, VoiceColor { character: 100, ..Default::default() })
        } else if replace {
            vocode_options(&v, &c, sr, false, false)
        } else if puppet {
            let color = if on { VoiceColor{bass_db:3, treble_db:-1, character:20} } else { VoiceColor::default() };
            vocode_puppet(&v,&c,sr,color)
        } else {
            vocode_options(&v, &c, sr, on && !detail, on && detail)
        };
        write_mono(Path::new(path), &out, sr)?;
    }
    Ok(())
}
