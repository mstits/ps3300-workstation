//! Fine control through edit-buffer dumps (41h), the 10-bit path.
//!
//! Measured on 2026-12-09 (reference/measured-response.md, Phase 0 spike c): in multi-channel
//! mode the synth ignores CC 38 (Data Entry LSB), and the same 41h dump streamed at 1, 5, 10 and
//! 20 per second under a held note made no clicks and no level dips. A dump carries every
//! continuous control at 10 bits (`sysex::ten_bit_field`). On 2026-12-10 a CUTOFF sweep streamed
//! this way at 10 dumps a second moved in 10.3-cent centroid steps at the dump rate and showed none
//! of the 70.6-cent staircase the same sweep made by CC (`scripts/measure/spike_fine_sweep.py`,
//! reference/measured-response.md). FINE's low bits were measured under the beat lock the same day:
//! 0.188 to 0.194 cents a 10-bit step against 0.1955 predicted, and the temperament pots' in that
//! day's reruns: notes fit the 10-bit pots at 0.233 cents RMS, against 0.336 for 7-bit rounding.
//!
//! A [`FineStream`] plays the 10-bit fields a trajectory moves (cutoff, the three resonator
//! bands, FINE and the 12 temperament pots, per panel) as a run of 41h dumps. Each dump is the
//! last edit buffer the synth sent, with the live patch applied and the streamed fields set at
//! 10 bits from the trajectory's own values, so nothing else in the program moves.
//!
//! The stream and the CC scheduler share the wire by this rule:
//! - Owned fields are held. While the stream runs, the scheduler drops every CC staged for a
//!   field the stream owns; the trajectory's 10-bit value travels in the next dump instead.
//! - Every other field is merged. Each dump carries the live patch's value for it, the value the
//!   CC path sends in the same tick, so a dump never undoes a CC.
//! - On the way out the scheduler records each owned field at the 7-bit value of the last dump,
//!   so no CC repeats that dump at 7 bits, and a CC goes out only where the live patch has moved
//!   on since (a stop between dumps).
//! - No dump goes out while a slot write runs: the synth answers each dump with a status, which
//!   the write would take for its own. For those ticks the owned fields go back to CCs, and the
//!   first dump after the write carries every owned field again.
//! - A new connection (a replug, a power cycle) gets every owned field again in the next dump,
//!   changed or not: the CC path holds them back, so nothing else would reach the synth.
//! - A tuned MIDI playback's pot move (`TimedControl::pot_dump`) is a dump of its own, built on
//!   [`FineStream::image`] while a stream runs; the stream is then rebased onto it
//!   ([`FineStream::rebase`]), so neither dump puts the other's 10-bit values back on the 7-bit grid.
//! - Every other dump the worker sends meanwhile (an armed audition's arm and clears, the whole
//!   live patch) carries the stream's fields ([`FineStream::set_owned`]), and the stream is
//!   rebased onto it, so the next stream dump keeps the attack holds an arming dump set.
//! - A CC that leaves the worker, by the scheduler or sent as given, sets its field at the CC's
//!   full-scale value in the stream's base too ([`FineStream::follow_cc`]), so a later dump does
//!   not put back low bits the CC replaced (pots a fine playback left between 7-bit steps, sent
//!   again on the grid before the beat servo's trim starts).

use std::time::{Duration, Instant};

use ps3300_core::cc::{PANEL_CHANNELS, panel};
use ps3300_core::hardware::{CcTarget, HardwarePatch};
use ps3300_core::semantic::SemanticPatch;
use ps3300_core::trajectory::{ResolvedTrajectory, TrajectorySpec};
use serde::Serialize;

use crate::sysex::{self, ProgramImage};

/// Dumps per second when none is asked for.
pub const DEFAULT_RATE_HZ: f32 = 10.0;
/// Slowest and fastest dump rate: the range the click spike measured (1 to 20 per second).
pub const MIN_RATE_HZ: f32 = 1.0;
pub const MAX_RATE_HZ: f32 = 20.0;

/// Worker ticks per second (`engine::TICK` is 10 ms).
fn ticks_per_second() -> f32 {
    1000.0 / crate::engine::TICK.as_millis() as f32
}

/// Worker ticks between dumps at `rate_hz`, clamped to the measured range and rounded so the
/// stream never runs faster than asked.
pub fn ticks_per_dump(rate_hz: f32) -> u32 {
    let rate = if rate_hz.is_finite() { rate_hz.clamp(MIN_RATE_HZ, MAX_RATE_HZ) } else { DEFAULT_RATE_HZ };
    (ticks_per_second() / rate).ceil().max(1.0) as u32
}

/// The rate a stream asked for `rate_hz` actually runs at.
pub fn effective_rate_hz(rate_hz: f32) -> f32 {
    ticks_per_second() / ticks_per_dump(rate_hz) as f32
}

/// How a trajectory's continuous values reach the synth.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum Resolution {
    /// Every change as a 7-bit CC through the scheduler.
    #[default]
    Cc,
    /// The moving 10-bit fields as 41h dumps at this many per second; the rest by CC.
    Fine { rate_hz: f32 },
}

/// A control the stream can carry at 10 bits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FineKnob {
    Cutoff,
    /// Resonator band 0, 1 or 2.
    Reso(u8),
    Fine,
    /// Temperament pot 0 (C) to 11 (B).
    Temperament(u8),
}

/// One streamed field: a panel (0 LEFT, 1 CENTER, 2 RIGHT) and its knob.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FineField {
    pub panel: u8,
    pub knob: FineKnob,
}

impl FineField {
    /// Every field a stream can carry, LEFT first.
    pub fn all() -> Vec<FineField> {
        let mut knobs = vec![FineKnob::Cutoff, FineKnob::Reso(0), FineKnob::Reso(1), FineKnob::Reso(2), FineKnob::Fine];
        knobs.extend((0..12).map(FineKnob::Temperament));
        (0..3).flat_map(|panel| knobs.clone().into_iter().map(move |knob| FineField { panel, knob })).collect()
    }

    pub fn target(self) -> CcTarget {
        CcTarget::Panel(self.panel.min(2))
    }

    pub fn cc(self) -> u8 {
        match self.knob {
            FineKnob::Cutoff => panel::DLPF_CUTOFF,
            FineKnob::Reso(0) => panel::RESO_1,
            FineKnob::Reso(1) => panel::RESO_2,
            FineKnob::Reso(_) => panel::RESO_3,
            FineKnob::Fine => panel::SG_FINE,
            FineKnob::Temperament(k) => panel::TEMPERAMENT[usize::from(k.min(11))],
        }
    }

    /// The field as apply_semantic_patch names it, e.g. `panel_1.cutoff`.
    pub fn name(self) -> String {
        let field = match self.knob {
            FineKnob::Cutoff => "cutoff".to_string(),
            FineKnob::Reso(b) => format!("reso_{}", b.min(2) + 1),
            FineKnob::Fine => "fine_cents".to_string(),
            FineKnob::Temperament(k) => format!("temperament_cents[{}]", k.min(11)),
        };
        format!("panel_{}.{field}", self.panel.min(2) + 1)
    }

    fn centered(self) -> bool {
        matches!(self.knob, FineKnob::Fine | FineKnob::Temperament(_))
    }

    /// The field's value in `sound`: 0 to 1 for a unit knob, cents for FINE and the pots.
    fn value(self, sound: &SemanticPatch) -> f32 {
        let mut s = *sound;
        *self.slot(&mut s)
    }

    /// Where the field's value sits in `sound`.
    fn slot(self, sound: &mut SemanticPatch) -> &mut f32 {
        let p = &mut sound.panels[usize::from(self.panel.min(2))];
        match self.knob {
            FineKnob::Cutoff => &mut p.cutoff,
            FineKnob::Reso(0) => &mut p.reso_1,
            FineKnob::Reso(1) => &mut p.reso_2,
            FineKnob::Reso(_) => &mut p.reso_3,
            FineKnob::Fine => &mut p.fine_cents,
            FineKnob::Temperament(k) => &mut p.temperament_cents[usize::from(k.min(11))],
        }
    }

    /// The field's value in `sound` at 10 bits, on the scale `sysex::cc_to_10bit` uses: a unit
    /// knob 0 to 1023, a cents knob (+/-100) with 0 on 516 (`codec::TEN_BIT_ZERO`, where CC 64
    /// lands), -100 on 0 and +100 on 1023.
    pub fn ten_bit(self, sound: &SemanticPatch) -> u16 {
        let v = self.value(sound);
        if self.centered() {
            return ps3300_core::codec::bipolar_to_ten_bit(v, 100.0);
        }
        let v = if v.is_finite() { v } else { 0.0 };
        (v.clamp(0.0, 1.0) * 1023.0).round().clamp(0.0, 1023.0) as u16
    }

    /// The 7-bit CC value nearest a 10-bit one, as `sysex::tenbit_to_cc` reads it.
    fn cc_value(self, x: u16) -> u8 {
        if self.centered() { sysex::tenbit_to_cc(x) } else { ps3300_core::codec::unit_ten_bit_to_cc(x) }
    }
}

/// The fields a stream can carry that `spec`'s keyframes set, by name or through a physical
/// target, whatever value they set it to; a field a keyframe never names is not listed.
pub fn set_by(spec: &TrajectorySpec) -> Vec<FineField> {
    let all = FineField::all();
    let mut probe = SemanticPatch::default();
    for f in &all {
        *f.slot(&mut probe) = f32::NAN;
    }
    for k in &spec.keyframes {
        if let Ok((target, _)) = k.knob_target() {
            probe.apply(&target);
        }
    }
    all.into_iter().filter(|f| !f.value(&probe).is_nan()).collect()
}

/// The fields a stream would own for `traj`: the ones whose 10-bit value is not the same at
/// every keyframe, and the ones in `set` (the fields the trajectory's keyframes name, [`set_by`])
/// held at a 10-bit value other than the one the synth holds, as `held` says: the worker's one
/// copy of the synth's edit buffer (`Worker::last_dump`), or the edit buffer it sent when
/// there is no copy. Comparing keyframes only with each other let a set held at one value fall
/// back to CC and land on the 7-bit grid. A field the keyframes do not name keeps whatever the
/// synth holds, low bits included, so it is never compared with `held`: its keyframes carry the
/// live patch's 7-bit reading, and streaming that would move it to the grid.
pub fn moving_fields(traj: &ResolvedTrajectory, set: &[FineField], held: Option<&ProgramImage>) -> Vec<FineField> {
    let points = traj.keyframe_patches();
    FineField::all()
        .into_iter()
        .filter(|f| {
            let glides = points.windows(2).any(|w| f.ten_bit(&w[0].1) != f.ten_bit(&w[1].1));
            let synth = held.filter(|_| set.contains(f)).and_then(|i| i.ten_bit(f.target(), f.cc()));
            glides || synth.is_some_and(|x| points.iter().any(|p| f.ten_bit(&p.1) != x))
        })
        .collect()
}

/// What one tick of the stream asks of the worker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// Nothing to send this tick.
    Idle,
    /// Send [`FineStream::image`] now.
    Dump,
    /// The trajectory has ended and its last values are out: end the stream.
    Done,
}

/// A run of 41h dumps for the fields one trajectory moves.
#[derive(Debug, Clone)]
pub struct FineStream {
    fields: Vec<FineField>,
    /// The edit buffer the synth last sent.
    base: ProgramImage,
    requested_rate_hz: f32,
    every: u32,
    /// What the periods count from: the trajectory runner's start, else the first tick.
    start: Option<Instant>,
    /// The period the last dump went out in and when; `None` before the first.
    last: Option<(u128, Instant)>,
    /// The trajectory's latest values, one per field.
    want: Option<Vec<u16>>,
    /// The values in the last dump; `None` before the first and after CCs carried the fields.
    sent: Option<Vec<u16>>,
    finishing: bool,
    /// A dump goes out at the next due tick whatever the values: the synth may not hold them.
    again: bool,
    dumps: u64,
    yielded_ticks: u64,
}

impl FineStream {
    /// A stream of `fields` over `base`, at `rate_hz` (clamped to 1 to 20 per second).
    pub fn new(base: ProgramImage, fields: Vec<FineField>, rate_hz: f32) -> Self {
        Self {
            fields,
            base,
            requested_rate_hz: rate_hz,
            every: ticks_per_dump(rate_hz),
            start: None,
            last: None,
            want: None,
            sent: None,
            finishing: false,
            again: false,
            dumps: 0,
            yielded_ticks: 0,
        }
    }

    pub fn fields(&self) -> &[FineField] {
        &self.fields
    }

    /// Dumps per second this stream runs at.
    pub fn rate_hz(&self) -> f32 {
        ticks_per_second() / self.every as f32
    }

    pub fn dumps(&self) -> u64 {
        self.dumps
    }

    /// Ticks spent on CCs while a slot write ran.
    pub fn yielded_ticks(&self) -> u64 {
        self.yielded_ticks
    }

    pub fn is_finishing(&self) -> bool {
        self.finishing
    }

    /// Take the trajectory's sound for this tick.
    pub fn offer(&mut self, sound: &SemanticPatch) {
        self.want = Some(self.fields.iter().map(|f| f.ten_bit(sound)).collect());
    }

    /// The trajectory has ended: send its last values, if they are not out yet, then stop.
    pub fn finish(&mut self) {
        self.finishing = true;
    }

    /// Count the periods from `at`, the instant the trajectory's runner counts its time from.
    pub fn start_at(&mut self, at: Instant) {
        self.start = Some(at);
    }

    fn period(&self) -> Duration {
        crate::engine::TICK * self.every
    }

    /// One worker tick at `now`. A dump goes out when the values differ from the last dump, a
    /// new period of the runner's clock has begun since it, and a period less half a tick has
    /// passed. The periods follow the clock the runner samples its values on, not a count of
    /// ticks, so a late tick fits no extra dump into the trajectory beyond what
    /// [`FinePlan::dumps`] says. The worker steps the stream at its grid ticks alone and hands each
    /// its place on the 10 ms grid as `now` (a late tick runs at the latest place it reached and
    /// skips the ones it passed), so the stream's ticks land on the grid and never come closer
    /// than a tick apart. The half-tick margin is for the two callers off the grid, which pass the
    /// clock: the worker's shutdown flush (`Worker::flush_for_stop`) and its drop guard's last
    /// flush (`Worker::end_swoop_on_exit`).
    pub fn tick(&mut self, now: Instant) -> Step {
        let start = *self.start.get_or_insert(now);
        let period = self.period();
        let index = now.saturating_duration_since(start).as_nanos() / period.as_nanos();
        let changed = (self.want.is_some() && self.want != self.sent) || self.again;
        let due = self.last.is_none_or(|(i, at)| index > i && now.saturating_duration_since(at) >= period - crate::engine::TICK / 2);
        if changed && due {
            self.again = false;
            self.sent = self.want.clone();
            self.last = Some((index, now));
            self.dumps += 1;
            return Step::Dump;
        }
        if self.finishing && !changed {
            return Step::Done;
        }
        Step::Idle
    }

    /// A new connection may hold anything, and a dump sent with no port open reached nothing: the
    /// stream forgets its last dump, so its next tick sends every field again, changed or not.
    /// With no value offered yet the dump carries the live patch's, which the CC path holds back.
    pub fn resend(&mut self) {
        self.sent = None;
        self.last = None;
        self.again = true;
    }

    /// A tick given up to a slot write: the owned fields go by CC, so the stream forgets what its
    /// last dump held and sends every field again in its next one.
    pub fn yield_tick(&mut self) {
        self.sent = None;
        self.yielded_ticks += 1;
    }

    /// Another dump went out (a tuned MIDI playback's pot move, an armed audition's, a whole patch
    /// sent), or the synth sent its edit buffer: later dumps are built on it, so they keep the
    /// 10-bit values and the attack holds it set.
    pub fn rebase(&mut self, image: ProgramImage) {
        self.base = image;
    }

    /// Clear these panels' attack holds in the image later dumps are built on, and send a dump at
    /// the next due tick whatever the values: the worker had no image to build a clearing dump on.
    pub fn clear_holds(&mut self, panels: &[u8]) {
        for &p in panels {
            self.base = self.base.with_attack_hold(p, false);
        }
        self.again = true;
    }

    /// A CC left the worker and set one field on the synth at its full-scale 7-bit value
    /// ([`ProgramImage::set_cc`]): later dumps start from that, not from low bits the CC replaced.
    pub fn follow_cc(&mut self, target: CcTarget, cc: u8, value: u8) {
        self.base.set_cc(target, cc, value);
    }

    /// The dump to send after [`Step::Dump`]: the base image with `live`'s sound applied (its
    /// name left alone) and the owned fields at their 10-bit values.
    pub fn image(&self, live: &HardwarePatch) -> ProgramImage {
        let mut sound = live.clone();
        sound.metadata.name.clear();
        let mut image = self.base.with_patch(&sound);
        self.set_owned(&mut image);
        image
    }

    /// Set the owned fields in `image` as the stream's last dump left them (before the first, at
    /// the values it was last offered). Every dump that goes out while the stream runs has them, so
    /// the synth holds what the stream says it sent.
    pub fn set_owned(&self, image: &mut ProgramImage) {
        if let Some(values) = self.sent.as_ref().or(self.want.as_ref()) {
            for (f, &x) in self.fields.iter().zip(values) {
                image.set_ten_bit(f.target(), f.cc(), x);
            }
        }
    }

    /// `(channel, cc)` of every owned field, in the scheduler's layout.
    pub fn held_ccs(&self) -> impl Iterator<Item = (u8, u8)> + '_ {
        self.fields.iter().map(|f| (PANEL_CHANNELS[usize::from(f.panel.min(2))], f.cc()))
    }

    /// `(channel, cc, value)` of every owned field at the 7-bit value of the last dump; empty when
    /// no dump holds the fields (none sent, or CCs carried them since).
    pub fn last_dump_ccs(&self) -> Vec<(u8, u8, u8)> {
        let Some(sent) = &self.sent else { return Vec::new() };
        self.fields.iter().zip(sent).map(|(f, &x)| (PANEL_CHANNELS[usize::from(f.panel.min(2))], f.cc(), f.cc_value(x))).collect()
    }
}

/// What a fine stream would do for one trajectory.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FinePlan {
    /// The streamed fields, as apply_semantic_patch names them.
    pub fields: Vec<String>,
    /// Dumps per second it runs at (asked for, then clamped to 1 to 20 and to whole worker ticks).
    pub rate_hz: f32,
    pub requested_rate_hz: f32,
    /// Dumps sent on an ideal 10 ms worker clock: one when the values change and a period has
    /// passed, plus the last values once the trajectory ends. A late or uneven worker sends no
    /// more: at most one dump goes out in each period of the runner's clock.
    pub dumps: u64,
    /// Bytes of one dump on the wire.
    pub bytes_per_dump: usize,
}

impl FinePlan {
    /// The plan for `stream` playing `traj`.
    pub fn of(stream: &FineStream, traj: &ResolvedTrajectory) -> Self {
        Self {
            fields: stream.fields.iter().map(|f| f.name()).collect(),
            rate_hz: stream.rate_hz(),
            requested_rate_hz: stream.requested_rate_hz,
            dumps: simulated_dumps(stream, traj),
            bytes_per_dump: sysex::current_dump_image(0, &stream.base).len(),
        }
    }
}

/// How many dumps `stream` sends for `traj`, ticking as the worker does: the runner's sound,
/// then the stream, every 10 ms, with the finish in the tick the runner ends.
fn simulated_dumps(stream: &FineStream, traj: &ResolvedTrajectory) -> u64 {
    let mut s = FineStream::new(stream.base.clone(), stream.fields.clone(), stream.requested_rate_hz);
    let start = Instant::now();
    s.start_at(start);
    let tick_ms = crate::engine::TICK.as_millis() as u64;
    let duration = traj.duration_ms.max(1);
    let mut at_ms = 0;
    loop {
        if !s.finishing {
            s.offer(&traj.sample(at_ms as f32 / duration as f32));
            if at_ms >= duration {
                s.finish();
            }
        }
        if s.tick(start + Duration::from_millis(at_ms)) == Step::Done {
            return s.dumps;
        }
        at_ms += tick_ms;
    }
}

/// The stream for `traj` at `rate_hz`, or why it plays by CC instead: no edit buffer has been
/// read from the synth, or the trajectory moves none of the fields a stream carries and holds
/// none it sets away from where the synth holds it ([`moving_fields`]; `set` and `held` as there,
/// `held` falling back to `edit_buffer`).
pub fn choose(traj: &ResolvedTrajectory, set: &[FineField], edit_buffer: Option<ProgramImage>, held: Option<&ProgramImage>, rate_hz: f32) -> Result<FineStream, String> {
    let fields = moving_fields(traj, set, held.or(edit_buffer.as_ref()));
    if fields.is_empty() {
        return Err("the trajectory moves none of the 10-bit fields a fine stream carries (cutoff, reso_1 to reso_3, \
                    fine_cents, temperament_cents) and holds none it sets away from the 10-bit value the synth holds, \
                    so it played by CC"
            .into());
    }
    let Some(base) = edit_buffer else {
        return Err("no edit buffer has been read from the synth (it is read when the synth connects), so there is no \
                    image to build dumps from; it played by CC"
            .into());
    };
    Ok(FineStream::new(base, fields, rate_hz))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake_synth::filled_image;
    use ps3300_core::semantic::{PartialPanelParams, PartialSemanticPatch};
    use ps3300_core::trajectory::{EasingCurve, TrajectoryKeyframe, TrajectorySpec};

    /// An ideal worker clock: each call is one tick later than the last.
    struct Ticks(Instant, u32);

    impl Ticks {
        fn new() -> Self {
            Self(Instant::now(), 0)
        }

        fn next(&mut self) -> Instant {
            self.1 += 1;
            self.0 + crate::engine::TICK * (self.1 - 1)
        }
    }

    fn cutoff_sweep(duration_ms: u64, from: f32, to: f32) -> ResolvedTrajectory {
        let at = |time_norm: f32, v: f32| TrajectoryKeyframe {
            time_norm,
            easing: EasingCurve::Linear,
            patch_target: PartialSemanticPatch { panel_1: Some(PartialPanelParams { cutoff: Some(v), ..Default::default() }), ..Default::default() },
            note_events: vec![],
            physical: None,
        };
        let spec = TrajectorySpec { name: "fine".into(), duration_ms, keyframes: vec![at(0.0, from), at(1.0, to)], audition_notes: vec![], release_notes_at_end: true };
        spec.resolve(&SemanticPatch::default()).unwrap()
    }

    fn left_cutoff() -> FineField {
        FineField { panel: 0, knob: FineKnob::Cutoff }
    }

    #[test]
    fn ten_bit_values_follow_the_image_scale() {
        let mut s = SemanticPatch::default();
        let f = left_cutoff();
        for (v, want) in [(0.0, 0), (1.0, 1023), (0.5, 512), (-3.0, 0), (f32::NAN, 0)] {
            s.panels[0].cutoff = v;
            assert_eq!(f.ten_bit(&s), want, "cutoff {v}");
        }
        let fine = FineField { panel: 1, knob: FineKnob::Fine };
        // 0 cents where CC 64 lands; 50 cents is CC 95.5, halfway from 765 to 774, 769.5 rounded up.
        for (v, want) in [(0.0, 516), (-100.0, 0), (100.0, 1023), (50.0, 770)] {
            s.panels[1].fine_cents = v;
            assert_eq!(fine.ten_bit(&s), want, "fine {v}");
        }
        // A CC value carried at 10 bits reads back as the same CC.
        for cc in 0..=127u8 {
            s.panels[0].cutoff = f32::from(cc) / 127.0;
            assert_eq!(f.cc_value(f.ten_bit(&s)), cc);
        }
        assert_eq!(FineField::all().len(), 51);
        assert_eq!(FineField { panel: 2, knob: FineKnob::Temperament(9) }.name(), "panel_3.temperament_cents[9]");
        assert_eq!(FineField { panel: 2, knob: FineKnob::Temperament(9) }.cc(), panel::TEMPERAMENT[9]);
    }

    #[test]
    fn only_the_fields_that_glide_are_owned() {
        let set = [left_cutoff()];
        assert_eq!(moving_fields(&cutoff_sweep(1000, 0.3, 0.4), &set, None), vec![left_cutoff()]);
        assert!(moving_fields(&cutoff_sweep(1000, 0.3, 0.3), &set, None).is_empty(), "a held value is not streamed");
        let mut image = filled_image(1, "x");
        image.set_ten_bit(CcTarget::Panel(0), panel::DLPF_CUTOFF, left_cutoff().ten_bit(&cutoff_sweep(1000, 0.3, 0.3).final_patch()));
        let why = choose(&cutoff_sweep(1000, 0.3, 0.3), &set, Some(image.clone()), None, 10.0).unwrap_err();
        assert!(why.contains("moves none"), "{why}");
        let why = choose(&cutoff_sweep(1000, 0.3, 0.4), &set, None, None, 10.0).unwrap_err();
        assert!(why.contains("no edit buffer"), "{why}");
    }

    /// A trajectory whose keyframes all hold a field at one value streams it when the synth holds
    /// another, compared with the worker's copy of the synth's edit buffer: the night of
    /// 2026-12-10 a restore held all 12 pots at 0.0 while the synth held 4.7619 (CC 67), and it fell
    /// back to CC, "moves none of the 10-bit fields". A field the keyframes do not name is never
    /// streamed for differing from the copy: its keyframes carry the live patch's 7-bit reading.
    /// Seen failing with keyframes compared only with each other (the pots not streamed).
    #[test]
    fn a_set_held_at_one_value_streams_when_the_synth_holds_another() {
        let pots = |c: f32| TrajectoryKeyframe {
            time_norm: 0.0,
            easing: EasingCurve::Linear,
            patch_target: PartialSemanticPatch { panel_1: Some(PartialPanelParams { temperament_cents: Some([c; 12]), ..Default::default() }), ..Default::default() },
            note_events: vec![],
            physical: None,
        };
        let spec = TrajectorySpec { name: "restore".into(), duration_ms: 1000, keyframes: vec![pots(0.0), TrajectoryKeyframe { time_norm: 1.0, ..pots(0.0) }], audition_notes: vec![], release_notes_at_end: true };
        let mut live = SemanticPatch::default();
        live.panels[0].temperament_cents = [ps3300_core::codec::cc_to_bipolar(67, 100.0); 12];
        live.panels[1].fine_cents = ps3300_core::codec::cc_to_bipolar(66, 100.0);
        let traj = spec.resolve_on(&live, ps3300_core::trajectory::KeyframeGrid::TenBit).unwrap();
        let set = set_by(&spec);
        let left_pots: Vec<FineField> = (0..12).map(|k| FineField { panel: 0, knob: FineKnob::Temperament(k) }).collect();
        assert_eq!(set, left_pots, "the keyframes name LEFT's pots and nothing else");

        let mut synth = filled_image(3, "held");
        for (k, &cc) in panel::TEMPERAMENT.iter().enumerate() {
            synth.set_ten_bit(CcTarget::Panel(0), cc, sysex::cc_to_10bit(67) + u16::from(k % 3 == 0));
        }
        // CENTER's FINE between CC steps on the synth, the live patch on CC 66: not named, not streamed.
        synth.set_ten_bit(CcTarget::Panel(1), panel::SG_FINE, sysex::cc_to_10bit(66) + 3);
        assert!(moving_fields(&traj, &set, None).is_empty(), "the keyframes alone do not move");
        assert_eq!(moving_fields(&traj, &set, Some(&synth)), left_pots, "the synth holds the pots elsewhere");
        let stream = choose(&traj, &set, Some(synth.clone()), Some(&synth), 10.0).expect("a fine stream");
        assert_eq!(stream.fields(), &left_pots[..]);

        let mut at_zero = synth.clone();
        for &cc in &panel::TEMPERAMENT {
            at_zero.set_ten_bit(CcTarget::Panel(0), cc, ps3300_core::codec::TEN_BIT_ZERO);
        }
        assert!(moving_fields(&traj, &set, Some(&at_zero)).is_empty(), "the synth already holds the keyframes' value");
        let why = choose(&traj, &set, Some(synth.clone()), Some(&at_zero), 10.0).unwrap_err();
        assert!(why.contains("holds none it sets away"), "{why}");
    }

    #[test]
    fn the_rate_is_clamped_to_the_measured_range_and_whole_ticks() {
        assert_eq!(ticks_per_dump(10.0), 10);
        assert_eq!(ticks_per_dump(20.0), 5);
        assert_eq!(ticks_per_dump(50.0), 5, "never above 20 per second");
        assert_eq!(ticks_per_dump(0.0), 100, "never below 1 per second");
        assert_eq!(ticks_per_dump(f32::NAN), 10);
        assert_eq!(ticks_per_dump(7.0), 15, "rounded down to a whole tick count: 6.67 per second, not 7.7");
        assert!((effective_rate_hz(7.0) - 100.0 / 15.0).abs() < 1e-4);
    }

    /// One second of ticks with a value that changes every tick: the stream sends one dump per
    /// period, and never two closer than the period.
    #[test]
    fn dumps_go_out_at_the_rate_and_no_faster() {
        for (rate, want) in [(10.0, 10), (20.0, 20), (1.0, 1), (40.0, 20)] {
            let mut s = FineStream::new(filled_image(2, "x"), vec![left_cutoff()], rate);
            let mut sound = SemanticPatch::default();
            let mut at = Vec::new();
            let mut clock = Ticks::new();
            for tick in 0..100u32 {
                sound.panels[0].cutoff = tick as f32 / 1000.0;
                s.offer(&sound);
                if s.tick(clock.next()) == Step::Dump {
                    at.push(tick);
                }
            }
            assert_eq!(at.len(), want, "rate {rate}: {at:?}");
            let every = ticks_per_dump(rate);
            assert!(at.windows(2).all(|w| w[1] - w[0] == every), "rate {rate}: {at:?}");
        }
    }

    #[test]
    fn a_still_value_sends_nothing_and_the_end_waits_for_the_last_values() {
        let mut s = FineStream::new(filled_image(3, "x"), vec![left_cutoff()], 10.0);
        let mut clock = Ticks::new();
        let mut sound = SemanticPatch::default();
        sound.panels[0].cutoff = 0.25;
        s.offer(&sound);
        assert_eq!(s.tick(clock.next()), Step::Dump);
        assert!((0..30).all(|_| s.tick(clock.next()) == Step::Idle), "nothing new, nothing sent");
        // The last value arrives two ticks after a dump: it waits for the period, then the stream ends.
        sound.panels[0].cutoff = 0.5;
        s.offer(&sound);
        assert_eq!(s.tick(clock.next()), Step::Dump);
        s.tick(clock.next());
        sound.panels[0].cutoff = 0.6;
        s.offer(&sound);
        s.finish();
        let steps: Vec<Step> = (0..10).map(|_| s.tick(clock.next())).collect();
        assert_eq!(steps[..8], [Step::Idle; 8], "{steps:?}");
        assert_eq!(steps[8], Step::Dump, "{steps:?}");
        assert_eq!(steps[9], Step::Done);
        assert_eq!(s.last_dump_ccs(), vec![(0, panel::DLPF_CUTOFF, 76)], "0.6 at 10 bits reads as CC 76");
    }

    /// The dump is the image the synth sent with only the owned field's two bytes changed, even
    /// when the live patch reads the image's other fields at 7 bits and carries a name.
    #[test]
    fn a_dump_changes_only_the_owned_fields() {
        let base = filled_image(4, "Init Program");
        let mut live = base.patch();
        live.metadata.name = "Some Preset".into();
        let mut s = FineStream::new(base.clone(), vec![left_cutoff()], 10.0);
        let mut sound = SemanticPatch::from_hardware(&live);
        sound.panels[0].cutoff = 0.4567;
        s.offer(&sound);
        assert_eq!(s.tick(Instant::now()), Step::Dump);
        let image = s.image(&live);
        let moved = image.diff(&base);
        assert!(!moved.is_empty() && moved.iter().all(|&o| o == 448 + 48 || o == 448 + 49), "{moved:?}");
        assert_eq!(image.ten_bit(CcTarget::Panel(0), panel::DLPF_CUTOFF), Some(467), "0.4567 of 1023");
        assert_eq!(image.name(), "Init Program");
    }

    #[test]
    fn a_yielded_stream_sends_everything_again_and_marks_nothing() {
        let mut s = FineStream::new(filled_image(5, "x"), vec![left_cutoff()], 10.0);
        let mut clock = Ticks::new();
        let mut sound = SemanticPatch::default();
        sound.panels[0].cutoff = 0.3;
        s.offer(&sound);
        assert_eq!(s.tick(clock.next()), Step::Dump);
        assert_eq!(s.last_dump_ccs().len(), 1);
        for _ in 0..12 {
            clock.next();
            s.yield_tick();
        }
        assert!(s.last_dump_ccs().is_empty(), "CCs carried the field during the write");
        assert_eq!(s.yielded_ticks(), 12);
        assert_eq!(s.tick(clock.next()), Step::Dump, "the same value goes out again once the write is over");
    }

    #[test]
    fn the_plan_counts_the_dumps_of_an_ideal_run() {
        let traj = cutoff_sweep(2000, 0.30, 0.40);
        let s = choose(&traj, &[], Some(filled_image(6, "x")), None, 10.0).unwrap();
        let plan = FinePlan::of(&s, &traj);
        assert_eq!(plan.fields, vec!["panel_1.cutoff".to_string()]);
        assert_eq!(plan.rate_hz, 10.0);
        // A dump at 0, 100, ..., 2000 ms: 21, the last carrying the end value.
        assert_eq!(plan.dumps, 21);
        assert_eq!(plan.bytes_per_dump, 8 + sysex::PACKED_PROGRAM_BYTES);
        let fast = FinePlan::of(&choose(&traj, &[], Some(filled_image(6, "x")), None, 20.0).unwrap(), &traj);
        assert_eq!(fast.dumps, 41);
    }
}
