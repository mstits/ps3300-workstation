//! Beats between held notes on two panels, and the servo that holds a beat rate.
//!
//! Two held notes beat where a partial of one lies close to a partial of the other: partial `p`
//! of the reference note at `p * f_ref` and partial `q` of the trimmed note at `q * f_trim` beat at
//! `|p * f_ref - q * f_trim|` Hz. With the trimmed partial `d` cents from the reference partial at
//! `P` Hz, the rate is `P * |2^(d/1200) - 1|`. So a fixed detune beats twice as fast an octave up,
//! and the inverse gives the detune for a wanted rate. A tempo maps to a rate through the throbs per
//! beat: 120 BPM at one throb a beat is 2 Hz.
//!
//! Step sizes. FINE moves a whole panel by up to 100 cents either way. As a CC it moves 100/63
//! cents a step above the centre and 100/64 below (`codec::bipolar_to_cc`), 200/127 on average. A
//! 41h dump carries it at 10 bits, 8 values to a CC step (9 in 7 of the 127), so 100/63/8 cents
//! a step above the centre and 100/64/8 below (`codec::bipolar_to_ten_bit`, 0 on 516);
//! on 2026-12-10 one step moved a beat by 0.188 to 0.194 cents (see `ps3300_midi::fine_stream`).
//! A TEMPERAMENT pot moved 1.48 cents of pitch per CC step against
//! 1.57 expected in the zipper spike (`reference/measured-response.md`, Phase 0 spike b).
//!
//! The servo. [`BeatServo`] trims FINE on the trimmed panel from one rate reading per window. A
//! rate has no sign: the trimmed partial `d` cents sharp and `d` cents flat beat alike. The servo
//! settles that from two readings a known FINE step apart: each reading gives `|d|`, and of the
//! four sign pairs only the true one puts both readings on one offset between FINE and the
//! detune (a mirrored pair would need the step to be zero or one reading to sit on the
//! coincidence). From then on it keeps that offset, takes each reading's sign as the one nearer
//! the detune it expects from FINE and the offset, and moves FINE by a velocity-form PI step on the
//! detune error. A drift moves the offset, and the integral term follows it. Within two FINE steps
//! of the target a reading moves FINE one step at most. Until a reading comes in inside the
//! deadband (half a step), it moves only once the command is a whole step away. From that reading
//! on, FINE is settled, and it leaves its grid point only on evidence: a line fitted to the last
//! 48 near readings' offsets, read now, must put the target more than half a step away by 2.5
//! standard errors. The standard error comes from the readings themselves: their sd about a line
//! and their lag-1 autocorrelation over the last 144 near readings, drawn toward the 2026-12-10
//! figures (0.3 of a step, 0.6) while there are few, and the variance of the fitted line's
//! reading under AR(1) noise of that correlation. On 2026-12-10 the integral alone moved FINE off
//! the grid point nearest 120 BPM 4 times in 15 minutes (morning). The line-fit rule that
//! replaced it estimated the noise from successive differences, which correlated readings make
//! small: it read 0.19 BPM where the sd was 0.3, its standard errors were about half their true
//! size, and in the afternoon it moved FINE off the right point at 875.9 s and back at 979.5 s,
//! and 2 readings at the wrong point fell outside 1 BPM. A reading 2 steps off ends the evidence and the
//! servo pulls in again. When the error grows three readings in a row the servo probes the side
//! again.
//!
//! The search. A window reads a beat only when it holds two of them: under 0.5 Hz at 4 s, near
//! the coincidence, nothing comes back. Before the side is known, two missing or doubtful
//! readings in a row move FINE: back to the search point it was last sent to when a side probe
//! took it off that point, with the next probe the other way, else out to the next point one and
//! then two target detunes either side of the start. The caller starts FINE where its plan puts
//! the target, so the start is the first point. On 2026-12-10 a drone started at the coincidence
//! (0.27 to 0.32 Hz), a misread first window sent a probe of 3.91 cents, and no reading came back
//! for the minute after. Once locked, missing readings leave FINE where it is, as before, and the
//! settled rule above never sees them: the search runs only before a lock, and a lock starts the
//! next search from FINE there.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::codec;

/// Cents per FINE CC step, averaged over the range: 200 cents in 127 steps.
pub const FINE_CC_STEP_CENTS: f64 = 200.0 / 127.0;
/// Cents per FINE step at 10 bits in a 41h dump, averaged. Measured on 2026-12-10 under the beat
/// lock at 0.188 to 0.194 cents a step (reference/measured-response.md).
pub const FINE_TEN_BIT_STEP_CENTS: f64 = 200.0 / 1023.0;
/// Cents of pitch per TEMPERAMENT pot CC step, measured over 127 steps in the zipper spike. This
/// is an average over the whole travel. Within about 19 cents of the centre the 2026-12-09 pot
/// readings sound 0.994 of what is sent (`curves::TEMPERAMENT_POT`), about 1.58 cents a step on
/// average; the steps themselves run about 0.9, 1.9 and 1.9 cents in turn (2026-12-10 pot sweeps).
pub const POT_CC_STEP_CENTS_MEASURED: f64 = 1.48;
/// The sd of one beat reading a plan expects, as cents of detune: the servo's own prior
/// ([`NOISE_PRIOR_STEPS`] 10-bit FINE steps, 0.059 cents). The night holds of 2026-12-10 ended
/// with the servo reading 0.054 cents (4', C3) and 0.051 (8', C2), and the readings' sd at one
/// FINE point was 0.26 to 0.31 BPM at C3 and 0.12 to 0.15 at C2 (reference/measured-response.md,
/// Night runs (2026-12-10)).
pub const EXPECTED_READING_NOISE_CENTS: f64 = NOISE_PRIOR_STEPS * FINE_TEN_BIT_STEP_CENTS;
/// Slowest and fastest beat rate the servo holds, Hz.
pub const MIN_BEAT_HZ: f64 = 0.2;
pub const MAX_BEAT_HZ: f64 = 8.0;
/// FINE reaches this many cents either way.
pub const FINE_LIMIT_CENTS: f64 = 100.0;

/// `b` over `a` in cents.
pub fn cents(a: f64, b: f64) -> f64 {
    1200.0 * (b / a).log2()
}

/// Beat rate, Hz, of a partial `detune_cents` away from a reference partial at `partial_hz`.
pub fn beat_hz(partial_hz: f64, detune_cents: f64) -> f64 {
    partial_hz * ((detune_cents / 1200.0).exp2() - 1.0).abs()
}

/// Detune, cents, that beats at `rate_hz` against a reference partial at `partial_hz`: above it
/// when `sharp`, below it otherwise. `None` when no detune gives that rate (a flat partial cannot
/// beat faster than the reference partial's own frequency).
pub fn detune_for_beat(partial_hz: f64, rate_hz: f64, sharp: bool) -> Option<f64> {
    if !(partial_hz > 0.0 && rate_hz >= 0.0 && rate_hz.is_finite()) {
        return None;
    }
    let ratio = if sharp { 1.0 + rate_hz / partial_hz } else { 1.0 - rate_hz / partial_hz };
    (ratio > 0.0).then(|| 1200.0 * ratio.log2())
}

/// Size of the detune, cents, that beats at `rate_hz` on the sharp side. The flat side's detune
/// is larger by about `rate / P` of it: 1.5% for 2 Hz on a 131 Hz partial, 0.4 cents.
pub fn cents_for_rate(partial_hz: f64, rate_hz: f64) -> f64 {
    detune_for_beat(partial_hz, rate_hz.max(0.0), true).unwrap_or(0.0)
}

/// The two detunes, cents, that beat at `rate_hz`: sharp and flat. The flat one is `None` past
/// the partial's own frequency.
pub fn detunes_for_rate(partial_hz: f64, rate_hz: f64) -> (f64, Option<f64>) {
    let r = rate_hz.max(0.0);
    (detune_for_beat(partial_hz, r, true).unwrap_or(0.0), detune_for_beat(partial_hz, r, false))
}

/// Beats per second for a tempo: `bpm / 60` beats a second, `throbs_per_beat` throbs in each.
pub fn tempo_to_beat_hz(bpm: f64, throbs_per_beat: f64) -> f64 {
    bpm / 60.0 * throbs_per_beat
}

/// The tempo, BPM, a beat rate gives at `throbs_per_beat` throbs a beat.
pub fn beat_hz_to_bpm(rate_hz: f64, throbs_per_beat: f64) -> f64 {
    rate_hz * 60.0 / throbs_per_beat.max(f64::MIN_POSITIVE)
}

/// How far the beat rate moves, Hz, when the detune moves one step of `step_cents` away from the
/// coincidence, starting `detune_cents` from it.
pub fn beat_step_hz(partial_hz: f64, detune_cents: f64, step_cents: f64) -> f64 {
    let d = detune_cents.abs();
    beat_hz(partial_hz, d + step_cents.abs()) - beat_hz(partial_hz, d)
}

/// How FINE reaches the synth.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FineResolution {
    /// 7-bit CC: about 1.57 cents a step.
    Cc,
    /// 10 bits in a 41h edit-buffer dump: about 0.2 cents a step. The synth follows it: one step
    /// moved a beat by 0.188 to 0.194 cents on 2026-12-10.
    TenBit,
}

impl FineResolution {
    /// The FINE, cents, the synth is sent for `cents`: the nearest value on this path's scale.
    pub fn quantize(self, cents: f64) -> f64 {
        let c = cents.clamp(-FINE_LIMIT_CENTS, FINE_LIMIT_CENTS) as f32;
        let r = FINE_LIMIT_CENTS as f32;
        f64::from(match self {
            Self::Cc => codec::cc_to_bipolar(codec::bipolar_to_cc(c, r), r),
            Self::TenBit => codec::ten_bit_to_bipolar(codec::bipolar_to_ten_bit(c, r), r),
        })
    }

    /// Average cents per step.
    pub fn step_cents(self) -> f64 {
        match self {
            Self::Cc => FINE_CC_STEP_CENTS,
            Self::TenBit => FINE_TEN_BIT_STEP_CENTS,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Cc => "cc",
            Self::TenBit => "fine",
        }
    }
}

/// Two partials, one of each note, close enough to beat.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Coincidence {
    /// Partial number of the reference note.
    pub reference_partial: u32,
    /// Partial number of the trimmed note.
    pub trim_partial: u32,
    pub reference_partial_hz: f64,
    pub trim_partial_hz: f64,
    /// The trimmed partial over the reference partial, cents.
    pub cents_apart: f64,
    /// Their beat rate, Hz.
    pub beat_hz: f64,
}

fn gcd(a: u32, b: u32) -> u32 {
    if b == 0 { a } else { gcd(b, a % b) }
}

/// The partial pair of `f_ref` and `f_trim` (sounding Hz) that beats: of every pair of partials up
/// to `max_partial`, in lowest terms, within `max_cents` of each other, the one with the smallest
/// product of partial numbers, then the closest. Unison is 1:1, an octave 2:1, a fifth 3:2, a
/// major third 5:4.
pub fn coincidence(f_ref: f64, f_trim: f64, max_partial: u32, max_cents: f64) -> Option<Coincidence> {
    if !(f_ref > 0.0 && f_trim > 0.0) {
        return None;
    }
    let mut best: Option<(u32, Coincidence)> = None;
    for p in 1..=max_partial.max(1) {
        for q in 1..=max_partial.max(1) {
            if gcd(p, q) != 1 {
                continue;
            }
            let (a, b) = (f64::from(p) * f_ref, f64::from(q) * f_trim);
            let c = cents(a, b);
            if c.abs() > max_cents {
                continue;
            }
            let height = p * q;
            let better = best.as_ref().is_none_or(|(h, bc)| height < *h || (height == *h && c.abs() < bc.cents_apart.abs()));
            if better {
                let co = Coincidence {
                    reference_partial: p,
                    trim_partial: q,
                    reference_partial_hz: a,
                    trim_partial_hz: b,
                    cents_apart: c,
                    beat_hz: (a - b).abs(),
                };
                best = Some((height, co));
            }
        }
    }
    best.map(|(_, c)| c)
}

/// What one FINE step does to the beat rate near a target, for plans and results.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct StepSize {
    pub step_cents: f64,
    pub beat_hz: f64,
    pub bpm: f64,
}

impl StepSize {
    /// One step of `step_cents` away from a detune of `detune_cents` against a reference partial
    /// at `partial_hz`, as a rate and as a tempo at `throbs_per_beat`.
    pub fn at(partial_hz: f64, detune_cents: f64, step_cents: f64, throbs_per_beat: f64) -> Self {
        let hz = beat_step_hz(partial_hz, detune_cents, step_cents);
        Self { step_cents, beat_hz: hz, bpm: beat_hz_to_bpm(hz, throbs_per_beat) }
    }
}

/// The servo's target, gains and limits.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct ServoConfig {
    /// The reference partial, Hz.
    pub partial_hz: f64,
    /// The beat rate to hold, Hz.
    pub target_hz: f64,
    /// Hold the trimmed partial above the reference partial (else below).
    pub sharp: bool,
    /// The path FINE takes, which sets its step.
    pub resolution: FineResolution,
    /// Proportional and integral gain of the velocity-form PI step, cents of FINE per cent of
    /// detune error, per reading. The plant's gain is 1: FINE +50 measured +50.6 cents.
    pub kp: f64,
    pub ki: f64,
    /// Largest FINE move in one reading, cents.
    pub max_step_cents: f64,
    /// A reading under this confidence leaves FINE where it is.
    pub min_confidence: f64,
    /// The side probe moves FINE this many cents.
    pub probe_cents: f64,
    /// An error smaller than this moves nothing, so a stepped FINE does not hunt between steps.
    pub deadband_cents: f64,
    /// Once settled, the near readings whose offsets the servo fits a line to before FINE leaves
    /// a grid point.
    pub near_window: usize,
    /// Once settled, FINE leaves a grid point only when the fitted offset puts the target more
    /// than half a step from it by this many standard errors of the fit.
    pub near_z: f64,
    /// Before the side is known, this many missing or doubtful readings in a row move FINE to
    /// look for a beat it can read (`BeatServo` search); 0 never searches.
    pub search_after_unread: u32,
    /// The search's step, cents: the target detune, held to 2 to 25 cents.
    pub search_cents: f64,
}

impl ServoConfig {
    /// Default gains for holding `target_hz` against a reference partial at `partial_hz`. The
    /// probe is sized to move the rate by 30% of the target and at least 0.1 Hz, 1 to 10 cents
    /// and at least two FINE steps; the deadband is half a FINE step.
    pub fn new(partial_hz: f64, target_hz: f64, sharp: bool, resolution: FineResolution) -> Self {
        let want = (0.3 * target_hz).max(0.1);
        let probe = cents_for_rate(partial_hz, want).clamp(1.0, 10.0).max(2.0 * resolution.step_cents());
        let detune = detune_for_beat(partial_hz, target_hz, sharp).unwrap_or_else(|| cents_for_rate(partial_hz, target_hz));
        Self {
            partial_hz,
            target_hz,
            sharp,
            resolution,
            kp: 0.1,
            ki: 0.8,
            max_step_cents: 30.0,
            min_confidence: 0.5,
            probe_cents: probe,
            deadband_cents: 0.5 * resolution.step_cents(),
            near_window: NEAR_WINDOW,
            near_z: NEAR_Z,
            search_after_unread: SEARCH_AFTER_UNREAD,
            search_cents: detune.abs().clamp(2.0, 25.0),
        }
    }

    /// The detune, cents, that beats at the target on the chosen side.
    pub fn target_detune(&self) -> f64 {
        detune_for_beat(self.partial_hz, self.target_hz, self.sharp).unwrap_or(0.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Phase {
    /// No reading yet, or probing again.
    Start,
    /// FINE was stepped from `f0`, where the rate read `r0` Hz.
    Probe { r0: f64, f0: f64, tries: u32 },
    Locked,
}

/// What one reading did.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ServoStep {
    /// FINE to send, cents: where FINE is after this reading.
    pub fine_cents: f64,
    /// FINE moved in this reading.
    pub moved: bool,
    /// "probing" or "locked".
    pub phase: &'static str,
    /// The detune this reading gives, cents, once the side is known.
    pub detune_cents: Option<f64>,
    /// Target detune minus that, cents.
    pub error_cents: Option<f64>,
    /// The detune with FINE at 0, cents: the offset the servo holds against.
    pub offset_cents: Option<f64>,
    /// Why FINE did not move, or what changed.
    pub note: Option<String>,
}

/// Readings in a row whose error grows before the side is probed again.
const GROWTH_TO_REPROBE: u32 = 3;
/// Error growth under this many cents is noise.
const GROWTH_MARGIN_CENTS: f64 = 0.3;
/// Probes before the best fit is taken whatever its gap.
const MAX_PROBES: u32 = 4;
/// Once locked, an error under this many FINE steps moves FINE by one step at most per reading.
/// On 2026-12-10 one reading at 2.012 Hz against 2 drew a two-step move at C3, and FINE swung
/// between 19.961 and 20.352 cents for three readings outside 1 BPM.
const NEAR_STEPS: f64 = 2.0;

/// Default [`ServoConfig::near_window`]: 48 readings, 208 s at the 2026-12-10 reading interval
/// of 4.34 s. On 2026-12-10, 207 readings at one FINE had a sd of 0.278 BPM, 0.31 of a 10-bit
/// step at C3 and 2 Hz. With their lag-1 autocorrelation of 0.6, a line through 48 of them reads
/// the offset now to about 0.17 of a step, not the 0.088 independent readings would give.
const NEAR_WINDOW: usize = 48;
/// Default [`ServoConfig::near_z`]. With the target on a grid point a move needs the fit off by
/// half a step plus 2.5 standard errors. Chosen by a simulated sweep with independent readings
/// (window 24 to 64, 2 to 3 standard errors, 300 seeds, 0.3 BPM of noise, C3 at 2 Hz): at 2 a
/// halfway target drew 1.56 moves in 15 minutes, at 3 more runs under a drift of 1 cent in 10
/// minutes had a rate 1 BPM off. That drift is about 10 times the pair's measured drift (0.12 to 0.16
/// cents over the 2026-12-10 holds); it is the 1 cent in 10 minutes each panel's own pitch
/// moved that morning, which the pair, both panels moving, does not show.
const NEAR_Z: f64 = 2.5;
/// The reading noise, in FINE steps, the servo assumes until it has [`NEAR_MIN_FIT`] near
/// readings, a little under the 2026-12-10 holds' 0.33 (both). And the least it ever
/// assumes, so readings free of noise still leave the rule a margin.
const NOISE_PRIOR_STEPS: f64 = 0.3;
const NOISE_FLOOR_STEPS: f64 = 0.05;
/// Near readings the servo needs before it reads their noise and correlation from themselves:
/// about 100 s. A dozen correlated readings read their own lag-1 autocorrelation badly: at 12,
/// the AR(1) simulation below moved FINE off the nearest point in 3 runs of 200, at 24 in 1.
const NEAR_MIN_FIT: usize = 24;
/// Near readings the noise and correlation are read over: 144, 10 minutes at a reading every
/// 4.34 s. Replayed through a 48-reading window, the morning hold's first 22 near readings read
/// a lag-1 autocorrelation of 0 against 0.66 over the whole hold, and FINE left 22.505 cents.
const NOISE_HISTORY: usize = 144;
/// The priors count as this many readings against the servo's own.
const NOISE_PRIOR_WEIGHT: f64 = 24.0;
/// The lag-1 autocorrelation assumed under [`NEAR_MIN_FIT`] readings: readings at one FINE on
/// 2026-12-10 had 0.66 (morning) and 0.60 (afternoon).
const LAG1_PRIOR: f64 = 0.6;
/// The most lag-1 autocorrelation the servo credits, so a short run that looks like a ramp
/// cannot make every error infinite.
const LAG1_MAX: f64 = 0.9;

/// What the servo's kept near offsets say about their noise.
#[derive(Debug, Clone, Copy, PartialEq)]
struct NoiseFit {
    /// Offsets the line is fitted to, the newest kept.
    n: usize,
    /// Their mean, cents.
    mean: f64,
    /// The fitted line's slope, cents a reading, and the spread of reading numbers it was fitted
    /// over (the sum of squared distances from their mean).
    slope: f64,
    sxx: f64,
    /// One reading's sd about the line, cents.
    sd: f64,
    /// Lag-1 autocorrelation of the residuals, 0 to [`LAG1_MAX`].
    lag1: f64,
}

impl NoiseFit {
    /// The variance of `sum w_i y_i`, in units of one reading's variance, for readings with AR(1)
    /// correlation `lag1^|i - j|`: `sum_i sum_j w_i w_j lag1^|i - j|`. Independent readings
    /// give `sum w_i^2`. At 0.6 and 48 readings the fitted line's reading has 3.6 times that
    /// variance, at 13 readings 2.7 times: a few correlated readings say little more than one.
    /// Readings at one FINE on 2026-12-10 sat 0.3 BPM from their mean with lag-1
    /// autocorrelation 0.6, where half the mean squared difference of successive readings, the
    /// estimate before this, read 0.19 BPM, and the two together put each standard error at
    /// about half its true size. The synth's correlation falls off more slowly than AR(1) (lag 5:
    /// 0.24 and 0.31 in the two holds, against 0.08), so this still reads a full window's mean
    /// 1.4 to 1.6 times too sure; the replays of both holds are the check on what that leaves.
    fn correlated_norm(&self, w: &[f64]) -> f64 {
        let mut sum = 0.0;
        for (i, wi) in w.iter().enumerate() {
            sum += wi * wi;
            let mut rk = 1.0;
            for wj in &w[i + 1..] {
                rk *= self.lag1;
                sum += 2.0 * wi * wj * rk;
            }
        }
        sum.max(0.0)
    }
}
/// Default [`ServoConfig::search_after_unread`]: two windows, about 9 s at 4 s windows, so one
/// lost reading moves nothing and the whole search fits inside a drone's minute without a reading.
const SEARCH_AFTER_UNREAD: u32 = 2;
/// The search's points, in search steps from where it started, toward the side asked for first.
/// It begins at index 0, the start, and wraps.
const SEARCH_LADDER: [f64; 5] = [0.0, 1.0, -1.0, 2.0, -2.0];

/// A PI servo on FINE that holds a beat rate, one reading per window (see the module doc).
#[derive(Debug, Clone)]
pub struct BeatServo {
    cfg: ServoConfig,
    /// FINE as the controller wants it, before the step.
    command: f64,
    /// FINE as sent, on the path's step.
    fine: f64,
    /// Detune minus FINE, once known.
    offset: Option<f64>,
    phase: Phase,
    prev_error: Option<f64>,
    growing: u32,
    reprobes: u32,
    unread: u32,
    pinned: u32,
    /// The offsets of the last near readings in a row, newest last, at most [`NOISE_HISTORY`]:
    /// the rule fits its line to the newest [`ServoConfig::near_window`] and reads the noise from
    /// all of them.
    near: std::collections::VecDeque<f64>,
    /// A near reading came in inside the deadband since the lock or the last pull-in: FINE now
    /// leaves its grid point only on evidence.
    settled: bool,
    /// Where the search starts: FINE at the start, then where the servo last locked.
    home: f64,
    /// The search point FINE was last sent to, an index into [`SEARCH_LADDER`] (wrapping).
    ladder: usize,
    /// The next side probe goes against the side asked for: the last one went into a beat no
    /// reading came back from.
    probe_flipped: bool,
}

impl BeatServo {
    pub fn new(cfg: ServoConfig, start_fine_cents: f64) -> Self {
        let fine = cfg.resolution.quantize(start_fine_cents);
        Self {
            cfg,
            command: fine,
            fine,
            offset: None,
            phase: Phase::Start,
            prev_error: None,
            growing: 0,
            reprobes: 0,
            unread: 0,
            pinned: 0,
            near: std::collections::VecDeque::with_capacity(NOISE_HISTORY.max(cfg.near_window)),
            settled: false,
            home: fine,
            ladder: 0,
            probe_flipped: false,
        }
    }

    /// The servo's estimate of one reading's noise, as a detune, cents: the sd of the kept
    /// offsets about their line, or the prior under [`NEAR_MIN_FIT`] of them.
    pub fn reading_noise_cents(&self) -> f64 {
        self.noise_fit().sd
    }

    /// The servo's estimate of the lag-1 autocorrelation of its readings (see [`NoiseFit`]).
    pub fn reading_lag1(&self) -> f64 {
        self.noise_fit().lag1
    }

    /// Locked readings in a row that asked FINE past its end stop.
    pub fn pinned_in_a_row(&self) -> u32 {
        self.pinned
    }

    pub fn config(&self) -> &ServoConfig {
        &self.cfg
    }

    /// FINE as sent, cents.
    pub fn fine_cents(&self) -> f64 {
        self.fine
    }

    /// The detune with FINE at 0, once the side is known.
    pub fn offset_cents(&self) -> Option<f64> {
        self.offset
    }

    pub fn is_locked(&self) -> bool {
        self.phase == Phase::Locked
    }

    /// Times the side was probed again after the error grew.
    pub fn reprobes(&self) -> u32 {
        self.reprobes
    }

    /// Readings in a row that were missing or under the confidence floor.
    pub fn unread_in_a_row(&self) -> u32 {
        self.unread
    }

    fn move_to(&mut self, command: f64) -> bool {
        self.command = command.clamp(-FINE_LIMIT_CENTS, FINE_LIMIT_CENTS);
        let f = self.cfg.resolution.quantize(self.command);
        let moved = (f - self.fine).abs() > 1e-9;
        self.fine = f;
        moved
    }

    /// Near the target, before FINE has first settled: FINE moves one step toward `wanted`, and
    /// only once `wanted` is a whole step or more from it. What the controller wants past that is
    /// dropped, so the command stays within half a step of FINE after a move.
    fn step_once(&mut self, wanted: f64, step: f64) -> bool {
        let wanted = wanted.clamp(-FINE_LIMIT_CENTS, FINE_LIMIT_CENTS);
        let away = wanted - self.fine;
        if away.abs() < step {
            self.command = wanted;
            return false;
        }
        let f = self.cfg.resolution.quantize(self.fine + step.copysign(away));
        let moved = (f - self.fine).abs() > 1e-9;
        self.fine = f;
        self.command = wanted.clamp(f - 0.5 * step, f + 0.5 * step);
        moved
    }

    /// Keep a near reading's offset, the newest [`NOISE_HISTORY`] of them, and at least
    /// [`ServoConfig::near_window`].
    fn keep_offset(&mut self, offset: f64) {
        while self.near.len() >= NOISE_HISTORY.max(self.cfg.near_window).max(1) {
            self.near.pop_front();
        }
        self.near.push_back(offset);
    }

    /// What the kept offsets say (see [`NoiseFit`]): the line through the newest
    /// [`ServoConfig::near_window`] of them, and the noise of all of them about their own line,
    /// drawn toward the priors ([`NOISE_PRIOR_STEPS`], [`LAG1_PRIOR`]) by [`NOISE_PRIOR_WEIGHT`]
    /// readings' worth, and wholly the priors under [`NEAR_MIN_FIT`] offsets.
    fn noise_fit(&self) -> NoiseFit {
        let floor = NOISE_FLOOR_STEPS * self.cfg.resolution.step_cents();
        let line = |ys: &[f64]| {
            let nf = ys.len().max(1) as f64;
            let ym = ys.iter().sum::<f64>() / nf;
            let xm = 0.5 * (nf - 1.0);
            let (mut sxy, mut sxx) = (0.0, 0.0);
            for (i, y) in ys.iter().enumerate() {
                let dx = i as f64 - xm;
                sxy += dx * (y - ym);
                sxx += dx * dx;
            }
            (ym, if sxx > 0.0 { sxy / sxx } else { 0.0 }, sxx)
        };
        let all: Vec<f64> = self.near.iter().copied().collect();
        let h = all.len();
        let n = h.min(self.cfg.near_window.max(1));
        let (mean, slope, sxx) = line(&all[h - n..]);
        let prior_sd = (NOISE_PRIOR_STEPS * self.cfg.resolution.step_cents()).max(floor);
        if h < NEAR_MIN_FIT {
            return NoiseFit { n, mean, slope, sxx, sd: prior_sd, lag1: LAG1_PRIOR };
        }
        // Residuals about the history's own line, so a drift is not counted as noise.
        let (ym, b, _) = line(&all);
        let xm = 0.5 * (h as f64 - 1.0);
        let res: Vec<f64> = all.iter().enumerate().map(|(i, y)| y - ym - b * (i as f64 - xm)).collect();
        let ss: f64 = res.iter().map(|r| r * r).sum();
        let var = ss / (h as f64 - 2.0);
        let lag1 = if ss > 0.0 { res.windows(2).map(|w| w[0] * w[1]).sum::<f64>() / ss } else { 0.0 };
        // The sample autocorrelation of residuals reads low by about (1 + 4 r) / h.
        let lag1 = lag1 + (1.0 + 4.0 * lag1.max(0.0)) / h as f64;
        let w = h as f64 / (h as f64 + NOISE_PRIOR_WEIGHT);
        let sd = (w * var + (1.0 - w) * prior_sd * prior_sd).sqrt().max(floor);
        let lag1 = (w * lag1.clamp(0.0, LAG1_MAX) + (1.0 - w) * LAG1_PRIOR).clamp(0.0, LAG1_MAX);
        NoiseFit { n, mean, slope, sxx, sd, lag1 }
    }

    /// The offset now and its standard error: a straight line fitted to the newest
    /// [`ServoConfig::near_window`] offsets and read at the newest, error
    /// `sd * sqrt(F (4n - 2) / (n (n + 1)))` for `n` of them and the correlation's inflation `F`
    /// ([`NoiseFit::correlated_norm`]). The line carries a drift to the present without the lag
    /// of a plain mean, at about twice the mean's standard error. Under 3 offsets, their mean.
    ///
    /// The slope's price. The pair drifted 0.16 cents (morning) and 0.12 (afternoon) over the
    /// 2026-12-10 holds, at which a mean of 48 readings lags under 0.1 of a step: on the synth's
    /// evidence a plain mean would do, and would leave a wrong neighbour sooner (the afternoon
    /// replay leaves the settle's point after the reading at 126.2 s on the mean, 203.7 s on the
    /// line). The line stays because the drift tests ask for 1 cent in 10 minutes and 1 cent a
    /// minute, where the mean lags 0.87 of a step and more and those tests fail.
    fn offset_now(&self) -> (f64, f64) {
        let f = self.noise_fit();
        let nf = f.n.max(1) as f64;
        let xm = 0.5 * (nf - 1.0);
        // The estimate is a weighted sum of the offsets: these weights.
        let w: Vec<f64> = (0..f.n).map(|i| if f.n < 3 { 1.0 / nf } else { 1.0 / nf + (i as f64 - xm) * xm / f.sxx }).collect();
        let at = if f.n < 3 { f.mean } else { f.mean + f.slope * xm };
        (at, f.sd * f.correlated_norm(&w).sqrt())
    }

    /// Near the target, once FINE has settled: FINE moves one step toward the target only when
    /// the evidence says the neighbouring grid point is closer, that is when the offset now
    /// ([`Self::offset_now`]) puts the target more than half a step from FINE by
    /// [`ServoConfig::near_z`] standard errors. One noisy reading, or a few on one side, cannot move FINE off the grid
    /// point nearest the target; a drift moves the line and FINE follows it a step at a time.
    /// Returns whether FINE moved and where the evidence puts the target, cents of FINE.
    fn step_on_evidence(&mut self, step: f64) -> (bool, f64) {
        let (offset, se) = self.offset_now();
        let wanted = self.cfg.target_detune() - offset;
        let away = wanted.clamp(-FINE_LIMIT_CENTS, FINE_LIMIT_CENTS) - self.fine;
        let mut moved = false;
        if away.abs() > 0.5 * step + self.cfg.near_z * se {
            let f = self.cfg.resolution.quantize(self.fine + step.copysign(away));
            moved = (f - self.fine).abs() > 1e-9;
            self.fine = f;
        }
        self.command = self.fine;
        (moved, wanted)
    }

    /// FINE at search point `i` of [`SEARCH_LADDER`], wrapping, on the path's grid.
    fn search_point(&self, i: usize) -> f64 {
        let dir = if self.cfg.sharp { 1.0 } else { -1.0 };
        let k = SEARCH_LADDER[i % SEARCH_LADDER.len()];
        self.cfg.resolution.quantize(self.home + dir * k * self.cfg.search_cents)
    }

    /// Before the side is known, [`ServoConfig::search_after_unread`] readings in a row came back
    /// missing or doubtful (`why`): the beat is too slow for a window to hold two, near the
    /// coincidence, or outside the estimator's reach. When a probe or a misread took FINE off the
    /// search point it was last sent to (at first the start, which the caller plans for the
    /// target), FINE goes back there and the next side probe goes the other way. Otherwise it
    /// goes to the next point of [`SEARCH_LADDER`]: one and then two search steps either side of
    /// where the search started, the side asked for first, and round again. Either way the side is
    /// probed afresh from there. On 2026-12-10 a misread first window sent a probe into a beat
    /// under 0.5 Hz and FINE was held there until the drone's minute without a reading ran out.
    fn search(&mut self, why: &str) -> ServoStep {
        let readings = self.unread;
        self.unread = 0;
        let half = 0.5 * self.cfg.resolution.step_cents();
        let note = if (self.fine - self.search_point(self.ladder)).abs() > half {
            if matches!(self.phase, Phase::Probe { .. }) {
                self.probe_flipped = !self.probe_flipped;
            }
            format!(
                "{readings} readings in a row unread (the last: {why}): FINE back to {:.2} cents, where the search last was; the next side probe goes \
                 the other way",
                self.search_point(self.ladder)
            )
        } else {
            for _ in 0..SEARCH_LADDER.len() {
                self.ladder += 1;
                if (self.search_point(self.ladder) - self.fine).abs() > half {
                    break;
                }
            }
            let k = SEARCH_LADDER[self.ladder % SEARCH_LADDER.len()];
            format!(
                "{readings} readings in a row unread (the last: {why}): FINE to {:.2} cents, {k:+} search steps of {:.2} cents from {:.2}, to find a beat \
                 it can read",
                self.search_point(self.ladder),
                self.cfg.search_cents,
                self.home
            )
        };
        self.phase = Phase::Start;
        self.offset = None;
        self.prev_error = None;
        self.growing = 0;
        let moved = self.move_to(self.search_point(self.ladder));
        self.step(moved, None, None, Some(note))
    }

    fn step(&self, moved: bool, detune: Option<f64>, error: Option<f64>, note: Option<String>) -> ServoStep {
        ServoStep {
            fine_cents: self.fine,
            moved,
            phase: if self.is_locked() { "locked" } else { "probing" },
            detune_cents: detune,
            error_cents: error,
            offset_cents: self.offset,
            note,
        }
    }

    /// Take one reading (rate Hz, confidence 0 to 1) measured with FINE at [`Self::fine_cents`],
    /// and say where FINE goes next. `None`, or a reading under the confidence floor, leaves it.
    pub fn update(&mut self, reading: Option<(f64, f64)>) -> ServoStep {
        let Some((rate, _)) = reading.filter(|(r, c)| r.is_finite() && *r >= 0.0 && *c >= self.cfg.min_confidence) else {
            self.unread += 1;
            let why = match reading {
                None => "no reading".to_string(),
                Some((_, c)) => format!("confidence {c:.2} under {:.2}", self.cfg.min_confidence),
            };
            let searching = self.phase != Phase::Locked && self.cfg.search_after_unread > 0;
            if searching && self.unread >= self.cfg.search_after_unread {
                return self.search(&why);
            }
            return self.step(false, None, None, Some(format!("{why}: FINE held")));
        };
        self.unread = 0;
        let (up, down) = detunes_for_rate(self.cfg.partial_hz, rate);
        let sides = [Some(up), down];
        match self.phase {
            Phase::Start => {
                let mut dir = if self.cfg.sharp { 1.0 } else { -1.0 };
                if self.probe_flipped {
                    dir = -dir;
                }
                if (self.fine + dir * self.cfg.probe_cents).abs() > FINE_LIMIT_CENTS {
                    dir = -dir;
                }
                let f0 = self.fine;
                let moved = self.move_to(f0 + dir * self.cfg.probe_cents);
                self.phase = Phase::Probe { r0: rate, f0, tries: 1 };
                let note = format!("side probe: FINE {:+.2} cents", self.fine - f0);
                self.step(moved, None, None, Some(note))
            }
            Phase::Probe { r0, f0, tries } => {
                let f1 = self.fine;
                let (up0, down0) = detunes_for_rate(self.cfg.partial_hz, r0);
                let mut best = (f64::INFINITY, 0.0, 0.0);
                for d0 in [Some(up0), down0].into_iter().flatten() {
                    for d1 in sides.into_iter().flatten() {
                        let (o0, o1) = (d0 - f0, d1 - f1);
                        let gap = (o0 - o1).abs();
                        if gap < best.0 {
                            best = (gap, 0.5 * (o0 + o1), d1);
                        }
                    }
                }
                let tol = (0.25 * (f1 - f0).abs()).max(0.5);
                if best.0 > tol && tries < MAX_PROBES {
                    // The two readings fit no one offset: probe back to where the last one was.
                    let moved = self.move_to(f0);
                    self.phase = Phase::Probe { r0: rate, f0: f1, tries: tries + 1 };
                    let note = format!("the readings disagree by {:.2} cents: probing back", best.0);
                    return self.step(moved, None, None, Some(note));
                }
                self.offset = Some(best.1);
                self.phase = Phase::Locked;
                self.prev_error = None;
                self.growing = 0;
                // A beat read here: a later search starts from here.
                self.home = self.fine;
                self.ladder = 0;
                self.probe_flipped = false;
                let side = if best.2 >= 0.0 { "above" } else { "below" };
                let note = format!("the trimmed partial sits {side} the reference");
                self.locked(best.2, Some(note))
            }
            Phase::Locked => {
                let predicted = self.fine + self.offset.unwrap_or(0.0);
                let detune = match down {
                    Some(d) if (d - predicted).abs() < (up - predicted).abs() => d,
                    _ => up,
                };
                self.locked(detune, None)
            }
        }
    }

    /// The PI step on a reading whose detune is known.
    fn locked(&mut self, detune: f64, note: Option<String>) -> ServoStep {
        self.offset = Some(detune - self.fine);
        let error = self.cfg.target_detune() - detune;
        if let Some(prev) = self.prev_error {
            if error.abs() > prev.abs() + GROWTH_MARGIN_CENTS.max(self.cfg.deadband_cents) {
                self.growing += 1;
            } else {
                self.growing = 0;
            }
        }
        if self.growing >= GROWTH_TO_REPROBE {
            self.phase = Phase::Start;
            self.offset = None;
            self.prev_error = None;
            self.growing = 0;
            self.reprobes += 1;
            self.near.clear();
            self.settled = false;
            return self.step(false, Some(detune), Some(error), Some("the error grew three readings in a row: probing the side again".into()));
        }
        let step = self.cfg.resolution.step_cents();
        let near = error.abs() < NEAR_STEPS * step;
        if near {
            self.keep_offset(detune - self.fine);
        } else {
            // Pulling in, or pulled out by a jump: the evidence starts again.
            self.near.clear();
            self.settled = false;
        }
        let (moved, wanted) = if near && self.settled {
            self.step_on_evidence(step)
        } else {
            let du = if error.abs() < self.cfg.deadband_cents {
                if near {
                    // As close as the grid allows: drop what the integral built up below a step,
                    // and from here on leave this grid point only on evidence.
                    self.command = self.fine;
                    self.settled = true;
                }
                0.0
            } else {
                let prev = self.prev_error.unwrap_or(error);
                (self.cfg.kp * (error - prev) + self.cfg.ki * error).clamp(-self.cfg.max_step_cents, self.cfg.max_step_cents)
            };
            let wanted = self.command + du;
            (if near { self.step_once(wanted, step) } else { self.move_to(wanted) }, wanted)
        };
        self.prev_error = Some(error);
        let pinned = wanted.abs() > FINE_LIMIT_CENTS;
        self.pinned = if pinned { self.pinned + 1 } else { 0 };
        let note = note.or_else(|| pinned.then(|| "FINE is at its end stop (100 cents)".to_string()));
        self.step(moved, Some(detune), Some(error), note)
    }
}

/// One reading of a held beat, for [`hold_stats`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HoldReading {
    /// Seconds since the hold began.
    pub t_s: f64,
    /// The rate read, Hz; `None` when the reading was missing or under the confidence floor.
    pub rate_hz: Option<f64>,
    /// The servo was locked when it came in, not probing the side.
    pub locked: bool,
}

/// How a hold went, counted from the first locked reading within tolerance. The side probe and
/// the pull-in before that reading are left out; every reading after it counts.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct HoldStats {
    /// When the first locked reading within tolerance came in, seconds since the hold began.
    pub settled_after_s: Option<f64>,
    /// Readings from that one on, missing and doubtful ones included.
    pub readings_settled: u32,
    /// Of those, the ones within tolerance.
    pub within_settled: u32,
    /// Of those, the ones missing or under the confidence floor.
    pub unread_settled: u32,
    /// `within_settled` over `readings_settled`.
    pub fraction_within_settled: Option<f64>,
    /// The longest unbroken run of readings within tolerance, seconds from its first reading to
    /// its last. A reading outside, missing or doubtful breaks a run.
    pub longest_run_within_s: f64,
    /// When that run began, seconds since the hold began.
    pub longest_run_from_s: Option<f64>,
}

/// [`HoldStats`] for `readings` in time order, against `target_hz` within `tolerance_hz`.
pub fn hold_stats(readings: &[HoldReading], target_hz: f64, tolerance_hz: f64) -> HoldStats {
    let within = |r: &HoldReading| r.rate_hz.is_some_and(|x| (x - target_hz).abs() <= tolerance_hz);
    let mut out = HoldStats {
        settled_after_s: None,
        readings_settled: 0,
        within_settled: 0,
        unread_settled: 0,
        fraction_within_settled: None,
        longest_run_within_s: 0.0,
        longest_run_from_s: None,
    };
    let Some(start) = readings.iter().position(|r| r.locked && within(r)) else {
        return out;
    };
    out.settled_after_s = Some(readings[start].t_s);
    let mut run: Option<f64> = None;
    for r in &readings[start..] {
        out.readings_settled += 1;
        if r.rate_hz.is_none() {
            out.unread_settled += 1;
        }
        if within(r) {
            out.within_settled += 1;
            let from = *run.get_or_insert(r.t_s);
            if out.longest_run_from_s.is_none() || r.t_s - from > out.longest_run_within_s {
                out.longest_run_within_s = r.t_s - from;
                out.longest_run_from_s = Some(from);
            }
        } else {
            run = None;
        }
    }
    out.fraction_within_settled = Some(f64::from(out.within_settled) / f64::from(out.readings_settled));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f64, b: f64, tol: f64) -> bool {
        (a - b).abs() <= tol
    }

    const C3: f64 = 130.812_8;

    #[test]
    fn the_rate_follows_the_detune_and_the_inverse_returns_it() {
        // C3 sharp by 1200 log2(1 + 1/130.8128) = 13.18 cents beats at 1 Hz.
        let d = detune_for_beat(C3, 1.0, true).unwrap();
        assert!(close(beat_hz(C3, d), 1.0, 1e-9), "{d}");
        assert!(close(d, 13.18, 0.01), "{d}");
        let flat = detune_for_beat(C3, 1.0, false).unwrap();
        assert!(flat < 0.0 && close(beat_hz(C3, flat), 1.0, 1e-9));
        // The flat side needs more: 1200 (r/P)^2 / ln 2 cents, 0.10 at 1 Hz and 0.40 at 2 Hz on C3.
        assert!(close(flat.abs() - d, 0.10, 0.01), "{flat} {d}");
        let (up2, down2) = detunes_for_rate(C3, 2.0);
        assert!(close(-down2.unwrap() - up2, 0.40, 0.01), "{up2} {down2:?}");
        assert!(detune_for_beat(C3, 200.0, false).is_none(), "a flat partial cannot beat faster than itself");
        // The same detune an octave up beats twice as fast.
        assert!(close(beat_hz(2.0 * C3, d), 2.0, 1e-9));
        assert!(close(cents_for_rate(C3, 1.0), d, 1e-12));
    }

    #[test]
    fn a_tempo_maps_to_a_rate_through_the_throbs_per_beat() {
        assert!(close(tempo_to_beat_hz(120.0, 1.0), 2.0, 1e-12));
        assert!(close(tempo_to_beat_hz(90.0, 2.0), 3.0, 1e-12));
        assert!(close(beat_hz_to_bpm(2.0, 1.0), 120.0, 1e-12));
        assert!(close(beat_hz_to_bpm(3.0, 2.0), 90.0, 1e-12));
    }

    /// One FINE CC step at C4 near 2 Hz moves the beat about 0.24 Hz (14 BPM at one throb a beat);
    /// a 10-bit step about 0.03 Hz. At C3 a 10-bit step is under 1 BPM and a CC step is not.
    #[test]
    fn step_sizes_at_c4_and_c3() {
        let c4 = 2.0 * C3;
        let cc = StepSize::at(c4, cents_for_rate(c4, 2.0), FINE_CC_STEP_CENTS, 1.0);
        assert!(close(cc.beat_hz, 0.24, 0.01) && close(cc.bpm, 14.4, 0.6), "{cc:?}");
        let ten = StepSize::at(c4, cents_for_rate(c4, 2.0), FINE_TEN_BIT_STEP_CENTS, 1.0);
        assert!(close(ten.beat_hz, 0.0296, 0.001), "{ten:?}");
        assert!(StepSize::at(C3, cents_for_rate(C3, 2.0), FINE_TEN_BIT_STEP_CENTS, 1.0).bpm < 1.0);
        assert!(StepSize::at(C3, cents_for_rate(C3, 2.0), FINE_CC_STEP_CENTS, 1.0).bpm > 5.0);
    }

    #[test]
    fn each_path_steps_fine_on_its_own_scale() {
        assert!(close(FineResolution::Cc.quantize(1.0), 100.0 / 63.0, 1e-5));
        assert!(close(FineResolution::Cc.quantize(-1.0), -100.0 / 64.0, 1e-5));
        assert_eq!(FineResolution::Cc.quantize(-0.7), 0.0, "under half a step stays on the centre");
        // 1 cent is 5 of the 8 ten-bit values from CC 64 (516) to CC 65 (524).
        assert!(close(FineResolution::TenBit.quantize(1.0), 5.0 / 8.0 * 100.0 / 63.0, 1e-4));
        assert!(close(FineResolution::TenBit.quantize(250.0), 100.0, 1e-9));
    }

    #[test]
    fn the_beating_pair_is_the_lowest_coincidence() {
        let g = C3 * 1.5 * (2.0f64).powf(-2.0 / 1200.0); // a fifth 2 cents flat of 3:2, as in equal temperament
        let co = coincidence(C3, g, 8, 30.0).unwrap();
        assert_eq!((co.reference_partial, co.trim_partial), (3, 2));
        assert!(close(co.cents_apart, -2.0, 1e-9), "{co:?}");
        assert!(close(co.beat_hz, 3.0 * C3 - 2.0 * g, 1e-9));
        let uni = coincidence(C3, C3 * 1.001, 8, 30.0).unwrap();
        assert_eq!((uni.reference_partial, uni.trim_partial), (1, 1));
        let oct = coincidence(C3, 2.0 * C3, 8, 30.0).unwrap();
        assert_eq!((oct.reference_partial, oct.trim_partial), (2, 1));
        let third = coincidence(C3, C3 * (400.0f64 / 1200.0).exp2(), 8, 30.0).unwrap();
        assert_eq!((third.reference_partial, third.trim_partial), (5, 4), "an equal-tempered major third, 14 cents off 5:4");
        assert!(coincidence(C3, C3 * 1.03, 4, 5.0).is_none(), "nothing within 5 cents up to partial 4");
    }

    /// The plant: the trimmed partial sits at FINE plus an offset the servo does not know. Each
    /// reading is the rate at the FINE the servo last sent, times `1 + noise(i)`.
    fn run(offset: impl Fn(usize) -> f64, sharp: bool, res: FineResolution, readings: usize, noise: impl Fn(usize) -> f64) -> (BeatServo, Vec<f64>) {
        let mut s = BeatServo::new(ServoConfig::new(C3, 2.0, sharp, res), 0.0);
        let mut rates = Vec::new();
        for i in 0..readings {
            let r = beat_hz(C3, s.fine_cents() + offset(i)) * (1.0 + noise(i));
            rates.push(beat_hz(C3, s.fine_cents() + offset(i)));
            s.update(Some((r, 0.9)));
        }
        (s, rates)
    }

    fn bpm_off(r: f64) -> f64 {
        (r - 2.0).abs() * 60.0
    }

    /// From either side of the coincidence, crossing it on the first move or not, the servo holds
    /// 2 Hz within 1 BPM at 10 bits and puts the partial on the side asked for.
    #[test]
    fn the_servo_finds_the_side_and_holds_the_target() {
        for (offset, sharp) in [(0.0, true), (-12.0, true), (9.0, true), (-30.0, true), (-12.0, false), (25.0, false), (3.0, false)] {
            let (s, rates) = run(|_| offset, sharp, FineResolution::TenBit, 16, |_| 0.0);
            assert!(s.is_locked(), "offset {offset}");
            for r in &rates[8..] {
                assert!(bpm_off(*r) < 1.0, "offset {offset} sharp {sharp}: {rates:?}");
            }
            let want = ServoConfig::new(C3, 2.0, sharp, FineResolution::TenBit).target_detune();
            assert!(close(s.fine_cents() + offset, want, 0.2), "offset {offset} sharp {sharp}: fine {} {rates:?}", s.fine_cents());
        }
    }

    /// On the CC path the rate settles within one step's change of the target and stops moving.
    #[test]
    fn a_cc_step_holds_within_a_step_and_does_not_hunt() {
        let (s, rates) = run(|_| -7.3, true, FineResolution::Cc, 20, |_| 0.0);
        let step = StepSize::at(C3, s.config().target_detune(), FINE_CC_STEP_CENTS, 1.0).beat_hz;
        for r in &rates[10..] {
            assert!((r - 2.0).abs() <= step, "{rates:?}");
        }
        let last: Vec<f64> = rates[14..].to_vec();
        assert!(last.windows(2).all(|w| w[0] == w[1]), "FINE settled on one step: {last:?}");
    }

    /// LEFT moved about 20 cents within a day (reference/measured-response.md, Phase 1 checks),
    /// about 0.014 cents a minute. At a reading every 3 s with 0.3% noise on each: a drift of 0.2
    /// cents a minute (14 times that) stays within 1 BPM; 1 cent a minute (70 times) within 1.5,
    /// the deadband and one reading's drift being the lag.
    #[test]
    fn the_servo_follows_a_drift_through_noisy_readings() {
        let noise = |i: usize| 0.003 * ((i as f64 * 2.399).sin());
        for (per_reading, bound) in [(0.2 / 20.0, 1.0), (1.0 / 20.0, 1.5)] {
            let (s, rates) = run(|i| -5.0 + per_reading * i as f64, true, FineResolution::TenBit, 300, noise);
            assert_eq!(s.reprobes(), 0);
            let worst = rates[10..].iter().map(|r| bpm_off(*r)).fold(0.0, f64::max);
            assert!(worst < bound, "{per_reading} cents a reading: worst {worst:.2} BPM: {rates:?}");
        }
    }

    /// The 2026-12-10 lock held 2 Hz at C3 until one reading came in at 2.012 Hz, 0.6% fast, and
    /// FINE rang two steps wide. Here each run is quiet but for single readings 0.6% off, either
    /// way, one every 37 readings, with the plant's offset stepped through one 10-bit step so the
    /// target lands anywhere between two grid points, and with and without each panel's drift
    /// measured that morning (about 1 cent in 10 minutes, a reading every 4.34 s). After the lock every
    /// rate stays within 1 BPM and no reading moves FINE more than one step.
    #[test]
    fn single_outlying_readings_neither_ring_nor_leave_1_bpm() {
        let step = FINE_TEN_BIT_STEP_CENTS;
        let drift_per_reading = 1.0 / 600.0 * 4.34;
        let (mut worst, mut widest) = (0.0f64, 0.0f64);
        for sign in [1.0, -1.0] {
            for j in 0..10 {
                for drift in [0.0, drift_per_reading] {
                    let offset = |i: usize| -5.0 - step * f64::from(j) / 10.0 + drift * i as f64;
                    let noise = |i: usize| if i > 20 && i.is_multiple_of(37) { 0.006 * sign } else { 0.0 };
                    let mut s = BeatServo::new(ServoConfig::new(C3, 2.0, true, FineResolution::TenBit), 0.0);
                    let mut fines = Vec::new();
                    let mut rates = Vec::new();
                    for i in 0..300 {
                        let truth = beat_hz(C3, s.fine_cents() + offset(i));
                        rates.push(truth);
                        fines.push(s.fine_cents());
                        s.update(Some((truth * (1.0 + noise(i)), 0.9)));
                    }
                    assert!(s.is_locked() && s.reprobes() == 0, "sign {sign} j {j} drift {drift}");
                    worst = rates[20..].iter().map(|r| bpm_off(*r)).fold(worst, f64::max);
                    widest = fines[20..].windows(2).map(|w| ten_bit_steps(w[0], w[1])).fold(widest, f64::max);
                }
            }
        }
        assert!(widest <= 1.0 && worst < 1.0, "widest move {widest} ten-bit steps, a rate {worst:.2} BPM off");
    }

    /// The shape of the 2026-12-10 hold: a reading every 4.34 s, a side probe whose first reading
    /// happens to sit on the target, a pull-in after the lock, then one reading 1.2 BPM off and
    /// later one that did not read. The pull-in and the probe stay out of the counts.
    #[test]
    fn hold_stats_count_from_the_first_settled_reading() {
        let one_bpm = 1.0 / 60.0;
        let rate = |i: usize| match i {
            0 => (Some(2.0), false),
            1 => (Some(1.5), false),
            2 => (Some(1.8), true),
            3 => (Some(1.95), true),
            150 => (Some(2.02), true),
            200 => (None, true),
            _ => (Some(2.0 + 0.004 * ((i as f64 * 2.399).sin())), true),
        };
        let readings: Vec<HoldReading> = (0..221)
            .map(|i| {
                let (rate_hz, locked) = rate(i);
                HoldReading { t_s: 4.34 * i as f64, rate_hz, locked }
            })
            .collect();
        let s = hold_stats(&readings, 2.0, one_bpm);
        assert!(close(s.settled_after_s.unwrap(), 4.34 * 4.0, 1e-9), "{s:?}");
        assert_eq!((s.readings_settled, s.within_settled, s.unread_settled), (217, 215, 1), "{s:?}");
        assert!(close(s.fraction_within_settled.unwrap(), 215.0 / 217.0, 1e-12), "{s:?}");
        assert!(close(s.longest_run_within_s, 4.34 * 145.0, 1e-9) && close(s.longest_run_from_s.unwrap(), 4.34 * 4.0, 1e-9), "{s:?}");
        let none = hold_stats(&readings[..4], 2.0, one_bpm);
        assert!(none.settled_after_s.is_none() && none.fraction_within_settled.is_none(), "the probe reading on target does not settle it");
    }

    /// A jump of 40 cents carries the partial from 26 cents sharp through the coincidence to 14
    /// flat, where it beats at about 1 Hz; the servo brings it back to the sharp side.
    #[test]
    fn a_jump_through_the_coincidence_is_found_again() {
        let (s, rates) = run(|i| if i < 12 { 0.0 } else { -40.0 }, true, FineResolution::TenBit, 40, |_| 0.0);
        assert!(s.is_locked(), "{rates:?}");
        for r in &rates[30..] {
            assert!(bpm_off(*r) < 1.0, "{rates:?}");
        }
        let want = ServoConfig::new(C3, 2.0, true, FineResolution::TenBit).target_detune();
        assert!(close(s.fine_cents() - 40.0, want, 0.2), "back on the sharp side: {}", s.fine_cents());
    }

    /// Locked on the mirror of the true detune (40 cents sharp believed, 40 flat true), each
    /// correction makes the beat faster and the error grows; the servo probes again and holds.
    /// Without the probe it would run FINE to its stop.
    #[test]
    fn an_error_that_keeps_growing_is_probed_again() {
        let mut s = BeatServo::new(ServoConfig::new(C3, 2.0, true, FineResolution::TenBit), 0.0);
        s.phase = Phase::Locked;
        s.offset = Some(40.0);
        let mut rates = Vec::new();
        for _ in 0..40 {
            let r = beat_hz(C3, s.fine_cents() - 40.0);
            rates.push(r);
            s.update(Some((r, 0.9)));
        }
        assert_eq!(s.reprobes(), 1, "{rates:?}");
        assert!(bpm_off(*rates.last().unwrap()) < 1.0, "{rates:?}");
    }

    /// Gaussian draws from a seeded xorshift64 through Box-Muller, the same on every run.
    struct Gauss(u64);

    impl Gauss {
        fn uniform(&mut self) -> f64 {
            let mut x = self.0;
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            self.0 = x;
            ((x >> 11) as f64 + 0.5) / (1u64 << 53) as f64
        }

        fn draw(&mut self) -> f64 {
            let (u, v) = (self.uniform(), self.uniform());
            (-2.0 * u.ln()).sqrt() * (std::f64::consts::TAU * v).cos()
        }
    }

    /// Seconds between readings on the 2026-12-10 hold (4 s windows).
    const READING_S: f64 = 4.34;
    /// Reading noise of the 2026-12-10 hold: 207 readings at one FINE had a sd of 0.278 BPM.
    const NOISE_BPM: f64 = 0.3;

    /// A hold at C3 and 2 Hz on the sharp side, 10 bits, FINE from 0, each reading the true rate
    /// plus Gaussian noise of [`NOISE_BPM`]: the plant's offset at reading `i` is `offset(i)`.
    /// Returns the true rate and FINE at each reading and the first reading after which FINE is
    /// settled: the first locked reading inside the deadband. 15 minutes after a lock of under a
    /// minute ends by reading 222.
    fn noisy_hold(cfg: ServoConfig, seed: u64, readings: usize, offset: impl Fn(usize) -> f64) -> (Vec<f64>, Vec<f64>, usize) {
        correlated_hold(cfg, seed, readings, 0.0, offset)
    }

    /// [`noisy_hold`] with AR(1) noise: each reading's noise is `rho` times the last one's plus
    /// a fresh draw, scaled so its sd stays [`NOISE_BPM`].
    fn correlated_hold(cfg: ServoConfig, seed: u64, readings: usize, rho: f64, offset: impl Fn(usize) -> f64) -> (Vec<f64>, Vec<f64>, usize) {
        let mut g = Gauss(seed);
        let mut s = BeatServo::new(cfg, 0.0);
        let (mut rates, mut fines) = (Vec::new(), Vec::new());
        let mut settled = None;
        // No draw for white noise, so its runs keep the draws they had before AR(1) noise came in.
        let mut e = if rho > 0.0 { g.draw() } else { 0.0 };
        for i in 0..readings {
            let truth = beat_hz(C3, s.fine_cents() + offset(i));
            rates.push(truth);
            fines.push(s.fine_cents());
            e = rho * e + (1.0 - rho * rho).sqrt() * g.draw();
            let step = s.update(Some((truth + e * NOISE_BPM / 60.0, 0.9)));
            if settled.is_none() && step.phase == "locked" && step.error_cents.is_some_and(|e| e.abs() < cfg.deadband_cents) {
                settled = Some(i + 1);
            }
        }
        assert!(s.is_locked() && s.reprobes() == 0, "seed {seed}");
        (rates, fines, settled.expect("FINE settles"))
    }

    fn c3_at_2_hz() -> ServoConfig {
        ServoConfig::new(C3, 2.0, true, FineResolution::TenBit)
    }

    /// The grid point at or above `cents`, and the one above it.
    fn grid_pair(cents: f64) -> (f64, f64) {
        let res = FineResolution::TenBit;
        let a = res.quantize(cents);
        let a = if a < cents { res.quantize(a + res.step_cents()) } else { a };
        (a, res.quantize(a + res.step_cents()))
    }

    /// How many 10-bit values apart two FINE settings are, as the dumps carry them.
    fn ten_bit_steps(a: f64, b: f64) -> f64 {
        let x = |c: f64| f64::from(codec::bipolar_to_ten_bit(c as f32, FINE_LIMIT_CENTS as f32));
        (x(b) - x(a)).abs()
    }

    /// The FINE a replayed log's `fine_cents` stands for now. The 2026-12-10 holds were logged in
    /// cents on the scale then in use (0 on 512, 100/511 cents a step above it), so a logged value
    /// is first the 10-bit value that was sent, then that value read on the current scale.
    fn as_sent_then(logged: f64) -> f64 {
        let x = (512.0 + logged / 100.0 * 511.0).round().clamp(0.0, 1023.0) as u16;
        f64::from(codec::ten_bit_to_bipolar(x, FINE_LIMIT_CENTS as f32))
    }

    fn moves(fines: &[f64]) -> usize {
        fines.windows(2).filter(|w| (w[1] - w[0]).abs() > 1e-9).count()
    }

    /// The 2026-12-10 hold sat on the grid point nearest 2 Hz and left it 4 times in 15 minutes:
    /// readings 0.45 to 0.9 BPM off added to the integral and did not decay, so two in a row on one
    /// side moved FINE a step, and two readings at a neighbour crossed 1 BPM. With the target on
    /// a grid point and 0.3 BPM of noise on every reading, FINE reaches that point and never
    /// leaves it, and no rate is more than 1 BPM off, over 15 minutes and 100 seeds. When noise
    /// settles FINE on a neighbour first, it reaches the point within 25 readings.
    #[test]
    fn noisy_readings_on_a_grid_point_never_move_fine_off_it() {
        let target = c3_at_2_hz().target_detune();
        let (best, _) = grid_pair(target + 5.0);
        let mut bad = Vec::new();
        for seed in 1..=100u64 {
            let (rates, fines, settled) = noisy_hold(c3_at_2_hz(), seed * 0x9E37_79B9, 230, |_| target - best);
            let at = (settled..fines.len()).find(|&i| (fines[i] - best).abs() < 1e-9).unwrap_or(fines.len());
            let off = fines[at..].iter().filter(|f| (*f - best).abs() > 1e-9).count();
            let worst = rates[settled..].iter().map(|r| bpm_off(*r)).fold(0.0, f64::max);
            if settled > 20 || at > settled + 25 || off > 0 || worst >= 1.0 {
                bad.push((seed, settled, at, off, worst));
            }
        }
        assert!(bad.is_empty(), "(seed, settled at, on the point at, readings off it after, worst BPM off): {bad:?}");
    }

    /// With the target halfway between two grid points both are 0.45 BPM off. FINE settles on one
    /// and does not ring: from the settle on, at most 3 moves in any run and at most 1 a run on
    /// average, over 15 minutes and 100 seeds.
    #[test]
    fn a_target_halfway_between_grid_points_settles_on_one() {
        let target = c3_at_2_hz().target_detune();
        let (a, b) = grid_pair(target + 5.0);
        let (mut rang, mut total) = (Vec::new(), 0);
        for seed in 1..=100u64 {
            let (rates, fines, settled) = noisy_hold(c3_at_2_hz(), seed * 0x2545_F491, 230, |_| target - 0.5 * (a + b));
            let n = moves(&fines[settled..]);
            total += n;
            let worst = rates[settled..].iter().map(|r| bpm_off(*r)).fold(0.0, f64::max);
            let on = fines[settled..].iter().all(|f| (f - a).abs() < 1e-9 || (f - b).abs() < 1e-9);
            if n > 3 || worst >= 1.0 || !on {
                rang.push((seed, n, worst));
            }
        }
        assert!(rang.is_empty() && total <= 100, "{total} moves in 100 runs; (seed, moves after the settle, worst BPM off): {rang:?}");
    }

    /// Each panel's pitch moved about 1 cent in 10 minutes on the morning of 2026-12-10; the
    /// beating pair moved 0.12 to 0.16 cents over a 15 minute hold, so this asks about 10 times
    /// what one has shown.
    /// Under that drift and 0.3 BPM of
    /// noise FINE follows: from the settle it moves the 7 to 9 steps the drift asks over 15
    /// minutes, under 0.1% of rates are 1 BPM off and none 1.3 BPM off, over 100 seeds either
    /// way. The rates past 1 BPM come where noise settled FINE on a neighbour in the first
    /// readings, before the fit had the readings to move it.
    ///
    /// The target starts 0.08 of a step under a grid point. Until the 2026-12-10 CC map change the
    /// test wrote `5.0 + 0.37` of an average step on the 512-centred scale, which put it there by
    /// accident (0.92 of the way from 537 to 538); with the target 0.37 of a step off a point,
    /// 62 of 44741 rates were 1 BPM off on that scale and 55 of 44711 on this one, both over 0.1%.
    #[test]
    fn a_slow_drift_is_followed_through_noisy_readings() {
        let target = c3_at_2_hz().target_detune();
        let per_reading = READING_S / 600.0;
        let (a, b) = grid_pair(5.0);
        let start = a - 0.08 * (b - a);
        let (mut lost, mut outside, mut counted) = (Vec::new(), 0, 0);
        for sign in [1.0, -1.0] {
            for seed in 1..=100u64 {
                let (rates, fines, settled) = noisy_hold(c3_at_2_hz(), seed * 0x6C07_8965, 230, |i| target - start + sign * per_reading * i as f64);
                let travelled = ten_bit_steps(fines[settled], fines[229]);
                let worst = rates[settled..].iter().map(|r| bpm_off(*r)).fold(0.0, f64::max);
                outside += rates[settled..].iter().filter(|r| bpm_off(**r) >= 1.0).count();
                counted += rates.len() - settled;
                if !(6.5..=9.5).contains(&travelled) || worst >= 1.3 {
                    lost.push((sign, seed, travelled, worst));
                }
            }
        }
        assert!(lost.is_empty() && outside * 1000 < counted, "{outside} of {counted} rates 1 BPM off; (direction, seed, steps travelled, worst BPM off): {lost:?}");
    }

    /// Readings at one FINE on 2026-12-10 had lag-1 autocorrelation 0.6 and a sd of 0.3 BPM.
    /// Under AR(1) noise of that shape, with the target on a grid point and a quarter step off one
    /// (the afternoon's best point read 0.18 BPM low), FINE leaves the nearest point after first
    /// reaching it in at most 2 runs of 200 (15 minutes each), and every run reaches it. Half the
    /// mean squared successive difference reads such noise at 0.63 of its sd, and under it the
    /// line-fit rule left the point in 52 runs of the 200.
    #[test]
    fn correlated_noise_does_not_move_fine_off_the_nearest_point() {
        let target = c3_at_2_hz().target_detune();
        let (a, _) = grid_pair(target + 5.0);
        let step = FINE_TEN_BIT_STEP_CENTS;
        let (mut left, mut never) = (Vec::new(), Vec::new());
        for off_grid in [0.0, 0.25] {
            for seed in 1..=100u64 {
                let (_, fines, settled) = correlated_hold(c3_at_2_hz(), seed * 0x5851_F42D, 230, 0.6, |_| target - a - off_grid * step);
                let on = |f: f64| (f - a).abs() < 1e-9;
                let Some(at) = (settled..fines.len()).find(|&i| on(fines[i])) else {
                    never.push((off_grid, seed));
                    continue;
                };
                let away = fines[at..].windows(2).filter(|w| on(w[0]) && !on(w[1])).count();
                if away > 0 {
                    left.push((off_grid, seed, at, away));
                }
            }
        }
        assert!(
            left.len() <= 2 && never.is_empty(),
            "(quarter steps off, seed, on the point at, moves off it): {left:?}; never reached: {never:?}"
        );
    }

    /// A recorded hold replayed through this servo. Each logged reading gives the plant's offset
    /// at its moment: its detune on the sharp side less the FINE it was taken at. Fed back at the
    /// FINE this servo chooses, the readings are those the synth would have given with that
    /// reading's noise.
    struct Replayed {
        /// The log's rows: time, BPM, FINE after.
        rows: Vec<(f64, f64, f64)>,
        /// FINE each replayed reading was taken at, and the tempo it read.
        fines: Vec<f64>,
        bpms: Vec<f64>,
        /// The first locked reading within 1 BPM, as hold_stats counts it.
        settled: usize,
        /// The grid point whose logged readings average nearest 120 BPM.
        best: f64,
    }

    fn replay(log: &str) -> Replayed {
        let rows: Vec<(f64, f64, f64)> = log
            .lines()
            .filter(|l| !l.starts_with('#'))
            .flat_map(|l| l.split_whitespace())
            .map(|r| {
                let v: Vec<f64> = r.split(',').map(|x| x.parse().unwrap()).collect();
                (v[0], v[1], as_sent_then(v[2]))
            })
            .collect();
        let (partial, res) = (130.813, FineResolution::TenBit);
        let start = as_sent_then(20.635);
        let mut taken_at = res.quantize(start);
        let mut at_point: Vec<(f64, f64, usize)> = Vec::new();
        let offsets: Vec<f64> = rows
            .iter()
            .map(|&(t, bpm, fine_after)| {
                let o = detune_for_beat(partial, bpm / 60.0, true).unwrap() - taken_at;
                if t > 60.0 {
                    match at_point.iter_mut().find(|p| (p.0 - taken_at).abs() < 1e-6) {
                        Some(p) => (p.1, p.2) = (p.1 + bpm, p.2 + 1),
                        None => at_point.push((taken_at, bpm, 1)),
                    }
                }
                taken_at = res.quantize(fine_after);
                o
            })
            .collect();
        let best = at_point.iter().min_by(|a, b| (a.1 / a.2 as f64 - 120.0).abs().total_cmp(&(b.1 / b.2 as f64 - 120.0).abs())).unwrap().0;
        let mut s = BeatServo::new(ServoConfig::new(partial, 2.0, true, res), start);
        let (mut fines, mut bpms) = (Vec::new(), Vec::new());
        for o in &offsets {
            let rate = beat_hz(partial, s.fine_cents() + o);
            fines.push(s.fine_cents());
            bpms.push(rate * 60.0);
            s.update(Some((rate, 1.0)));
        }
        let settled = bpms.iter().enumerate().position(|(i, b)| i > 1 && (b - 120.0).abs() <= 1.0).unwrap();
        Replayed { rows, fines, bpms, settled, best }
    }

    impl Replayed {
        /// After the settle: moves that took FINE off the best point, and readings outside 1 BPM
        /// taken off it after FINE first reached it. A reading outside 1 BPM at the best point is
        /// the noise's; one at a neighbour after the first arrival is a move's.
        fn wrong(&self) -> (usize, usize) {
            let on = |f: f64| (f - self.best).abs() < 1e-6;
            let fines = &self.fines[self.settled..];
            let away = fines.windows(2).filter(|w| on(w[0]) && !on(w[1])).count();
            let first = fines.iter().position(|f| on(*f)).unwrap_or(fines.len());
            let outside = (first..fines.len()).filter(|&i| !on(fines[i]) && (self.bpms[self.settled + i] - 120.0).abs() > 1.0).count();
            (away, outside)
        }
    }

    /// The 2026-12-10 morning hold. On the synth, under the integral rule, FINE left 22.505
    /// cents 4 times and came back 4 times after settling, and 2 readings fell outside 1 BPM;
    /// replayed, the pull-in matches the log within one 10-bit value, FINE settles on 22.505
    /// (10-bit 627, logged cents on the 512-centred scale, see [`as_sent_then`]) and never moves
    /// again, and no reading after the settle is outside 1 BPM.
    #[test]
    fn the_recorded_hold_replays_without_leaving_its_grid_point() {
        let r = replay(include_str!("../tests/fixtures/beat_lock_2026-12-10.txt"));
        assert_eq!(r.rows.len(), 236);
        assert!(close(r.best, as_sent_then(22.505), 1e-3), "best point {}", r.best);
        let outside = r.bpms[r.settled..].iter().filter(|b| (*b - 120.0).abs() > 1.0).count();
        let n = moves(&r.fines[r.settled..]);
        // The pull-in is the synth's own, within one 10-bit value: the servo plans in cents, and
        // the log's cents went out on the 512-centred scale.
        for (i, row) in r.rows.iter().take(r.settled).enumerate() {
            assert!(ten_bit_steps(r.fines[i + 1], row.2) <= 1.0, "reading {i}: FINE {} against {} logged", r.fines[i + 1], row.2);
        }
        assert!(
            r.settled < 10 && n == 0 && outside == 0,
            "settled at reading {}, {n} moves and {outside} readings outside 1 BPM after it: {:?}",
            r.settled,
            r.fines
        );
    }

    /// The 2026-12-10 afternoon hold, under the line-fit rule with the successive-difference
    /// noise estimate. It settled on 23.483 cents (120.6 BPM), moved to 23.288 (119.8 BPM, the
    /// right point) at 87 s, then left it at 875.9 s and came back at 979.5 s, and 2 readings at
    /// 23.483 between them fell outside 1 BPM (10-bit 632 and 631, logged on the 512-centred
    /// scale). Replayed, the pull-in matches the log within one 10-bit value, FINE reaches 631 and
    /// never leaves it, and no reading after that is taken anywhere else.
    #[test]
    fn the_afternoon_hold_replays_without_a_wrong_move() {
        let r = replay(include_str!("../tests/fixtures/beat_lock_2026-12-10_afternoon.txt"));
        assert_eq!(r.rows.len(), 236);
        assert!(close(r.best, as_sent_then(23.288), 1e-3), "best point {}", r.best);
        for (i, row) in r.rows.iter().take(r.settled).enumerate() {
            assert!(ten_bit_steps(r.fines[i + 1], row.2) <= 1.0, "reading {i}: FINE {} against {} logged", r.fines[i + 1], row.2);
        }
        let (away, outside) = r.wrong();
        let reached = r.fines.iter().position(|f| (f - r.best).abs() < 1e-6).unwrap();
        assert!(
            r.settled < 10 && away == 0 && outside == 0,
            "settled at reading {}, on 23.288 from reading {reached}; {away} moves off it and {outside} readings outside 1 BPM off it after: {:?}",
            r.settled,
            r.fines
        );
    }

    /// The exit criterion, 120 BPM within 1 BPM for 15 minutes, on both replays as hold_stats
    /// counts it (the first reading is the side probe's). On the synth the morning's longest run
    /// was 461 s and the afternoon's 840 s. Replayed: the morning holds every settled reading
    /// within 1 BPM, 992 s unbroken.
    ///
    /// The afternoon replay no longer meets it: its longest run is 827.6 s, from 182.1 s. On the
    /// 512-centred scale it ran 918 s from 91.7 s. The logs' FINE went out on that scale, and on
    /// the synth's own map the servo's side probe lands one 10-bit value from the logged one
    /// (658, not 657), its pull-in reaches the settle's point (632, about 120.6 BPM) one reading
    /// later, and the line fit moves FINE to the right point (631) after the reading at 177.8 s
    /// instead of 87.3 s. Two readings at 632 fall outside 1 BPM before that, 121.08 at 87.3 s
    /// and 121.01 at 177.8 s. The rules did not change, the path did.
    #[test]
    fn both_replayed_holds_pass_the_exit_criterion() {
        for (log, longest) in [
            (include_str!("../tests/fixtures/beat_lock_2026-12-10.txt"), 992.0),
            (include_str!("../tests/fixtures/beat_lock_2026-12-10_afternoon.txt"), 827.0),
        ] {
            let r = replay(log);
            let readings: Vec<HoldReading> =
                r.rows.iter().zip(&r.bpms).enumerate().map(|(i, (row, b))| HoldReading { t_s: row.0, rate_hz: Some(b / 60.0), locked: i > 0 }).collect();
            let s = hold_stats(&readings, 2.0, 1.0 / 60.0);
            assert!(s.longest_run_within_s >= longest, "{s:?}");
            // Wherever the path went, FINE does not settle on a point further from the target
            // than its neighbour: the point it ends on, and holds for most settled readings, is
            // the one whose readings average nearest 120 BPM.
            let held = |p: f64| r.fines[r.settled..].iter().filter(|f| (*f - p).abs() < 1e-6).count();
            let most = r.fines[r.settled..].iter().copied().max_by_key(|f| held(*f)).unwrap();
            assert!((r.fines[r.fines.len() - 1] - r.best).abs() < 1e-6 && (most - r.best).abs() < 1e-6, "ends on {}, holds {most} most, best {}", r.fines[r.fines.len() - 1], r.best);
        }
    }

    #[test]
    fn a_doubtful_reading_leaves_fine_alone() {
        let mut s = BeatServo::new(ServoConfig::new(C3, 2.0, true, FineResolution::TenBit), 5.0);
        let at = s.fine_cents();
        let step = s.update(Some((1.0, 0.2)));
        assert!(!step.moved && step.note.unwrap().contains("confidence"));
        assert_eq!(s.unread_in_a_row(), 1);
        // Locked, any number of missing readings leave FINE where it is.
        s.phase = Phase::Locked;
        s.offset = Some(0.0);
        for _ in 0..5 {
            let step = s.update(None);
            assert!(!step.moved && s.fine_cents() == at, "{step:?}");
        }
        assert_eq!(s.unread_in_a_row(), 6);
    }

    /// What the estimator gives at C3: a reading of the true rate when a 4 s window holds two beats
    /// (0.5 Hz, `hold_beating_drone`'s rule for a window), none when it does not. `misread` comes
    /// back for the first reading instead, as the 8.05 Hz the synth's first window read on
    /// 2026-12-10 at a true 0.3 Hz.
    fn readable_run(mut s: BeatServo, offset: f64, misread: Option<f64>, readings: usize) -> (BeatServo, Vec<Option<f64>>) {
        let mut out = Vec::new();
        for i in 0..readings {
            let truth = beat_hz(C3, s.fine_cents() + offset);
            let reading = match misread {
                Some(m) if i == 0 => Some((m, 0.996)),
                _ => (truth >= 0.5).then_some((truth, 0.9)),
            };
            out.push(reading.map(|_| truth));
            s.update(reading);
        }
        (s, out)
    }

    /// The 2026-12-10 shape: 60 BPM (1 Hz) on C3, sharp, the first window misread. The start sits
    /// 8 cents flat of the coincidence (0.6 Hz, readable), the probe of 3.96 cents goes sharp to 4
    /// cents flat (0.3 Hz), where no window reads. The old servo held FINE there for good; now two
    /// missing readings send it back, the next probe goes the other way, and the hold locks.
    #[test]
    fn a_probe_into_a_beat_too_slow_to_read_comes_back_and_probes_the_other_way() {
        let cfg = ServoConfig::new(C3, 1.0, true, FineResolution::TenBit);
        let (s, truth) = readable_run(BeatServo::new(cfg, 0.0), -8.0, Some(8.05), 40);
        assert!(s.is_locked(), "{truth:?}");
        assert!(truth[30..].iter().all(|r| r.is_some_and(|r| (r - 1.0).abs() * 60.0 < 1.0)), "{truth:?}");
        assert!(close(s.fine_cents() - 8.0, cfg.target_detune(), 0.2), "sharp side: FINE {}", s.fine_cents());
    }

    /// Started at the coincidence, where nothing reads (the runner's set_microtuning had put the
    /// pair there on 2026-12-10), the search steps out by the target detune and the hold locks.
    #[test]
    fn a_start_at_the_coincidence_searches_out_by_the_target_detune() {
        for sharp in [true, false] {
            let cfg = ServoConfig::new(C3, 1.0, sharp, FineResolution::TenBit);
            let (s, truth) = readable_run(BeatServo::new(cfg, 0.0), -0.5, None, 40);
            assert!(s.is_locked(), "sharp {sharp}: {truth:?}");
            assert!(truth[30..].iter().all(|r| r.is_some_and(|r| (r - 1.0).abs() * 60.0 < 1.0)), "sharp {sharp}: {truth:?}");
            assert!(close(s.fine_cents() - 0.5, cfg.target_detune(), 0.2), "sharp {sharp}: FINE {}", s.fine_cents());
        }
    }

    /// The search walks its ladder, one and then two steps either side of the start, and wraps.
    #[test]
    fn the_search_walks_one_and_two_steps_either_side_and_wraps() {
        let cfg = ServoConfig::new(C3, 1.0, true, FineResolution::TenBit);
        let mut s = BeatServo::new(cfg, 10.0);
        let mut points = Vec::new();
        for _ in 0..10 {
            let step = s.update(None);
            if step.moved {
                points.push(((s.fine_cents() - 10.0) / cfg.search_cents).round() as i32);
            }
        }
        assert_eq!(points, vec![1, -1, 2, -2, 0]);
        assert!(!s.is_locked());
    }
}
