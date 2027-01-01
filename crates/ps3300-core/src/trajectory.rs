//! Time-evolving gestures: sparse keyframes resolved into full patches and
//! sampled at any normalised time.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::cc::{NOTE_MAX, NOTE_MIN};
use crate::curves::{Conversion, PhysicalPatch, resolve_physical};
use crate::hardware::CcTarget;
use crate::run_mixer::Change;
use crate::semantic::{PartialSemanticPatch, SemanticPatch};
use crate::state::SynthEngineState;

pub const MIN_DURATION_MS: u64 = 100;
pub const MAX_DURATION_MS: u64 = 60_000;

/// Curve used to approach a keyframe from the previous one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EasingCurve {
    /// Constant rate.
    #[default]
    Linear,
    /// Slow start, fast middle, slow landing. Best for swells and pitch glides.
    EaseInOutCubic,
    /// Starts almost still, then rushes in. Good for risers.
    ExponentialIn,
    /// Leaps away, then settles. Good for impacts and filter snaps.
    ExponentialOut,
    /// Fast start, gentle landing (quadratic). Matches an analog portamento
    /// glide: a measured rave lead's swoop fits it within 0.3 semitone.
    EaseOutQuad,
    /// Hold the previous patch until the boundary. Useful for discrete control tests.
    Step,
}

impl EasingCurve {
    /// Map linear progress `0..=1` to eased progress `0..=1` (endpoints exact).
    pub fn apply(self, t: f32) -> f32 {
        if t <= 0.0 {
            return 0.0;
        }
        if t >= 1.0 {
            return 1.0;
        }
        match self {
            EasingCurve::Linear => t,
            EasingCurve::Step => 0.0,
            EasingCurve::EaseInOutCubic => {
                if t < 0.5 {
                    4.0 * t * t * t
                } else {
                    1.0 - (-2.0 * t + 2.0).powi(3) / 2.0
                }
            }
            EasingCurve::ExponentialIn => (2f32.powf(10.0 * t) - 1.0) / 1023.0,
            EasingCurve::ExponentialOut => (1.0 - 2f32.powf(-10.0 * t)) / (1.0 - 2f32.powi(-10)),
            EasingCurve::EaseOutQuad => 1.0 - (1.0 - t) * (1.0 - t),
        }
    }
}

/// Shortest and longest note swoop.
pub const SWOOP_MIN_MS: u64 = 20;
pub const SWOOP_MAX_MS: u64 = 5_000;

fn swoop_easing() -> EasingCurve {
    EasingCurve::EaseOutQuad
}

/// An ordinary audition can start a pitch glide on all three panels.
/// Each panel's COARSE starts `semitones` away from where it sits and
/// glides back over `time_ms`. It replaces a GEG cord into EXT FREQ CONTROL.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct NoteSwoop {
    /// Start offset in semitones, -7.0 to +7.0. Positive starts above the
    /// note and glides down. COARSE moves in steps of about 0.11 semitone and
    /// stops at +/-7 overall, so a panel already sitting at +7 cannot go higher.
    pub semitones: f32,
    /// Glide time in ms, 20 to 5000.
    pub time_ms: u64,
    /// Glide shape. Default ease_out_quad: fast at first with a gentle
    /// landing, like an analog portamento.
    #[serde(default = "swoop_easing")]
    pub easing: EasingCurve,
}

impl NoteSwoop {
    /// Clamp to what COARSE and the tick rate can do. `None` when it would do nothing.
    pub fn sanitised(self) -> Option<NoteSwoop> {
        let semitones = if self.semitones.is_finite() { self.semitones.clamp(-7.0, 7.0) } else { 0.0 };
        (semitones.abs() >= 0.05).then_some(NoteSwoop {
            semitones,
            time_ms: self.time_ms.clamp(SWOOP_MIN_MS, SWOOP_MAX_MS),
            easing: self.easing,
        })
    }

    /// Offset in semitones `elapsed_ms` after the note: `semitones` at 0, 0 at the end.
    pub fn offset_at(&self, elapsed_ms: u64) -> f32 {
        let t = elapsed_ms as f32 / self.time_ms.max(1) as f32;
        self.semitones * (1.0 - self.easing.apply(t))
    }
}

/// What to do with a set of notes when its time arrives.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum NoteAction {
    /// Note-on and keep holding (drone).
    #[default]
    Hold,
    /// Note-off for the listed notes.
    Release,
    /// Note-off for every note this trajectory is holding.
    ReleaseAll,
}

/// A chord to start or stop at a keyframe.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NoteCluster {
    /// MIDI note numbers. The PS-3010 keyboard spans 48 (C3) to 96 (C7); notes
    /// outside are folded by octaves into that range.
    #[serde(default)]
    pub notes: Vec<u8>,
    /// Note-on velocity 1-127 (default 96).
    #[serde(default = "default_velocity")]
    pub velocity: u8,
    /// hold (note-on), release (note-off for these notes) or release_all.
    #[serde(default)]
    pub action: NoteAction,
}

fn default_velocity() -> u8 {
    96
}

/// A note cluster scheduled at an absolute normalised time.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TrajectoryNoteEvent {
    /// When to fire, 0.0 (start) to 1.0 (end).
    pub time_norm: f32,
    /// MIDI notes, folded into 48..=96.
    #[serde(default)]
    pub notes: Vec<u8>,
    /// Note-on velocity 1-127 (default 96).
    #[serde(default = "default_velocity")]
    pub velocity: u8,
    /// hold, release or release_all.
    #[serde(default)]
    pub action: NoteAction,
    /// Panel 1 (LEFT), 2 (CENTER) or 3 (RIGHT) to play only that panel; unset plays all three. Needs
    /// multi-channel MIDI mode; refused in single-channel mode, where every panel hears every note.
    /// release or release_all with a panel ends only notes started on that panel; without one they end
    /// the matching notes on every panel.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub panel: Option<u8>,
}

/// One waypoint of a trajectory.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TrajectoryKeyframe {
    /// Position in the gesture, 0.0 (start) to 1.0 (end).
    pub time_norm: f32,
    /// Curve used to travel from the previous keyframe to this one.
    #[serde(default)]
    pub easing: EasingCurve,
    /// Sparse patch reached at this keyframe. Unset fields carry over from the
    /// previous keyframe (or the live patch for the first one).
    #[serde(default, alias = "patch")]
    pub patch_target: PartialSemanticPatch,
    /// Chords to hold or release when this keyframe is reached.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub note_events: Vec<NoteCluster>,
    /// Settings in physical units (cutoff_hz, reso_1_hz, mg1_rate_hz, em_release_ms, sg_mod_mg1_cents ...), same
    /// shape as apply_semantic_patch.physical, "key" included: cutoff_hz is read on that key, default 57 (A3), not on
    /// the notes this keyframe holds. Turned into knobs through this unit's measured curves and merged into
    /// patch_target; a knob and its physical field at the same level are refused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub physical: Option<PhysicalPatch>,
}

impl TrajectoryKeyframe {
    /// The keyframe's knob patch with its physical settings folded in.
    pub fn knob_target(&self) -> Result<(PartialSemanticPatch, Vec<Conversion>), TrajectoryError> {
        match &self.physical {
            None => Ok((self.patch_target.clone(), Vec::new())),
            Some(p) => resolve_physical(&self.patch_target, p).map_err(TrajectoryError::Physical),
        }
    }
}

/// A complete time-evolving gesture.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TrajectorySpec {
    /// Display name, e.g. "Cluster to Chord".
    pub name: String,
    /// Total length in milliseconds, 100 to 60000.
    pub duration_ms: u64,
    /// Waypoints; sorted by time_norm before playback. Continuous parameters
    /// are interpolated between them at 100 Hz, switches and selectors flip
    /// when their keyframe is reached.
    pub keyframes: Vec<TrajectoryKeyframe>,
    /// Extra note events at arbitrary times, in addition to keyframe note_events.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub audition_notes: Vec<TrajectoryNoteEvent>,
    /// Release every held note when the trajectory ends (default true).
    #[serde(default = "default_true")]
    pub release_notes_at_end: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum TrajectoryError {
    #[error("trajectory has no keyframes")]
    NoKeyframes,
    #[error("keyframe time_norm {0} is not a finite number")]
    BadTime(f32),
    #[error("note event panel {0} is not 1, 2 or 3")]
    BadPanel(u8),
    #[error(
        "note event panels need multi-channel MIDI mode; the synth is in single-channel mode, where every panel \
         hears every note. Remove the panel fields, or switch the synth to multi-channel mode"
    )]
    PanelNeedsMultiChannel,
    #[error("keyframe physical settings: {0}")]
    Physical(String),
}

/// Fold a note into the keyboard range by octaves.
pub fn fold_note(note: u8) -> u8 {
    let mut n = note.min(127);
    while n < NOTE_MIN {
        n += 12;
    }
    while n > NOTE_MAX {
        n -= 12;
    }
    n
}

/// A scheduled note event after resolution.
#[derive(Debug, Clone, PartialEq)]
pub struct ScheduledNotes {
    pub time_norm: f32,
    pub cluster: NoteCluster,
    /// Zero-based panel (0 LEFT, 1 CENTER, 2 RIGHT); `None` is every panel.
    pub panel: Option<u8>,
}

/// A trajectory with every keyframe expanded to a full patch.
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedTrajectory {
    pub name: String,
    pub duration_ms: u64,
    pub release_notes_at_end: bool,
    // Union of the fields named by any keyframe, including explicit holds.
    panel_fields: [u128; 3],
    mixer_fields: u128,
    points: Vec<(f32, EasingCurve, SemanticPatch)>,
    events: Vec<ScheduledNotes>,
}

/// The grid a resolved trajectory's keyframes are held on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum KeyframeGrid {
    /// Every value on the 7-bit CC grid, as CCs carry it.
    #[default]
    Cc,
    /// The fields a fine stream carries in 41h dumps (cutoff, reso_1 to reso_3, fine_cents,
    /// temperament_cents) on the 10-bit grid, every other field on the 7-bit grid
    /// (`SemanticPatch::quantized_ten_bit`). For `resolution: "fine"`: a keyframe's 10-bit value
    /// is held there, not the 7-bit step nearest it.
    TenBit,
}

impl TrajectorySpec {
    /// Expand sparse keyframes against `base` (the live patch at start), each keyframe on the 7-bit
    /// grid ([`KeyframeGrid::Cc`]).
    pub fn resolve(&self, base: &SemanticPatch) -> Result<ResolvedTrajectory, TrajectoryError> {
        self.resolve_on(base, KeyframeGrid::Cc)
    }

    /// Expand sparse keyframes against `base`, each keyframe held on `grid`.
    pub fn resolve_on(&self, base: &SemanticPatch, grid: KeyframeGrid) -> Result<ResolvedTrajectory, TrajectoryError> {
        if self.keyframes.is_empty() {
            return Err(TrajectoryError::NoKeyframes);
        }
        let mut kfs: Vec<&TrajectoryKeyframe> = self.keyframes.iter().collect();
        for k in &kfs {
            if !k.time_norm.is_finite() {
                return Err(TrajectoryError::BadTime(k.time_norm));
            }
        }
        kfs.sort_by(|a, b| a.time_norm.total_cmp(&b.time_norm));

        let mut points = Vec::with_capacity(kfs.len() + 1);
        let mut current = *base;
        let first_t = kfs[0].time_norm.clamp(0.0, 1.0);
        if first_t > 0.0 {
            points.push((0.0, EasingCurve::Linear, current));
        }
        let mut events = Vec::new();
        let mut panel_fields = [0; 3];
        let mut mixer_fields = 0;
        for k in &kfs {
            let t = k.time_norm.clamp(0.0, 1.0);
            let (target, _) = k.knob_target()?;
            let all = target.all_panels.as_ref().map_or(0, |p| p.field_mask());
            for (i, fields) in panel_fields.iter_mut().enumerate() {
                *fields |= all | target.panel(i).map_or(0, |p| p.field_mask());
            }
            mixer_fields |= target.mixer.as_ref().map_or(0, |m| m.field_mask());
            current.apply(&target);
            let held = match grid {
                KeyframeGrid::Cc => current.quantized(),
                KeyframeGrid::TenBit => current.quantized_ten_bit(),
            };
            points.push((t, k.easing, held));
            for c in &k.note_events {
                events.push(ScheduledNotes { time_norm: t, cluster: sanitize_cluster(c), panel: None });
            }
        }
        for e in &self.audition_notes {
            let panel = match e.panel {
                None => None,
                Some(n @ 1..=3) => Some(n - 1),
                Some(n) => return Err(TrajectoryError::BadPanel(n)),
            };
            let cluster = NoteCluster { notes: e.notes.clone(), velocity: e.velocity, action: e.action };
            events.push(ScheduledNotes {
                time_norm: if e.time_norm.is_finite() { e.time_norm.clamp(0.0, 1.0) } else { 0.0 },
                cluster: sanitize_cluster(&cluster),
                panel,
            });
        }
        events.sort_by(|a, b| a.time_norm.total_cmp(&b.time_norm));

        Ok(ResolvedTrajectory {
            name: self.name.clone(),
            duration_ms: self.duration_ms.clamp(MIN_DURATION_MS, MAX_DURATION_MS),
            release_notes_at_end: self.release_notes_at_end,
            panel_fields,
            mixer_fields,
            points,
            events,
        })
    }
}

fn sanitize_cluster(c: &NoteCluster) -> NoteCluster {
    let mut notes: Vec<u8> = Vec::with_capacity(c.notes.len());
    for n in c.notes.iter().map(|&n| fold_note(n)) {
        if !notes.contains(&n) {
            notes.push(n);
        }
    }
    NoteCluster { notes, velocity: c.velocity.clamp(1, 127), action: c.action }
}

impl ResolvedTrajectory {
    /// Patch at normalised time `t`.
    pub fn sample(&self, t: f32) -> SemanticPatch {
        let t = if t.is_finite() { t.clamp(0.0, 1.0) } else { 0.0 };
        let first = &self.points[0];
        if t <= first.0 {
            return first.2;
        }
        for w in self.points.windows(2) {
            let (t0, _, a) = &w[0];
            let (t1, easing, b) = &w[1];
            if t <= *t1 {
                let local = if t1 > t0 { (t - t0) / (t1 - t0) } else { 1.0 };
                return a.blend(b, easing.apply(local));
            }
        }
        self.points[self.points.len() - 1].2
    }

    /// Apply a full sample to the fields this gesture controls. Keep intervening
    /// edits elsewhere and let the speaker saver judge the combined sound once. What the person
    /// keeps as it is, or took from the gesture by turning it, stays where it is.
    pub fn apply_sample(&self, state: &mut SynthEngineState, sample: &SemanticPatch) -> Vec<String> {
        state.live_as_set(Change::Sound, &[], |s| {
            s.beside_kept(|s| {
                let patch = &mut s.live_patch;
                for (i, panel) in sample.panels.iter().enumerate() {
                    panel.write_fields(&mut patch.panels[i], self.panel_fields[i]);
                }
                sample.mixer.write_fields(&mut patch.mixer, self.mixer_fields);
            });
        })
    }

    /// Note events with `from < time_norm <= to`; with `from == None` the
    /// range starts inclusive at zero.
    pub fn events_in(&self, from: Option<f32>, to: f32) -> impl Iterator<Item = &ScheduledNotes> {
        // resolve() sorts finite times and preserves insertion order at ties.
        // An empty or reversed interval (including NaN) must still yield nothing.
        let end = self.events.partition_point(|e| e.time_norm <= to);
        let start = match from {
            Some(f) if f.is_nan() => end,
            Some(f) => self.events[..end].partition_point(|e| e.time_norm <= f),
            None => 0,
        };
        self.events[start..end].iter()
    }

    /// True when any note event plays one panel only.
    pub fn has_panel_notes(&self) -> bool {
        self.events.iter().any(|e| e.panel.is_some())
    }

    /// Send every note event to all panels (for single-channel MIDI mode,
    /// where one panel cannot play alone).
    pub fn clear_panels(&mut self) {
        for e in &mut self.events {
            e.panel = None;
        }
    }

    pub fn keyframe_times(&self) -> Vec<f32> {
        self.points.iter().map(|p| p.0).collect()
    }

    /// Every keyframe's full patch in time order, including keyframes that
    /// share a time, which `sample` cannot reach.
    pub fn keyframe_patches(&self) -> Vec<(f32, SemanticPatch)> {
        self.points.iter().map(|p| (p.0, p.2)).collect()
    }

    pub fn final_patch(&self) -> SemanticPatch {
        self.points[self.points.len() - 1].2
    }
}

/// Longest note sequence, in ms (10 minutes).
pub const MAX_SEQUENCE_MS: u64 = 600_000;
/// Most notes in one sequence.
pub const MAX_SEQUENCE_NOTES: usize = 20_000;
/// Most timed control changes in one sequence.
pub const MAX_SEQUENCE_CONTROLS: usize = 20_000;
/// Shortest note in a sequence, ms: one worker tick, so a note's release
/// always comes after its note-on.
pub const MIN_SEQUENCE_HOLD_MS: u64 = 10;

/// A note at an absolute time, optionally routed to one panel. Unlike a
/// `TrajectoryNoteEvent` it carries its own length, so a sequence needs no
/// paired release events.
#[derive(Debug, Clone, PartialEq)]
pub struct TimedNote {
    /// Note-on time from the start of the sequence, ms.
    pub start_ms: u64,
    /// Time from note-on to note-off, ms; raised to `MIN_SEQUENCE_HOLD_MS`
    /// by `NoteSequence::sanitized`.
    pub hold_ms: u64,
    /// MIDI note; folded into 48..=96 by `NoteSequence::sanitized`.
    pub note: u8,
    pub velocity: u8,
    /// Zero-based panel (0 LEFT, 1 CENTER, 2 RIGHT). `None` plays all three.
    /// A panel only plays alone in multi-channel MIDI mode.
    pub panel: Option<u8>,
}

/// A sparse patch and raw control changes applied at an absolute time, live and without an
/// undo step.
#[derive(Debug, Clone, PartialEq)]
pub struct TimedControl {
    /// Time from the start of the sequence, ms.
    pub at_ms: u64,
    /// Applied first; an empty patch changes nothing.
    pub patch: PartialSemanticPatch,
    /// Control changes set after the patch, in order, as (row, CC number, value): a MIDI
    /// file's CC lanes. The speaker saver judges them together, once all are set.
    pub ccs: Vec<(CcTarget, u8, u8)>,
    /// One panel's 12 TEMPERAMENT pots at 10 bits, sent in a 41h edit-buffer dump (moves due in
    /// one worker tick share it). `patch`
    /// carries the same pots as cents, so the live patch follows. Under the shipped curve the MIDI
    /// worker sends them by CC instead when no edit buffer has been read or a slot write is
    /// running; under a measured pot law table they wait for the edit buffer or the write's end.
    pub pot_dump: Option<PotDump>,
}

/// A panel's TEMPERAMENT pots at 10 bits for a 41h dump (`TimedControl::pot_dump`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PotDump {
    /// Zero-based.
    pub panel: u8,
    /// C to B, 0 to 1023 with 0 cents on 516, where CC 64 lands (`codec::bipolar_to_ten_bit`).
    pub pots: [u16; 12],
    /// The panel's FINE at 10 bits, in the same dump, when the move shifts it too (a table plan
    /// keeping a chord's pots inside the table, `adaptive::plan_adaptive`).
    pub fine: Option<u16>,
}

/// A long performance in absolute time: per-panel notes plus timed patch
/// changes, played by the MIDI worker at 100 Hz.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct NoteSequence {
    pub name: String,
    pub notes: Vec<TimedNote>,
    pub controls: Vec<TimedControl>,
}

impl NoteSequence {
    /// Fold notes into the keyboard range, raise short holds to
    /// `MIN_SEQUENCE_HOLD_MS`, clamp velocity and panel, and sort both lists
    /// by time (stable, so equal times keep their order).
    pub fn sanitized(mut self) -> Self {
        for n in &mut self.notes {
            n.note = fold_note(n.note);
            n.hold_ms = n.hold_ms.max(MIN_SEQUENCE_HOLD_MS);
            n.velocity = n.velocity.clamp(1, 127);
            n.panel = n.panel.map(|p| p.min(2));
        }
        self.notes.sort_by_key(|n| n.start_ms);
        self.controls.sort_by_key(|c| c.at_ms);
        self
    }

    /// When the last note-off or control change happens, ms.
    pub fn duration_ms(&self) -> u64 {
        let notes = self.notes.iter().map(|n| n.start_ms.saturating_add(n.hold_ms)).max().unwrap_or(0);
        let controls = self.controls.iter().map(|c| c.at_ms).max().unwrap_or(0);
        notes.max(controls)
    }

    /// Which panels the sequence plays a note on or changes a control of, LEFT to RIGHT. A note
    /// with no panel plays on all three. A control counts for every panel when it sets
    /// `all_panels` or the mixer (a mixer channel can mute or level a panel) or sends a mixer CC.
    pub fn panels_touched(&self) -> [bool; 3] {
        let mut touched = [false; 3];
        for n in &self.notes {
            match n.panel {
                Some(p) => touched[usize::from(p.min(2))] = true,
                None => return [true; 3],
            }
        }
        for c in &self.controls {
            for (t, changed) in touched.iter_mut().zip(c.patch.panels_changed()) {
                *t |= changed;
            }
            for (row, _, _) in &c.ccs {
                match row {
                    CcTarget::Panel(i) => touched[usize::from((*i).min(2))] = true,
                    CcTarget::Mixer => return [true; 3],
                }
            }
        }
        touched
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codec::{OctaveFootage, SgWaveform};
    use crate::semantic::PartialPanelParams;

    fn kf(t: f32, easing: EasingCurve, cutoff: f32) -> TrajectoryKeyframe {
        TrajectoryKeyframe {
            time_norm: t,
            easing,
            patch_target: PartialSemanticPatch {
                all_panels: Some(PartialPanelParams { cutoff: Some(cutoff), ..Default::default() }),
                ..Default::default()
            },
            note_events: vec![],
            physical: None,
        }
    }

    fn spec(easing: EasingCurve) -> TrajectorySpec {
        TrajectorySpec {
            name: "t".into(),
            duration_ms: 1000,
            keyframes: vec![kf(0.0, EasingCurve::Linear, 0.0), kf(1.0, easing, 1.0)],
            audition_notes: vec![],
            release_notes_at_end: true,
        }
    }

    #[test]
    fn easing_endpoints_are_exact_and_monotonic() {
        for e in [EasingCurve::Linear, EasingCurve::EaseInOutCubic, EasingCurve::ExponentialIn, EasingCurve::ExponentialOut] {
            assert_eq!(e.apply(0.0), 0.0);
            assert_eq!(e.apply(1.0), 1.0);
            let mut prev = 0.0;
            for i in 1..=100 {
                let v = e.apply(i as f32 / 100.0);
                assert!(v >= prev, "{e:?} not monotonic at {i}");
                prev = v;
            }
        }
        assert!((EasingCurve::EaseInOutCubic.apply(0.5) - 0.5).abs() < 1e-6);
        assert!(EasingCurve::ExponentialIn.apply(0.5) < 0.05);
        assert!(EasingCurve::ExponentialOut.apply(0.5) > 0.95);
    }

    #[test]
    fn linear_midpoint() {
        let r = spec(EasingCurve::Linear).resolve(&SemanticPatch::default()).unwrap();
        assert!((r.sample(0.5).panels[0].cutoff - 0.5).abs() < 0.01);
        assert_eq!(r.sample(0.0).panels[0].cutoff, 0.0);
        assert_eq!(r.sample(1.0).panels[2].cutoff, 1.0);
    }

    #[test]
    fn each_curve_shapes_the_midpoint() {
        let at_half = |e| spec(e).resolve(&SemanticPatch::default()).unwrap().sample(0.5).panels[1].cutoff;
        assert!((at_half(EasingCurve::EaseInOutCubic) - 0.5).abs() < 0.01);
        assert!(at_half(EasingCurve::ExponentialIn) < 0.05);
        assert!(at_half(EasingCurve::ExponentialOut) > 0.95);
    }

    #[test]
    fn sparse_keyframes_carry_values_forward_and_start_from_base() {
        let mut base = SemanticPatch::default();
        base.panels[0].peak = 0.33;
        base.panels[0].cutoff = 0.2;
        let s = TrajectorySpec {
            keyframes: vec![kf(0.5, EasingCurve::Linear, 0.8)],
            ..spec(EasingCurve::Linear)
        };
        let r = s.resolve(&base).unwrap();
        assert_eq!(r.keyframe_times(), vec![0.0, 0.5]);
        assert!((r.sample(0.25).panels[0].cutoff - 0.5).abs() < 0.01);
        assert!((r.sample(0.9).panels[0].peak - 0.33).abs() < 0.01);
    }

    #[test]
    fn a_sample_writes_explicit_holds_and_physical_targets_but_preserves_other_raw_ccs() {
        use crate::cc::{mixer, panel};

        let mut state = SynthEngineState::default();
        let base = state.semantic();
        let mut s = spec(EasingCurve::Linear);
        let first = &mut s.keyframes[0].patch_target;
        first.panel_mut(0).peak = Some(base.panels[0].peak);
        first.mixer_mut().ch1_volume = Some(base.mixer.ch1_volume);
        first.panel_mut(1).temperament_cents = Some([0.0; 12]);
        s.keyframes[1].physical =
            Some(serde_json::from_value(serde_json::json!({"panel_3": {"mg1_rate_hz": 92.8}})).unwrap());
        let resolved = s.resolve(&base).unwrap();
        let mut expected = state.live_patch.clone();
        state.live_patch.panels[0][panel::DLPF_PEAK as usize] = 42;
        state.live_patch.mixer[mixer::CH1_VOLUME as usize] = 43;
        state.live_patch.panels[1][panel::TEMPERAMENT[11] as usize] = 44;
        for patch in [&mut expected, &mut state.live_patch] {
            patch.panels[0][panel::SG_WAVEFORM as usize] = 31;
            patch.mixer[mixer::CH3_VOLUME as usize] = 32;
        }
        for row in &mut expected.panels {
            row[panel::DLPF_CUTOFF as usize] = 127;
        }
        expected.panels[2][panel::MG1_FREQ as usize] = 89;
        for t in [0.0, 0.5, 1.0] {
            resolved.apply_sample(&mut state, &resolved.sample(t));
            assert_eq!(state.live_patch.panels[0][panel::SG_WAVEFORM as usize], 31);
            assert_eq!(state.live_patch.mixer[mixer::CH3_VOLUME as usize], 32);
        }
        assert_eq!(state.live_patch, expected);
    }

    #[test]
    fn physical_keyframes_reach_their_knobs_and_refuse_a_clash() {
        let mut s = spec(EasingCurve::Linear);
        s.keyframes[1].patch_target = PartialSemanticPatch::default();
        s.keyframes[1].physical =
            Some(serde_json::from_value(serde_json::json!({"all_panels": {"cutoff_hz": 2058.0, "mg1_rate_hz": 92.8}})).unwrap());
        let end = s.resolve(&SemanticPatch::default()).unwrap().final_patch();
        assert_eq!(end.panels[1].cutoff, crate::codec::cc_to_unit(51), "2058 Hz is cutoff 0.4");
        assert_eq!(end.panels[2].mg1_freq, crate::codec::cc_to_unit(89), "92.8 Hz is MG1 0.7");
        s.keyframes[1].patch_target.all_panels = Some(PartialPanelParams { cutoff: Some(0.2), ..Default::default() });
        assert!(matches!(s.resolve(&SemanticPatch::default()), Err(TrajectoryError::Physical(_))));
    }

    /// On the 10-bit grid a keyframe holds its own 10-bit value: FINE 3.3 cents sits on 533
    /// (3.373 cents), a pot at -7.7 on 476, cutoff 0.4 on 409 of 1023. On the 7-bit grid they sit
    /// on CC 66 (3.175 cents), CC 59 (-7.8125) and CC 51 (0.4016). Fields a dump does not carry
    /// at 10 bits (peak) stay on the 7-bit grid either way. Seen failing with every keyframe
    /// snapped to the 7-bit grid.
    #[test]
    fn a_ten_bit_keyframe_holds_its_ten_bit_value() {
        use crate::codec::{bipolar_to_ten_bit, cc_to_bipolar, cc_to_unit, ten_bit_to_bipolar};
        let mut s = spec(EasingCurve::Linear);
        let p = s.keyframes[1].patch_target.panel_mut(1);
        p.fine_cents = Some(3.3);
        p.temperament_cents = Some([-7.7; 12]);
        p.cutoff = Some(0.4);
        p.peak = Some(0.4);
        let at = |grid| s.resolve_on(&SemanticPatch::default(), grid).unwrap().final_patch().panels[1];
        let (fine, cc) = (at(KeyframeGrid::TenBit), at(KeyframeGrid::Cc));
        assert_eq!((bipolar_to_ten_bit(3.3, 100.0), bipolar_to_ten_bit(-7.7, 100.0)), (533, 476));
        assert_eq!(fine.fine_cents, ten_bit_to_bipolar(533, 100.0));
        assert_eq!(fine.temperament_cents, [ten_bit_to_bipolar(476, 100.0); 12]);
        assert_eq!(fine.cutoff, 409.0 / 1023.0);
        assert_eq!(fine.peak, cc_to_unit(51));
        assert_eq!((cc.fine_cents, cc.temperament_cents[0], cc.cutoff), (cc_to_bipolar(66, 100.0), cc_to_bipolar(59, 100.0), cc_to_unit(51)));
        assert!((fine.fine_cents - 3.3).abs() < 0.1 && (cc.fine_cents - 3.3).abs() > 0.1);
    }

    #[test]
    fn discrete_params_switch_at_the_keyframe() {
        let mut s = spec(EasingCurve::Linear);
        s.keyframes[1].patch_target.panel_mut(0).sg_waveform = Some(SgWaveform::Triangle);
        s.keyframes[1].patch_target.panel_mut(0).scale = Some(OctaveFootage::Ft2);
        let r = s.resolve(&SemanticPatch::default()).unwrap();
        assert_eq!(r.sample(0.99).panels[0].sg_waveform, SgWaveform::Sawtooth);
        assert_eq!(r.sample(1.0).panels[0].sg_waveform, SgWaveform::Triangle);
        assert_eq!(r.sample(1.0).panels[0].scale, OctaveFootage::Ft2);
    }

    #[test]
    fn unsorted_keyframes_are_sorted_and_durations_clamped() {
        let mut s = spec(EasingCurve::Linear);
        s.keyframes.reverse();
        s.duration_ms = 5;
        let r = s.resolve(&SemanticPatch::default()).unwrap();
        assert_eq!(r.duration_ms, MIN_DURATION_MS);
        assert_eq!(r.sample(0.0).panels[0].cutoff, 0.0);
        assert!(TrajectorySpec { keyframes: vec![], ..spec(EasingCurve::Linear) }.resolve(&SemanticPatch::default()).is_err());
    }

    #[test]
    fn note_events_fire_once_in_order_and_fold_into_range() {
        let mut s = spec(EasingCurve::Linear);
        s.keyframes[0].note_events.push(NoteCluster { notes: vec![38, 50, 110], velocity: 0, action: NoteAction::Hold });
        s.audition_notes.push(TrajectoryNoteEvent { time_norm: 0.6, notes: vec![62], velocity: 80, action: NoteAction::Release, panel: None });
        let r = s.resolve(&SemanticPatch::default()).unwrap();
        let first: Vec<_> = r.events_in(None, 0.0).collect();
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].cluster.notes, vec![50, 86]);
        assert_eq!(first[0].cluster.velocity, 1);
        assert_eq!(r.events_in(Some(0.0), 0.5).count(), 0);
        assert_eq!(r.events_in(Some(0.5), 0.61).count(), 1);
        assert_eq!(r.events_in(Some(0.61), 1.0).count(), 0);
    }

    #[test]
    fn note_event_panels_are_one_based_optional_and_checked() {
        let plain: TrajectoryNoteEvent = serde_json::from_str(r#"{"time_norm":0.2,"notes":[60]}"#).unwrap();
        assert_eq!(plain.panel, None);
        assert!(!serde_json::to_string(&plain).unwrap().contains("panel"), "an unset panel is not written");
        let right: TrajectoryNoteEvent = serde_json::from_str(r#"{"time_norm":0.2,"notes":[60],"panel":3}"#).unwrap();
        assert_eq!(right.panel, Some(3));
        assert!(serde_json::to_string(&right).unwrap().contains(r#""panel":3"#));

        let mut s = spec(EasingCurve::Linear);
        s.audition_notes.push(right);
        s.audition_notes.push(plain);
        let r = s.resolve(&SemanticPatch::default()).unwrap();
        let panels: Vec<Option<u8>> = r.events_in(None, 1.0).map(|e| e.panel).collect();
        assert_eq!(panels, vec![Some(2), None], "panel 3 is RIGHT, index 2");
        assert!(r.has_panel_notes());
        let mut cleared = r.clone();
        cleared.clear_panels();
        assert!(!cleared.has_panel_notes());

        for bad in [0, 4] {
            s.audition_notes[0].panel = Some(bad);
            assert_eq!(s.resolve(&SemanticPatch::default()), Err(TrajectoryError::BadPanel(bad)));
        }
    }

    #[test]
    fn keyframe_accepts_patch_alias() {
        let k: TrajectoryKeyframe = serde_json::from_str(r#"{"time_norm":0.5,"patch":{"mixer":{"ch1_volume":0.6}}}"#).unwrap();
        assert_eq!(k.patch_target.mixer.unwrap().ch1_volume, Some(0.6));
        assert_eq!(k.easing, EasingCurve::Linear);
    }

    #[test]
    fn fold_note_keeps_pitch_class() {
        assert_eq!(fold_note(38), 50);
        assert_eq!(fold_note(110), 86);
        assert_eq!(fold_note(48), 48);
        assert_eq!(fold_note(96), 96);
    }

    #[test]
    fn swoop_starts_offset_and_lands_on_the_note() {
        let s = NoteSwoop { semitones: 5.0, time_ms: 900, easing: EasingCurve::EaseOutQuad };
        assert_eq!(s.offset_at(0), 5.0);
        assert!((s.offset_at(450) - 1.25).abs() < 1e-4, "a quarter of the offset left at half time");
        assert_eq!(s.offset_at(900), 0.0);
        assert_eq!(s.offset_at(5000), 0.0);
        let wild = NoteSwoop { semitones: 40.0, time_ms: 1, easing: EasingCurve::Linear }.sanitised().unwrap();
        assert_eq!((wild.semitones, wild.time_ms), (7.0, SWOOP_MIN_MS));
        assert!(NoteSwoop { semitones: 0.0, time_ms: 500, easing: EasingCurve::Linear }.sanitised().is_none());
        let j: NoteSwoop = serde_json::from_str(r#"{"semitones":5,"time_ms":900}"#).unwrap();
        assert_eq!(j.easing, EasingCurve::EaseOutQuad);
    }

    #[test]
    fn sequences_fold_sort_and_measure_their_length() {
        let note = |start_ms, hold_ms, note, panel| TimedNote { start_ms, hold_ms, note, velocity: 0, panel };
        let seq = NoteSequence {
            name: "s".into(),
            notes: vec![note(500, 100, 36, Some(7)), note(0, 2000, 110, None)],
            controls: vec![TimedControl { at_ms: 2500, patch: PartialSemanticPatch::default(), ccs: vec![], pot_dump: None }],
        }
        .sanitized();
        assert_eq!(seq.notes[0].note, 86);
        assert_eq!(seq.notes[1].note, 48);
        assert_eq!(seq.notes[1].panel, Some(2));
        assert_eq!(seq.notes[1].velocity, 1);
        assert_eq!(seq.duration_ms(), 2500);
        assert_eq!(NoteSequence::default().duration_ms(), 0);
        let zero = NoteSequence { notes: vec![note(0, 0, 60, None)], ..Default::default() }.sanitized();
        assert_eq!(zero.notes[0].hold_ms, MIN_SEQUENCE_HOLD_MS, "a release always follows its note-on");
    }

    #[test]
    fn a_sequence_names_the_panels_it_plays_or_changes() {
        let note = |panel| TimedNote { start_ms: 0, hold_ms: 100, note: 60, velocity: 100, panel };
        let control = |patch: PartialSemanticPatch, ccs| TimedControl { at_ms: 0, patch, ccs, pot_dump: None };
        let left = NoteSequence { notes: vec![note(Some(0)), note(Some(0))], ..Default::default() };
        assert_eq!(left.panels_touched(), [true, false, false]);
        assert_eq!(NoteSequence::default().panels_touched(), [false; 3]);
        let everywhere = NoteSequence { notes: vec![note(Some(0)), note(None)], ..Default::default() };
        assert_eq!(everywhere.panels_touched(), [true; 3], "a note with no panel plays on all three");
        let mut fine_right = PartialSemanticPatch::default();
        fine_right.panel_mut(2).fine_cents = Some(3.0);
        let tuned = NoteSequence { controls: vec![control(fine_right, vec![])], ..left.clone() };
        assert_eq!(tuned.panels_touched(), [true, false, true]);
        let empty = NoteSequence { controls: vec![control(PartialSemanticPatch::default(), vec![])], ..left.clone() };
        assert_eq!(empty.panels_touched(), [true, false, false], "an empty patch changes nothing");
        let cc = NoteSequence { controls: vec![control(PartialSemanticPatch::default(), vec![(CcTarget::Panel(1), 20, 64)])], ..left.clone() };
        assert_eq!(cc.panels_touched(), [true, true, false]);
        let mixer = NoteSequence { controls: vec![control(PartialSemanticPatch::default(), vec![(CcTarget::Mixer, 20, 64)])], ..left.clone() };
        assert_eq!(mixer.panels_touched(), [true; 3], "a mixer CC can mute any panel");
        let all = PartialSemanticPatch { all_panels: Some(PartialPanelParams { cutoff: Some(0.4), ..Default::default() }), ..Default::default() };
        assert_eq!(NoteSequence { controls: vec![control(all, vec![])], ..left }.panels_touched(), [true; 3]);
    }
}
