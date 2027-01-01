//! One frame of the voiced fit: how far the two panels miss its harmonics under ten controls, and
//! how each control moves that.
//!
//! The laws are sums in dB. Here they are products of powers: the same numbers, without a power
//! taken of each sum and a logarithm of each part. The slopes are the laws' own derivatives, so
//! nothing is estimated by moving a control and asking again.
//!
//! Every loop runs over all harmonics of a frame in one plain step each, which the compiler turns
//! into instructions that take two harmonics at a time.

use std::f64::consts::{LN_2, LN_10, LOG2_10};
use std::sync::OnceLock;

use super::{BANK_Q, CONTROLS, FIT_TOP_HZ, HARMONICS, center_db_at, left_db_at, source_db};
use crate::laws::{self, LOWPASS_DB, LOWPASS_RATIO, Laws};
use crate::lsq::dot_in_lanes as dot;

/// Places for harmonics, in whole groups of eight. Those past a frame's own count weigh nothing.
const ROOM: usize = HARMONICS.next_multiple_of(8);
/// One number for each harmonic.
pub(super) type Row = [f64; ROOM];

/// The number of each harmonic.
const NUMBER: Row = {
    let mut out = [0.0; ROOM];
    let mut k = 0;
    while k < ROOM {
        out[k] = (k + 1) as f64;
        k += 1;
    }
    out
};

/// dB in one unit of the natural logarithm of a power, and of an amplitude.
const POWER_DB: f64 = 10.0 / LN_10;
const AMPLITUDE_DB: f64 = 20.0 / LN_10;
/// What the laws add to an amplitude and to a power before they take its logarithm.
const LEAST_AMPLITUDE: f64 = 1e-9;
const LEAST_POWER: f64 = 1e-20;

fn power_of(db: f64) -> f64 {
    (db / POWER_DB).exp()
}

/// Straight pieces of the low-pass curve: one between each two measured points, and the flat ends.
const PIECES: usize = LOWPASS_RATIO.len() + 1;

/// The low-pass curve as powers. It is drawn straight in dB over the logarithm of frequency, so
/// along one piece the power it lets through goes as a power of the frequency.
///
/// The curve turns at each measured point. A harmonic that lies on one takes the slope of the
/// piece over it. scipy's difference would mix the two sides there, which was tried and changed
/// the cost of the development clips by 0.01 percent.
struct LowPass {
    /// How the power through a piece goes with frequency: as the frequency to this power.
    rise: [f64; PIECES],
    /// Natural logarithm of the power where the piece, drawn on, meets the corner frequency.
    at_corner: [f64; PIECES],
    /// Each harmonic number to each piece's `rise`.
    of_number: [Row; PIECES],
}

impl LowPass {
    fn measured() -> &'static LowPass {
        static CURVE: OnceLock<LowPass> = OnceLock::new();
        CURVE.get_or_init(|| {
            let last = LOWPASS_RATIO.len() - 1;
            let log = |point: usize| (LOWPASS_RATIO[point].ln(), LOWPASS_DB[point] / POWER_DB);
            let mut curve = LowPass { rise: [0.0; PIECES], at_corner: [0.0; PIECES], of_number: [[1.0; ROOM]; PIECES] };
            curve.at_corner[0] = log(0).1;
            curve.at_corner[PIECES - 1] = log(last).1;
            for piece in 1..PIECES - 1 {
                let ((x0, y0), (x1, y1)) = (log(piece - 1), log(piece));
                let rise = (y1 - y0) / (x1 - x0);
                curve.rise[piece] = rise;
                curve.at_corner[piece] = y0 - rise * x0;
                curve.of_number[piece] = NUMBER.map(|number| (rise * number.ln()).exp());
            }
            curve
        })
    }

    /// The power that passes of the first `count` harmonics of a key at `f0` Hz when the corner is
    /// at `f6` Hz. With `SLOPES`, also how each harmonic's dB moves with log10 of the corner.
    #[inline]
    fn read<const SLOPES: bool>(
        &self,
        log_f0: f64,
        log10_f6: f64,
        count: usize,
        power: &mut Row,
        slope: &mut Row,
    ) {
        let log_ratio = log_f0 - log10_f6 * LN_10;
        // The corner in harmonics of the key.
        let corner = (-log_ratio).exp();
        let mut from = 0;
        for piece in 0..PIECES {
            // Harmonic `n` lies under point `p` of the curve when `n < ratio[p] * corner`.
            let to = match LOWPASS_RATIO.get(piece) {
                Some(ratio) => ((ratio * corner).ceil() as usize).saturating_sub(1).min(count),
                None => count,
            };
            if to <= from {
                continue;
            }
            let scale = (self.at_corner[piece] + self.rise[piece] * log_ratio).exp();
            for (out, number) in power[from..to].iter_mut().zip(&self.of_number[piece][from..to]) {
                *out = number * scale;
            }
            if SLOPES {
                // The level falls with ln(f / f6), so it rises with the corner by the same amount.
                slope[from..to].fill(-self.rise[piece] * POWER_DB * LN_10);
            }
            from = to;
            if from == count {
                break;
            }
        }
    }
}

/// The two panels' laws in the form one frame asks them.
pub(super) struct Powers {
    /// ln of a LEFT centre in Hz, and of each CENTER band's, as a quadratic in the knob.
    left: [f64; 3],
    center: [[f64; 3]; 3],
    /// LEFT's gain of a band against its dry path, and its Q as `q0 + q1 * ln(centre)`.
    left_wet: f64,
    q0: f64,
    q1: f64,
    /// CENTER's dry path and band gain against its INT 0.
    center_dry: f64,
    center_wet: f64,
    /// LEFT's dry path against CENTER at INT 0, as a power.
    left_dry_power: f64,
    low_pass: &'static LowPass,
}

/// One resonator at one place of its knob, for a key at one pitch.
#[derive(Clone, Copy)]
struct Band {
    /// The key's pitch over the band's centre.
    step: f64,
    per_q: f64,
    /// 1, plus how fast ln Q goes with ln of the centre.
    narrowing: f64,
    /// How fast ln of the centre goes with the knob.
    per_knob: f64,
}

impl Powers {
    pub(super) fn new(laws: &Laws) -> Powers {
        let ln = |poly: [f64; 3]| poly.map(|c| c * LN_10);
        let left = &laws.left_bank;
        let center = &laws.center_bank;
        Powers {
            left: ln(left.poly),
            center: center.poly.map(ln),
            left_wet: left.ratio,
            q0: left.q0 - left.q1 * 500f64.log2(),
            q1: left.q1 / LN_2,
            center_dry: center.dry,
            center_wet: center.wet,
            left_dry_power: power_of(laws::LEFT_DRY_DB),
            low_pass: LowPass::measured(),
        }
    }

    #[inline]
    fn band(poly: [f64; 3], knob: f64, log_f0: f64) -> (f64, Band) {
        let log_centre = poly[0] + poly[1] * knob + poly[2] * knob * knob;
        let per_knob = poly[1] + 2.0 * poly[2] * knob;
        (log_centre, Band { step: (log_f0 - log_centre).exp(), per_q: 1.0 / BANK_Q, narrowing: 1.0, per_knob })
    }

    #[inline]
    fn left_band(&self, knob: f64, log_f0: f64) -> Band {
        let (log_centre, band) = Powers::band(self.left, knob, log_f0);
        let q = self.q0 + self.q1 * log_centre;
        let held = q.clamp(2.5, 8.0);
        Band { per_q: 1.0 / held, narrowing: if held == q { 1.0 + self.q1 / q } else { 1.0 }, ..band }
    }

    #[inline]
    fn center_band(&self, band: usize, knob: f64, log_f0: f64) -> Band {
        Powers::band(self.center[band], knob, log_f0).1
    }

    /// log2 of the centre of each of a frame's six bands, LEFT's three then CENTER's.
    #[inline]
    pub(super) fn octaves(&self, controls: &[f64]) -> [f64; 6] {
        std::array::from_fn(|j| {
            let poly = if j < 3 { self.left } else { self.center[j - 3] };
            (poly[0] + poly[1] * controls[j] + poly[2] * controls[j] * controls[j]) / LN_2
        })
    }

    /// How fast each of those moves with its knob.
    #[inline]
    pub(super) fn octave_slopes(&self, controls: &[f64]) -> [f64; 6] {
        std::array::from_fn(|j| {
            let poly = if j < 3 { self.left } else { self.center[j - 3] };
            (poly[1] + 2.0 * poly[2] * controls[j]) / LN_2
        })
    }
}

/// One panel's sum of its dry path and three bands at each harmonic, and how each band's centre
/// moves it, per unit of the centre's natural logarithm.
struct Sum {
    re: Row,
    im: Row,
    re_slopes: [Row; 3],
    im_slopes: [Row; 3],
}

impl Sum {
    fn new() -> Sum {
        Sum { re: [0.0; ROOM], im: [0.0; ROOM], re_slopes: [[0.0; ROOM]; 3], im_slopes: [[0.0; ROOM]; 3] }
    }

    #[inline]
    fn fill<const SLOPES: bool>(&mut self, dry: f64, wet: f64, bands: &[Band; 3], room: usize) {
        self.re[..room].fill(dry);
        self.im[..room].fill(0.0);
        for (b, band) in bands.iter().enumerate() {
            let (re, im) = (&mut self.re[..room], &mut self.im[..room]);
            let (re_slope, im_slope) = (&mut self.re_slopes[b][..room], &mut self.im_slopes[b][..room]);
            let number = &NUMBER[..room];
            for k in 0..room {
                // The gain is j a / (l + j a), with w the frequency over the centre, a = w / Q and
                // l = 1 - w^2.
                let w = number[k] * band.step;
                let square = w * w;
                let along = 1.0 - square;
                let across = w * band.per_q;
                let per_size = 1.0 / (along * along + across * across);
                let part = across * per_size;
                re[k] += wet * (across * part);
                im[k] += wet * (along * part);
                if SLOPES {
                    // Its derivative is -j a (2 w^2 + n l) / (l + j a)^2, n the band's `narrowing`.
                    let lean = wet * (2.0 * square + band.narrowing * along) * (part * per_size);
                    re_slope[k] = -2.0 * (across * along) * lean;
                    im_slope[k] = (across * across - along * along) * lean;
                }
            }
        }
    }
}

/// What reading one frame under some controls gives.
pub(super) struct Reading {
    /// Weighted dB by which the two panels together miss each harmonic.
    pub miss: Row,
    /// How each control moves that miss, one row of harmonics a control.
    pub slopes: [Row; CONTROLS],
    left: Sum,
    center: Sum,
    left_pass: Row,
    center_pass: Row,
    left_pass_slope: Row,
    center_pass_slope: Row,
    left_share: Row,
    center_share: Row,
    both: Row,
}

impl Reading {
    pub(super) fn new() -> Reading {
        Reading {
            miss: [0.0; ROOM],
            slopes: [[0.0; ROOM]; CONTROLS],
            left: Sum::new(),
            center: Sum::new(),
            left_pass: [0.0; ROOM],
            center_pass: [0.0; ROOM],
            left_pass_slope: [0.0; ROOM],
            center_pass_slope: [0.0; ROOM],
            left_share: [0.0; ROOM],
            center_share: [0.0; ROOM],
            both: [0.0; ROOM],
        }
    }
}

/// What a fit reads of one frame, prepared once for every evaluation of that frame.
#[derive(Clone, Debug)]
pub(super) struct Frame {
    pub f0: f64,
    log_f0: f64,
    /// Harmonics the fit reads, and that count in whole groups of eight.
    count: usize,
    room: usize,
    source_db: Vec<f64>,
    /// The source's partials as powers, which no control moves.
    source: Row,
    /// The voice's harmonics, floored.
    pub target: Row,
    weight: Row,
    pub have: Vec<bool>,
    pub floor: f64,
    pub peak: f64,
}

impl Frame {
    /// `harmonics_db`: the voice's harmonic levels, of which the first `count` are fitted.
    pub(super) fn new(laws: &Laws, harmonics_db: &[f64], f0: f64, count: usize, floor_db: f64) -> Frame {
        let hz = |k: usize| (k + 1) as f64 * f0;
        let have: Vec<bool> = (0..count).map(|k| hz(k) <= FIT_TOP_HZ && harmonics_db[k] > -110.0).collect();
        let raw = |k: usize| if have[k] { harmonics_db[k] } else { -200.0 };
        let peak = (0..count).map(raw).fold(f64::NEG_INFINITY, f64::max);
        let floor = peak - floor_db;
        let source_db: Vec<f64> = (0..count).map(|k| source_db(laws, hz(k), k + 1)).collect();
        let (mut source, mut target, mut weight) = ([0.0; ROOM], [floor; ROOM], [0.0; ROOM]);
        for k in 0..count {
            source[k] = power_of(source_db[k]);
            target[k] = raw(k).max(floor);
            // By ear band and not by harmonic: where several harmonics share one band of the ear
            // they share its weight.
            let ear_band_hz = 24.7 * (4.37 * hz(k) / 1000.0 + 1.0);
            weight[k] = if have[k] { (f0 / ear_band_hz).min(1.0).sqrt() } else { 0.0 };
        }
        let room = count.next_multiple_of(8);
        Frame { f0, log_f0: f0.ln(), count, room, source_db, source, target, weight, have, floor, peak }
    }

    pub(super) fn count(&self) -> usize {
        self.count
    }

    pub(super) fn hz(&self, k: usize) -> f64 {
        (k + 1) as f64 * self.f0
    }

    /// Each panel's partials under these controls, dB: CENTER into `center`, LEFT into `left`.
    pub(super) fn panels(&self, laws: &Laws, controls: &[f64], center: &mut [f64], left: &mut [f64]) {
        let left_bank = &laws.left_bank;
        let center_bank = &laws.center_bank;
        let left_centres = [left_bank.hz(controls[0]), left_bank.hz(controls[1]), left_bank.hz(controls[2])];
        let left_qs = left_centres.map(|centre| left_bank.q(centre));
        let center_centres =
            [center_bank.hz(0, controls[3]), center_bank.hz(1, controls[4]), center_bank.hz(2, controls[5])];
        let center_corner = 10f64.powf(controls[8]);
        let left_corner = 10f64.powf(controls[9]);
        for k in 0..self.count {
            let freq = self.hz(k);
            left[k] = self.source_db[k]
                + laws::LEFT_DRY_DB
                + left_db_at(left_bank.ratio, freq, &left_centres, &left_qs)
                + laws::lp_db(freq, left_corner)
                + controls[7];
            center[k] = self.source_db[k]
                + center_db_at(center_bank.dry, center_bank.wet, freq, &center_centres)
                + laws::lp_db(freq, center_corner)
                + controls[6];
        }
    }

    /// Read the frame under these controls: the miss of each harmonic into `out.miss` and, with
    /// `SLOPES`, how each control moves it into `out.slopes`.
    pub(super) fn read<const SLOPES: bool>(&self, laws: &Powers, controls: &[f64], out: &mut Reading) {
        let room = self.room;
        let left_bands: [Band; 3] = std::array::from_fn(|b| laws.left_band(controls[b], self.log_f0));
        let center_bands: [Band; 3] = std::array::from_fn(|b| laws.center_band(b, controls[3 + b], self.log_f0));
        out.left.fill::<SLOPES>(1.0, laws.left_wet, &left_bands, room);
        out.center.fill::<SLOPES>(laws.center_dry, laws.center_wet, &center_bands, room);
        let pass = laws.low_pass;
        pass.read::<SLOPES>(self.log_f0, controls[9], room, &mut out.left_pass, &mut out.left_pass_slope);
        pass.read::<SLOPES>(self.log_f0, controls[8], room, &mut out.center_pass, &mut out.center_pass_slope);
        let left_level = power_of(controls[7]) * laws.left_dry_power;
        let center_level = power_of(controls[6]);

        {
            let (l_re, l_im, c_re, c_im) =
                (&out.left.re[..room], &out.left.im[..room], &out.center.re[..room], &out.center.im[..room]);
            let (l_pass, c_pass, source) = (&out.left_pass[..room], &out.center_pass[..room], &self.source[..room]);
            let (l_share, c_share, both) =
                (&mut out.left_share[..room], &mut out.center_share[..room], &mut out.both[..room]);
            for k in 0..room {
                let l_size = (l_re[k] * l_re[k] + l_im[k] * l_im[k]).sqrt() + LEAST_AMPLITUDE;
                let c_size = (c_re[k] * c_re[k] + c_im[k] * c_im[k]).sqrt() + LEAST_AMPLITUDE;
                let left = source[k] * left_level * l_pass[k] * (l_size * l_size);
                let center = source[k] * center_level * c_pass[k] * (c_size * c_size);
                let sum = center + left + LEAST_POWER;
                both[k] = sum;
                if SLOPES {
                    let per_sum = 1.0 / sum;
                    l_share[k] = left * per_sum;
                    c_share[k] = center * per_sum;
                }
            }
        }
        for value in &mut out.both[..room] {
            *value = value.ln() * POWER_DB;
        }
        {
            let (both, target, weight, miss) =
                (&out.both[..room], &self.target[..room], &self.weight[..room], &mut out.miss[..room]);
            for k in 0..room {
                miss[k] = (both[k].max(self.floor) - target[k]) * weight[k];
            }
        }
        if !SLOPES {
            return;
        }

        // A harmonic both panels leave under the floor is not moved by any control. Another moves
        // with each panel by that panel's share of its power.
        {
            let (both, weight) = (&out.both[..room], &self.weight[..room]);
            let (l_share, c_share) = (&mut out.left_share[..room], &mut out.center_share[..room]);
            for k in 0..room {
                let counts = if both[k] > self.floor { weight[k] } else { 0.0 };
                l_share[k] *= counts;
                c_share[k] *= counts;
            }
        }
        let [l1, l2, l3, c1, c2, c3, c_level, l_level, c_corner, l_corner] = &mut out.slopes;
        c_level[..room].copy_from_slice(&out.center_share[..room]);
        l_level[..room].copy_from_slice(&out.left_share[..room]);
        for (slope, share, pass) in
            [(l_corner, &out.left_share, &out.left_pass_slope), (c_corner, &out.center_share, &out.center_pass_slope)]
        {
            let (slope, share, pass) = (&mut slope[..room], &share[..room], &pass[..room]);
            for k in 0..room {
                slope[k] = share[k] * pass[k];
            }
        }
        for (slopes, sum, share, bands) in [
            ([l1, l2, l3], &out.left, &mut out.left_share, &left_bands),
            ([c1, c2, c3], &out.center, &mut out.center_share, &center_bands),
        ] {
            let (re, im) = (&sum.re[..room], &sum.im[..room]);
            let share = &mut share[..room];
            for k in 0..room {
                let size = (re[k] * re[k] + im[k] * im[k]).sqrt();
                share[k] *= AMPLITUDE_DB / (size * (size + LEAST_AMPLITUDE)).max(f64::MIN_POSITIVE);
            }
            for (b, slope) in slopes.into_iter().enumerate() {
                let (re_slope, im_slope) = (&sum.re_slopes[b][..room], &sum.im_slopes[b][..room]);
                let slope = &mut slope[..room];
                let per_knob = bands[b].per_knob;
                for k in 0..room {
                    slope[k] = share[k] * per_knob * (re[k] * re_slope[k] + im[k] * im_slope[k]);
                }
            }
        }
    }

    /// Write a reading's share of the normal equations: its slopes on its miss into `gradient`, and
    /// on each other into `own`. Returns the summed squares of the miss.
    pub(super) fn normal(
        &self,
        reading: &Reading,
        gradient: &mut [f64],
        own: &mut [[f64; CONTROLS]; CONTROLS],
    ) -> f64 {
        let miss = &reading.miss[..self.room];
        for (j, slope) in reading.slopes.iter().enumerate() {
            let slope = &slope[..self.room];
            gradient[j] = dot(slope, miss);
            for (i, other) in reading.slopes.iter().enumerate().skip(j) {
                let product = dot(slope, &other[..self.room]);
                own[j][i] = product;
                own[i][j] = product;
            }
        }
        dot(miss, miss)
    }

    /// Weighted rms error of a frame's miss, dB.
    pub(super) fn error(&self, miss: &[f64]) -> f64 {
        let squares: f64 = miss[..self.count].iter().map(|value| value * value).sum();
        let weights: f64 = self.weight[..self.count].iter().map(|value| value * value).sum();
        (squares / weights.max(1e-9)).sqrt()
    }
}

/// log2 of 10: how many octaves a corner moves when its log10 moves by 1.
pub(super) const CORNER_OCTAVES: f64 = LOG2_10;

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    /// Even numbers from 0 to 1, the same each run.
    pub(in crate::voiced) struct Dice(pub u64);

    impl Dice {
        fn roll(&mut self) -> f64 {
            self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (self.0 >> 11) as f64 / (1u64 << 53) as f64
        }

        pub(in crate::voiced) fn between(&mut self, low: f64, high: f64) -> f64 {
            low + (high - low) * self.roll()
        }
    }

    /// A voice of random harmonics.
    pub(in crate::voiced) fn voice(dice: &mut Dice, f0: f64, count: usize) -> Frame {
        let harmonics: Vec<f64> = (0..HARMONICS).map(|k| -30.0 - k as f64 + dice.between(-12.0, 12.0)).collect();
        Frame::new(Laws::measured(), &harmonics, f0, count, 50.0)
    }

    /// Controls anywhere inside the fit's bounds.
    pub(in crate::voiced) fn anywhere(dice: &mut Dice) -> [f64; CONTROLS] {
        std::array::from_fn(|j| match j {
            0..=2 => dice.between(0.17, 0.95),
            3..=5 => dice.between(0.05, 0.95),
            6 | 7 => dice.between(-20.0, 40.0),
            8 => dice.between(700f64.log10(), 6000f64.log10()),
            _ => dice.between(400f64.log10(), 3000f64.log10()),
        })
    }

    fn case(dice: &mut Dice) -> (Frame, [f64; CONTROLS]) {
        let f0 = dice.between(85.0, 330.0);
        (voice(dice, f0, super::super::harmonic_count(f0)), anywhere(dice))
    }

    /// How far a harmonic is missed as the reference works it out: every law in dB.
    pub(in crate::voiced) fn miss_in_decibels(frame: &Frame, controls: &[f64], k: usize) -> f64 {
        let (center, left) = super::super::partial(Laws::measured(), controls, frame.hz(k), k + 1);
        let both = 10.0 * (10f64.powf(center / 10.0) + 10f64.powf(left / 10.0) + 1e-20).log10();
        (both.max(frame.floor) - frame.target[k]) * frame.weight[k]
    }

    #[test]
    fn powers_give_what_the_laws_give_in_decibels() {
        let powers = Powers::new(Laws::measured());
        let mut dice = Dice(1);
        let mut reading = Reading::new();
        let mut worst = 0.0_f64;
        for _ in 0..400 {
            let (frame, controls) = case(&mut dice);
            frame.read::<false>(&powers, &controls, &mut reading);
            for k in 0..frame.count() {
                worst = worst.max((reading.miss[k] - miss_in_decibels(&frame, &controls, k)).abs());
            }
        }
        assert!(worst < 1e-10, "off by {worst:e} dB");
    }

    #[test]
    fn the_slopes_are_those_of_the_miss() {
        let powers = Powers::new(Laws::measured());
        let mut dice = Dice(7);
        let (mut at, mut up, mut down) = (Reading::new(), Reading::new(), Reading::new());
        let step = 1e-6;
        let (mut checked, mut kinks) = (0, 0);
        for _ in 0..400 {
            let (frame, controls) = case(&mut dice);
            frame.read::<true>(&powers, &controls, &mut at);
            for j in 0..CONTROLS {
                let (mut higher, mut lower) = (controls, controls);
                higher[j] += step;
                lower[j] -= step;
                frame.read::<false>(&powers, &higher, &mut up);
                frame.read::<false>(&powers, &lower, &mut down);
                for k in 0..frame.count() {
                    let before = (at.miss[k] - down.miss[k]) / step;
                    let after = (up.miss[k] - at.miss[k]) / step;
                    // The two one-sided slopes differ where the step crosses a point of the
                    // low-pass curve, the floor or an end of the Q law. There is no one slope.
                    let bent = (after - before).abs() > 0.02 * (1.0 + after.abs().max(before.abs()));
                    if bent {
                        kinks += 1;
                        continue;
                    }
                    checked += 1;
                    let want = 0.5 * (before + after);
                    let got = at.slopes[j][k];
                    assert!((got - want).abs() < 2e-4 * (1.0 + want.abs()), "control {j}, harmonic {k}: {got} against {want}");
                }
            }
        }
        assert!(checked > 100_000 && kinks < checked / 500, "{checked} checked, {kinks} bent");
    }

    #[test]
    fn the_low_pass_as_powers_follows_the_measured_curve() {
        let curve = LowPass::measured();
        let (mut power, mut slope) = ([0.0; ROOM], [0.0; ROOM]);
        for f0 in [55.0, 110.0, 237.0] {
            for f6 in [180.0, 640.0, 1000.0, 2999.0, 6000.0] {
                curve.read::<true>(f64::ln(f0), f64::log10(f6), ROOM, &mut power, &mut slope);
                for k in 0..ROOM {
                    let hz = NUMBER[k] * f0;
                    let want = laws::lp_db(hz, f6);
                    let got = power[k].ln() * POWER_DB;
                    assert!((got - want).abs() < 1e-10, "{hz} Hz under {f6}: {got} against {want}");
                }
            }
        }
    }
}
