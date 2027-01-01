//! Turn knobs on a phrase as a hand on the synth does, and keep what comes of it as a phrase file.
//!   cargo run -p ps3300-core --example turn_a_knob -- PHRASES NAME KEY NEW_NAME PANEL.CONTROL=VALUE ...
//! PHRASES is the folder the copy goes to, and NAME one of its phrases or of the app's own. The key is
//! held, and 0.3 s in each control named goes to VALUE (0 to 127), one step every 10 ms, one after the
//! other. The turns are read and the copy is written by the run's own code. `key_to_midi` then writes
//! what either file plays.
use std::{error::Error, path::PathBuf};

use ps3300_core::phrase::{self, Hands, PhraseRun, Store};
use ps3300_core::policy::field_name;
use ps3300_core::run_mixer::KnobTurn;
use ps3300_core::semantic::SemanticPatch;

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [folder, name, key, new_name, knobs @ ..] = &args[..] else { return Err("give PHRASES NAME KEY NEW_NAME PANEL.CONTROL=VALUE ...".into()) };
    let store = Store::new(PathBuf::from(folder));
    let phrase = phrase::find(name, Some(&store))?;
    let key: u8 = key.parse()?;
    let mut synth = SemanticPatch::from_hardware(&Default::default()).applied(phrase.patch()).to_hardware(Default::default());
    let (mut run, mut ticks, mut hand) = (PhraseRun::default(), 0u32, Vec::<KnobTurn>::new());
    let mut tick = |synth: &mut ps3300_core::hardware::HardwarePatch, down: bool, turns: Option<KnobTurn>| {
        ticks += 1;
        let keys: &[u8] = if down { &[key] } else { &[] };
        if let Some(t) = turns {
            hand.retain(|h| (h.target, h.cc) != (t.target, t.cc));
            hand.push(KnobTurn { count: ticks, ..t });
            synth.set(t.target, t.cc, t.value);
        }
        run.knobs(hand.clone());
        for (target, cc, value) in run.step(&phrase, f64::from(ticks) / 100.0, Hands { keys, restruck: false }, synth, |_, volume| volume) {
            synth.set(target, cc, value);
        }
        run.live(&phrase).turned
    };
    (0..20).for_each(|_| drop(tick(&mut synth, false, None)));
    (0..30).for_each(|_| drop(tick(&mut synth, true, None)));
    let mut turned = Vec::new();
    for knob in knobs {
        let (control, to) = knob.split_once('=').ok_or("a knob is PANEL.CONTROL=VALUE")?;
        let (target, cc) = phrase.turnable().into_iter().find(|&(t, cc)| field_name(t, cc) == control).ok_or_else(|| format!("{control} is none {name} carries a turn on"))?;
        let to: u8 = to.parse()?;
        while synth.get(target, cc) != to {
            let now = synth.get(target, cc);
            let value = if now < to { now + 1 } else { now - 1 };
            turned = tick(&mut synth, true, Some(KnobTurn { target, cc, value, count: 0 }));
        }
    }
    let path = store.save_new(new_name, &phrase.with_turned(&turned))?;
    let by: Vec<String> = turned.iter().map(|t| format!("{} {:+}", t.control, t.steps)).collect();
    eprintln!("{}: {}", path.display(), by.join(", "));
    Ok(())
}
