//! A speech clip planned for three PS-3300 panels, frame by frame.
//!
//! LEFT is the voice source and the first formant: one sawtooth key held through each voiced
//! stretch, its pitch by COARSE and FINE, its bands, corner and mixer level every 10 ms. CENTER is
//! the upper formants on the same key and pitch, and ahead of the voice it holds the coming
//! vowel's key under noise. RIGHT is consonant noise: a key cluster under noise through its
//! resonators or past them, alone or on top of the voice.
//!
//! A plan reads its whole clip before it decides anything. So it serves a replay of a finished
//! clip and cannot follow a live voice.

use crate::analysis::{self, Class, Tracks};
use crate::dsp::{self, Spectra};
use crate::hiss;
use crate::laws::{self, CENTER, LEFT, Laws};
use crate::midi::{self, Field};
use crate::noise::{self, NoiseFit, Voice};
use crate::table::{Table, runs};
use crate::targets;
use crate::voiced::{self, CONTROLS, HARMONICS};
use crate::{Error, GoOn, Progress, Stage};

/// What the plan aims a clip's predicted level at over its active frames, dBFS at the synth's
/// return.
pub const TARGET_RMS: f64 = -34.0;
/// The same for its loudest frame.
pub const TARGET_TOP: f64 = -27.0;
/// A voicing dropout of up to this many frames inside a loud voiced stretch is bridged.
pub const BRIDGE: usize = 3;
/// How many frames RIGHT's noise may run on into the voiced stretch after it.
pub const TAIL: usize = 1;
/// While CENTER's bands move, its voiced sound was measured 2 to 3 dB under the static law from
/// 1.2 to 4 kHz (the static law itself held within 1.5 dB on every key), so CENTER's mixer asks
/// this much more, dB.
pub const C_TRIM_DB: f64 = 2.5;
/// The highest mixer value the loudest voiced frame may ask for.
const TOP_CC: f64 = 90.0;
/// Under this mixer value a panel is shut, so one that makes noise never goes lower.
const LEAST_CC: u8 = 4;

/// The voiced fit of a clip, one row a frame. The controls are as their 7-bit values will land.
#[derive(Clone, Debug, PartialEq)]
pub struct VoicedFit {
    /// (frames, [`CONTROLS`]) in the order [`voiced`] fits them, nan in a frame outside every
    /// voiced stretch.
    pub controls: Table,
    /// Weighted rms error of each frame before the 7-bit rounding, dB.
    pub error_db: Vec<f64>,
    /// (frames, [`HARMONICS`]) what the laws predict of CENTER and of LEFT, dB, -200 where none.
    pub center_partials_db: Table,
    pub left_partials_db: Table,
    /// The key each frame's stretch holds on both panels, 0 outside every voiced stretch.
    pub keys: Vec<u8>,
    /// What the fit of each stretch ended on: half its summed squares.
    pub costs: Vec<f64>,
}

impl VoicedFit {
    /// LEFT's resonator knobs in a frame.
    pub fn left_knobs(&self, i: usize) -> &[f64] {
        &self.controls.row(i)[0..3]
    }

    /// CENTER's resonator knobs in a frame.
    pub fn center_knobs(&self, i: usize) -> &[f64] {
        &self.controls.row(i)[3..6]
    }

    /// CENTER's level, dB against the law's level at mixer value 40.
    pub fn center_level_db(&self, i: usize) -> f64 {
        self.controls.row(i)[6]
    }

    /// LEFT's level, dB against the law's level at mixer value 40.
    pub fn left_level_db(&self, i: usize) -> f64 {
        self.controls.row(i)[7]
    }

    /// -6 dB corner of CENTER's low-pass, Hz.
    pub fn center_corner_hz(&self, i: usize) -> f64 {
        10f64.powf(self.controls.row(i)[8])
    }

    /// -6 dB corner of LEFT's low-pass, Hz.
    pub fn left_corner_hz(&self, i: usize) -> f64 {
        10f64.powf(self.controls.row(i)[9])
    }
}

/// What one clip asks of the synth, one row a frame.
#[derive(Clone, Debug, PartialEq)]
pub struct Plan {
    pub frames: usize,
    /// After the hiss rule.
    pub classes: Vec<Class>,
    pub tracks: Tracks,
    pub voiced: VoicedFit,
    pub noise: NoiseFit,
    /// The common gain on every level, dB.
    pub gain_db: f64,
    /// LEFT's, CENTER's and RIGHT's mixer control value per frame, None where the panel is silent.
    pub mixer: [Vec<Option<u8>>; 3],
    /// Predicted power of each frame before the common gain.
    pub power: Vec<f64>,
    /// The tracker called the frame voiced, and the plan makes it noise alone.
    pub noise_alone: Vec<bool>,
    /// A voiced frame with RIGHT's noise on top of the voice.
    pub noise_over: Vec<bool>,
    /// How periodic the low band is at the pitch, up to 1, and the same for the top band's
    /// envelope.
    pub periodic_low: Vec<f64>,
    pub periodic_top: Vec<f64>,
}

impl Plan {
    /// The frames a panel plays the voice in.
    pub fn voiced_frames(&self) -> Vec<bool> {
        voiced_frames(&self.classes, &self.tracks.f0)
    }
}

fn voiced_frames(classes: &[Class], f0: &[f64]) -> Vec<bool> {
    classes.iter().zip(f0).map(|(class, hz)| *class == Class::Voiced && !hz.is_nan()).collect()
}

/// What a plan costs a frame, ms: a frame of the clip to listen to, a voiced one and an unvoiced one
/// to fit, and a voiced one that wants a noise of its own fitted over the voice. The first three were
/// measured 2026-12-30 over the 78 development clips in a release build, on one thread of a busy Mac.
/// Only their ratios count, and only for the progress line, which kept within 25 % of the clock on
/// each of those clips.
const LISTENING_MS: f64 = 1.1;
const VOICE_MS: f64 = 2.4;
const NOISE_MS: f64 = 39.0;
const OVER_MS: f64 = 5.0;

/// How far a plan has come, for the caller's progress line.
struct Meter<'a> {
    go_on: &'a mut dyn FnMut(Progress) -> bool,
    /// What the steps taken so far cost and what the whole plan costs, ms.
    spent: f64,
    whole: f64,
    /// The share last told. The whole is known better as the classes settle, and the line never goes
    /// back for it.
    done: f64,
}

impl Meter<'_> {
    /// Reckon what the whole plan costs from its frames' classes.
    fn reckon(&mut self, classes: &[Class]) {
        self.whole = LISTENING_MS * classes.len() as f64
            + VOICE_MS * count(classes, Class::Voiced)
            + NOISE_MS * count(classes, Class::Unvoiced);
    }

    /// Ask whether to take the next step, which belongs to `stage`.
    fn ask(&mut self, stage: Stage) -> Result<(), Error> {
        self.done = self.done.max(self.spent / self.whole).min(1.0);
        if (self.go_on)(Progress { stage, done: self.done as f32 }) { Ok(()) } else { Err(Error::Stopped) }
    }

    /// Take a long step of `stage`, which costs `ms` in all and asks on its way.
    fn over<T>(&mut self, stage: Stage, ms: f64, step: impl FnOnce(&mut GoOn<'_>) -> Result<T, Error>) -> Result<T, Error> {
        let before = self.spent;
        let made = step(&mut |share| {
            self.spent = before + share * ms;
            self.ask(stage)
        });
        self.spent = before + ms;
        made
    }
}

fn count(classes: &[Class], class: Class) -> f64 {
    classes.iter().filter(|&&of| of == class).count() as f64
}

/// Plan one clip.
///
/// `samples`: one channel at `sr` Hz, full scale at 1. `go_on` is asked before each step: false
/// ends the plan with [`Error::Stopped`]. A clip with no voice in it is refused as soon as that is
/// known, before anything is fitted.
pub fn plan_clip(laws: &Laws, samples: &[f64], sr: usize, go_on: &mut dyn FnMut(Progress) -> bool) -> Result<Plan, Error> {
    let mut meter = Meter { go_on, spent: 0.0, whole: f64::INFINITY, done: 0.0 };
    meter.ask(Stage::Listening)?;
    let tracks = analysis::front_end(samples, sr, BRIDGE);
    let mut classes = analysis::classify(&tracks);
    analysis::silence_the_room(&tracks, &mut classes);
    let frames = tracks.frames;
    let has_pitch: Vec<bool> = tracks.f0.iter().map(|hz| !hz.is_nan()).collect();
    let pitched: Vec<f64> = (0..frames).filter(|&i| has_pitch[i]).map(|i| i as f64).collect();
    if pitched.is_empty() {
        return Err(Error::NoVoice);
    }
    meter.reckon(&classes);
    meter.spent = LISTENING_MS * frames as f64;
    meter.ask(Stage::Listening)?;
    let target = targets::band_targets(samples, sr, frames);
    let pitches: Vec<f64> = tracks.f0.iter().copied().filter(|hz| !hz.is_nan()).collect();
    let pitch_everywhere: Vec<f64> = (0..frames).map(|i| laws::interp(i as f64, &pitched, &pitches)).collect();
    let (periodic_low, periodic_top) = analysis::periodicity(samples, sr, &pitch_everywhere);
    let rule = hiss::Settings::default();
    let noise_alone = hiss::noise_alone(&classes, &tracks.low, &target, &periodic_low, &periodic_top, &rule);
    for (class, _) in classes.iter_mut().zip(&noise_alone).filter(|(_, alone)| **alone) {
        *class = Class::Unvoiced;
    }
    let voiced_at = voiced_frames(&classes, &tracks.f0);
    if !voiced_at.contains(&true) {
        return Err(Error::NoVoice);
    }
    meter.reckon(&classes);

    let voiced = fit_voiced(laws, samples, sr, &tracks, &classes, &voiced::Settings::default(), &mut meter)?;
    let power = predicted_power(&classes, &voiced, &target);
    let gain_db = common_gain(laws, &classes, &voiced, &power);
    let center_knobs: Vec<f64> = (0..frames).flat_map(|i| voiced.center_knobs(i).to_vec()).collect();
    let voice = Voice { keys: &voiced.keys, center_knobs: &Table::from_data(3, center_knobs) };
    let mut noise = meter.over(Stage::Noise, NOISE_MS * count(&classes, Class::Unvoiced), |go_on| {
        noise::fit(laws, &target, &classes, Some(voice), gain_db, TAIL, &noise::Settings::default(), go_on)
    })?;
    let voiced_f0: Vec<f64> = (0..frames).map(|i| if voiced_at[i] { tracks.f0[i] } else { f64::NAN }).collect();
    let fit_power = hiss::voiced_power(&voiced.keys, &voiced.center_partials_db, &voiced.left_partials_db, &voiced_f0, sr);
    let noise_over = hiss::overlay_frames(&classes, &has_pitch, &target, &fit_power, &noise.right_on, &rule);
    // Which voiced frames want a noise of their own shows only now, so they were not reckoned with.
    let over_ms = OVER_MS * hiss::frames_to_fit(&classes, &noise.right_on, &noise_over) as f64;
    meter.whole += over_ms;
    meter.ask(Stage::Noise)?;
    meter.over(Stage::Noise, over_ms, |go_on| {
        hiss::lay_over(laws, &mut noise, &noise_over, &target, &fit_power, &classes, gain_db, &rule, go_on)
    })?;
    let mixer = mixer(laws, &classes, &voiced, &noise, gain_db);
    Ok(Plan {
        frames,
        classes,
        tracks,
        voiced,
        noise,
        gain_db,
        mixer,
        power,
        noise_alone,
        noise_over,
        periodic_low,
        periodic_top,
    })
}

/// A knob from 0 to 1 as its control value.
pub(crate) fn knob_cc(knob: f64) -> u8 {
    midi::to_cc(Field::Reso1, midi::Value::Number(knob)).expect("a knob takes a number")
}

/// A knob as its 7-bit value will land.
fn landed(knob: f64) -> f64 {
    f64::from(knob_cc(knob)) / 127.0
}

/// The fitted controls as their 7-bit values will land on the held `key`.
fn quantize_run(laws: &Laws, controls: &mut Table, key: u8) {
    let key = f64::from(key);
    for i in 0..controls.rows() {
        let row = controls.row_mut(i);
        for knob in &mut row[0..6] {
            *knob = landed(*knob);
        }
        for (corner, panel) in row[8..CONTROLS].iter_mut().zip([CENTER, LEFT]) {
            let knob = laws.cutoff_knob(panel, 10f64.powf(*corner), key);
            *corner = laws.cutoff_f6(panel, landed(knob), key).log10();
        }
    }
}

/// Fit every voiced stretch of a clip. Each stretch holds one key: the one whose 8' pitch is
/// nearest the middle of the stretch's pitch range, within 48 to 84 (key 81 sounds 440 Hz).
fn fit_voiced(
    laws: &Laws,
    x: &[f64],
    sr: usize,
    tracks: &Tracks,
    classes: &[Class],
    cfg: &voiced::Settings,
    meter: &mut Meter<'_>,
) -> Result<VoicedFit, Error> {
    let frames = tracks.frames;
    let voiced: Vec<bool> = classes.iter().map(|class| *class == Class::Voiced).collect();
    let harmonics_db = targets::harmonic_amps(x, sr, &tracks.f0, &voiced, HARMONICS, cfg.periods, &mut Spectra::new());
    let mut out = VoicedFit {
        controls: Table::filled(frames, CONTROLS, f64::NAN),
        error_db: vec![f64::NAN; frames],
        center_partials_db: Table::filled(frames, HARMONICS, -200.0),
        left_partials_db: Table::filled(frames, HARMONICS, -200.0),
        keys: vec![0; frames],
        costs: Vec::new(),
    };
    for (a, b) in runs(&voiced_frames(classes, &tracks.f0)) {
        let f0 = &tracks.f0[a..b];
        let highest = f0.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        let lowest = f0.iter().copied().fold(f64::INFINITY, f64::min);
        let key = nearest_key((highest * lowest).sqrt(), 48.0, 84.0);
        let fitted = meter.over(Stage::Voice, VOICE_MS * (b - a) as f64, |go_on| {
            voiced::fit_run(laws, &harmonics_db.slice(a, b), f0, &tracks.formants.slice(a, b), cfg, go_on)
        })?;
        let mut controls = fitted.controls;
        quantize_run(laws, &mut controls, key);
        for i in a..b {
            let row = controls.row(i - a);
            out.controls.row_mut(i).copy_from_slice(row);
            out.error_db[i] = fitted.error_db[i - a];
            out.keys[i] = key;
            for k in 0..HARMONICS {
                let hz = (k + 1) as f64 * tracks.f0[i];
                if hz < sr as f64 / 2.0 - 300.0 {
                    let (center, left) = voiced::partial(laws, row, hz, k + 1);
                    out.center_partials_db.row_mut(i)[k] = center;
                    out.left_partials_db.row_mut(i)[k] = left;
                }
            }
        }
        out.costs.push(fitted.costs.iter().copied().fold(f64::INFINITY, f64::min));
    }
    Ok(out)
}

/// The key whose 8' pitch is nearest `hz`, held within `low` to `high`. Key 81 sounds 440 Hz.
pub(crate) fn nearest_key(hz: f64, low: f64, high: f64) -> u8 {
    dsp::round_half_even(81.0 + 12.0 * (hz / 440.0).log2()).clamp(low, high) as u8
}

/// Levels in dB added up as power.
fn power_sum(levels_db: &[f64]) -> f64 {
    let power: Vec<f64> = levels_db.iter().map(|db| 10f64.powf(db / 10.0)).collect();
    dsp::sum(&power)
}

/// The power each frame asks for, before the common gain: the voiced fit's partials, or the clip's
/// own band levels where the frame is unvoiced.
pub fn predicted_power(classes: &[Class], voiced: &VoicedFit, target: &Table) -> Vec<f64> {
    let of = |i: usize| match classes[i] {
        Class::Voiced => {
            (power_sum(voiced.center_partials_db.row(i)) + power_sum(voiced.left_partials_db.row(i))) / 2.0
        }
        Class::Unvoiced => power_sum(target.row(i)),
        Class::Silent => 0.0,
    };
    (0..classes.len()).map(of).collect()
}

/// One gain for the whole clip: it puts the predicted level at the targets, and comes down until
/// the loudest voiced frame fits under mixer value 90.
pub fn common_gain(laws: &Laws, classes: &[Class], voiced: &VoicedFit, power: &[f64]) -> f64 {
    let most = power.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let active: Vec<f64> = power.iter().copied().filter(|&power| power > most / 1000.0).collect();
    let mean = dsp::sum(&active) / active.len() as f64;
    let gain_db = (TARGET_RMS - 10.0 * mean.log10()).min(TARGET_TOP - 10.0 * most.log10());
    let mut need = f64::NEG_INFINITY;
    for i in (0..classes.len()).filter(|&i| classes[i] == Class::Voiced) {
        let (center_db, left_db) = voiced_levels(laws, voiced, i, gain_db);
        need = need.max(center_db).max(left_db);
    }
    gain_db - (need - laws::vol_db(TOP_CC)).max(0.0)
}

/// The levels a voiced frame asks of CENTER's and LEFT's mixers, dB against mixer value 100.
fn voiced_levels(laws: &Laws, voiced: &VoicedFit, i: usize, gain_db: f64) -> (f64, f64) {
    let reference_db = laws::vol_db(laws::REF_CC);
    let key = i64::from(voiced.keys[i]);
    (
        reference_db + voiced.center_level_db(i) - laws.key_gain(CENTER, key) + C_TRIM_DB + gain_db,
        reference_db + voiced.left_level_db(i) - laws.key_gain(LEFT, key) + gain_db,
    )
}

/// LEFT's, CENTER's and RIGHT's mixer control value per frame, None where the panel is silent.
pub fn mixer(laws: &Laws, classes: &[Class], voiced: &VoicedFit, noise: &NoiseFit, gain_db: f64) -> [Vec<Option<u8>>; 3] {
    let reference_db = laws::vol_db(laws::REF_CC);
    // A level that is no number opens nothing: the volume law would read it as the loudest.
    let volume = |db: f64| (!db.is_nan()).then(|| dsp::round_half_even(laws::vol_cc(db)) as u8);
    let mut out = [vec![None; classes.len()], vec![None; classes.len()], vec![None; classes.len()]];
    let [left, center, right] = &mut out;
    for i in 0..classes.len() {
        if classes[i] == Class::Voiced {
            let (center_db, left_db) = voiced_levels(laws, voiced, i, gain_db);
            center[i] = volume(center_db);
            left[i] = volume(left_db);
        } else if noise.center_on[i] {
            let held_key_gain = laws.key_gain(CENTER, i64::from(noise.center_key[i]));
            center[i] = volume(reference_db + noise.center_level_db[i] - held_key_gain + gain_db).map(|cc| cc.max(LEAST_CC));
        }
        if noise.right_on[i] {
            right[i] = volume(reference_db + noise.right_level_db[i] + gain_db).map(|cc| cc.max(LEAST_CC));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_progress_line_waits_when_the_plan_turns_out_longer() {
        let mut told = Vec::new();
        let mut go_on = |progress: Progress| {
            told.push(progress.done);
            true
        };
        let mut meter = Meter { go_on: &mut go_on, spent: 0.0, whole: f64::INFINITY, done: 0.0 };
        let mut tell = |classes: &[Class], share: f64| {
            meter.reckon(classes);
            meter.spent = share * meter.whole;
            meter.ask(Stage::Voice).expect("yes");
        };
        tell(&[Class::Silent; 10], 0.5);
        tell(&[Class::Voiced; 10], 0.1);
        tell(&[Class::Voiced; 10], 0.7);
        tell(&[Class::Voiced; 10], 1.01);
        assert_eq!(told, [0.5, 0.5, 0.7, 1.0]);
    }

    #[test]
    fn a_stretch_goes_on_the_nearest_key_the_two_panels_hold() {
        assert_eq!([440.0, 110.0, 453.0, 452.0].map(|hz| nearest_key(hz, 48.0, 84.0)), [81, 57, 82, 81]);
        assert_eq!([30.0, 1000.0].map(|hz| nearest_key(hz, 48.0, 84.0)), [48, 84]);
        // The phrase's own key goes higher.
        assert_eq!(nearest_key(1000.0, 48.0, 96.0), 95);
    }
}
