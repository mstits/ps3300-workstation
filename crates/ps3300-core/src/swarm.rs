//! Swarm and condensation: hold every key, put the 36 TEMPERAMENT pots and
//! three FINE controls on slow random walks, then drop the keys outside a
//! target chord while the walks shrink onto just intonation. Writes the walks
//! as a chain of trajectories, one per leg, because a single trajectory lasts
//! at most 60 s.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::cc::{NOTE_MAX, NOTE_MIN};
use crate::semantic::PartialSemanticPatch;
use crate::trajectory::{EasingCurve, MAX_DURATION_MS, NoteAction, NoteCluster, TrajectoryKeyframe, TrajectorySpec};

/// One leg of a walk: one trajectory, streamed at its full length.
pub const LEG_MS: u64 = 60_000;

/// A walk writes at most this many legs, so a walk stays inside a session's takes the way a
/// search_chain does.
pub const MAX_LEGS: usize = 8;

/// Fewest and most waypoints a leg is written with.
pub const KEYFRAMES_PER_LEG: (usize, usize) = (2, 60);

/// Half the spread of the walk at the start, in cents. A pitch-class pot
/// sounds from about -35 to +37 cents, so a wider cloud moves FINE too; the
/// walk moves both from the start.
pub const DEFAULT_SPREAD_START_CENTS: f32 = 300.0;

/// Half the spread left at the end: the intonation jitter that keeps a held
/// cloud alive after it has condensed.
pub const DEFAULT_SPREAD_END_CENTS: f32 = 3.0;

/// How far each keyframe's walk moves before the next, as a share of the
/// remaining spread. Below 1 keeps the walks slow; 1 would jump the full
/// spread every keyframe.
const STEP_SHARE: f32 = 0.25;

/// How far each keyframe's walk moves FINE, as a share of the spread, since
/// FINE spans +/-100 cents and the cloud must stay a few semitones wide
/// without running out of FINE travel.
const FINE_SHARE: f32 = 0.3;

/// A walk to write. The same seed writes the same path; a different seed
/// writes a different one.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SwarmWalk {
    /// The chord the cloud condenses onto, MIDI note numbers; folded into the
    /// keyboard range. Pitch classes outside it are walked back to equal
    /// temperament.
    pub chord: Vec<u8>,
    /// How many legs to walk; each leg is one trajectory of `LEG_MS`.
    pub legs: usize,
    /// Half the spread at the start, cents.
    pub spread_start_cents: f32,
    /// Half the spread at the end, cents.
    pub spread_end_cents: f32,
    /// Where each pitch class of the chord lands relative to equal
    /// temperament at the end, cents, C to B. This is the just intonation the
    /// cloud condenses onto.
    pub landing: [f32; 12],
    /// Waypoints per leg.
    pub keyframes_per_leg: usize,
    /// Seed for the walk's randomness.
    pub seed: u64,
    /// How long a leg lasts, milliseconds, clamped to a trajectory's range
    /// when the walk is written. The shipped leg is [`LEG_MS`]; a shorter one
    /// is for a probe, since the walk's shape is per keyframe, not per
    /// second, so the path is the same either way.
    #[serde(default = "SwarmWalk::default_leg_ms")]
    pub leg_ms: u64,
}

impl SwarmWalk {
    fn default_leg_ms() -> u64 {
        LEG_MS
    }
}

/// One leg of a written walk.
#[derive(Debug, Clone, PartialEq)]
pub struct WalkLeg {
    /// The leg's trajectory, ready to resolve against the live patch and
    /// stream at fine resolution.
    pub spec: TrajectorySpec,
    /// The cloud's half-width as the leg starts, cents.
    pub spread_cents: f32,
}

impl SwarmWalk {
    /// A walk with the shipped defaults: three-hundred cents of cloud at the
    /// start, three left at the end, twelve waypoints per leg.
    pub fn new(chord: Vec<u8>, legs: usize, landing: [f32; 12], seed: u64) -> Self {
        SwarmWalk {
            chord,
            legs,
            spread_start_cents: DEFAULT_SPREAD_START_CENTS,
            spread_end_cents: DEFAULT_SPREAD_END_CENTS,
            landing,
            keyframes_per_leg: 12,
            seed,
            leg_ms: LEG_MS,
        }
    }

    /// Write the walk: one trajectory per leg, walked in one pass so each
    /// pitch class's walk continues across legs. A leg before halfway holds
    /// every key; from halfway on it holds only the chord. Every leg ends by
    /// releasing its held notes, so the next leg's note-on is fresh.
    ///
    /// The pots are in cents to sound, before any pot law or tuning
    /// correction, and FINE is the walk's own part: the caller plans both for
    /// its synth. With two legs or more the cloud has landed when the last leg
    /// starts, so that leg holds the chord at the end's jitter. FINE takes
    /// `FINE_SHARE` of the spread and the pots the rest, so a key stays inside
    /// the spread around its landing.
    ///
    /// Legs are held to `MAX_LEGS` and waypoints to `KEYFRAMES_PER_LEG`, whatever the walk asks,
    /// so no walk asks for more memory than those take; `run_swarm` refuses past them.
    pub fn trajectories(&self) -> Vec<WalkLeg> {
        if self.legs == 0 {
            return Vec::new();
        }
        let walk_legs = self.legs.min(MAX_LEGS);
        let per_leg = self.keyframes_per_leg.clamp(KEYFRAMES_PER_LEG.0, KEYFRAMES_PER_LEG.1);
        let total = walk_legs * per_leg;
        let last = total - 1;
        let mut rng = Rng::new(self.seed);
        let (start, end) = (
            if self.spread_start_cents.is_finite() { self.spread_start_cents } else { DEFAULT_SPREAD_START_CENTS },
            if self.spread_end_cents.is_finite() { self.spread_end_cents } else { DEFAULT_SPREAD_END_CENTS },
        );
        // Walk position per panel per pitch class, and per panel for FINE,
        // kept in -1..=1 and stepped a share at a time so the walks stay slow.
        let mut pots = [[0.0f32; 12]; 3];
        let mut fine = [0.0f32; 3];
        let mut legs = Vec::with_capacity(walk_legs);
        let mut keyframes = Vec::with_capacity(per_leg);
        for leg in 0..walk_legs {
            keyframes.clear();
            for j in 0..per_leg {
                let g = leg * per_leg + j;
                let p = if total > 1 { g as f32 / last.max(1) as f32 } else { 0.0 };
                let narrowing = if walk_legs > 1 { (walk_legs - 1) * per_leg } else { last.max(1) };
                let closed = (g as f32 / narrowing as f32).min(1.0);
                let spread = lerp(start, end, closed);
                let mut target = PartialSemanticPatch::default();
                for panel in 0..3 {
                    let cell = target.panel_mut(panel);
                    let mut cents = [0.0f32; 12];
                    for class in 0..12 {
                        pots[panel][class] += STEP_SHARE * rng.signed();
                        pots[panel][class] = pots[panel][class].clamp(-1.0, 1.0);
                        // A chord pitch class condenses onto its offset; the
                        // rest walks back to equal temperament as the cloud
                        // shrinks.
                        let landing = landing_for(self, class);
                        cents[class] = lerp(0.0, landing, closed) + (1.0 - FINE_SHARE) * spread * pots[panel][class];
                    }
                    cell.temperament_cents = Some(cents);
                    fine[panel] += STEP_SHARE * rng.signed();
                    fine[panel] = fine[panel].clamp(-1.0, 1.0);
                    cell.fine_cents = Some(FINE_SHARE * spread * fine[panel]);
                }
                if j == 0 {
                    let notes = if p < 0.5 { every_key() } else { chord_notes(self) };
                    if !notes.is_empty() {
                        keyframes.push(TrajectoryKeyframe {
                            time_norm: 0.0,
                            easing: EasingCurve::Linear,
                            patch_target: target,
                            note_events: vec![hold_cluster(notes)],
                            physical: None,
                        });
                        continue;
                    }
                }
                keyframes.push(TrajectoryKeyframe {
                    time_norm: j as f32 / per_leg.max(1).saturating_sub(1) as f32,
                    easing: EasingCurve::Linear,
                    patch_target: target,
                    note_events: vec![],
                    physical: None,
                });
            }
            let index = leg + 1;
            legs.push(WalkLeg {
                spec: TrajectorySpec {
                    name: format!("swarm leg {index} of {walk_legs}"),
                    duration_ms: self.leg_ms.clamp(100, MAX_DURATION_MS),
                    keyframes: keyframes.clone(),
                    audition_notes: vec![],
                    release_notes_at_end: true,
                },
                spread_cents: spread_for(leg, walk_legs, start, end),
            });
        }
        legs
    }
}

/// The chord's pitch classes, deduplicated.
fn chord_classes(walk: &SwarmWalk) -> [bool; 12] {
    let mut classes = [false; 12];
    for &n in &walk.chord {
        classes[usize::from(n % 12)] = true;
    }
    classes
}

/// Where a pitch class lands: its offset when the chord includes it, zero
/// otherwise.
fn landing_for(walk: &SwarmWalk, class: usize) -> f32 {
    if chord_classes(walk)[class] {
        let v = walk.landing[class];
        if v.is_finite() {
            v
        } else {
            0.0
        }
    } else {
        0.0
    }
}

/// Every key on the keyboard, low to high.
fn every_key() -> Vec<u8> {
    (NOTE_MIN..=NOTE_MAX).collect()
}

/// The walk's chord, folded into the keyboard range and deduplicated.
fn chord_notes(walk: &SwarmWalk) -> Vec<u8> {
    let mut notes: Vec<u8> = Vec::with_capacity(walk.chord.len());
    for &n in &walk.chord {
        let n = crate::trajectory::fold_note(n.min(127));
        if !notes.contains(&n) {
            notes.push(n);
        }
    }
    notes
}

fn hold_cluster(notes: Vec<u8>) -> NoteCluster {
    NoteCluster { notes, velocity: 96, action: NoteAction::Hold }
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t.clamp(0.0, 1.0)
}

/// The half-width a leg starts at. It narrows to the next leg's through the
/// leg, and the last of two or more legs holds it.
fn spread_for(leg: usize, legs: usize, start: f32, end: f32) -> f32 {
    let p = if legs > 1 { leg as f32 / legs.saturating_sub(1) as f32 } else { 0.0 };
    lerp(start, end, p)
}

/// A small deterministic generator: xorshift64. No external dependency; the
/// same seed walks the same path.
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        // Nonzero without clobbering bits: `| 1` erases a one-step seed difference, seeds 7
        // and 8 landed on the same state and walked the same path.
        let s = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
        Rng(if s == 0 { 1 } else { s })
    }

    fn step(&mut self) -> u64 {
        let x = self.0;
        let t = x ^ (x << 13);
        let y = t ^ (t >> 7);
        let z = y ^ (y << 17);
        self.0 = z;
        z
    }

    /// A uniform value in -1..=1.
    fn signed(&mut self) -> f32 {
        let u = (self.step() >> 11) as f64 / (1u64 << 53) as f64;
        let s = u * 2.0 - 1.0;
        if s.is_finite() {
            s as f32
        } else {
            0.0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c_major() -> Vec<u8> {
        vec![48, 55, 60, 64, 67]
    }

    fn walk(legs: usize, seed: u64) -> SwarmWalk {
        let mut landing = [0.0f32; 12];
        landing[0] = -13.7;
        landing[4] = 5.9;
        landing[7] = -7.8;
        SwarmWalk::new(c_major(), legs, landing, seed)
    }

    /// Fails with `legs == 0` written as one empty trajectory, or with the
    /// leg length taken from `LEG_MS` without clamping.
    #[test]
    fn a_walk_lists_one_trajectory_per_leg_at_the_shipped_length() {
        let legs = walk(3, 7).trajectories();
        assert_eq!(legs.len(), 3);
        for (index, leg) in legs.iter().enumerate() {
            assert_eq!(leg.spec.duration_ms, LEG_MS);
            assert_eq!(leg.spec.keyframes.len(), 12, "the shipped waypoints per leg");
            assert!(leg.spec.keyframes[0].time_norm <= 1.0 && leg.spec.keyframes[0].time_norm >= 0.0);
            assert_eq!(leg.spec.name, format!("swarm leg {} of 3", index + 1));
        }
        assert!(walk(0, 7).trajectories().is_empty(), "no legs, no walk");
    }

    /// A walk that asks for more legs and waypoints than any walk plays is written at the most.
    /// Fails with the two taken as asked, whose product overflows.
    #[test]
    fn a_walk_is_held_to_its_most_legs_and_waypoints() {
        let mut w = walk(usize::MAX, 7);
        w.keyframes_per_leg = usize::MAX;
        let legs = w.trajectories();
        assert_eq!(legs.len(), MAX_LEGS);
        assert!(legs.iter().all(|l| l.spec.keyframes.len() == KEYFRAMES_PER_LEG.1));
        assert_eq!(legs[0].spec.name, format!("swarm leg 1 of {MAX_LEGS}"));
    }

    /// Fails when a leg's length is taken unclamped, or when a probe's leg is
    /// stretched past a trajectory's cap: the walk's shape is per keyframe,
    /// so a short leg is a probe and a long one is only the cap.
    #[test]
    fn a_leg_lasts_leg_ms_clamped_to_a_trajectorys_range() {
        let mut w = walk(2, 7);
        w.leg_ms = 1500;
        assert_eq!(w.trajectories()[0].spec.duration_ms, 1500);
        w.leg_ms = 5;
        assert_eq!(w.trajectories()[0].spec.duration_ms, 100, "the trajectory's own floor");
        w.leg_ms = 600_000;
        assert_eq!(w.trajectories()[0].spec.duration_ms, MAX_DURATION_MS, "the trajectory's cap");
    }

    /// Fails when the generator draws from the wall clock or from a fresh
    /// generator per leg instead of one seeded generator over the walk.
    #[test]
    fn the_same_seed_walks_the_same_path_and_a_other_one_does_not() {
        let a = walk(3, 7).trajectories();
        let b = walk(3, 7).trajectories();
        assert_eq!(a, b);
        let c = walk(3, 8).trajectories();
        assert_ne!(a[0].spec, c[0].spec, "a different seed, a different path");
    }

    /// Fails with the spread advancing per keyframe inside the last leg's
    /// `spread_cents`, or reversed.
    #[test]
    fn the_cloud_shrinks_from_start_to_end_spread() {
        let legs = walk(5, 7).trajectories();
        let widths: Vec<f32> = legs.iter().map(|l| l.spread_cents).collect();
        assert_eq!(widths[0], DEFAULT_SPREAD_START_CENTS);
        assert_eq!(*widths.last().unwrap(), DEFAULT_SPREAD_END_CENTS);
        for w in widths.windows(2) {
            assert!(w[1] < w[0], "the cloud only shrinks");
        }
    }

    /// Through the whole last leg a key, pot and FINE together, stays inside
    /// the end's spread around its landing. Fails with the cloud still
    /// shrinking through that leg, or with FINE's share added on top.
    #[test]
    fn the_chord_lands_on_its_offsets_and_the_rest_centers() {
        for seed in 0..20 {
            let legs = walk(6, seed).trajectories();
            for k in &legs.last().unwrap().spec.keyframes {
                for panel in 0..3 {
                    let mut target = k.patch_target.clone();
                    let cell = target.panel_mut(panel);
                    let fine = cell.fine_cents.unwrap();
                    for (class, pot) in cell.temperament_cents.unwrap().iter().enumerate() {
                        let expected = if class == 0 { -13.7 } else if class == 4 { 5.9 } else if class == 7 { -7.8 } else { 0.0 };
                        let off = pot + fine - expected;
                        assert!(off.abs() <= DEFAULT_SPREAD_END_CENTS + 1e-3, "seed {seed} class {class} panel {panel} at {}: {off} off", k.time_norm);
                    }
                }
            }
        }
    }

    /// Fails when every leg holds every key, or when the narrow legs hold
    /// notes outside the chord.
    #[test]
    fn a_leg_before_halfway_holds_every_key_and_from_there_on_the_chord() {
        let legs = walk(4, 7).trajectories();
        let held = |leg: &WalkLeg| leg.spec.keyframes[0].note_events[0].notes.clone();
        assert_eq!(held(&legs[0]).len(), 49, "C3 to C7 is 49 keys");
        assert_eq!(held(&legs[1]).len(), 49);
        let narrow = held(&legs[2]);
        assert_eq!(narrow, vec![48, 55, 60, 64, 67]);
        assert_eq!(held(&legs[3]), narrow);
        assert_eq!(legs[0].spec.keyframes[0].note_events[0].action, crate::trajectory::NoteAction::Hold);
    }

    /// Fails when a degenerate waypoint count is taken literally, or when a
    /// NaN spread survives into a keyframe.
    #[test]
    fn degenerate_inputs_are_sanitized() {
        let mut w = walk(2, 7);
        w.keyframes_per_leg = 1;
        let legs = w.trajectories();
        assert_eq!(legs[0].spec.keyframes.len(), 2, "at least two waypoints, so a leg travels");
        w.keyframes_per_leg = 0;
        assert_eq!(w.trajectories()[0].spec.keyframes.len(), 2);
        w.keyframes_per_leg = 5;
        w.spread_start_cents = f32::NAN;
        let legs = w.trajectories();
        for leg in &legs {
            for k in &leg.spec.keyframes {
                for panel in 0..3 {
                    let mut target = k.patch_target.clone();
                    let cell = target.panel_mut(panel);
                    assert!(cell.fine_cents.is_none_or(|f| f.is_finite()));
                    if let Some(cents) = cell.temperament_cents {
                        assert!(cents.iter().all(|c| c.is_finite()), "a NaN spread must not survive");
                    }
                }
            }
        }
    }

    /// Fails when a keyframe carries only `all_panels` and no per-panel
    /// cells, so a caller tuning one panel cannot read the others back.
    #[test]
    fn every_keyframe_names_three_panel_cells() {
        let legs = walk(2, 7).trajectories();
        for leg in &legs {
            for k in &leg.spec.keyframes {
                assert!(k.patch_target.all_panels.is_none());
                for panel in 0..3 {
                    let mut target = k.patch_target.clone();
                    let cell = target.panel_mut(panel);
                    assert!(cell.temperament_cents.is_some());
                    assert!(cell.fine_cents.is_some());
                }
            }
        }
    }

    /// Fails when the walk's first keyframe holds nothing, or when a leg
    /// leaves its held notes unreleased.
    #[test]
    fn every_leg_releases_its_notes_at_its_end() {
        let legs = walk(3, 7).trajectories();
        for leg in &legs {
            assert!(leg.spec.release_notes_at_end);
            let last = leg.spec.keyframes.last().unwrap();
            assert!(last.note_events.is_empty(), "only the first keyframe holds; the end releases");
        }
    }

}
