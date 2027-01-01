//! Property tests for the partial patch agents send as JSON (`ps3300_core::semantic`): it round
//! trips through JSON, and any JSON that reads as one changes the fields it names and encodes to
//! MIDI data bytes within half a CC step of the values it asked for.

mod props;

use ps3300_core::codec::{Codec, ParamValue};
use ps3300_core::hardware::PatchMetadata;
use ps3300_core::semantic::{FieldInfo, MIXER_FIELDS, MixerParams, PANEL_FIELDS, PanelParams};
use proptest::collection::vec;
use proptest::prelude::*;
use proptest::sample::{Index, select};
use proptest::strategy::BoxedStrategy;
use ps3300_core::{PartialSemanticPatch, SemanticPatch};
use props::{Prop, unit};
use serde_json::{Map, Value, json};

/// The section keys of a partial patch, each with its field table.
const SECTIONS: [(&str, &[FieldInfo]); 5] =
    [("all_panels", PANEL_FIELDS), ("panel_1", PANEL_FIELDS), ("panel_2", PANEL_FIELDS), ("panel_3", PANEL_FIELDS), ("mixer", MIXER_FIELDS)];

/// A hardware row of CC values, each under 128: eight from each of 16 drawn words, so a case
/// draws 16 values per row rather than 128 (each shrinks toward a row of zeros).
fn row() -> impl Strategy<Value = [u8; 128]> + Clone {
    prop::array::uniform::<_, 16>(any::<u64>()).prop_map(|w| std::array::from_fn(|i| (w[i / 8] >> (8 * (i % 8))) as u8 & 0x7F))
}

/// A whole section with every field at a value its CC can send: what the selectors and switches
/// are drawn from.
fn full_section(row: &[u8; 128], mixer: bool) -> Map<String, Value> {
    let v = if mixer { json!(MixerParams::read_row(row)) } else { json!(PanelParams::read_row(row)) };
    v.as_object().cloned().unwrap_or_default()
}

/// The range a continuous field covers: (low, high).
fn span(codec: Codec) -> (f32, f32) {
    match codec {
        Codec::Bipolar(r) => (-r, r),
        _ => (0.0, 1.0),
    }
}

/// A value for a continuous field: mostly inside its range, some on the CC grid or at its ends,
/// some past it, and some at the ends of what an f32 holds.
fn float_for(codec: Codec) -> impl Strategy<Value = f32> + Clone {
    let (lo, hi) = span(codec);
    prop_oneof![
        4 => unit().prop_map(move |u| lo + u as f32 * (hi - lo)),
        1 => (0u8..128).prop_map(move |c| f32::decode(c, codec)),
        1 => select(vec![lo, hi, 0.0, -0.0, (lo + hi) / 2.0]),
        1 => unit().prop_map(move |u| (u as f32 * 20.0 - 10.0) * hi),
        1 => select(vec![f32::MAX, f32::MIN, 1e30, -1e30, 1e-30, f32::MIN_POSITIVE, -f32::MIN_POSITIVE, 3e38]),
    ]
}

fn continuous(f: &FieldInfo) -> bool {
    matches!(f.codec, Codec::Unit | Codec::Bipolar(_))
}

/// One section as drawn: the row its selectors and switches come from, the density, and per
/// field a draw `u` in `[0, 1)` and the field's draw. The field is set when `u >= 1 - density`,
/// so with odds of the density, and a `u` shrinking toward 0 drops the field.
fn is_set(u: f64, density: f64) -> bool {
    u >= 1.0 - density
}

/// The strategy behind [`is_set`]'s draws.
fn section_draw<T: Clone + std::fmt::Debug + 'static>(
    table: &'static [FieldInfo],
    field: impl Fn(&'static FieldInfo) -> BoxedStrategy<T>,
) -> impl Strategy<Value = ([u8; 128], f64, Vec<(f64, T)>)> {
    let fields: Vec<BoxedStrategy<(f64, T)>> = table.iter().map(|f| (unit(), field(f)).boxed()).collect();
    (row(), unit(), fields)
}

/// A partial patch drawn section by section, and how many fields it sets (`all_panels` counting
/// three times, as `touched_fields` counts it).
#[derive(Debug)]
struct Drawn {
    patch: PartialSemanticPatch,
    fields: usize,
}

fn drawn() -> impl Strategy<Value = Drawn> {
    // A continuous field's values (one per CC); none for a selector or switch, which takes the
    // section row's value.
    let floats = |f: &'static FieldInfo| if continuous(f) { vec(float_for(f.codec), f.cc.len()).boxed() } else { Just(Vec::new()).boxed() };
    let sections: Vec<_> = SECTIONS.iter().map(|&(_, table)| prop::option::weighted(0.5, section_draw(table, floats))).collect();
    sections.prop_map(|drawn| {
        let (mut top, mut fields) = (Map::new(), 0);
        for ((key, table), d) in SECTIONS.iter().zip(drawn) {
            let Some((row, density, values)) = d else { continue };
            let full = full_section(&row, *key == "mixer");
            let mut section = Map::new();
            for (f, (u, v)) in table.iter().zip(values) {
                if !is_set(u, density) {
                    continue;
                }
                let v = match (continuous(f), f.cc.len()) {
                    (true, 1) => json!(v[0]),
                    (true, _) => json!(v),
                    (false, _) => full[f.name].clone(),
                };
                section.insert(f.name.to_string(), v);
            }
            fields += section.len() * if *key == "all_panels" { 3 } else { 1 };
            top.insert(key.to_string(), Value::Object(section));
        }
        let patch = serde_json::from_value(Value::Object(top)).unwrap_or_else(|e| panic!("the generator drew a partial that does not read: {e}"));
        Drawn { patch, fields }
    })
}

/// A partial patch with any subset of fields, at values in and far
/// out of range, reads back from its JSON unchanged, and `touched_fields` counts what it sets.
/// 10,000 cases. The JSON half guards the derives' attributes and serde_json's float text (this
/// workspace builds it without `float_roundtrip`). Seen failing with `touched_fields` counting
/// `all_panels` twice, not three times (shrunk to `all_panels` holding only `temperament_cents`:
/// 2 for 3); and with `panel_1`'s `skip_serializing_if` made `skip_serializing` (shrunk to an
/// empty panel 1 section, written as `{}` and read back as `None`).
#[test]
fn a_partial_patch_round_trips_through_json() {
    props::check(Prop::new(file!(), "partial patch round trip", 0x9A7C_0001, 10_000), drawn(), |d: &Drawn| {
        let text = serde_json::to_string(&d.patch).map_err(|e| format!("does not write: {e}"))?;
        let back: PartialSemanticPatch = serde_json::from_str(&text).map_err(|e| format!("{text} does not read back: {e}"))?;
        if back != d.patch {
            return Err(format!("read back as {back:?} from {text}"));
        }
        if d.patch.touched_fields() != d.fields {
            return Err(format!("touched_fields {} for {} fields set", d.patch.touched_fields(), d.fields));
        }
        Ok(())
    });
}

/// JSON text spelled out by hand, so it holds what `serde_json` would never write: numbers past
/// f32 and f64, wrong types, unknown keys, and a few characters cut or added.
#[derive(Debug)]
struct Sent {
    text: String,
    /// Hardware rows (three panels, then the mixer) the base patch is read from.
    base: [[u8; 128]; 4],
}

/// A number as text: mostly an f32 as `serde_json` writes it, sometimes a spelling it never
/// writes, past f32 (which reads as infinity) or written long.
fn raw_number(codec: Codec) -> impl Strategy<Value = String> + Clone {
    prop_oneof![
        1 => select(vec!["1e39", "-1e39", "-0", "1e-50", "123456789012345678901234567890", "1E2", "0.5e1", "-7.0000001", "3.4028235e38", "3.4028236e38"])
            .prop_map(String::from),
        5 => float_for(codec).prop_map(|x| serde_json::to_string(&x).unwrap_or_default()),
    ]
}

/// One field's text as sent: a wrong type, or the field's own text, which for a selector or
/// switch is its section row's value (`None` here).
fn field_text(f: &'static FieldInfo) -> BoxedStrategy<Option<String>> {
    let own = match (continuous(f), f.cc.len()) {
        (true, 1) => raw_number(f.codec).prop_map(Some).boxed(),
        (true, n) => vec(raw_number(f.codec), n).prop_map(|v| Some(format!("[{}]", v.join(",")))).boxed(),
        (false, _) => Just(None).boxed(),
    };
    // A wrong type refuses the whole text, so it comes up rarely enough to leave most cases
    // readable.
    prop_oneof![
        1 => select(vec!["\"x\"", "true", "null", "[]", "{}", "-1", "7", "1e400", "-1e400"]).prop_map(|s| Some(s.to_string())),
        39 => own,
    ]
    .boxed()
}

fn sent() -> impl Strategy<Value = Sent> {
    let sections: Vec<_> =
        SECTIONS.iter().map(|&(_, table)| prop::option::weighted(0.5, (section_draw(table, field_text), prop::bool::weighted(0.1)))).collect();
    // Up to three characters cut or added, in about one text in seven.
    let damage = prop::option::weighted(0.15, vec((any::<Index>(), prop::bool::weighted(0.5), select(vec!['{', '}', '"', ',', ':', '1', 'e', '-', ' ', ']'])), 1..=3));
    (sections, damage, prop::array::uniform::<_, 4>(row())).prop_map(|(drawn, damage, base)| {
        let mut parts = Vec::new();
        for ((key, table), d) in SECTIONS.iter().zip(drawn) {
            let Some(((row, density, values), bogus)) = d else { continue };
            let full = full_section(&row, *key == "mixer");
            let mut fields = Vec::new();
            for (f, (u, text)) in table.iter().zip(values) {
                if !is_set(u, density) {
                    continue;
                }
                let value = text.unwrap_or_else(|| full[f.name].to_string());
                fields.push(format!("\"{}\":{value}", f.name));
            }
            if bogus {
                fields.push("\"bogus\":1".into());
            }
            parts.push(format!("\"{key}\":{{{}}}", fields.join(",")));
        }
        let mut text = format!("{{{}}}", parts.join(","));
        if let Some(damage) = damage {
            let mut chars: Vec<char> = text.chars().collect();
            for (at, cut, c) in damage {
                let at = if chars.is_empty() { 0 } else { at.index(chars.len()) };
                if cut && !chars.is_empty() {
                    chars.remove(at);
                } else {
                    chars.insert(at, c);
                }
            }
            text = chars.into_iter().collect();
        }
        Sent { text, base }
    })
}

fn object<T: serde::Serialize>(x: &T) -> Map<String, Value> {
    json!(x).as_object().cloned().unwrap_or_default()
}

/// Field `name` of `applied` against the base and the partial's layers, in the order `apply`
/// documents: the base, then `all_panels`, then the panel's own section.
fn layered(base: &Map<String, Value>, layers: &[Option<Map<String, Value>>], name: &str) -> Value {
    layers.iter().rev().flatten().find_map(|l| l.get(name).cloned()).unwrap_or_else(|| base[name].clone())
}

/// A decoded continuous value against the value it was sent: within half a CC step of the sent
/// value moved into the field's range, a value that is not finite reading as 0. A unit step is
/// 1/127; a bipolar field's widest step is its positive half's, range/63 (`codec` module doc).
fn near(sent: f64, decoded: f64, codec: Codec) -> bool {
    let (lo, hi) = span(codec);
    let target = if sent.is_finite() { sent.clamp(f64::from(lo), f64::from(hi)) } else { 0.0 };
    let step = match codec {
        Codec::Bipolar(r) => f64::from(r) / 63.0,
        _ => 1.0 / 127.0,
    };
    (decoded - target).abs() <= step / 2.0 * 1.0001
}

fn check_section(table: &[FieldInfo], applied: &Map<String, Value>, decoded: &Map<String, Value>, want: impl Fn(&str) -> Value) -> Result<(), String> {
    for f in table {
        let (got, want) = (&applied[f.name], want(f.name));
        if *got != want {
            return Err(format!("{} is {got}, the partial and base give {want}", f.name));
        }
        if !continuous(f) {
            if decoded[f.name] != *got {
                return Err(format!("{} decodes as {} from {got}", f.name, decoded[f.name]));
            }
            continue;
        }
        let pairs: Vec<(f64, f64)> = match (got, &decoded[f.name]) {
            (Value::Array(a), Value::Array(b)) => a.iter().zip(b).map(|(x, y)| (x.as_f64().unwrap_or(f64::NAN), y.as_f64().unwrap_or(f64::NAN))).collect(),
            (x, y) => vec![(x.as_f64().unwrap_or(f64::INFINITY), y.as_f64().unwrap_or(f64::NAN))],
        };
        if let Some((s, d)) = pairs.into_iter().find(|&(s, d)| !near(s, d, f.codec)) {
            return Err(format!("{} was sent {s} and decodes as {d}", f.name));
        }
    }
    Ok(())
}

/// Any text an agent sends either fails to read or reads as a partial
/// that, applied to a patch, sets the fields it names (a panel's own section over `all_panels`
/// over the patch), leaves the rest, and encodes to CCs that are MIDI data bytes, each continuous
/// value within half a CC step of what was sent moved into range. 25,000 cases, of which about
/// half read as a non-empty partial (11,899 of 25,003 with the three saved cases, when counted).
/// Seen failing with the unit encoder's clamp taken out (`unit_to_cc` keeping `x` as sent):
/// shrunk to `{"all_panels":{"mg1_freq":123456789012345678901234567890}}` on rows of zeros,
/// panel 1 held 255 at CC 55, a status byte.
#[test]
fn any_partial_patch_text_applies_to_data_bytes_near_its_values() {
    props::check(Prop::new(file!(), "partial patch apply", 0x9A7C_0002, 25_000), sent(), |s: &Sent| {
        let Ok(p) = serde_json::from_str::<PartialSemanticPatch>(&s.text) else { return Ok(()) };
        let _ = (p.touched_fields(), p.is_empty(), p.panels_changed());
        let mut hw_base = SemanticPatch::default().to_hardware(PatchMetadata::default());
        hw_base.panels = [s.base[0], s.base[1], s.base[2]];
        hw_base.mixer = s.base[3];
        let base = SemanticPatch::from_hardware(&hw_base);
        let applied = base.applied(&p);
        let hw = applied.to_hardware(PatchMetadata::default());
        if let Some((i, row)) = hw.panels.iter().chain([&hw.mixer]).enumerate().find(|(_, r)| r.iter().any(|&b| b > 127)) {
            return Err(format!("row {i} holds a byte over 127: {row:?}"));
        }
        let decoded = SemanticPatch::from_hardware(&hw);
        let all = p.all_panels.as_ref().map(object);
        for i in 0..3 {
            let layers = [all.clone(), p.panel(i).map(object)];
            let b = object(&base.panels[i]);
            check_section(PANEL_FIELDS, &object(&applied.panels[i]), &object(&decoded.panels[i]), |n| layered(&b, &layers, n))
                .map_err(|e| format!("panel {}: {e}", i + 1))?;
        }
        let b = object(&base.mixer);
        let layers = [p.mixer.as_ref().map(object)];
        check_section(MIXER_FIELDS, &object(&applied.mixer), &object(&decoded.mixer), |n| layered(&b, &layers, n)).map_err(|e| format!("mixer: {e}"))
    });
}
