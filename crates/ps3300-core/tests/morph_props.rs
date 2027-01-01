//! Property tests for the morph (`ps3300_core::morph`): over random corners and places on the pad,
//! no field of a blend leaves the range its corners span, and no switch or selector rests on a
//! value that no corner with weight has.

mod props;

use proptest::prelude::*;
use ps3300_core::codec::Codec;
use ps3300_core::morph::{Axes, FLIP_HOLD_MS, Rule, Switches, blend_n, corner_weights, rule_of};
use ps3300_core::safety::CAP_STACKED;
use ps3300_core::semantic::{FieldInfo, MIXER_FIELDS, PANEL_FIELDS};
use ps3300_core::{HardwarePatch, SafetyLimiter, SemanticPatch};
use props::Prop;
use serde_json::{Value, json};

/// Any patch: the switches and selectors from random CCs, and every continuous field at a value
/// of its own, not on the CC grid, with its ends and the bottom of its travel drawn often.
fn patch() -> impl Strategy<Value = SemanticPatch> + Clone {
    let row = || prop::collection::vec(0u8..128, 128);
    let knob = prop_oneof![6 => 0.0f32..=1.0, 1 => Just(0.0), 1 => Just(1.0), 2 => 0.0f32..0.1];
    (row(), row(), row(), row(), prop::collection::vec(knob, 200)).prop_map(|(a, b, c, m, knobs)| {
        let hw = HardwarePatch {
            panels: [a, b, c].map(|r| r.try_into().unwrap()),
            mixer: m.try_into().unwrap(),
            ..Default::default()
        };
        let mut v = json!(SemanticPatch::from_hardware(&hw));
        let mut knobs = knobs.into_iter().cycle();
        for (section, fields) in sections() {
            for f in fields {
                let span = |u: f32| match f.codec {
                    Codec::Bipolar(r) => json!((2.0 * u - 1.0) * r),
                    _ => json!(u),
                };
                let at = v.pointer_mut(&format!("{section}/{}", f.name)).unwrap();
                match at {
                    Value::Array(pots) => pots.iter_mut().for_each(|p| *p = span(knobs.next().unwrap())),
                    Value::Number(_) => *at = span(knobs.next().unwrap()),
                    _ => {}
                }
            }
        }
        serde_json::from_value(v).unwrap()
    })
}

/// Each part of a patch as JSON, with its fields.
fn sections() -> [(&'static str, &'static [FieldInfo]); 4] {
    [("/panels/0", PANEL_FIELDS), ("/panels/1", PANEL_FIELDS), ("/panels/2", PANEL_FIELDS), ("/mixer", MIXER_FIELDS)]
}

/// A field's numbers in a patch's JSON: one, or a panel's twelve pots.
fn numbers(patch: &Value, section: &str, field: &str) -> Vec<f64> {
    match &patch[section.split('/').nth(1).unwrap()] {
        Value::Array(panels) => match &panels[section[8..].parse::<usize>().unwrap()][field] {
            Value::Array(pots) => pots.iter().map(|p| p.as_f64().unwrap()).collect(),
            v => vec![v.as_f64().unwrap()],
        },
        mixer => vec![mixer[field].as_f64().unwrap()],
    }
}

/// The switch that lets `field` through, if one does.
fn gate_of(fields: &[FieldInfo], field: &str) -> Option<&'static str> {
    fields.iter().find(|g| matches!(rule_of(g.name), Some(Rule::Gate(behind)) if behind.contains(&field))).map(|g| g.name)
}

/// The cursor goes from place to place over four random corners and rests at each until the hold
/// is over. No flip is waiting then, and every switch and selector stands on a value of a corner
/// that weighs anything; REVERSE on one of a corner that modulates the pitch, switch on and a
/// depth above 0, where there is one.
#[test]
fn a_resting_switch_belongs_to_a_corner_in_play() {
    let p = Prop::new(file!(), "a_resting_switch_belongs_to_a_corner_in_play", 0x3300_0006, 1000);
    let place = || prop_oneof![2 => 0.0f64..=1.0, 1 => Just(0.0), 1 => Just(1.0)];
    let places = prop::collection::vec((place(), place(), 0.0f64..30.0), 2..8);
    props::check(p, (prop::array::uniform4(patch()), places), |(corners, places)| {
        let as_json = corners.each_ref().map(|c| json!(c));
        let mut switches = Switches::default();
        for (x, y, dt) in places {
            let weights = corner_weights(*x, *y);
            let parts: Vec<(f64, &SemanticPatch)> = weights.into_iter().zip(corners).collect();
            let mut go = |dt| switches.blend_n(dt, &parts, &Axes::default(), &SafetyLimiter::default()).ok_or("no blend");
            let _ = go(*dt)?;
            let out = json!(go(FLIP_HOLD_MS)?.patch());
            if switches.waiting() {
                return Err(format!("at {x}, {y} a flip still waits after the hold"));
            }
            let in_play: Vec<&Value> = weights.iter().zip(&as_json).filter(|(w, _)| **w > 0.0).map(|(_, c)| c).collect();
            for (section, fields) in sections() {
                for f in fields.iter().filter(|f| matches!(rule_of(f.name), Some(Rule::Switch | Rule::Gate(_)))) {
                    let at = format!("{section}/{}", f.name);
                    let modulates = |c: &&&Value| {
                        let depth = |name| c.pointer(&format!("{section}/{name}")).and_then(Value::as_f64).unwrap_or(0.0);
                        c.pointer(&format!("{section}/sg_mod_on")) == Some(&json!(true))
                            && (depth("sg_mod_mg1") > 0.0 || depth("sg_mod_ext") > 0.0)
                    };
                    let mut from: Vec<&Value> = in_play.iter().filter(modulates).copied().collect();
                    if f.name != "sg_mod_reverse" || from.is_empty() {
                        from = in_play.clone();
                    }
                    if !from.iter().any(|c| c.pointer(&at) == out.pointer(&at)) {
                        return Err(format!("{at} rests on {:?} at {x}, {y}, which no corner in play has", out.pointer(&at)));
                    }
                }
            }
        }
        Ok(())
    });
}

/// Every number of the blend lies between the least and the greatest of the corners that weigh
/// anything. A depth or volume whose switch is off in one corner and on in another counts as 0
/// in the first, and the speaker saver may take a volume down to its lowest cap.
#[test]
fn no_field_leaves_its_corners_range() {
    let p = Prop::new(file!(), "no_field_leaves_its_corners_range", 0x3300_0005, 2000);
    let place = || prop_oneof![8 => 0.0f64..=1.0, 1 => Just(0.0), 1 => Just(1.0)];
    let corners = prop::array::uniform4(patch());
    props::check(p, (corners, place(), place(), 0u8..128), |(corners, x, y, key)| {
        let weights = corner_weights(*x, *y);
        let parts: Vec<(f64, &SemanticPatch)> = weights.into_iter().zip(corners).collect();
        let axes = Axes { key: *key, ..Default::default() };
        let out = json!(blend_n(&parts, &axes, &SafetyLimiter::default()).ok_or("no blend")?.patch());
        let in_play: Vec<Value> = parts.iter().filter(|p| p.0 > 0.0).map(|p| json!(p.1)).collect();
        for (section, fields) in sections() {
            for f in fields.iter().filter(|f| matches!(f.codec, Codec::Unit | Codec::Bipolar(_))) {
                let gates: Vec<bool> = gate_of(fields, f.name).map_or(vec![], |g| {
                    in_play.iter().map(|c| c.pointer(&format!("{section}/{g}")).unwrap().as_bool().unwrap()).collect()
                });
                let folded = gates.contains(&true) && gates.contains(&false);
                let from: Vec<Vec<f64>> = in_play.iter().map(|c| numbers(c, section, f.name)).collect();
                for (k, got) in numbers(&out, section, f.name).into_iter().enumerate() {
                    let mut low = from.iter().map(|c| c[k]).fold(f64::MAX, f64::min);
                    let high = from.iter().map(|c| c[k]).fold(f64::MIN, f64::max);
                    if f.name.ends_with("_volume") {
                        low = low.min(f64::from(f32::from(CAP_STACKED) / 127.0));
                    }
                    if folded {
                        low = low.min(0.0);
                    }
                    if !(low..=high).contains(&got) {
                        return Err(format!("{section} {} {k}: {got} is outside {low} to {high}", f.name));
                    }
                }
            }
        }
        Ok(())
    });
}
