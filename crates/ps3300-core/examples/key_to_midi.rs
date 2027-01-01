//! Write what a run sends while a key plays a phrase file, as a MIDI file to play on the synth.
//!   cargo run -p ps3300-core --example key_to_midi -- [--cents FILE] FOLDER PHRASES NAME KEY DOWN_S [NAME KEY DOWN_S ...]
//! FILE says how many cents each key of the synth is off, and the run then puts the phrase in tune by it.
//! It is JSON: a row of twelve, C to B, for each of LEFT, CENTER and RIGHT.
//! PHRASES is a folder of phrase files and NAME one of them. The key goes down after 0.2 s and stays down
//! for DOWN_S. KEY can be two keys, as 60,64: the second goes down 0.2 s after the first goes up, for as
//! long. That take is written once more, as `-ringing`, without the moves of LEFT's EM RELEASE that close
//! the first note, to hear what they do. The settings and notes come from the run's own code
//! (`PhraseRun::step`), one step every 10 ms. LEFT, CENTER and RIGHT are on MIDI channels 1, 2 and 3 and
//! the mixer's volumes on 1, so play the file with the channels routed to the panels. The JSON beside it
//! is the patch to lay first.
use std::{collections::BTreeSet, error::Error, fs, ops::Range, path::Path, path::PathBuf};

use ps3300_core::cc::panel;
use ps3300_core::hardware::CcTarget;
use ps3300_core::phrase::{self, Hands, Meant, PhraseRun, PhraseTuning, Store, UnitTuning};
use ps3300_core::semantic::SemanticPatch;
use ps3300_core::smf::{self, TrackOut};

/// Steps before the key goes down, and from its lift to a second one.
const READY: u64 = 20;
/// At this tempo a tick of the file is 1 ms.
const TEMPO_US: u32 = 960_000;

fn write(folder: &Path, store: &Store, tuning: PhraseTuning, name: &str, played: &[u8], down_s: f64, closing: bool) -> Result<(), Box<dyn Error>> {
    let phrase = phrase::find(name, Some(store))?;
    let mut synth = SemanticPatch::from_hardware(&Default::default()).applied(phrase.patch()).to_hardware(Default::default());
    let mut run = PhraseRun::default();
    run.tune_to(tuning);
    let mut tracks: [TrackOut; 3] = std::array::from_fn(|_| TrackOut::default());
    let down = (down_s * 100.0).round() as u64;
    let from = |i: usize| READY + i as u64 * (down + READY);
    let held: Vec<(u8, Range<u64>)> = played.iter().enumerate().map(|(i, &k)| (k, from(i)..from(i) + down)).collect();
    let end = from(played.len()) - READY + phrase.frames() as u64 + 10;
    let mut on: BTreeSet<(u8, u8)> = BTreeSet::new();
    let (mut controls, mut most) = (0, 0);
    for step in 0..=end {
        let ms = step * 10;
        let keys: Vec<u8> = held.iter().filter(|h| h.1.contains(&step)).map(|h| h.0).collect();
        let mut settings = run.step(&phrase, ms as f64 / 1000.0, Hands { keys: &keys, restruck: false }, &synth, |_, volume| volume);
        settings.retain(|s| closing || (s.0, s.1) != (CcTarget::Panel(0), panel::EM_RELEASE));
        for &(target, cc, value) in &settings {
            synth.set(target, cc, value);
            let channel = if let CcTarget::Panel(p) = target { p } else { 0 };
            tracks[usize::from(channel)].events.push((ms, [0xB0 | channel, cc, value]));
        }
        controls += settings.len();
        most = most.max(settings.len());
        // The player's key sounds LEFT. The run gives CENTER and RIGHT theirs.
        let left = keys.iter().map(|&k| (0, k));
        let center = run.center_keys(&phrase).map(|k| (1, k));
        let now: BTreeSet<(u8, u8)> = left.chain(center).chain(run.noise_keys(&phrase).into_iter().map(|k| (2, k))).collect();
        for &(panel, k) in on.difference(&now) {
            tracks[usize::from(panel)].events.push((ms, [0x80 | panel, k, 0]));
        }
        for &(panel, k) in now.difference(&on) {
            tracks[usize::from(panel)].events.push((ms, [0x90 | panel, k, 100]));
        }
        on = now;
    }
    if !on.is_empty() {
        return Err(format!("{name}: {on:?} still sounds at the end").into());
    }
    let keys: Vec<String> = played.iter().map(u8::to_string).collect();
    let tag = format!("{}-{}{}", name.to_lowercase().replace(' ', "-"), keys.join("-"), if closing { "" } else { "-ringing" });
    let bytes = smf::write_format_1(&tag, TEMPO_US, &tracks);
    let back = smf::parse(&bytes).map_err(|e| e.to_string())?;
    fs::write(folder.join(format!("{tag}.mid")), bytes)?;
    fs::write(folder.join(format!("{tag}.json")), serde_json::to_string_pretty(phrase.patch())?)?;
    let notes: usize = back.tracks.iter().map(|t| t.notes.len()).sum();
    eprintln!("{tag}: {:.2} s, {notes} notes, {controls} controls, at most {most} in a step", back.duration_s());
    Ok(())
}

fn main() -> Result<(), Box<dyn Error>> {
    let mut args = std::env::args().skip(1).peekable();
    let mut tuning = PhraseTuning::default();
    if args.next_if_eq("--cents").is_some() {
        let file = args.next().ok_or("give the file of cents")?;
        let sounds: [[f64; 12]; 3] = serde_json::from_str(&fs::read_to_string(file)?)?;
        tuning.keys = Some(UnitTuning { sounds, meant: Meant::default() });
    }
    let folder = PathBuf::from(args.next().ok_or("give the folder to write to")?);
    let store = Store::new(PathBuf::from(args.next().ok_or("give the folder of phrase files")?));
    let takes: Vec<String> = args.collect();
    fs::create_dir_all(&folder)?;
    for take in takes.chunks(3) {
        let [name, key, down_s] = take else { return Err("give NAME KEY DOWN_S for each".into()) };
        let played: Vec<u8> = key.split(',').map(str::parse).collect::<Result<_, _>>()?;
        write(&folder, &store, tuning, name, &played, down_s.parse()?, true)?;
        if played.len() > 1 {
            write(&folder, &store, tuning, name, &played, down_s.parse()?, false)?;
        }
    }
    Ok(())
}
