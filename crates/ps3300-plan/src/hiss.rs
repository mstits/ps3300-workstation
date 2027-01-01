//! Noise where the clip has noise, whatever the frame was classed as.
//!
//! The pitch tracker reads 40 ms at a time. So it goes on calling frames voiced just after a voice
//! stops and through a short closure, and a weak voice bar keeps a fricative voiced. A frame
//! classed voiced is planned as voice alone, and the noise in it would not be played. Two rules
//! put the noise back, each only in a voiced frame whose high bands are within `hiss_within_db` of
//! the clip's loudest frame:
//!
//! - noise alone ([`noise_alone`]), when the frame's low band is not periodic at the pitch, or its
//!   level from `hiss_lo_hz` up stands well over its low band and is not clearly periodic either.
//!   The frame is classed unvoiced before anything is fitted, and is fitted as any other noise.
//! - overlay ([`overlay_frames`], [`lay_over`]), when the clip stands well over what the voiced fit
//!   gives from `overlay_trig_hz` up. The frame stays voiced and RIGHT plays noise on top of the
//!   voice, at the level of what the voiced fit leaves over from `overlay_lo_hz` up. Next to a
//!   noise stretch it keeps that stretch's noise kind and bands, so RIGHT's keys hold across the
//!   boundary. Alone inside a voice it gets its own fit of RIGHT.
//!
//! The voiced fit aims at nothing above [`crate::voiced::FIT_TOP_HZ`]. So a trigger from 5 kHz up
//! starts an overlay mostly on hiss the fit never tried to make, and not on a vowel's formants.

use crate::analysis::Class;
use crate::dsp;
use crate::laws::{BANDS, Laws, edges, grid};
use crate::noise::{self, Beside, NoiseFit, Shape};
use crate::table::{Table, runs};
use crate::{Error, GoOn};

/// What the two rules go by.
#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    /// The noise-alone rule reads a frame's hiss in the grid bands centred here or higher, Hz.
    pub hiss_lo_hz: f64,
    /// A rule looks at a frame whose high bands are within this of the clip's loudest frame, dB.
    pub hiss_within_db: f64,
    /// Noise alone when the low band is less periodic than this,
    pub alone_low_per: f64,
    /// or when the hiss stands this far over the low band, dB,
    pub alone_dom_db: f64,
    /// and the top band's envelope is less periodic than this.
    pub alone_top_per: f64,
    /// An overlay's noise is shaped and levelled in the bands centred here or higher, Hz.
    pub overlay_lo_hz: f64,
    /// An overlay starts on the bands centred here or higher, Hz,
    pub overlay_trig_hz: f64,
    /// where the clip stands this far over the voiced fit, dB.
    pub overlay_db: f64,
    /// A shorter run of overlay frames is dropped, unless RIGHT's noise is beside it.
    pub overlay_min_run: usize,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings {
            hiss_lo_hz: 1500.0,
            hiss_within_db: 30.0,
            alone_low_per: 0.5,
            alone_dom_db: 6.0,
            alone_top_per: 0.7,
            overlay_lo_hz: 3000.0,
            overlay_trig_hz: 5000.0,
            overlay_db: 8.0,
            overlay_min_run: 2,
        }
    }
}

/// The first grid band centred at `hz` or higher.
fn band_from(hz: f64) -> usize {
    grid().partition_point(|&centre| centre < hz)
}

/// The level of several bands together, dB. The bands are added one after another, as numpy adds
/// a masked pick of them.
fn together_db(levels_db: &[f64]) -> f64 {
    10.0 * (levels_db.iter().map(|level| 10f64.powf(level / 10.0)).sum::<f64>() + 1e-20).log10()
}

/// Each frame's level in the grid bands centred at `from_hz` or higher, dB, from (frames, bands)
/// levels in dB.
pub fn level_db(levels: &Table, from_hz: f64) -> Vec<f64> {
    let first = band_from(from_hz);
    (0..levels.rows()).map(|i| together_db(&levels.row(i)[first..])).collect()
}

/// The level of the clip's loudest frame over all its bands, dB.
fn loudest_db(target: &Table) -> f64 {
    level_db(target, 0.0).into_iter().fold(f64::NEG_INFINITY, f64::max)
}

/// The voiced frames to plan as noise alone, as a mask over the frames.
///
/// `classes`: each frame's class before the rule. `low_db`: each frame's level from 80 to 900 Hz
/// ([`crate::analysis::Tracks::low`]). `target`: (frames, bands) the clip's band levels.
/// `periodic_low`, `periodic_top`: from [`crate::analysis::periodicity`].
pub fn noise_alone(
    classes: &[Class],
    low_db: &[f64],
    target: &Table,
    periodic_low: &[f64],
    periodic_top: &[f64],
    cfg: &Settings,
) -> Vec<bool> {
    let count = classes.len();
    let voiced: Vec<bool> = classes.iter().map(|class| *class == Class::Voiced).collect();
    let top_db = level_db(target, cfg.hiss_lo_hz);
    let quiet_db = loudest_db(target) - cfg.hiss_within_db;
    let noisy: Vec<bool> = (0..count)
        .map(|i| {
            let no_voice = periodic_low[i] < cfg.alone_low_per;
            let hiss_leads = top_db[i] - low_db[i] >= cfg.alone_dom_db && periodic_top[i] < cfg.alone_top_per;
            voiced[i] && top_db[i] > quiet_db && (no_voice || hiss_leads)
        })
        .collect();
    let mut alone = vec![false; count];
    for (a, b) in runs(&noisy) {
        // One such frame with voice on both sides stays voiced: the overlay can serve it.
        let inside_a_voice = b - a == 1 && a > 0 && b < count && voiced[a - 1] && voiced[b];
        alone[a..b].fill(!inside_a_voice);
    }
    // One or two voiced frames left beside a frame that was moved are too short to be a voice.
    let left: Vec<bool> = (0..count).map(|i| voiced[i] && !alone[i]).collect();
    for (a, b) in runs(&left) {
        if b - a <= 2 && ((a > 0 && alone[a - 1]) || (b < count && alone[b])) {
            alone[a..b].fill(true);
        }
    }
    alone
}

/// Mean-square power the voiced fit predicts in each grid band, (frames, bands): zero where no
/// voice is fitted. The two panels run free of each other, so their partials add in power.
///
/// `keys`: 0 where no voice is fitted. The partials: (frames, harmonics), dB. `f0`: Hz, nan where
/// the frame is not voiced.
pub fn voiced_power(keys: &[u8], center_partials_db: &Table, left_partials_db: &Table, f0: &[f64], sr: usize) -> Table {
    let mut out = Table::filled(f0.len(), BANDS, 0.0);
    let top_hz = sr as f64 / 2.0 - 300.0;
    for (i, &f0) in f0.iter().enumerate().filter(|(i, f0)| !f0.is_nan() && keys[*i] > 0) {
        for (k, (center, left)) in center_partials_db.row(i).iter().zip(left_partials_db.row(i)).enumerate() {
            let hz = (k + 1) as f64 * f0;
            // Band k lies between edges k and k + 1, and an edge belongs to the band under it.
            let edges_below = edges().partition_point(|&edge| edge < hz);
            if (1..=BANDS).contains(&edges_below) && hz < top_hz {
                // A sine of amplitude 1 has power 1/2.
                out.row_mut(i)[edges_below - 1] += (10f64.powf(center / 10.0) + 10f64.powf(left / 10.0)) / 2.0;
            }
        }
    }
    out
}

/// The frame next to the frames from `a` up to `b` where RIGHT plays a noise stretch: the one
/// after them, or else the one before.
fn noise_beside(classes: &[Class], right_on: &[bool], a: usize, b: usize) -> Option<usize> {
    let noisy = |i: &usize| *i < classes.len() && classes[*i] == Class::Unvoiced && right_on[*i];
    Some(b).filter(noisy).or(a.checked_sub(1).filter(noisy))
}

/// The voiced frames RIGHT's noise is laid over, as a mask over the frames.
///
/// `has_pitch`: the frames the tracker gave a pitch. `fit_power`: from [`voiced_power`].
/// `right_on`: where the noise fit already has RIGHT sounding.
pub fn overlay_frames(
    classes: &[Class],
    has_pitch: &[bool],
    target: &Table,
    fit_power: &Table,
    right_on: &[bool],
    cfg: &Settings,
) -> Vec<bool> {
    let first = band_from(cfg.overlay_trig_hz);
    let clip_db = level_db(target, cfg.overlay_trig_hz);
    let quiet_db = loudest_db(target) - cfg.hiss_within_db;
    let mut marked: Vec<bool> = (0..classes.len())
        .map(|i| {
            let fit_db = 10.0 * (fit_power.row(i)[first..].iter().sum::<f64>() + 1e-20).log10();
            classes[i] == Class::Voiced && has_pitch[i] && clip_db[i] > quiet_db && clip_db[i] - fit_db >= cfg.overlay_db
        })
        .collect();
    for (a, b) in runs(&marked) {
        // A short run alone inside a voice is dropped.
        if b - a < cfg.overlay_min_run && noise_beside(classes, right_on, a, b).is_none() {
            marked[a..b].fill(false);
        }
    }
    marked
}

/// A noise RIGHT plays, whatever its level.
#[derive(Clone)]
struct RightNoise {
    kind: Option<usize>,
    shape: Option<Shape>,
    knobs: [f64; 3],
    /// Its bands with RIGHT's level at 0 dB.
    bands_db: Vec<f64>,
    /// Weighted rms error of the fit it comes from, dB.
    error_db: f64,
}

impl RightNoise {
    /// The noise RIGHT plays in frame `i` of a clip.
    fn playing(noise: &NoiseFit, i: usize) -> RightNoise {
        let (knobs, level_db) = (noise.right_knobs.row(i), noise.right_level_db[i]);
        RightNoise {
            kind: noise.kind[i],
            shape: noise.shape[i],
            knobs: [knobs[0], knobs[1], knobs[2]],
            bands_db: noise.right_model_db.row(i).iter().map(|band| band - level_db).collect(),
            error_db: noise.error_db[i],
        }
    }

    /// RIGHT alone, fitted to the levels `target` as a noise stretch is fitted: what it plays in
    /// each frame.
    fn fitted(
        laws: &Laws,
        noise: &mut NoiseFit,
        target: &Table,
        top_db: f64,
        go_on: &mut GoOn<'_>,
    ) -> Result<Vec<RightNoise>, Error> {
        let nothing = Beside { key: None, before: None, after: None, right_top: top_db, center_top: top_db };
        let fitted = noise::fit_stretch(laws, target, &nothing, &noise.settings, go_on)?;
        noise.work.merge(&fitted.work);
        let mut controls = fitted.controls;
        for i in 0..controls.rows() {
            let row = controls.row_mut(i);
            for knob in &mut row[..3] {
                // As its 7-bit value will land.
                *knob = dsp::round_half_even(*knob * 127.0) / 127.0;
            }
            row[3] = 0.0;
        }
        let source = fitted.kind.map(|kind| &laws.noise_sources[kind].1[..]);
        let (_, bands_db, _) = noise::model(laws, &controls, source, fitted.shape, None);
        let resonates = fitted.shape == Shape::Bank;
        Ok((0..controls.rows())
            .map(|i| RightNoise {
                kind: fitted.kind,
                shape: Some(fitted.shape),
                knobs: [0, 1, 2].map(|band| if resonates { controls.row(i)[band] } else { f64::NAN }),
                bands_db: bands_db.row(i).to_vec(),
                error_db: fitted.error,
            })
            .collect())
    }

    /// Have RIGHT play it in frame `i` of a clip, at `level_db`.
    fn play(&self, noise: &mut NoiseFit, i: usize, level_db: f64) {
        noise.kind[i] = self.kind;
        noise.shape[i] = self.shape;
        noise.right_knobs.row_mut(i).copy_from_slice(&self.knobs);
        noise.right_level_db[i] = level_db;
        for (band, at_zero) in self.bands_db.iter().enumerate() {
            noise.right_model_db.row_mut(i)[band] = at_zero + level_db;
            noise.model_db.row_mut(i)[band] = at_zero + level_db;
        }
        noise.error_db[i] = self.error_db;
        noise.right_on[i] = true;
    }
}

/// Put RIGHT's noise on top of the voice in the frames `marked`. Changes `noise` in place.
///
/// `noise`: the noise fit of the clip. `target`: (frames, bands) the clip's band levels.
/// `fit_power`: from [`voiced_power`]. `gain_db`: the plan's common gain. `go_on` is asked on the way
/// through the noises that need a fit of their own.
#[allow(clippy::too_many_arguments)]
pub fn lay_over(
    laws: &Laws,
    noise: &mut NoiseFit,
    marked: &[bool],
    target: &Table,
    fit_power: &Table,
    classes: &[Class],
    gain_db: f64,
    cfg: &Settings,
    go_on: &mut GoOn<'_>,
) -> Result<(), Error> {
    let first = band_from(cfg.overlay_lo_hz);
    let top_db = noise::level_top(gain_db);
    // What the voiced fit leaves over in a band, as power.
    let left_over = |i: usize, band: usize| (10f64.powf(target.row(i)[band] / 10.0) - fit_power.row(i)[band]).max(1e-16);
    let whole = frames_to_fit(classes, &noise.right_on, marked) as f64;
    let mut done = 0.0;
    for (a, b) in runs(marked) {
        let noises = if let Some(beside) = noise_beside(classes, &noise.right_on, a, b) {
            // The neighbouring noise stretch's kind and bands, held.
            vec![RightNoise::playing(noise, beside); b - a]
        } else {
            let mut wanted_db = Table::filled(b - a, BANDS, -160.0);
            for i in a..b {
                for band in first..BANDS {
                    wanted_db.row_mut(i - a)[band] = 10.0 * left_over(i, band).log10();
                }
            }
            let frames = (b - a) as f64;
            let fitted = RightNoise::fitted(laws, noise, &wanted_db, top_db, &mut |share| go_on((done + share * frames) / whole))?;
            done += frames;
            fitted
        };
        for (i, right) in (a..b).zip(noises) {
            // Each frame's own level gives the shaped bands together what is left over in them.
            let wanted_db = 10.0 * (first..BANDS).map(|band| left_over(i, band)).sum::<f64>().log10();
            right.play(noise, i, (wanted_db - together_db(&right.bands_db[first..])).min(top_db));
        }
    }
    Ok(())
}

/// How many of the frames `marked` [`lay_over`] has to fit a noise for: those with none beside them.
pub fn frames_to_fit(classes: &[Class], right_on: &[bool], marked: &[bool]) -> usize {
    runs(marked).into_iter().filter(|&(a, b)| noise_beside(classes, right_on, a, b).is_none()).map(|(a, b)| b - a).sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::voiced::HARMONICS;

    const HEARD: f64 = -40.0;

    /// Frames as letters: `v` a voice, `h` classed voiced with nothing periodic in it, `n` and `u`
    /// unvoiced, `.` silent.
    fn classes(frames: &str) -> Vec<Class> {
        frames
            .chars()
            .map(|letter| match letter {
                '.' => Class::Silent,
                'n' | 'u' => Class::Unvoiced,
                _ => Class::Voiced,
            })
            .collect()
    }

    fn letters(mask: &[bool]) -> String {
        mask.iter().map(|&on| if on { 'x' } else { '-' }).collect()
    }

    #[test]
    fn a_level_counts_the_bands_from_a_frequency_up() {
        let mut levels = Table::filled(2, BANDS, -30.0);
        levels.row_mut(1)[..20].fill(0.0);
        let over = |count: usize| -30.0 + 10.0 * (count as f64).log10();
        let near = |got: f64, want: f64| assert!((got - want).abs() < 1e-9, "{got} against {want}");
        near(level_db(&levels, 0.0)[0], over(BANDS));
        // A band centred at the very frequency counts.
        near(level_db(&levels, grid()[20])[1], over(BANDS - 20));
        near(level_db(&levels, grid()[20] + 1e-6)[1], over(BANDS - 21));
        near(level_db(&levels, grid()[19])[1], 10.0 * (1.0 + (BANDS - 20) as f64 * 1e-3).log10());
    }

    /// The noise-alone rule on frames as letters: only `v` has anything periodic in it.
    fn moved(frames: &str) -> String {
        let count = frames.len();
        let target = Table::filled(count, BANDS, HEARD);
        let periodic: Vec<f64> = frames.chars().map(|letter| if letter == 'v' { 0.9 } else { 0.1 }).collect();
        let low = vec![0.0; count];
        letters(&noise_alone(&classes(frames), &low, &target, &periodic, &vec![0.9; count], &Settings::default()))
    }

    #[test]
    fn frames_with_no_voice_in_them_become_noise_alone() {
        assert_eq!(moved("vvvhhvvv"), "---xx---");
        assert_eq!(moved("vvvv.nn"), "-------");
        assert_eq!(moved("vvvhn"), "---x-");
        assert_eq!(moved("hvvv"), "x---");
        // One frame inside a voice is left to the overlay.
        assert_eq!(moved("vvvhvvv"), "-------");
        // One or two voiced frames left beside moved ones go with them, three stay.
        assert_eq!(moved("vvhh"), "xxxx");
        assert_eq!(moved("hhvvn"), "xxxx-");
        assert_eq!(moved("hhvvvhh"), "xx---xx");
        // Beside silence or a noise stretch alone they stay.
        assert_eq!(moved(".vv."), "----");
        assert_eq!(moved("nvvn"), "----");
    }

    #[test]
    fn a_frame_is_noise_alone_by_its_low_band_or_by_its_hiss() {
        // The last of four frames, on its own terms: how far its hiss stands over its low band,
        // how periodic each is, and how far it lies under the loudest frame.
        let alone = |over_low: f64, periodic_low: f64, periodic_top: f64, down: f64| {
            let mut target = Table::filled(4, BANDS, HEARD);
            target.row_mut(3).fill(HEARD - down);
            // A frame of like bands has less in its hiss alone than in all of them.
            let hiss = level_db(&target, 1500.0);
            let low = [0.0, 0.0, 0.0, hiss[3] - over_low];
            let mask = noise_alone(
                &classes("vvvv"),
                &low,
                &target,
                &[0.9, 0.9, 0.9, periodic_low],
                &[0.9, 0.9, 0.9, periodic_top],
                &Settings::default(),
            );
            assert_eq!(mask[..3], [false; 3]);
            mask[3]
        };
        assert!(alone(-20.0, 0.49, 0.9, 0.0));
        assert!(!alone(-20.0, 0.5, 0.9, 0.0));
        assert!(alone(6.1, 0.9, 0.69, 0.0));
        assert!(!alone(5.9, 0.9, 0.69, 0.0));
        assert!(!alone(6.1, 0.9, 0.7, 0.0));
        let hiss_under_all = 10.0 * (BANDS as f64 / (BANDS - band_from(1500.0)) as f64).log10();
        assert!(alone(-20.0, 0.1, 0.9, 29.9 - hiss_under_all));
        assert!(!alone(-20.0, 0.1, 0.9, 30.1 - hiss_under_all));
    }

    #[test]
    fn the_voice_s_power_goes_to_the_band_each_partial_lies_in() {
        let mut center = Table::filled(4, HARMONICS, -300.0);
        let mut left = Table::filled(4, HARMONICS, -300.0);
        for i in 0..4 {
            center.row_mut(i)[0] = 0.0;
            left.row_mut(i)[0] = -10.0;
            left.row_mut(i)[1] = -20.0;
        }
        // Partial 1 on an edge, partial 2 at the top of what is read; then the same frame with no
        // key and with no pitch.
        let (edge, sr) = (edges()[12], 48000);
        let f0 = [edge, edge, f64::NAN, edges()[0]];
        let power = voiced_power(&[48, 0, 48, 48], &center, &left, &f0, sr);
        let near = |got: f64, want: f64| assert!((got - want).abs() < 1e-12, "{got} against {want}");
        near(power.row(0)[11], (1.0 + 0.1) / 2.0);
        near(power.row(0)[12], 0.0);
        near(power.row(0).iter().sum(), (1.0 + 0.1 + 0.01) / 2.0);
        assert!(power.row(1).iter().chain(power.row(2)).all(|&value| value == 0.0));
        // The lowest edge has no band under it.
        near(power.row(3).iter().sum(), 0.01 / 2.0);
        // Nothing within 300 Hz of half the sample rate or over it is counted.
        let sr = (2.0 * (2.0 * edge + 300.0)).floor() as usize;
        near(voiced_power(&[48], &center.slice(0, 1), &left.slice(0, 1), &f0[..1], sr).row(0).iter().sum(), (1.0 + 0.1) / 2.0);
    }

    /// The overlay rule on frames as letters: `o` a voiced frame with hiss the fit does not make,
    /// `p` the same with no pitch, `n` noise RIGHT plays and `u` noise CENTER plays. The fit makes
    /// all there is in `v` and nothing in the others.
    fn overlaid(frames: &str) -> String {
        let count = frames.len();
        let target = Table::filled(count, BANDS, HEARD);
        let mut fit_power = Table::filled(count, BANDS, 0.0);
        for (i, _) in frames.chars().enumerate().filter(|(_, letter)| *letter == 'v') {
            fit_power.row_mut(i).fill(10f64.powf(HEARD / 10.0));
        }
        let has_pitch: Vec<bool> = frames.chars().map(|letter| letter != 'p').collect();
        let right_on: Vec<bool> = frames.chars().map(|letter| letter == 'n').collect();
        letters(&overlay_frames(&classes(frames), &has_pitch, &target, &fit_power, &right_on, &Settings::default()))
    }

    #[test]
    fn hiss_over_the_voice_is_marked_unless_it_is_one_frame_on_its_own() {
        assert_eq!(overlaid("vvoovv"), "--xx--");
        assert_eq!(overlaid("vvovv"), "-----");
        assert_eq!(overlaid("vvon"), "--x-");
        assert_eq!(overlaid("novv"), "-x--");
        assert_eq!(overlaid("vvou"), "----");
        assert_eq!(overlaid("uovv"), "----");
        assert_eq!(overlaid("vppv"), "----");
        assert_eq!(overlaid("nnuu"), "----");
    }

    #[test]
    fn hiss_is_marked_from_8_db_over_the_fit_in_a_loud_frame() {
        let marked = |over: f64, down: f64| {
            let mut target = Table::filled(4, BANDS, HEARD);
            let mut fit_power = Table::filled(4, BANDS, 10f64.powf(HEARD / 10.0));
            for i in 2..4 {
                target.row_mut(i).fill(HEARD - down);
                fit_power.row_mut(i).fill(10f64.powf((HEARD - down - over) / 10.0));
            }
            overlay_frames(&classes("vvvv"), &[true; 4], &target, &fit_power, &[false; 4], &Settings::default())[3]
        };
        let hiss_under_all = 10.0 * (BANDS as f64 / (BANDS - band_from(5000.0)) as f64).log10();
        assert!(marked(8.1, 0.0) && !marked(7.9, 0.0));
        assert!(marked(8.1, 29.9 - hiss_under_all) && !marked(8.1, 30.1 - hiss_under_all));
    }

    /// A clip whose `n` frames are one of the laws' noises through RIGHT's resonators and whose
    /// `u` frames are another past them, both 40 dB down, and whose voiced frames fall 6 dB from
    /// the lowest band to the highest. `from` up to `to` are then overlaid, over a voice that
    /// makes half the power of frame 4.
    struct Clip {
        target: Table,
        before: NoiseFit,
        after: NoiseFit,
    }

    fn clip(frames: &str, from: usize, to: usize, gain_db: f64) -> Clip {
        let (laws, classes) = (Laws::measured(), classes(frames));
        let knobs = [0, 1, 2].map(|band| laws.right_bank.knob(band, [900.0, 2600.0, 6000.0][band]));
        let controls = Table::from_data(noise::CONTROLS, vec![knobs[0], knobs[1], knobs[2], -40.0, 0.0, 0.0, 0.0, 0.0]);
        let played = |kind: usize, shape: Shape| noise::model(laws, &controls, Some(&laws.noise_sources[kind].1), shape, None).1;
        let (through, past) = (played(0, Shape::Bank), played(3, Shape::Flat));
        let voice = Table::from_data(BANDS, (0..BANDS).map(|band| HEARD - 6.0 * band as f64 / BANDS as f64).collect());
        let mut target = Table::filled(frames.len(), BANDS, 0.0);
        for (i, letter) in frames.chars().enumerate() {
            let levels = match letter {
                'n' => &through,
                'u' => &past,
                _ => &voice,
            };
            target.row_mut(i).copy_from_slice(levels.row(0));
        }
        let mut fit_power = Table::filled(frames.len(), BANDS, 0.0);
        for band in 0..BANDS {
            fit_power.row_mut(4)[band] = 10f64.powf(target.row(4)[band] / 10.0) / 2.0;
        }
        let before = noise::fit(laws, &target, &classes, None, gain_db, 0, &noise::Settings::default(), &mut |_| Ok(()))
            .expect("nobody stops it");
        let mut after = before.clone();
        let marked: Vec<bool> = (0..frames.len()).map(|i| (from..to).contains(&i)).collect();
        let cfg = Settings::default();
        lay_over(laws, &mut after, &marked, &target, &fit_power, &classes, gain_db, &cfg, &mut |_| Ok(()))
            .expect("nobody stops it");
        Clip { target, before, after }
    }

    /// RIGHT's level over the bands an overlay is shaped in.
    fn shaped_db(noise: &NoiseFit, i: usize) -> f64 {
        together_db(&noise.right_model_db.row(i)[band_from(3000.0)..])
    }

    fn bits(values: &[f64]) -> Vec<u64> {
        values.iter().map(|value| value.to_bits()).collect()
    }

    #[test]
    fn an_overlay_beside_a_noise_stretch_keeps_that_noise_at_the_level_left_over() {
        let Clip { target, before, after } = clip("nnnnvvvvuuuu", 4, 6, 0.0);
        assert_ne!(before.kind[3], before.kind[8], "two noises to tell apart");
        assert_eq!(before.shape[3], Some(Shape::Bank), "a noise with knobs to keep");
        let clip_db = level_db(&target, 3000.0);
        for (i, wanted_db) in [(4, clip_db[4] - 10.0 * 2f64.log10()), (5, clip_db[5])] {
            assert!(!before.right_on[i] && after.right_on[i]);
            assert_eq!((after.kind[i], after.shape[i]), (before.kind[3], before.shape[3]));
            assert_eq!(bits(after.right_knobs.row(i)), bits(before.right_knobs.row(3)));
            assert_eq!(after.error_db[i], before.error_db[3]);
            assert_eq!(after.model_db.row(i), after.right_model_db.row(i));
            assert!((shaped_db(&after, i) - wanted_db).abs() < 1e-9, "{} against {wanted_db}", shaped_db(&after, i));
        }
        for i in (0..4).chain(6..12) {
            assert_eq!((after.right_on[i], after.kind[i]), (before.right_on[i], before.kind[i]));
            assert_eq!(bits(after.model_db.row(i)), bits(before.model_db.row(i)));
        }
    }

    #[test]
    fn an_overlay_between_two_noise_stretches_keeps_the_noise_after_it() {
        let Clip { before, after, .. } = clip("nnnnvvvvuuuu", 4, 8, 0.0);
        assert_ne!(before.kind[3], before.kind[8], "two noises to tell apart");
        assert_eq!(after.kind[4..8], [before.kind[8]; 4]);
    }

    #[test]
    fn an_overlay_alone_inside_a_voice_gets_its_own_noise() {
        let Clip { target, before, after } = clip("nnnnvvvvvvvv", 6, 9, 0.0);
        let clip_db = level_db(&target, 3000.0);
        for (i, wanted_db) in clip_db.iter().enumerate().take(9).skip(6) {
            assert!(after.right_on[i] && after.kind[i].is_some());
            assert!((shaped_db(&after, i) - wanted_db).abs() < 1e-9);
            for knob in after.right_knobs.row(i).iter().filter(|knob| !knob.is_nan()) {
                assert!((knob * 127.0 - (knob * 127.0).round()).abs() < 1e-9, "{knob} is no 7-bit value");
            }
            // The clip has more under the shaped bands than in them, and the overlay wants none there.
            let under_db = together_db(&after.right_model_db.row(i)[..band_from(3000.0)]);
            assert!(level_db(&target, 0.0)[i] > wanted_db + 3.0);
            assert!(under_db < wanted_db - 3.0, "{under_db} dB under 3 kHz, {wanted_db} dB over it");
        }
        assert!(after.work.solves > before.work.solves);
        assert!(!after.right_on[5] && !after.right_on[9]);
    }

    #[test]
    fn an_overlay_never_asks_for_more_than_the_mixer_has() {
        let gain_db = 60.0;
        for frames in ["nnnnvvvvuuuu", "nnnnvvvvvvvv"] {
            for (from, to) in [(4, 6), (6, 8)] {
                let Clip { after, .. } = clip(frames, from, to, gain_db);
                for i in from..to {
                    assert_eq!(after.right_level_db[i], noise::level_top(gain_db));
                }
            }
        }
    }
}
