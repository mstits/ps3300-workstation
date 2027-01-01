//! Strikes and sloppiness: what a key press fires, and how exact the engine is about it.
//!
//! A strike is a one-shot move on a policy rule, added to the rule's value like a motion. It starts
//! when a key goes down on the synth's own keyboard, runs its shape once and is gone, so a player
//! with no mic gets the swoops and blips the engine otherwise takes from a voice. The shape `Any`
//! lets the key choose: each key has its own shape, size and length, and each panel its own version.
//!
//! Sloppiness is a switch with an amount. Off, a strike is the same every time and a rule's value is
//! what its input says. On, each press starts a little late, a little bigger or smaller and a little
//! longer or shorter, and every knob a rule writes (the mixer's volumes apart) wanders slowly about
//! its value. All of it comes from a seed, so a run with the same inputs and the same seed makes the
//! same moves.
//!
//! The sizes below are design choices. None was set against a recording.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::motion::noise;

/// How long a strike may last, ms.
pub const STRIKE_MS: (f32, f32) = (20.0, 5000.0);
/// The most a sloppy press starts late, ms, at amount 100.
pub const SLOPPY_LATE_MS: f64 = 40.0;
/// The most a sloppy strike grows or shrinks, as a share of its size, at amount 100.
pub const SLOPPY_SIZE: f64 = 0.5;
/// The most a sloppy strike stretches or shortens, octaves of its length, at amount 100.
pub const SLOPPY_LENGTH_OCTAVES: f64 = 0.6;
/// How far a sloppy knob wanders either side of its value, as a share of half its range, at amount 100.
pub const SLOPPY_WANDER: f64 = 0.06;
/// How often a wandering knob takes a new aim, a second.
pub const SLOPPY_WANDER_HZ: f64 = 0.4;
/// The amount a new setting starts at, percent.
pub const DEFAULT_SLOPPY_PCT: u8 = 50;

/// The path a strike takes, as a share of its size, from the press to its end.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum StrikeShape {
    /// Jumps up and falls back.
    Fall,
    /// Jumps down and rises back.
    Rise,
    /// Goes up and comes back, once.
    Blip,
    /// Swings three times, each smaller.
    Wobble,
    /// The key pressed picks one of the four, its size from 0.4 to 1 of depth and its length from
    /// half to one and a half of ms, and each panel takes its own.
    Any,
}

/// A one-shot move a key press adds to a rule's value.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RuleStrike {
    /// fall, rise, blip, wobble or any.
    pub shape: StrikeShape,
    /// How long it lasts, 20 to 5000 ms.
    pub ms: f32,
    /// How far it reaches from the rule's value, as a share of half the rule's range, 0 to 1.
    pub depth: f32,
    /// Which set of shapes the keys pick from under `any`. Default 0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seed: Option<u32>,
}

impl RuleStrike {
    /// What is wrong with it, for the rule's own list.
    pub(crate) fn errors(&self) -> Vec<String> {
        let mut errors = Vec::new();
        if !(STRIKE_MS.0..=STRIKE_MS.1).contains(&self.ms) {
            errors.push(format!("strike.ms {} is outside {} to {}", self.ms, STRIKE_MS.0, STRIKE_MS.1));
        }
        if !(0.0..=1.0).contains(&self.depth) {
            errors.push(format!("strike.depth {} is outside 0 to 1", self.depth));
        }
        errors
    }

    /// What the strike adds for output `k` of its rule at `now_s`, -1 to 1 as a share of half the
    /// rule's range. 0 before it starts and once it is over.
    pub(crate) fn offset(&self, hit: Struck, now_s: f64, k: usize, sloppy: Option<Sloppy>) -> f64 {
        let seed = u64::from(self.seed.unwrap_or(0)) ^ ((k as u64 + 1) << 32);
        let key = u64::from(hit.key);
        let (mut shape, mut size, mut length_s) = (self.shape, f64::from(self.depth), f64::from(self.ms) / 1000.0);
        if shape == StrikeShape::Any {
            let pick = (noise(seed, key * 4) + 1.0) * 2.0;
            shape = [StrikeShape::Fall, StrikeShape::Rise, StrikeShape::Blip, StrikeShape::Wobble][(pick as usize).min(3)];
            size *= 0.7 + 0.3 * noise(seed, key * 4 + 1);
            length_s *= 1.0 + 0.5 * noise(seed, key * 4 + 2);
        }
        let mut late_s = 0.0;
        if let Some(a) = sloppy.and_then(Sloppy::amount) {
            // Its own path for each press and each output, apart from the keys' shapes.
            let path = seed ^ (u64::from(sloppy.map_or(0, |s| s.seed)) << 8) ^ 0x51_0b_b7;
            let n = hit.n * 4;
            late_s = a * SLOPPY_LATE_MS / 1000.0 * (noise(path, n) + 1.0) / 2.0;
            size *= 1.0 + a * SLOPPY_SIZE * noise(path, n + 1);
            length_s *= (a * SLOPPY_LENGTH_OCTAVES * noise(path, n + 2)).exp2();
        }
        let p = (now_s - hit.at_s - late_s) / length_s.max(0.001);
        if !(0.0..1.0).contains(&p) {
            return 0.0;
        }
        let wave = match shape {
            StrikeShape::Fall => (1.0 - p) * (1.0 - p),
            StrikeShape::Rise => -(1.0 - p) * (1.0 - p),
            StrikeShape::Blip => (std::f64::consts::PI * p).sin(),
            StrikeShape::Wobble | StrikeShape::Any => (std::f64::consts::TAU * 3.0 * p).sin() * (1.0 - p),
        };
        (wave * size).clamp(-1.0, 1.0)
    }
}

/// A key press a rule's strike is running from.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Struck {
    /// When the key went down, s.
    pub at_s: f64,
    /// The key, the lowest of those that went down together.
    pub key: u8,
    /// Which press of the run it was, from 1.
    pub n: u64,
}

/// How exact the engine is: off, or loose by an amount.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, default)]
pub struct Sloppy {
    /// true: presses and knobs are loose by amount_pct. false: exact.
    pub on: bool,
    /// How loose, 0 to 100. Kept while off, so on comes back where it was.
    pub amount_pct: u8,
    /// Which random path it takes. One seed and the same playing make the same moves.
    pub seed: u32,
}

impl Default for Sloppy {
    fn default() -> Self {
        Self { on: false, amount_pct: DEFAULT_SLOPPY_PCT, seed: 0 }
    }
}

impl Sloppy {
    /// What is wrong with it.
    pub fn validate(&self) -> Result<(), String> {
        if self.amount_pct > 100 {
            return Err(format!("sloppy.amount_pct {} is not 0 to 100", self.amount_pct));
        }
        Ok(())
    }

    /// The amount as a share, while on and over 0.
    pub(crate) fn amount(self) -> Option<f64> {
        (self.on && self.amount_pct > 0).then(|| f64::from(self.amount_pct.min(100)) / 100.0)
    }

    /// How far output `k` of rule `rule` has wandered at `now_s`, -1 to 1 as a share of half the
    /// rule's range: a glide between random aims, read from the time alone.
    pub(crate) fn wander(self, rule: usize, k: usize, now_s: f64) -> f64 {
        let Some(a) = self.amount() else { return 0.0 };
        let path = u64::from(self.seed) ^ ((rule as u64 + 1) << 40) ^ ((k as u64 + 1) << 32) ^ 0x77_a2_d3;
        let at = now_s.max(0.0) * SLOPPY_WANDER_HZ;
        let (n, part) = (at.floor() as u64, at.fract());
        let (from, to) = (noise(path, n), noise(path, n + 1));
        a * SLOPPY_WANDER * (from + (to - from) * part * part * (3.0 - 2.0 * part))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strike(shape: StrikeShape) -> RuleStrike {
        RuleStrike { shape, ms: 200.0, depth: 1.0, seed: None }
    }

    fn path(s: &RuleStrike, hit: Struck, k: usize, sloppy: Option<Sloppy>) -> Vec<f64> {
        (0..60).map(|t| s.offset(hit, hit.at_s + f64::from(t) / 100.0, k, sloppy)).collect()
    }

    const HIT: Struck = Struck { at_s: 3.0, key: 60, n: 1 };

    /// Each shape starts at the press, takes its own way and is over by its length.
    #[test]
    fn each_shape_runs_once_and_ends() {
        for (shape, first, peak) in [(StrikeShape::Fall, 1.0, 1.0), (StrikeShape::Rise, -1.0, -1.0), (StrikeShape::Blip, 0.0, 1.0), (StrikeShape::Wobble, 0.0, 0.8)] {
            let p = path(&strike(shape), HIT, 0, None);
            assert!((p[0] - first).abs() < 1e-9, "{shape:?} starts at {}", p[0]);
            let far = p.iter().copied().fold(0.0, |a: f64, x| if x.abs() > a.abs() { x } else { a });
            assert!((far - peak).abs() < 0.15, "{shape:?} reaches {far}");
            assert!(p[20..].iter().all(|&x| x == 0.0), "{shape:?} is over at 200 ms");
            assert_eq!(strike(shape).offset(HIT, 2.99, 0, None), 0.0, "{shape:?} before the press");
        }
        let wobble = path(&strike(StrikeShape::Wobble), HIT, 0, None);
        let turns = wobble[..20].windows(2).filter(|w| w[0].signum() != w[1].signum() && w[1] != 0.0).count();
        assert!((4..=6).contains(&turns), "three swings cross zero five times: {turns}");
    }

    /// Under `any` a key has one gesture whenever it is pressed, the keys differ from each other
    /// and so do the panels.
    #[test]
    fn any_gives_each_key_and_panel_its_own_gesture() {
        let s = strike(StrikeShape::Any);
        let of = |key, k| path(&s, Struck { key, ..HIT }, k, None);
        assert_eq!(of(60, 0), path(&s, Struck { key: 60, n: 9, ..HIT }, 0, None), "the same key again");
        let keys: Vec<Vec<f64>> = (48..96).map(|key| of(key, 0)).collect();
        let distinct = keys.iter().enumerate().filter(|(i, a)| keys[..*i].iter().all(|b| b != *a)).count();
        assert_eq!(distinct, 48, "every key its own");
        assert_ne!(of(60, 0), of(60, 1), "each panel its own");
        assert_ne!(of(60, 0), path(&RuleStrike { seed: Some(5), ..s.clone() }, HIT, 0, None), "another seed, another set");
        // All four shapes are on the keyboard: by where each starts and which way it first goes.
        let kinds: std::collections::BTreeSet<(i8, i8)> = keys.iter().map(|p| (p[0].signum() as i8 * i8::from(p[0].abs() > 0.2), (p[2] - p[0]).signum() as i8)).collect();
        assert!(kinds.len() >= 3, "{kinds:?}");
        assert!(keys.iter().flatten().all(|x| x.abs() <= 1.0));
    }

    /// Off, or on at 0, a strike is exact. On, each press differs from the last, by more as the
    /// amount rises, inside the stated limits, and one seed repeats.
    #[test]
    fn sloppy_presses_differ_within_their_limits_and_repeat_by_seed() {
        let s = strike(StrikeShape::Fall);
        let exact = path(&s, HIT, 0, None);
        for off in [Sloppy::default(), Sloppy { on: true, amount_pct: 0, seed: 3 }] {
            assert_eq!(path(&s, HIT, 0, Some(off)), exact, "{off:?}");
        }
        let on = |amount_pct, seed| Some(Sloppy { on: true, amount_pct, seed });
        let press = |n, sloppy| path(&s, Struck { n, ..HIT }, 0, sloppy);
        assert_ne!(press(1, on(50, 0)), exact);
        assert_ne!(press(1, on(50, 0)), press(2, on(50, 0)), "no two presses alike");
        assert_eq!(press(7, on(50, 0)), press(7, on(50, 0)), "one seed repeats");
        assert_ne!(press(7, on(50, 0)), press(7, on(50, 1)), "another seed, another path");
        // Over 200 presses at 100: a start up to 40 ms late, a peak from 0.5 to 1 (1.5 clipped), a
        // length from 200 / 1.52 to 200 x 1.52 ms.
        let (mut latest, mut longest, mut smallest) = (0usize, 0usize, 1.0f64);
        for n in 1..=200 {
            let p = press(n, on(100, 0));
            let start = p.iter().position(|&x| x != 0.0).unwrap();
            let end = p.iter().rposition(|&x| x != 0.0).unwrap();
            (latest, longest, smallest) = (latest.max(start), longest.max(end + 1 - start), smallest.min(p[start]));
            assert!(start <= 4 && end <= 35 && p[start] >= 0.3, "press {n}: {start} to {end}, {}", p[start]);
        }
        assert!(latest >= 3 && longest >= 27 && smallest < 0.65, "{latest} {longest} {smallest}");
        let half: f64 = (1..=200).map(|n| press(n, on(50, 0)).iter().zip(&exact).map(|(a, b)| (a - b).abs()).sum::<f64>()).sum();
        let full: f64 = (1..=200).map(|n| press(n, on(100, 0)).iter().zip(&exact).map(|(a, b)| (a - b).abs()).sum::<f64>()).sum();
        assert!(full > half * 1.4, "more at 100 than at 50: {full} against {half}");
    }

    /// A wandering knob stays inside its share, moves slowly with no jump, differs by rule and
    /// panel, and stands still while off.
    #[test]
    fn a_sloppy_knob_wanders_slowly_inside_its_share() {
        let on = Sloppy { on: true, amount_pct: 100, seed: 0 };
        let walk = |s: Sloppy, rule, k| (0..6000).map(|t| s.wander(rule, k, f64::from(t) / 100.0)).collect::<Vec<f64>>();
        let w = walk(on, 0, 0);
        let (lo, hi) = w.iter().fold((f64::MAX, f64::MIN), |(l, h), &x| (l.min(x), h.max(x)));
        assert!(lo >= -SLOPPY_WANDER && hi <= SLOPPY_WANDER && lo < -0.04 && hi > 0.04, "{lo} to {hi}");
        let step = w.windows(2).map(|x| (x[1] - x[0]).abs()).fold(0.0, f64::max);
        assert!(step < 0.002, "no jump: {step}");
        assert_ne!(w, walk(on, 1, 0));
        assert_ne!(w, walk(on, 0, 1));
        assert_ne!(w, walk(Sloppy { seed: 1, ..on }, 0, 0));
        let half = walk(Sloppy { amount_pct: 50, ..on }, 0, 0);
        assert!(w.iter().zip(&half).all(|(a, b)| (a / 2.0 - b).abs() < 1e-12), "half the amount, half the wander");
        assert!(walk(Sloppy { on: false, ..on }, 0, 0).iter().all(|&x| x == 0.0));
    }

    #[test]
    fn a_strike_out_of_range_is_refused() {
        assert!(strike(StrikeShape::Blip).errors().is_empty());
        assert!(RuleStrike { ms: 5.0, ..strike(StrikeShape::Blip) }.errors()[0].contains("strike.ms 5"));
        assert!(RuleStrike { depth: 1.5, ..strike(StrikeShape::Blip) }.errors()[0].contains("strike.depth 1.5"));
        assert!(Sloppy { amount_pct: 101, ..Default::default() }.validate().unwrap_err().contains("101"));
    }
}
