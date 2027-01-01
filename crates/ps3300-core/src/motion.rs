//! Motion on a policy rule: the engine's own movement, added to the value the rule reads from the
//! voice, the keys or the clock. A rule with a motion never stands still, and what drives it (the
//! voice's level, the mouth, the keys) sets how fast and how far it moves while it runs.
//!
//! Every shape is a function of the motion's phase, in cycles, and of its seed, so a run given the
//! same inputs makes the same moves. The phase is summed tick by tick at the rate of that tick: a
//! rate that changes bends the motion and never jumps it. `Chaos` is the one shape with more
//! state, a point on the Lorenz attractor.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::policy::{PolicyInput, PolicyInputs};

/// Rates allowed, cycles a second: 50 is half the engine's 100 ticks, so a step still holds for two.
pub const MOTION_RATE_HZ: (f32, f32) = (0.01, 50.0);
/// How long the rate and the depth take to follow what drives them, s. A driver that goes absent (a
/// silent voice has no formants) falls back to rest this fast.
const DRIVE_TAU_S: f64 = 0.05;
/// A motion not stepped for longer than this, s, goes on from where it stopped.
const LONGEST_STEP_S: f64 = 0.1;
/// The Lorenz system at its usual constants turns about once in this much of its own time.
const LORENZ_TURN: f64 = 0.75;
/// The longest step the Lorenz equations are summed at, in their own time.
const LORENZ_STEP: f64 = 0.005;

/// The path a motion takes between -1 and 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MotionShape {
    /// Round and round, each panel a third of a cycle after the one before.
    Sine,
    /// A new random value every cycle, held between, as a sample and hold does.
    Steps,
    /// The same random values with a smooth glide from each to the next.
    Glide,
    /// All the way down or all the way up at random, a new choice every cycle: on a volume it chops.
    Chop,
    /// The Lorenz attractor, about one loop a cycle: it circles one side, then flips to the other,
    /// and never repeats. Each panel follows its own axis, so the panels move together and apart.
    Chaos,
}

/// What sets a motion's rate or depth while it runs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MotionDrive {
    /// What it reads: an input of the voice, the keys, the time or the synth, but not one that needs
    /// band_hz, voice_match, or a reading of the note being sung.
    pub input: PolicyInput,
    /// Input values [a, b]: at rest at a, driven in full at b; a may be above b.
    pub from: [f32; 2],
}

impl MotionDrive {
    /// How far it drives, 0 at rest to 1 in full. `None` while the input reads nothing, which
    /// drives as rest does.
    pub(crate) fn share(&self, inputs: &PolicyInputs) -> Option<f64> {
        let [a, b] = self.from.map(f64::from);
        self.input.read(inputs, None).map(|x| ((x - a) / (b - a)).clamp(0.0, 1.0))
    }
}

/// A motion added to a rule's value.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RuleMotion {
    /// sine, steps, glide, chop or chaos.
    pub shape: MotionShape,
    /// Cycles a second at rest and driven in full, each 0.01 to 50. Between them the rate moves in
    /// octaves.
    pub rate_hz: [f32; 2],
    /// How far it swings either side of the rule's value at rest and driven in full, as a share of
    /// half the rule's range, each 0 to 1. At 1, from the middle of the range, it reaches both ends.
    pub depth: [f32; 2],
    /// What moves the rate from rest to full. Left out, it stays at rest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rate_by: Option<MotionDrive>,
    /// What moves the depth from rest to full. Left out, it stays at rest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub depth_by: Option<MotionDrive>,
    /// Which random path it takes. Rules with one shape, seed and drive move as one. Default 0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seed: Option<u32>,
}

impl RuleMotion {
    /// What is wrong with it, for the rule's own list.
    pub(crate) fn errors(&self) -> Vec<String> {
        let mut errors = Vec::new();
        for r in self.rate_hz {
            if !(MOTION_RATE_HZ.0..=MOTION_RATE_HZ.1).contains(&r) {
                errors.push(format!("motion.rate_hz {r} is outside {} to {}", MOTION_RATE_HZ.0, MOTION_RATE_HZ.1));
            }
        }
        for d in self.depth {
            if !(0.0..=1.0).contains(&d) {
                errors.push(format!("motion.depth {d} is outside 0 to 1"));
            }
        }
        for (name, drive) in [("rate_by", &self.rate_by), ("depth_by", &self.depth_by)] {
            let Some(d) = drive else { continue };
            if !(d.from[0].is_finite() && d.from[1].is_finite()) || d.from[0] == d.from[1] {
                errors.push(format!("motion.{name}.from {:?} needs two different finite values", d.from));
            }
            if d.input.needs_more_than_a_tick() {
                errors.push(format!("motion.{name}.input {:?} cannot drive a motion; read a level, a formant, the keys or the time", d.input));
            }
        }
        errors
    }

    /// The inputs that drive it.
    pub(crate) fn inputs(&self) -> impl Iterator<Item = PolicyInput> + '_ {
        [&self.rate_by, &self.depth_by].into_iter().flatten().map(|d| d.input)
    }
}

/// Where an outside MIDI clock is.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct ClockBeat {
    /// Beats since its start, whole on the beat.
    pub at: f64,
    pub bpm: f64,
}

/// Cycles a beat a motion may lock to: a cycle in 16 bars of four to 16 in a beat.
const CYCLES_A_BEAT: (f64, f64) = (1.0 / 64.0, 16.0);
/// A clock's estimate may step back this share of a cycle; the motion waits for it. Further back is
/// the next cycle.
const CLOCK_BACK: f64 = 0.25;

/// Cycles a beat for a motion that wants `hz`: the nearest doubling or halving of one.
fn cycles_a_beat(hz: f64, bpm: f64) -> f64 {
    (hz * 60.0 / bpm).log2().round().exp2().clamp(CYCLES_A_BEAT.0, CYCLES_A_BEAT.1)
}

/// Where a motion is.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct MotionState {
    /// Cycles since the start.
    phase: f64,
    /// The clock's last beat and the cycles a beat the motion turns at, while it follows one.
    locked: Option<(f64, f64)>,
    last_t: Option<f64>,
    rate_drive: f64,
    depth_drive: f64,
    lorenz: Option<[f64; 3]>,
}

impl MotionState {
    /// Step to `now_s`. `push`, 0 to 1, lifts both drives that share of the way to full from
    /// wherever the inputs have them (`push`, the module).
    pub(crate) fn step(&mut self, m: &RuleMotion, now_s: f64, inputs: &PolicyInputs, push: f64) {
        let dt = self.last_t.map_or(0.0, |t| (now_s - t).clamp(0.0, LONGEST_STEP_S));
        let ease = if self.last_t.is_none() { 1.0 } else { 1.0 - (-dt / DRIVE_TAU_S).exp() };
        self.last_t = Some(now_s);
        let asked = |d: &Option<MotionDrive>| d.as_ref().and_then(|d| d.share(inputs)).unwrap_or(0.0);
        let target = |d: &Option<MotionDrive>| asked(d) + (1.0 - asked(d)) * push;
        self.rate_drive += ease * (target(&m.rate_by) - self.rate_drive);
        self.depth_drive += ease * (target(&m.depth_by) - self.depth_drive);
        let [slow, fast] = m.rate_hz.map(|r| f64::from(r).log2());
        let hz = (slow + self.rate_drive * (fast - slow)).exp2();
        let cycles = match inputs.clock.filter(|c| c.bpm > 0.0) {
            Some(c) => self.cycles_on_the_beat(hz, c),
            None => {
                self.locked = None;
                dt * hz
            }
        };
        self.phase += cycles;
        if m.shape == MotionShape::Chaos {
            let mut p = self.lorenz.unwrap_or_else(|| {
                // Started apart by the seed, then run on to the attractor.
                let mut p = [1.0 + noise(m.seed(), 0), 1.0 + noise(m.seed(), 1), 25.0 + noise(m.seed(), 2)];
                lorenz(&mut p, 10.0);
                p
            });
            lorenz(&mut p, cycles * LORENZ_TURN);
            self.lorenz = Some(p);
        }
    }

    /// How far to turn so the cycles begin on the clock's beats and their divisions. The rate moves
    /// in doublings, each taken where a cycle of both rates begins, so no cycle is cut short.
    fn cycles_on_the_beat(&mut self, hz: f64, clock: ClockBeat) -> f64 {
        let want = cycles_a_beat(hz, clock.bpm);
        let n = match self.locked {
            Some((was, n)) if n != want && (was * n.min(want)).floor() == (clock.at * n.min(want)).floor() => n,
            _ => want,
        };
        self.locked = Some((clock.at, n));
        let ahead = (clock.at * n).rem_euclid(1.0) - self.phase.rem_euclid(1.0);
        match ahead {
            a if a >= 0.0 => a,
            a if a > -CLOCK_BACK => 0.0,
            a => a + 1.0,
        }
    }

    /// The swing for output `k` of the rule, -1 to 1, already scaled by the depth.
    pub(crate) fn swing(&self, m: &RuleMotion, k: usize) -> f64 {
        let seed = m.seed() ^ ((k as u64 + 1) << 32);
        let cycle = self.phase.floor();
        let (n, part) = (cycle as u64, self.phase - cycle);
        let wave = match m.shape {
            MotionShape::Sine => (std::f64::consts::TAU * (self.phase - k as f64 / 3.0)).sin(),
            MotionShape::Steps => noise(seed, n),
            MotionShape::Glide => {
                let (a, b) = (noise(seed, n), noise(seed, n + 1));
                a + (b - a) * part * part * (3.0 - 2.0 * part)
            }
            MotionShape::Chop => {
                if noise(seed, n) < 0.0 {
                    -1.0
                } else {
                    1.0
                }
            }
            MotionShape::Chaos => self.lorenz.map_or(0.0, |[x, y, z]| [x / 20.0, y / 27.0, (z - 25.0) / 23.0][k % 3].clamp(-1.0, 1.0)),
        };
        wave * self.depth(m)
    }

    /// How far it may swing either way now, as a share of half the rule's range.
    pub(crate) fn depth(&self, m: &RuleMotion) -> f64 {
        let [rest, full] = m.depth.map(f64::from);
        rest + self.depth_drive * (full - rest)
    }
}

impl RuleMotion {
    fn seed(&self) -> u64 {
        u64::from(self.seed.unwrap_or(0))
    }
}

/// The `n`th value of path `seed`, even between -1 and 1: splitmix64 of the two.
pub(crate) fn noise(seed: u64, n: u64) -> f64 {
    let mut z = seed.wrapping_mul(0xD6E8_FEB8_6659_FD93).wrapping_add(n.wrapping_add(1).wrapping_mul(0x9E37_79B9_7F4A_7C15));
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^= z >> 31;
    (z >> 11) as f64 / (1u64 << 52) as f64 - 1.0
}

/// Run the Lorenz equations (sigma 10, rho 28, beta 8/3) on by `time`.
fn lorenz(p: &mut [f64; 3], time: f64) {
    let steps = (time / LORENZ_STEP).ceil();
    let h = if steps > 0.0 { time / steps } else { return };
    let slope = |[x, y, z]: [f64; 3]| [10.0 * (y - x), x * (28.0 - z) - y, x * y - 8.0 / 3.0 * z];
    let along = |p: [f64; 3], d: [f64; 3], h: f64| std::array::from_fn(|i| p[i] + h * d[i]);
    for _ in 0..steps as u64 {
        let a = slope(*p);
        let b = slope(along(*p, a, h));
        *p = std::array::from_fn(|i| p[i] + h * (a[i] + b[i]) / 2.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn motion(shape: MotionShape) -> RuleMotion {
        RuleMotion { shape, rate_hz: [4.0, 4.0], depth: [1.0, 1.0], rate_by: None, depth_by: None, seed: None }
    }

    /// Swings of outputs 0 to 2 over `seconds` at 100 ticks a second.
    fn run(m: &RuleMotion, seconds: f64, inputs: &PolicyInputs) -> Vec<[f64; 3]> {
        let mut s = MotionState::default();
        (0..(seconds * 100.0) as u32)
            .map(|k| {
                s.step(m, f64::from(k) / 100.0, inputs, 0.0);
                [0, 1, 2].map(|o| s.swing(m, o))
            })
            .collect()
    }

    /// Every shape stays inside -1 to 1, uses most of it on every panel, repeats for one seed and
    /// differs for another.
    #[test]
    fn every_shape_fills_its_swing_and_repeats_by_seed() {
        let none = PolicyInputs::default();
        for shape in [MotionShape::Sine, MotionShape::Steps, MotionShape::Glide, MotionShape::Chop, MotionShape::Chaos] {
            let m = motion(shape);
            let a = run(&m, 60.0, &none);
            for o in 0..3 {
                let (lo, hi) = a.iter().fold((f64::MAX, f64::MIN), |(l, h), x| (l.min(x[o]), h.max(x[o])));
                assert!(lo >= -1.0 && hi <= 1.0 && lo < -0.75 && hi > 0.75, "{shape:?} on output {o}: {lo} to {hi}");
            }
            assert_eq!(a, run(&m, 60.0, &none), "{shape:?} repeats");
            if shape != MotionShape::Sine {
                assert_ne!(a, run(&RuleMotion { seed: Some(1), ..m }, 60.0, &none), "{shape:?} takes another path by seed");
            }
        }
    }

    /// Under a clock every step lands on the beat or a division of it, near the rate asked for,
    /// also as the voice drives the rate up, and an unsteady estimate makes no extra step.
    #[test]
    fn steps_land_on_the_clocks_beats() {
        let bpm = 132.0;
        let by = Some(MotionDrive { input: PolicyInput::VoiceLevelDbfs, from: [-60.0, -20.0] });
        let m = RuleMotion { rate_hz: [2.0, 9.0], rate_by: by, ..motion(MotionShape::Steps) };
        let mut s = MotionState::default();
        let (mut last, mut steps) = (f64::NAN, Vec::new());
        for k in 0..3000u32 {
            let t = f64::from(k) / 100.0;
            // 0.4 ms to and fro, as ticks come.
            let at = (t + 0.0004 * f64::from(k % 2)) * bpm / 60.0 + 0.3;
            let level = if k < 1500 { -70.0 } else { -10.0 };
            s.step(&m, t, &PolicyInputs { level_dbfs: Some(level), clock: Some(ClockBeat { at, bpm }), ..Default::default() }, 0.0);
            let v = s.swing(&m, 0);
            if k > 0 && v != last {
                steps.push((t, at));
            }
            last = v;
        }
        let tick = 0.0105 * bpm / 60.0;
        for (t, at) in &steps {
            let past = (at * 4.0).rem_euclid(1.0) / 4.0;
            assert!(past <= tick, "a step at beat {at:.3}, {past:.3} past a quarter of one ({t} s)");
        }
        // 2 a second is nearest 2.2, one a beat; 9 is nearest 8.8, four.
        let slow = steps.iter().filter(|(t, _)| *t < 15.0).count();
        let fast = steps.iter().filter(|(t, _)| *t >= 16.0).count();
        assert!((32..=34).contains(&slow) && (121..=125).contains(&fast), "{slow} and {fast}");
    }

    /// Steps hold for a cycle and jump; a glide passes through the same values with no jump.
    #[test]
    fn steps_hold_and_a_glide_does_not_jump() {
        let none = PolicyInputs::default();
        let biggest = |x: &[[f64; 3]]| x.windows(2).map(|w| (w[1][0] - w[0][0]).abs()).fold(0.0, f64::max);
        let steps = run(&motion(MotionShape::Steps), 10.0, &none);
        let moves = steps.windows(2).filter(|w| w[0][0] != w[1][0]).count();
        assert!((38..=40).contains(&moves), "4 a second for 10 s: {moves}");
        assert!(biggest(&steps) > 1.0, "{}", biggest(&steps));
        // Half a cycle at most 2 apart, steepest 1.5 times the mean: 2 x 1.5 over 25 ticks.
        let glide = run(&motion(MotionShape::Glide), 10.0, &none);
        assert!(biggest(&glide) < 0.13, "{}", biggest(&glide));
    }

    /// The voice speeds a motion up and widens it, and both fall back to rest when it stops.
    #[test]
    fn what_drives_it_sets_the_rate_and_the_depth() {
        let by = |from| Some(MotionDrive { input: PolicyInput::VoiceLevelDbfs, from });
        let m = RuleMotion { rate_hz: [1.0, 16.0], depth: [0.25, 1.0], rate_by: by([-60.0, -20.0]), depth_by: by([-60.0, -20.0]), ..motion(MotionShape::Steps) };
        let at = |level: f32| PolicyInputs { level_dbfs: Some(level), ..Default::default() };
        let moves = |x: &[[f64; 3]]| x.windows(2).filter(|w| w[0][0] != w[1][0]).count();
        let widest = |x: &[[f64; 3]]| x.iter().map(|v| v[0].abs()).fold(0.0, f64::max);
        let (quiet, half, loud) = (run(&m, 20.0, &at(-70.0)), run(&m, 20.0, &at(-40.0)), run(&m, 20.0, &at(-10.0)));
        assert!(moves(&quiet) < 21 && moves(&loud) > 250, "{} and {}", moves(&quiet), moves(&loud));
        assert!(widest(&quiet) <= 0.25 && widest(&loud) > 0.9, "{} and {}", widest(&quiet), widest(&loud));
        // Halfway in octaves between 1 and 16 is 4 a second; the depth it moves by changes too, so
        // counted on whole cycles.
        let mut s = MotionState::default();
        (0..2001).for_each(|k| s.step(&m, f64::from(k) / 100.0, &at(-40.0), 0.0));
        assert!((s.phase - 80.0).abs() < 0.1, "{} cycles in 20 s", s.phase);
        assert!(widest(&half) > 0.5 && widest(&half) < 0.65, "{}", widest(&half));
        (2001..2101).for_each(|k| s.step(&m, f64::from(k) / 100.0, &PolicyInputs::default(), 0.0));
        assert!(s.rate_drive < 1e-6 && s.depth_drive < 1e-6, "silence rests it");
    }
}
