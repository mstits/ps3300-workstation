//! What the three panels sound at given settings, as power by band, from the levels measured on one
//! synth (`panels.json`). It predicts, so that fits can be made and ranked without playing. It makes
//! no sound and nothing plays from it.
//!
//! Two figures stand in for ones not measured: LEFT's level at RESONANCE INT 0 is taken as CENTER's,
//! and RIGHT's low-pass is taken as CENTER's.
use std::sync::OnceLock;

use serde::Deserialize;

use crate::codec::{OctaveFootage, SgWaveform};
use crate::phrase::{PhraseLaws, PhraseNoise};

/// Points of the grid the sources and gains are worked out on, twelve to an octave from `LOW_HZ`.
pub(super) const POINTS: usize = 90;
const LOW_HZ: f64 = 62.5;
/// Bands the fits compare: two of an octave at the bottom, where 40 ms of sound tells no more, then
/// thirds of an octave up to 10.7 kHz.
pub(super) const BANDS: usize = 19;
/// Steps of a low-pass corner to one point: 48 to an octave.
const FINE: i32 = 4;
/// A partial's harmonics at the triangle, dB against its first. It is not odd-harmonic here (LEFT,
/// key 57, filter open, 2026-12-10).
const TRIANGLE_DB: [f64; 5] = [0.0, -13.4, -32.8, -23.7, -30.2];
/// The triangle's first harmonic against the sawtooth's, dB: a sawtooth reads 3.52 dB over a triangle
/// (2026-12-22), and 2.16 dB over its own first harmonic by its 1/n series.
const TRIANGLE_UNDER_SAWTOOTH_DB: f64 = 2.16 - 3.52;
/// RIGHT at RESONANCE INT 0 against CENTER, dB, on one sawtooth key.
pub(crate) const RIGHT_DB: f64 = -1.5;
/// The mixer value every level here was measured at.
const REF_VOLUME: u8 = 40;
/// The most a fit asks of a mixer volume. The speaker saver never caps under it with PEAK at 0, and
/// the law is level from here up.
pub(super) const MOST_VOLUME: u8 = 100;

pub(super) type Spectrum = [f64; POINTS];
pub(super) type Bands = [f64; BANDS];

pub(super) fn power(db: f64) -> f64 {
    10f64.powf(db / 10.0)
}

pub(super) fn db(power: f64) -> f64 {
    10.0 * (power + 1e-20).log10()
}

/// Where a frequency falls on the grid.
pub(super) fn point_at(hz: f64) -> f64 {
    12.0 * (hz / LOW_HZ).log2()
}

pub(super) fn point_hz(point: f64) -> f64 {
    LOW_HZ * (point / 12.0).exp2()
}

pub(super) fn band_of(point: usize) -> usize {
    match point {
        0..=9 => 0,
        10..=21 => 1,
        p => 2 + (p - 22) / 4,
    }
}

/// A low-pass corner as a whole step of the search.
pub(super) fn corner_step(hz: f64) -> i32 {
    (point_at(hz) * f64::from(FINE)).round() as i32
}

pub(super) fn corner_hz(step: i32) -> f64 {
    point_hz(f64::from(step) / f64::from(FINE))
}

#[derive(Deserialize)]
struct Measured {
    sawtooth_db: Vec<f64>,
    noises: Vec<MeasuredNoise>,
    center_noise: Vec<KeyNoise>,
    low_pass: Vec<[f64; 2]>,
    left_bank: LeftBank,
    /// Dry path and band gain of CENTER's and of RIGHT's resonators at RESONANCE INT 1.
    banks: [[f64; 2]; 2],
}

#[derive(Deserialize)]
struct MeasuredNoise {
    waveform: SgWaveform,
    scale: OctaveFootage,
    depth: u8,
    keys: Vec<u8>,
    band_db: Vec<f64>,
}

#[derive(Deserialize)]
struct KeyNoise {
    key: u8,
    band_db: Vec<f64>,
}

#[derive(Deserialize)]
struct LeftBank {
    dry_db: f64,
    ratio: f64,
    q0: f64,
    q1: f64,
}

/// Which resonators, at the RESONANCE INT a fit uses them at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Bank {
    /// LEFT at the INT the sentences were planned on.
    Left = 0,
    Center = 1,
    Right = 2,
    /// LEFT at INT 1, as Find a Sound sets it.
    LeftFull = 3,
}

/// One band's complex gain over the grid, at each control value.
type Gains = Vec<[(f64, f64); POINTS]>;

struct Resonators {
    dry: f64,
    /// Power against CENTER at INT 0.
    level: f64,
    bands: [Gains; 3],
}

/// One panel at one moment, as the search holds it.
#[derive(Debug, Clone, Copy)]
pub(super) struct Set<'a> {
    pub source: &'a Spectrum,
    pub bank: Option<(Bank, [i32; 3])>,
    /// A `corner_step`.
    pub corner: Option<i32>,
    pub volume: i32,
}

pub(super) struct Panels {
    sawtooth: Vec<f64>,
    /// RIGHT's noises as a phrase file holds them, with the power of each over the grid.
    pub noises: Vec<(PhraseNoise, Spectrum)>,
    center_noise: Vec<(f64, Spectrum)>,
    low_pass: Vec<f64>,
    resonators: [Resonators; 4],
    volume: [f64; 128],
}

impl Panels {
    pub fn get() -> &'static Self {
        static PANELS: OnceLock<Panels> = OnceLock::new();
        PANELS.get_or_init(|| Self::new(&crate::phrase::measured().1))
    }

    fn new(laws: &PhraseLaws) -> Self {
        let m: Measured = serde_json::from_str(include_str!("panels.json")).expect("panels.json is part of the program");
        let resonators = |dry: f64, wet: f64, level_db: f64, hz: &dyn Fn(usize, u8) -> f64, q: &dyn Fn(f64) -> f64| Resonators {
            dry,
            level: power(level_db),
            bands: std::array::from_fn(|band| {
                (0..128u8)
                    .map(|value| {
                        let centre = hz(band, value);
                        let q = q(centre);
                        std::array::from_fn(|k| {
                            let w = point_hz(k as f64) / centre;
                            let (across, along) = (w / q, 1.0 - w * w);
                            let n = across * across + along * along;
                            (wet * across * across / n, wet * across * along / n)
                        })
                    })
                    .collect()
            }),
        };
        let [center, right] = m.banks;
        let left = &m.left_bank;
        Self {
            sawtooth: m.sawtooth_db.iter().map(|v| power(*v) / 2.0).collect(),
            noises: m
                .noises
                .iter()
                .map(|n| (PhraseNoise { waveform: n.waveform, scale: n.scale, depth: n.depth, keys: n.keys.clone() }, spread(&n.band_db)))
                .collect(),
            center_noise: m.center_noise.iter().map(|n| (f64::from(n.key), spread(&n.band_db))).collect(),
            low_pass: (0..2 * FINE * POINTS as i32).map(|i| power(low_pass_db(&m.low_pass, i - FINE * POINTS as i32))).collect(),
            resonators: [
                resonators(1.0, left.ratio, left.dry_db, &|b, v| laws.resonator_hz(0, b, v), &|hz| {
                    (left.q0 + left.q1 * (hz / 500.0).log2()).clamp(2.5, 8.0)
                }),
                resonators(center[0], center[1], 0.0, &|b, v| laws.resonator_hz(1, b, v), &|_| 4.7),
                resonators(right[0], right[1], RIGHT_DB, &|b, v| laws.resonator_hz(2, b, v), &|hz| {
                    (3.4 + 1.4 * (hz / 405.0).ln() / (921.0f64 / 405.0).ln()).clamp(3.0, 4.8)
                }),
                // The figures `voice_match` was fitted with on LEFT at C3.
                resonators(0.171, -1.859, 0.0, &|b, v| crate::voice_match::resonator_hz(b, f64::from(v) / 127.0), &|_| 4.2),
            ],
            volume: std::array::from_fn(|v| if v == 0 { 0.0 } else { power(laws.volume_db(v as f64) - laws.volume_db(f64::from(REF_VOLUME))) }),
        }
    }

    /// A sawtooth key sounding `hz`, with the low-pass open.
    pub fn voice(&self, hz: f64) -> Spectrum {
        self.harmonics(hz, 400, |n| 1.0 / (n * n) as f64)
    }

    /// A triangle key sounding `hz`, on LEFT, CENTER or RIGHT.
    pub fn tone(&self, hz: f64, panel: usize) -> Spectrum {
        let level = TRIANGLE_UNDER_SAWTOOTH_DB + if panel == 2 { RIGHT_DB } else { 0.0 };
        self.harmonics(hz, TRIANGLE_DB.len(), |n| power(TRIANGLE_DB[n - 1] + level))
    }

    /// A line of the spectrum is as wide here as the 40 ms the recording is looked at through make it,
    /// so that both show a low partial the same way.
    fn harmonics(&self, hz: f64, most: usize, share: impl Fn(usize) -> f64) -> Spectrum {
        // A Hann window's own spectrum, squared, at every half of a 25 Hz step, summing to 1.
        const WIDTH: [(f64, f64); 7] =
            [(-37.5, 0.0096), (-25.0, 0.0834), (-12.5, 0.2402), (0.0, 0.3336), (12.5, 0.2402), (25.0, 0.0834), (37.5, 0.0096)];
        let mut out = [0.0; POINTS];
        for n in 1..=most {
            let line = hz * n as f64;
            let at = point_at(line);
            if at >= (POINTS - 1) as f64 {
                break;
            }
            let p = self.sawtooth[at.max(0.0) as usize] * share(n);
            for (off, part) in WIDTH {
                let at = point_at((line + off).max(1.0)).round();
                if (0.0..POINTS as f64).contains(&at) {
                    out[at as usize] += p * part;
                }
            }
        }
        out
    }

    /// CENTER on `key` under noise on its pitch. Measured on keys 50, 55 and 62: other keys are read
    /// off the line through those, held from 46 to 68.
    pub fn center_noise(&self, key: u8) -> Spectrum {
        let [low, middle, high] = [&self.center_noise[0], &self.center_noise[1], &self.center_noise[2]];
        let along = (f64::from(key).clamp(46.0, 68.0) - middle.0) / (high.0 - low.0);
        std::array::from_fn(|k| if middle.1[k] == 0.0 { 0.0 } else { middle.1[k] * (high.1[k] / low.1[k]).powf(along) })
    }

    /// Power at a mixer value against value 40.
    pub fn gain(&self, volume: u8) -> f64 {
        self.volume[usize::from(volume.min(127))]
    }

    /// Add what a panel sounds to `out`.
    pub fn add(&self, out: &mut Bands, set: &Set) {
        let volume = self.volume[set.volume.clamp(0, 127) as usize];
        if volume == 0.0 {
            return;
        }
        let through = set.bank.map(|(bank, at)| {
            let r = &self.resonators[bank as usize];
            (r, std::array::from_fn::<_, 3, _>(|b| &r.bands[b][at[b].clamp(0, 127) as usize]))
        });
        let level = volume * through.as_ref().map_or(1.0, |(r, _)| r.level);
        for (k, &source) in set.source.iter().enumerate() {
            if source == 0.0 {
                continue;
            }
            let bank = through.as_ref().map_or(1.0, |(r, [a, b, c])| {
                let re = r.dry + a[k].0 + b[k].0 + c[k].0;
                let im = a[k].1 + b[k].1 + c[k].1;
                re * re + im * im
            });
            let low = set.corner.map_or(1.0, |c| {
                let i = FINE * k as i32 - c + FINE * POINTS as i32;
                self.low_pass[i.clamp(0, self.low_pass.len() as i32 - 1) as usize]
            });
            out[band_of(k)] += source * bank * low * level;
        }
    }

    /// The smallest mixer value that gives `db` over a panel's level at value 40, 0 where that is as
    /// good as silent.
    pub fn volume_for(&self, want_db: f64) -> u8 {
        let want = power(want_db);
        if want < self.volume[2] {
            return 0;
        }
        (1..=MOST_VOLUME).min_by(|&a, &b| {
            let off = |v: u8| (db(self.volume[usize::from(v)]) - want_db).abs();
            off(a).total_cmp(&off(b))
        }).unwrap_or(0)
    }
}

/// Levels of sixth-octave bands from 250 Hz up as power over the grid. Nothing was measured under
/// that, and nothing is taken to sound there.
fn spread(band_db: &[f64]) -> Spectrum {
    let mut out = [0.0; POINTS];
    for (j, level) in band_db.iter().enumerate() {
        let at = 24 + 2 * j;
        for (k, share) in [(at - 1, 0.25), (at, 0.5), (at + 1, 0.25)] {
            if let Some(o) = out.get_mut(k) {
                *o += share * power(*level);
            }
        }
    }
    out
}

/// The low-pass's gain, dB, `steps` of a corner step over its corner.
fn low_pass_db(law: &[[f64; 2]], steps: i32) -> f64 {
    let ratio = (f64::from(steps) / f64::from(12 * FINE)).exp2();
    let i = law.partition_point(|p| p[0] < ratio);
    if i == 0 {
        return law[0][1];
    }
    let Some(&[b, b_db]) = law.get(i) else { return law[law.len() - 1][1] };
    let [a, a_db] = law[i - 1];
    a_db + (b_db - a_db) * (ratio / a).ln() / (b / a).ln()
}
