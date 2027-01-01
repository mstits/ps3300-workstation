//! A planned clip as a phrase file, which the app plays from a key.
//!
//! The file holds the plan's table frame by frame, the patch the plan expects and the laws the
//! player needs to work the low-pass out again for another key and to move the vocal tract and the
//! breath. It holds no audio. Its fields, their order and the way its numbers are written are those
//! of `scripts/measure/planned_speech/phrase.py`.

use crate::analysis::Class;
use crate::dsp;
use crate::json::Value;
use crate::laws::{self, CENTER, LEFT, Laws, NoiseKind};
use crate::midi::{self, Field, round_to};
use crate::noise::{NoiseFit, Shape};
use crate::plan::{Plan, knob_cc, nearest_key};
use crate::table::runs;

pub const FORMAT: &str = "ps3300-phrase";
pub const VERSION: i64 = 1;
/// How far COARSE and FINE move a key together, semitones either way.
pub const TUNE_ST: f64 = 7.9;
/// How long a press has before the voice opens, frames.
pub const LEAD_FRAMES: usize = 2;
/// The longest phrase the app takes, frames: 30 s.
pub const MAX_FRAMES: usize = 3000;
/// The mixer values a noise may be turned down and up to.
const NOISE_VOLUME: [i64; 2] = [4, 90];

/// Why a plan makes no phrase.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// No frame has a voice to put on the key.
    NoVoice,
    /// The phrase would have this many frames, over [`MAX_FRAMES`].
    TooLong(usize),
}

fn table(entries: Vec<(&str, Value)>) -> Value {
    Value::Table(entries.into_iter().map(|(name, value)| (name.to_string(), value)).collect())
}

fn text_of(text: &str) -> Value {
    Value::Text(text.to_string())
}

fn numbers(values: &[f64]) -> Value {
    Value::List(values.iter().copied().map(Value::Float).collect())
}

/// Three resonator knobs as their control values.
fn band_steps(knobs: &[f64]) -> Value {
    Value::List(knobs.iter().map(|&knob| Value::Int(i64::from(knob_cc(knob)))).collect())
}

/// The pitch a held key stands for, Hz: the middle of these voiced frames' pitch.
///
/// When the movement about it does not fit inside what the tune knobs reach, it moves by as little
/// as lets the whole movement fit. A movement wider than both reaches is centred.
pub fn middle_pitch(f0: &[f64]) -> f64 {
    let octaves: Vec<f64> = f0.iter().map(|hz| hz.log2()).collect();
    let middle = dsp::median(&octaves);
    let highest = octaves.iter().map(|octave| 12.0 * (octave - middle)).fold(f64::NEG_INFINITY, f64::max);
    let lowest = octaves.iter().map(|octave| 12.0 * (octave - middle)).fold(f64::INFINITY, f64::min);
    let (low, high) = (highest - TUNE_ST, lowest + TUNE_ST);
    let shift = if low <= high { 0f64.clamp(low, high) } else { (highest + lowest) / 2.0 };
    2f64.powf(middle + shift / 12.0)
}

/// RIGHT's mixer value a frame. Its keys open and shut it, so between two noises the value moves
/// in a straight line and is in place a frame before the second starts.
fn filled_level(volume: &[Option<u8>]) -> Vec<i64> {
    let mut out = vec![0; volume.len()];
    // The last frame that sounded, and its value.
    let mut last: Option<(usize, u8)> = None;
    for (i, cc) in volume.iter().enumerate() {
        let Some(cc) = *cc else { continue };
        match last {
            None => out[..i].fill(i64::from(cc)),
            Some((from, held)) if from + 1 < i => {
                let slope = (f64::from(cc) - f64::from(held)) / (i - 1 - from) as f64;
                for (step, slot) in (1..).zip(&mut out[from + 1..i]) {
                    // Rounded once and not twice, as numpy does it on the Mac the reference ran
                    // on: a value halfway between two steps then falls on the same one.
                    *slot = dsp::round_half_even(slope.mul_add(f64::from(step), f64::from(held))) as i64;
                }
            }
            Some(_) => {}
        }
        out[i] = i64::from(cc);
        last = Some((i, cc));
    }
    if let Some((from, held)) = last {
        out[from + 1..].fill(i64::from(held));
    }
    out
}

/// What RIGHT does, one entry a frame.
#[derive(Debug, PartialEq)]
struct RightColumns {
    /// The noise kinds it uses, as their places in the laws' sources, in order of first use.
    kinds: Vec<usize>,
    /// Which of `kinds` sounds, or null.
    noise: Vec<Value>,
    shaped: Vec<bool>,
    bands: Vec<Value>,
}

/// RIGHT's noise, shape and bands a frame.
///
/// A frame whose noise goes past the resonators carries the bands of the next frame of its stretch
/// that uses them, or else of the last one, so they stand ready.
fn right_columns(noise: &NoiseFit) -> RightColumns {
    let frames = noise.right_on.len();
    let mut out = RightColumns {
        kinds: Vec::new(),
        noise: vec![Value::Null; frames],
        shaped: vec![false; frames],
        bands: vec![Value::Null; frames],
    };
    let banked = |i: usize| noise.shape[i] == Some(Shape::Bank);
    for (a, b) in runs(&noise.right_on) {
        let mut start = a;
        while start < b {
            let end = (start..b).find(|&i| noise.kind[i] != noise.kind[start]).unwrap_or(b);
            let Some(kind) = noise.kind[start] else {
                start = end;
                continue;
            };
            let place = out.kinds.iter().position(|&known| known == kind).unwrap_or_else(|| {
                out.kinds.push(kind);
                out.kinds.len() - 1
            });
            let tuned: Vec<usize> =
                (start..end).filter(|&i| banked(i) && noise.right_knobs.row(i).iter().all(|knob| knob.is_finite())).collect();
            for i in start..end {
                out.noise[i] = Value::Int(place as i64);
                out.shaped[i] = banked(i);
                if let Some(near) = nearest(&tuned, i) {
                    out.bands[i] = band_steps(noise.right_knobs.row(near));
                }
            }
            start = end;
        }
    }
    out
}

/// The first of these frames at `i` or after it, or else the last of them.
fn nearest(frames: &[usize], i: usize) -> Option<usize> {
    frames.iter().copied().find(|&j| j >= i).or(frames.last().copied())
}

/// What CENTER does, one entry a frame.
struct CenterColumns {
    /// 0 at rest, 1 the voice, 2 noise.
    mode: Vec<i64>,
    bend: Vec<Value>,
    bands: Vec<Value>,
    corner_hz: Vec<Value>,
}

/// CENTER's mode, bend, bands and corner a frame. Its noise sits at the pitch of the next voiced
/// frame of its stretch, or else of the last one.
fn center_columns(plan: &Plan, voiced: &[bool], bend: &[Value]) -> CenterColumns {
    let noise = &plan.noise;
    let mode: Vec<i64> = (0..plan.frames)
        .map(|i| match (voiced[i], noise.center_on[i]) {
            (true, _) => 1,
            (false, true) => 2,
            (false, false) => 0,
        })
        .collect();
    let mut bands = vec![Value::Null; plan.frames];
    let mut bends = vec![Value::Null; plan.frames];
    let sounding: Vec<bool> = mode.iter().map(|&mode| mode != 0).collect();
    for (a, b) in runs(&sounding) {
        let spoken: Vec<usize> = (a..b).filter(|&i| voiced[i]).collect();
        for i in a..b {
            bands[i] = band_steps(if voiced[i] { plan.voiced.center_knobs(i) } else { noise.center_knobs.row(i) });
            if let Some(near) = nearest(&spoken, i) {
                bends[i] = bend[near].clone();
            }
        }
    }
    let corner_hz = where_on(voiced, |i| corner(plan.voiced.center_corner_hz(i)));
    CenterColumns { mode, bend: bends, bands, corner_hz }
}

/// One entry a frame: the value where `on`, else null.
fn where_on(on: &[bool], value: impl Fn(usize) -> Value) -> Vec<Value> {
    on.iter().enumerate().map(|(i, &there)| if there { value(i) } else { Value::Null }).collect()
}

/// A low-pass corner in Hz, to two decimals.
fn corner(hz: f64) -> Value {
    Value::Float(round_to(hz, 2))
}

/// The measured laws the player works with, in the file's form.
fn laws_of(laws: &Laws) -> Value {
    let left = numbers(&laws.left_bank.poly);
    let bank = |poly: &[[f64; 3]; 3]| Value::List(poly.iter().map(|band| numbers(band)).collect());
    let pair = |(x, y): &(f64, f64)| numbers(&[*x, *y]);
    let corners = |panel: u8| {
        let by_key = laws::CORNER_KEYS.iter().zip(laws.corner_points(panel)).map(|(key, points)| {
            table(vec![("key", Value::Int(*key as i64)), ("points", Value::List(points.iter().map(pair).collect()))])
        });
        Value::List(by_key.collect())
    };
    table(vec![
        (
            "resonators",
            Value::List(vec![
                Value::List(vec![left.clone(), left.clone(), left]),
                bank(&laws.center_bank.poly),
                bank(&laws.right_bank.poly),
            ]),
        ),
        ("low_pass", Value::List(vec![corners(LEFT), corners(CENTER)])),
        ("low_pass_knob", numbers(&laws::CUTOFF_RANGE)),
        ("mixer_db", Value::List(laws::VOLUME.iter().map(pair).collect())),
        ("noise_volume", Value::List(NOISE_VOLUME.map(Value::Int).to_vec())),
    ])
}

/// Every panel control but TEMPERAMENT, and the mixer's switches on with its volumes shut: the
/// patch the plan expects, and the controls it does not name as they stood on the synth while the
/// laws were measured.
///
/// LEFT's RESONANCE INT and RIGHT's CUTOFF shape the sound. The rest of those belong to modulation
/// that the plan's patch switches off, or move the level by key a little. CENTER's SG MOD EXT stood
/// at 70 of 127 with no cord in its jack. It is shut here, since CENTER's noise switches that path
/// on and a cord would be heard. TEMPERAMENT is left out: it belongs to the instrument.
fn patch() -> Value {
    let knob = |steps: f64| Value::Float(steps / 127.0);
    let float = Value::Float;
    let off = Value::Bool(false);
    let mut left = every_panel("ft8");
    left.extend([("cutoff", float(0.45)), ("reso_1", float(0.45)), ("reso_2", float(0.45)), ("reso_3", float(0.45))]);
    left.extend([
        ("reso_intensity", knob(105.0)),
        ("kbd_volume_balance", float(2.0 / 63.0)),
        ("amp_mod", knob(81.0)),
        ("cutoff_mod_ext", float(0.0)),
        ("cutoff_mod_mg1", float(0.0)),
        ("mg1_freq", knob(84.0)),
        ("mg1_waveform", text_of("saw_2")),
        ("mg2_freq", knob(73.0)),
        ("sg_mod_ext", knob(65.0)),
        ("sg_mod_mg1", knob(45.0)),
        ("sg_mod_reverse", off.clone()),
        ("sg_pwm_intensity", knob(67.0)),
    ]);
    let mut center = every_panel("ft8");
    center.extend([
        ("cutoff", float(0.45)),
        ("reso_intensity", float(1.0)),
        ("reso_1", float(0.5)),
        ("reso_2", float(0.65)),
        ("reso_3", float(0.75)),
        ("mg1_waveform", text_of("pink_noise")),
        ("mg1_freq", float(1.0)),
        ("sg_mod_mg1", float(1.0)),
    ]);
    center.extend([
        ("kbd_volume_balance", float(-2.0 / 64.0)),
        ("amp_mod", float(1.0)),
        ("cutoff_mod_ext", knob(17.0)),
        ("cutoff_mod_mg1", float(0.0)),
        ("mg2_freq", knob(61.0)),
        ("sg_mod_ext", float(0.0)),
        ("sg_mod_reverse", off.clone()),
        ("sg_pwm_intensity", knob(62.0)),
    ]);
    let mut right = every_panel("ft4");
    for (name, value) in &mut right {
        if *name == "sg_mod_on" {
            *value = Value::Bool(true);
        }
    }
    right.extend([
        ("reso_intensity", float(1.0)),
        ("reso_1", float(0.7)),
        ("reso_2", float(0.8)),
        ("reso_3", float(0.9)),
        ("mg1_waveform", text_of("pink_noise")),
        ("mg1_freq", float(1.0)),
        ("sg_mod_mg1", float(1.0)),
        ("sg_mod_ext", float(0.0)),
    ]);
    right.extend([
        ("cutoff", knob(118.0)),
        ("kbd_volume_balance", float(3.0 / 63.0)),
        ("amp_mod", float(1.0)),
        ("cutoff_mod_ext", knob(1.0)),
        ("cutoff_mod_mg1", float(0.0)),
        ("mg2_freq", knob(77.0)),
        ("sg_mod_reverse", off),
        ("sg_pwm_intensity", knob(52.0)),
    ]);
    let on = || Value::Bool(true);
    let mixer = table(vec![
        ("ch1_on", on()),
        ("ch2_on", on()),
        ("ch3_on", on()),
        ("ch1_volume", float(0.0)),
        ("ch2_volume", float(0.0)),
        ("ch3_volume", float(0.0)),
    ]);
    table(vec![("panel_1", table(left)), ("panel_2", table(center)), ("panel_3", table(right)), ("mixer", mixer)])
}

/// What the plan's patch sets alike on every panel.
fn every_panel(scale: &str) -> Vec<(&'static str, Value)> {
    let float = Value::Float;
    let off = || Value::Bool(false);
    vec![
        ("sg_waveform", text_of("sawtooth")),
        ("scale", text_of(scale)),
        ("coarse_semitones", float(0.0)),
        ("fine_cents", float(0.0)),
        ("peak", float(0.0)),
        ("kbd_filter_balance", float(0.0)),
        ("expand", float(0.0)),
        ("em_attack", float(0.0)),
        ("em_decay", float(1.0)),
        ("em_sustain", float(1.0)),
        ("em_release", float(0.05)),
        ("sg_mod_on", off()),
        ("cutoff_mod_on", off()),
        ("amp_mod_on", off()),
        ("reso_mg2_mod_on", off()),
    ]
}

/// How the file names one of RIGHT's noises.
fn noise_of(kind: &NoiseKind) -> Value {
    let depth = midi::to_cc(Field::SgModMg1, midi::Value::Number(kind.sg_mod_mg1)).expect("a depth is a knob");
    table(vec![
        ("waveform", text_of(kind.sg_waveform)),
        ("scale", text_of(kind.scale)),
        ("depth", Value::Int(i64::from(depth))),
        ("keys", Value::List(kind.keys.iter().map(|&key| Value::Int(i64::from(key))).collect())),
    ])
}

/// The frames of a plan a phrase takes: `missing` quiet ones, then those from `first` to `end`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Span {
    missing: usize,
    first: usize,
    end: usize,
}

impl Span {
    /// The table starts [`LEAD_FRAMES`] before the voice, or with RIGHT's noise if that comes
    /// first: a key press sends CENTER's note then, and the note takes about as long to sound as
    /// two frames last. A clip cut close to its voice lacks those frames, and quiet ones are put
    /// in, as many as `most` has room for. The table ends three frames after the last sound, or
    /// with the clip.
    ///
    /// `sounds`: the frames the voice or CENTER's noise sounds in, at least one. `right_on`: the
    /// frames RIGHT sounds in.
    fn of(sounds: &[bool], right_on: &[bool], most: usize) -> Result<Span, Refusal> {
        let opens = sounds.iter().position(|&on| on).ok_or(Refusal::NoVoice)?;
        let mut start = opens as i64 - LEAD_FRAMES as i64;
        if let Some(noise) = right_on.iter().position(|&on| on) {
            start = start.min(noise as i64);
        }
        let first = start.max(0) as usize;
        let last = (0..sounds.len()).rev().find(|&i| sounds[i] || right_on[i]).unwrap_or(opens);
        let end = sounds.len().min(last + 4);
        let missing = ((first as i64 - start) as usize).min(most.saturating_sub(end - first));
        let length = missing + end - first;
        if length > most { Err(Refusal::TooLong(length)) } else { Ok(Span { missing, first, end }) }
    }

    /// The span's part of a column. `quiet`: what a missing frame holds.
    fn cut(&self, column: Vec<Value>, quiet: Value) -> Value {
        let there = column.into_iter().take(self.end).skip(self.first);
        Value::List(std::iter::repeat_n(quiet, self.missing).chain(there).collect())
    }
}

/// The phrase file of one plan, as the table [`text`] writes. The app calls a phrase by its file's
/// name, so the file holds none.
///
/// `says`: what it says, for the person choosing one. `made_by`: what made it, from what.
pub fn phrase(laws: &Laws, plan: &Plan, says: &str, made_by: &str) -> Result<Value, Refusal> {
    phrase_within(laws, plan, says, made_by, MAX_FRAMES)
}

fn phrase_within(laws: &Laws, plan: &Plan, says: &str, made_by: &str, most: usize) -> Result<Value, Refusal> {
    let voiced = plan.voiced_frames();
    let pitches: Vec<f64> = (0..plan.frames).filter(|&i| voiced[i]).map(|i| plan.tracks.f0[i]).collect();
    if pitches.is_empty() {
        return Err(Refusal::NoVoice);
    }
    let sounds: Vec<bool> = voiced.iter().zip(&plan.noise.center_on).map(|(voice, noise)| *voice || *noise).collect();
    let span = Span::of(&sounds, &plan.noise.right_on, most)?;

    let middle = middle_pitch(&pitches);
    // Six decimals: at four, the rounding tips a FINE value that lies between two steps.
    let bend = where_on(&voiced, |i| Value::Float(round_to(12.0 * (plan.tracks.f0[i] / middle).log2(), 6)));
    let left_bands = where_on(&voiced, |i| band_steps(plan.voiced.left_knobs(i)));
    let left_corner = where_on(&voiced, |i| corner(plan.voiced.left_corner_hz(i)));
    let center = center_columns(plan, &voiced, &bend);
    let right = right_columns(&plan.noise);
    let right_level = filled_level(&plan.mixer[2]);

    let whole = |values: Vec<i64>| values.into_iter().map(Value::Int).collect::<Vec<Value>>();
    let level = |volume: &[Option<u8>]| volume.iter().map(|cc| Value::Int(i64::from(cc.unwrap_or(0)))).collect::<Vec<Value>>();
    let zero = Value::Int(0);
    let rest = Value::Null;
    let right_quiet = Value::Int(right_level[0]);
    let classes = plan.classes.iter().map(|class| Value::Int(*class as i64)).collect();
    let frames = table(vec![
        ("class", span.cut(classes, Value::Int(Class::Silent as i64))),
        (
            "left",
            table(vec![
                ("volume", span.cut(level(&plan.mixer[0]), zero.clone())),
                ("bend", span.cut(bend, rest.clone())),
                ("bands", span.cut(left_bands, rest.clone())),
                ("corner_hz", span.cut(left_corner, rest.clone())),
            ]),
        ),
        (
            "center",
            table(vec![
                ("volume", span.cut(level(&plan.mixer[1]), zero.clone())),
                ("mode", span.cut(whole(center.mode), zero)),
                ("bend", span.cut(center.bend, rest.clone())),
                ("bands", span.cut(center.bands, rest.clone())),
                ("corner_hz", span.cut(center.corner_hz, rest.clone())),
            ]),
        ),
        (
            "right",
            table(vec![
                ("volume", span.cut(whole(right_level), right_quiet)),
                ("noise", span.cut(right.noise, rest.clone())),
                ("shaped", span.cut(right.shaped.into_iter().map(Value::Bool).collect(), Value::Bool(false))),
                ("bands", span.cut(right.bands, rest)),
            ]),
        ),
    ]);
    let noises = right.kinds.iter().map(|&kind| {
        // Laws::from_tables refuses a source that has no setup.
        noise_of(laws::noise_kind(&laws.noise_sources[kind].0).expect("a source with a setup"))
    });
    Ok(table(vec![
        ("format", text_of(FORMAT)),
        ("version", Value::Int(VERSION)),
        ("says", text_of(says)),
        ("made_by", text_of(made_by)),
        ("patch", patch()),
        ("key", Value::Int(i64::from(nearest_key(middle, 48.0, 96.0)))),
        ("laws", laws_of(laws)),
        ("noises", Value::List(noises.collect())),
        ("frames", frames),
    ]))
}

/// A phrase file's text: one line for each short part and each list of the table. None where a
/// value in it is no number, as JSON has no word for one.
pub fn text(file: &Value) -> Option<String> {
    let entries = file.as_table()?;
    let line = |indent: &str, name: &str, value: &Value| Some(format!("{indent}\"{name}\": {}", value.dumps_compact()?));
    let mut parts = Vec::new();
    for (name, value) in entries.iter().filter(|(name, _)| name != "frames") {
        parts.push(line("  ", name, value)?);
    }
    let mut rows = Vec::new();
    for (name, value) in file["frames"].as_table()? {
        rows.push(match value {
            Value::Table(columns) => {
                let lists: Option<Vec<String>> = columns.iter().map(|(name, column)| line("      ", name, column)).collect();
                format!("    \"{name}\": {{\n{}\n    }}", lists?.join(",\n"))
            }
            short => line("    ", name, short)?,
        });
    }
    parts.push(format!("  \"frames\": {{\n{}\n  }}", rows.join(",\n")));
    Some(format!("{{\n{}\n}}\n", parts.join(",\n")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::laws::BANDS;
    use crate::noise;
    use crate::table::Table;

    #[test]
    fn a_key_stands_for_the_middle_of_the_pitch() {
        let middle = |semitones: [f64; 4]| {
            let f0 = semitones.map(|st| 100.0 * 2f64.powf(st / 12.0));
            12.0 * (middle_pitch(&f0) / 100.0).log2()
        };
        for (semitones, want) in [
            ([-3.0, 0.0, 0.0, 5.0], 0.0),
            // 10 semitones up is 2.1 more than the tune knobs reach, so the middle moves up by that.
            ([0.0, 0.0, 0.0, 10.0], 2.1),
            ([0.0, 0.0, 0.0, -10.0], -2.1),
            // A movement wider than both reaches is centred.
            ([0.0, 0.0, 0.0, 20.0], 10.0),
        ] {
            assert!((middle(semitones) - want).abs() < 1e-9, "{semitones:?}: {}", middle(semitones));
        }
    }

    #[test]
    fn right_s_volume_is_in_place_before_the_next_noise() {
        let mut volume = [None; 10];
        (volume[2], volume[3], volume[8]) = (Some(10), Some(12), Some(20));
        assert_eq!(filled_level(&volume), [10, 10, 10, 12, 14, 16, 18, 20, 20, 20]);
        assert_eq!(filled_level(&[None; 3]), [0; 3]);
        // From 30 down to 4 in twelve frames the ninth is halfway between two steps. numpy's sum is
        // rounded once and stands a last bit over the half.
        let mut volume = [None; 14];
        (volume[0], volume[13]) = (Some(30), Some(4));
        assert_eq!(filled_level(&volume)[8..11], [13, 11, 8]);
    }

    /// Where the voice sounds, from these letters: `v` a voice, `n` RIGHT's noise, `.` nothing.
    fn span(frames: &str, most: usize) -> Result<Span, Refusal> {
        let on = |letter: char| frames.chars().map(|c| c == letter).collect::<Vec<bool>>();
        Span::of(&on('v'), &on('n'), most)
    }

    #[test]
    fn a_phrase_starts_two_frames_before_its_voice_and_ends_three_after_its_last_sound() {
        assert_eq!(span(".....vvv.......", 100), Ok(Span { missing: 0, first: 3, end: 11 }));
        // Or with RIGHT's noise, if that comes first, and three after RIGHT's, if that comes last.
        assert_eq!(span(".n....vvv.nn.......", 100), Ok(Span { missing: 0, first: 1, end: 15 }));
        assert_eq!(span("....nvvv..", 100), Ok(Span { missing: 0, first: 3, end: 10 }));
        // A clip cut close to its voice is given the quiet frames it lacks, and ends where it ends.
        assert_eq!(span(".vvv", 100), Ok(Span { missing: 1, first: 0, end: 4 }));
        assert_eq!(span("vvv", 100), Ok(Span { missing: 2, first: 0, end: 3 }));
        assert_eq!(span("nnnn....", 100), Err(Refusal::NoVoice));
    }

    #[test]
    fn the_quiet_frames_never_make_a_phrase_too_long() {
        let voice = "v".repeat(40);
        for (most, missing) in [(40, 0), (41, 1), (42, 2), (43, 2)] {
            assert_eq!(span(&voice, most), Ok(Span { missing, first: 0, end: 40 }), "{most} at most");
        }
        assert_eq!(span(&voice, 39), Err(Refusal::TooLong(40)));
    }

    #[test]
    fn a_noise_past_the_resonators_holds_the_bands_that_come_next() {
        // One stretch: through the resonators, past them, through them again, and past them to its
        // end.
        let laws = Laws::measured();
        let (silent, settings) = ([Class::Silent; 6], noise::Settings::default());
        let mut noise = noise::fit(laws, &Table::filled(6, BANDS, -90.0), &silent, None, 0.0, 0, &settings, &mut |_| Ok(()))
            .expect("nobody stops it");
        let kind = laws.noise_sources.iter().position(|(name, _)| name == "lo3_saw4").expect("a measured source");
        for (i, shape) in [(1, Shape::Bank), (2, Shape::Flat), (3, Shape::Bank), (4, Shape::Flat)] {
            (noise.right_on[i], noise.kind[i], noise.shape[i]) = (true, Some(kind), Some(shape));
        }
        noise.right_knobs.row_mut(1).copy_from_slice(&[0.1, 0.2, 0.3]);
        noise.right_knobs.row_mut(3).copy_from_slice(&[0.5, 0.6, 0.7]);
        let steps = |bands: [i64; 3]| Value::List(bands.map(Value::Int).to_vec());
        let (first, second) = (steps([13, 25, 38]), steps([64, 76, 89]));
        assert_eq!(
            right_columns(&noise),
            RightColumns {
                kinds: vec![kind],
                noise: vec![Value::Null, Value::Int(0), Value::Int(0), Value::Int(0), Value::Int(0), Value::Null],
                shaped: vec![false, true, false, true, false, false],
                bands: vec![Value::Null, first, second.clone(), second.clone(), second, Value::Null],
            }
        );
    }
}
