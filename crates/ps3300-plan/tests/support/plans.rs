//! Python's saved plans put back together as this crate's own, and phrase files laid side by side.
//! What follows a fit can then be compared with Python's apart from the fits.

#![allow(dead_code)]

use ps3300_plan::analysis::Class;
use ps3300_plan::json::Value;
use ps3300_plan::laws::Laws;
use ps3300_plan::noise::{self, NoiseFit, Shape};
use ps3300_plan::plan::{Plan, VoicedFit};
use ps3300_plan::table::Table;

use crate::support::Reference;

/// The words `tests/reference/phrase_dump.py` puts in the file of the clip `name`.
pub fn words(name: &str) -> (String, &'static str) {
    (format!("the clip \"{name}\", d\u{e9}j\u{e0} vu"), "tests/reference/phrase_dump.py, from a saved plan")
}

/// The voiced fit Python saved. Its archives hold each stretch's cost by start, the best one kept.
pub fn voiced_fit(reference: &Reference) -> VoicedFit {
    let starts = (0..).map(|r| format!("run{r}_starts")).take_while(|name| reference.has(name));
    VoicedFit {
        controls: reference.table("v_controls"),
        error_db: reference.numbers("v_error").to_vec(),
        center_partials_db: reference.table("v_center_partials"),
        left_partials_db: reference.table("v_left_partials"),
        keys: reference.numbers("v_keys").iter().map(|&key| key as u8).collect(),
        costs: starts.map(|name| reference.table(&name).column(0).into_iter().fold(f64::INFINITY, f64::min)).collect(),
    }
}

/// The noise fit Python saved: "n" as the plan ends with it, "n0" before the hiss rule's overlay.
pub fn noise_fit(laws: &Laws, reference: &Reference, saved: &str) -> NoiseFit {
    let name = |field: &str| format!("{saved}_{field}");
    let numbers = |field: &str| reference.numbers(&name(field));
    // With every frame silent the fit has the clip's size and nothing in it.
    let silent = vec![Class::Silent; reference.frames()];
    let settings = noise::Settings::default();
    let mut fit = noise::fit(laws, &reference.table("target"), &silent, None, 0.0, 0, &settings, &mut |_| Ok(()))
        .expect("nobody stops it");
    fit.right_knobs = reference.table(&name("right_knobs"));
    fit.right_level_db = numbers("right_level_db").to_vec();
    fit.center_knobs = reference.table(&name("center_knobs"));
    fit.center_level_db = numbers("center_level_db").to_vec();
    fit.center_key = numbers("center_key").iter().map(|&key| key as u8).collect();
    fit.right_on = reference.flags(&name("right_on"));
    fit.center_on = reference.flags(&name("center_on"));
    fit.model_db = reference.table(&name("model_db"));
    fit.right_model_db = reference.table(&name("right_model_db"));
    fit.center_model_db = reference.table(&name("center_model_db"));
    fit.error_db = numbers("error_db").to_vec();
    fit.kind = numbers("kind").iter().map(|&kind| (kind >= 0.0).then_some(kind as usize)).collect();
    fit.shape = numbers("shape").iter().map(|&shape| [None, Some(Shape::Bank), Some(Shape::Flat)][shape as usize]).collect();
    fit
}

/// The whole plan Python saved.
pub fn plan(laws: &Laws, reference: &Reference) -> Plan {
    let mixer = |panel: u8| {
        reference.numbers(&format!("mixer{panel}")).iter().map(|&cc| (!cc.is_nan()).then_some(cc as u8)).collect()
    };
    Plan {
        frames: reference.frames(),
        classes: reference.classes("classes"),
        tracks: reference.tracks(),
        voiced: voiced_fit(reference),
        noise: noise_fit(laws, reference, "n"),
        gain_db: reference.number("gain_db"),
        mixer: [mixer(1), mixer(2), mixer(3)],
        power: reference.numbers("power").to_vec(),
        noise_alone: reference.flags("noise_alone"),
        noise_over: reference.flags("noise_over"),
        periodic_low: reference.numbers("periodic_low").to_vec(),
        periodic_top: reference.numbers("periodic_top").to_vec(),
    }
}

/// Frames `from` to `to` of a plan, as if the clip had held no others.
pub fn part_of(plan: &Plan, from: usize, to: usize) -> Plan {
    let rows = |table: &Table| table.slice(from, to);
    let mut part = plan.clone();
    part.frames = to - from;
    part.classes = plan.classes[from..to].to_vec();
    part.tracks.f0 = plan.tracks.f0[from..to].to_vec();
    part.voiced.controls = rows(&plan.voiced.controls);
    part.noise.right_knobs = rows(&plan.noise.right_knobs);
    part.noise.center_knobs = rows(&plan.noise.center_knobs);
    part.noise.right_on = plan.noise.right_on[from..to].to_vec();
    part.noise.center_on = plan.noise.center_on[from..to].to_vec();
    part.noise.kind = plan.noise.kind[from..to].to_vec();
    part.noise.shape = plan.noise.shape[from..to].to_vec();
    part.mixer = [0, 1, 2].map(|panel| plan.mixer[panel][from..to].to_vec());
    part
}

/// One place where two JSON values differ.
#[derive(Debug)]
pub struct Apart {
    /// The entry's names and places, from the outside in.
    pub at: String,
    pub want: String,
    pub got: String,
    /// How far apart two numbers are, over the larger. Infinite for anything else.
    pub share: f64,
}

/// Every place where `got` differs from `want`, a whole number from the same fraction included.
pub fn apart(want: &Value, got: &Value) -> Vec<Apart> {
    let mut out = Vec::new();
    walk(want, got, String::new(), &mut out);
    out
}

fn walk(want: &Value, got: &Value, at: String, out: &mut Vec<Apart>) {
    let short = |value: &Value| value.dumps().chars().take(60).collect::<String>();
    let mut differ = |share: f64| out.push(Apart { at: at.clone(), want: short(want), got: short(got), share });
    match (want, got) {
        (Value::List(a), Value::List(b)) if a.len() == b.len() => {
            for (i, (a, b)) in a.iter().zip(b).enumerate() {
                walk(a, b, format!("{at}/{i}"), out);
            }
        }
        (Value::Table(a), Value::Table(b)) if a.iter().map(|entry| &entry.0).eq(b.iter().map(|entry| &entry.0)) => {
            for ((name, a), (_, b)) in a.iter().zip(b) {
                walk(a, b, format!("{at}/{name}"), out);
            }
        }
        (Value::Float(a), Value::Float(b)) => {
            if a.to_bits() != b.to_bits() {
                differ((a - b).abs() / a.abs().max(b.abs()));
            }
        }
        (a, b) if a == b => {}
        _ => differ(f64::INFINITY),
    }
}
