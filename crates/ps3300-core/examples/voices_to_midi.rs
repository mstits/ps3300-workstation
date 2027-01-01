//! Write the characters as MIDI files to play on the synth: a saved sentence said plain and by each
//! character, and Bramble tapped, held and run at.
//! Run `cargo run -p ps3300-core --example voices_to_midi -- <folder> [sentence]`. For one file with a name of
//! your own, add `<name> <plain|Bright|Low> <amount> <press>`.
//!
//! Each file holds what a run sends for the keys pressed, tick by tick, made by the run's own code
//! (`PhraseRun::step`, `policy::Runner`). The JSON beside it has the patch to lay first and when the
//! first key goes down. LEFT, CENTER and RIGHT are on MIDI channels 1, 2 and 3, the mixer's volumes
//! on 1, so play it with the channels routed to the panels.
use std::{error::Error, fs, path::Path};

use ps3300_core::{
    character::BRAMBLE_POLICY,
    hardware::{CcTarget, HardwarePatch},
    phrase::{self, Hands, PhraseCharacter, PhraseControls, PhraseRun, Setting},
    policy::{Policy, PolicyInputs, Runner},
    semantic::{PartialSemanticPatch, SemanticPatch},
    smf::{self, TrackOut},
};
use serde_json::{Value, json};

/// A tick of a run, ms.
const TICK_MS: u64 = 10;
/// Ticks the panels stand ready before the key goes down, and ticks it stays down past the end.
const READY: u64 = 20;
const AFTER: u64 = 3;
/// At this tempo a tick of the file is 1 ms.
const TEMPO_US: u32 = 960_000;

/// What one run sends.
#[derive(Default)]
struct Take {
    tracks: [TrackOut; 3],
    controls: usize,
    notes: usize,
    most: usize,
}

impl Take {
    fn send(&mut self, tick: u64, settings: &[Setting]) {
        for &(target, cc, value) in settings {
            let channel = match target {
                CcTarget::Panel(p) => p,
                CcTarget::Mixer => 0,
            };
            self.tracks[usize::from(channel)].events.push((tick * TICK_MS, [0xB0 | channel, cc, value]));
        }
        self.controls += settings.len();
        self.most = self.most.max(settings.len());
    }

    fn note(&mut self, tick: u64, panel: u8, key: u8, on: bool) {
        let message = if on { [0x90 | panel, key, 100] } else { [0x80 | panel, key, 0] };
        self.tracks[usize::from(panel)].events.push((tick * TICK_MS, message));
        self.notes += usize::from(on);
    }

    /// The file, and the note beside it: what to lay first and what is in it.
    fn write(mut self, folder: &Path, name: &str, setup: &PartialSemanticPatch, about: Value) -> Result<(), Box<dyn Error>> {
        for (track, panel) in self.tracks.iter_mut().zip(["LEFT", "CENTER", "RIGHT"]) {
            track.name = panel.into();
        }
        let bytes = smf::write_format_1(name, TEMPO_US, &self.tracks);
        let back = smf::parse(&bytes).map_err(|e| e.to_string())?;
        let notes: usize = back.tracks.iter().map(|t| t.notes.len()).sum();
        if notes != self.notes {
            return Err(format!("{name}: {} notes went in and {notes} came back", self.notes).into());
        }
        let mut note = json!({
            "tag": name,
            "setup": setup,
            "counts": { "notes": notes, "ccs": self.controls, "seconds": back.duration_s(), "most_ccs_in_a_tick": self.most },
        });
        for (key, value) in about.as_object().into_iter().flatten() {
            note[key] = value.clone();
        }
        fs::write(folder.join(format!("{name}.mid")), bytes)?;
        fs::write(folder.join(format!("{name}.json")), serde_json::to_string_pretty(&note)?)?;
        eprintln!("{name}: {:.2} s, {notes} notes, {} controls, at most {} in a tick", back.duration_s(), self.controls, self.most);
        Ok(())
    }
}

/// The synth with `setup` laid on it.
fn laid(setup: &PartialSemanticPatch) -> HardwarePatch {
    SemanticPatch::from_hardware(&HardwarePatch::default()).applied(setup).to_hardware(Default::default())
}

/// The home key pressed for the `press`th time in a run and held to the end of the sentence.
/// Low's colour is another at each press.
fn say(folder: &Path, file: &str, sentence: &str, character: Option<PhraseCharacter>, amount: f64, press: u64) -> Result<(), Box<dyn Error>> {
    let phrase = phrase::find(sentence, None)?;
    let key = phrase.home_key();
    let mut synth = laid(phrase.patch());
    let mut run = PhraseRun::default();
    run.controls = PhraseControls { character, amount, ..Default::default() };
    let (from, to) = (READY, READY + phrase.frames() as u64 + AFTER);
    let mut take = Take::default();
    let mut cluster: Vec<u8> = Vec::new();
    for all in 0..press * (to + 1) {
        let tick = all % (to + 1);
        if tick == 0 {
            synth = laid(phrase.patch());
        }
        let keys: &[u8] = if (from..to).contains(&tick) { std::slice::from_ref(&key) } else { &[] };
        let settings = run.step(&phrase, (all * TICK_MS) as f64 / 1000.0, Hands { keys, restruck: false }, &synth, |_, volume| volume);
        for &(target, cc, value) in &settings {
            synth.set(target, cc, value);
        }
        // The presses before it are played and not written.
        if all / (to + 1) + 1 < press {
            continue;
        }
        take.send(tick, &settings);
        // The key sounds LEFT, and the run gives it to CENTER.
        if tick == from || tick == to {
            take.note(tick, 0, key, tick == from);
            take.note(tick, 1, key, tick == from);
        }
        let now = run.noise_keys(&phrase);
        for &k in cluster.iter().filter(|k| !now.contains(k)) {
            take.note(tick, 2, k, false);
        }
        for &k in now.iter().filter(|k| !cluster.contains(k)) {
            take.note(tick, 2, k, true);
        }
        cluster = now.to_vec();
    }
    let about = json!({
        "says": phrase.says(),
        "character": character,
        "amount": amount,
        "press": press,
        "at_s": (from * TICK_MS) as f64 / 1000.0,
        "seconds": phrase.seconds(),
        "key": key,
    });
    take.write(folder, file, phrase.patch(), about)
}

/// Bramble played by `keys`: each a key, the tick it goes down and how many it stays.
fn creature(folder: &Path, file: &str, keys: &[(u8, u64, u64)]) -> Result<(), Box<dyn Error>> {
    let policy = Policy::from_json(&serde_json::from_str(BRAMBLE_POLICY)?)?;
    let setup = policy.spec().setup.clone().unwrap_or_default();
    let mut synth = laid(&setup);
    let mut runner = Runner::new(policy);
    let mut take = Take::default();
    let mut down: Vec<u8> = Vec::new();
    let to = keys.iter().map(|&(_, from, long)| from + long).max().unwrap_or(0) + READY;
    for tick in 0..=to {
        let now: Vec<u8> = keys.iter().filter(|&&(_, from, long)| (from..from + long).contains(&tick)).map(|k| k.0).collect();
        let time_s = (tick * TICK_MS) as f64 / 1000.0;
        let writes = runner.tick(time_s, &PolicyInputs { keys: now.clone(), time_s, ..Default::default() }, &synth);
        let settings: Vec<Setting> = writes.iter().map(|w| (w.target, w.cc, w.value)).collect();
        for &(target, cc, value) in &settings {
            synth.set(target, cc, value);
        }
        take.send(tick, &settings);
        for &k in down.iter().filter(|k| !now.contains(k)) {
            take.note(tick, 0, k, false);
        }
        for &k in now.iter().filter(|k| !down.contains(k)) {
            take.note(tick, 0, k, true);
        }
        down = now;
    }
    let at = keys.first().map_or(0, |k| k.1);
    let about = json!({ "creature": "Bramble", "keys": keys, "at_s": (at * TICK_MS) as f64 / 1000.0, "seconds": ((to - READY - at) * TICK_MS) as f64 / 1000.0 });
    take.write(folder, file, &setup, about)
}

fn main() -> Result<(), Box<dyn Error>> {
    let mut args = std::env::args().skip(1);
    let folder = args.next().ok_or("give the folder to write to")?;
    let sentence = args.next().unwrap_or_else(|| "Black cat".into());
    let folder = Path::new(&folder);
    fs::create_dir_all(folder)?;
    let one: Vec<String> = args.collect();
    if let [name, who, amount, press] = one.as_slice() {
        let who = if who == "plain" { None } else { Some(serde_json::from_value(json!(who))?) };
        return say(folder, name, &sentence, who, amount.parse()?, press.parse()?);
    }
    let tag = sentence.to_lowercase().replace(' ', "-");
    say(folder, &format!("{tag}-plain"), &sentence, None, 0.0, 1)?;
    for (who, name) in [(PhraseCharacter::Bright, "bright"), (PhraseCharacter::Low, "low")] {
        for amount in [0.0, 0.25, 0.5, 0.75, 1.0] {
            say(folder, &format!("{tag}-{name}-{:03.0}", amount * 100.0), &sentence, Some(who), amount, 1)?;
        }
    }
    for press in 2..=3 {
        say(folder, &format!("{tag}-low-100-press-{press}"), &sentence, Some(PhraseCharacter::Low), 1.0, press)?;
    }
    let taps: Vec<(u8, u64, u64)> = (0..4).map(|i| (76, READY + i * 90, 12)).collect();
    let climb: Vec<(u8, u64, u64)> = (0..13).map(|i| (60 + 2 * i as u8, READY + i * 15, 12)).collect();
    creature(folder, "bramble-taps", &taps)?;
    creature(folder, "bramble-held", &[(76, READY, 800)])?;
    creature(folder, "bramble-run", &climb)
}
