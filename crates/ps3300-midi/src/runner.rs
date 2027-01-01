//! Plays a resolved trajectory against wall-clock time.

use std::time::{Duration, Instant};

use ps3300_core::semantic::SemanticPatch;
use ps3300_core::state::SynthEngineState;
use ps3300_core::trajectory::{NoteAction, ResolvedTrajectory};

use crate::sequencer::NoteMsg;

/// What one tick produced.
#[derive(Debug, Clone, PartialEq)]
pub struct RunnerTick {
    pub sound: SemanticPatch,
    /// Note-ons and note-offs in the order their events came, before channel
    /// routing (`sequencer::encode_note`).
    pub notes: Vec<NoteMsg>,
    /// When each of `notes` was due, ms from the start: its event's time, or the trajectory's end
    /// for the final release. The worker wakes at [`TrajectoryRunner::next_due`] to send it, so it
    /// leaves when due, late only by how late that wake comes.
    pub due_ms: Vec<f64>,
    pub progress: f32,
    pub elapsed_ms: u64,
    pub finished: bool,
}

/// A held key: zero-based panel (`None` is every panel) and note.
type Key = (Option<u8>, u8);

/// True when a key started with `key_panel` sounds on panel `p`.
fn covers(key_panel: Option<u8>, p: u8) -> bool {
    key_panel.is_none_or(|k| k == p)
}

#[derive(Debug, Clone)]
pub struct TrajectoryRunner {
    traj: ResolvedTrajectory,
    started: Instant,
    last_t: Option<f32>,
    due: Option<Instant>,
    held: Vec<Key>,
    /// Set by the tick that reached the end and sent the final release.
    finished: bool,
}

impl TrajectoryRunner {
    pub fn new(traj: ResolvedTrajectory, started: Instant) -> Self {
        let mut runner = Self { traj, started, last_t: None, due: None, held: Vec::new(), finished: false };
        runner.due = runner.compute_due();
        runner
    }

    pub(crate) fn apply_sound(&self, state: &mut SynthEngineState, tick: &RunnerTick) {
        self.traj.apply_sample(state, &tick.sound);
    }

    pub fn name(&self) -> &str {
        &self.traj.name
    }

    pub fn duration_ms(&self) -> u64 {
        self.traj.duration_ms
    }

    /// The instant the playback's clock counts from.
    pub fn started(&self) -> Instant {
        self.started
    }

    /// Notes held on any panel, each once, in the order they started.
    pub fn held_notes(&self) -> Vec<u8> {
        let mut notes = Vec::with_capacity(self.held.len());
        for &(_, n) in &self.held {
            if !notes.contains(&n) {
                notes.push(n);
            }
        }
        notes
    }

    /// Keys held, as (panel, note) in the order they started; panel `None` sounds on every panel.
    pub fn held_keys(&self) -> Vec<(Option<u8>, u8)> {
        self.held.clone()
    }

    /// True when any note event plays one panel only.
    pub fn has_panel_notes(&self) -> bool {
        self.traj.has_panel_notes()
    }

    /// Play every note event on all panels (single-channel MIDI mode).
    pub fn clear_panels(&mut self) {
        self.traj.clear_panels();
    }

    /// Drop the held keys `pick` selects and return the note-offs that silence
    /// them. A panel another held key still sounds on keeps its note: an
    /// all-panel note and a one-panel note on the same key share that panel's
    /// channel, so releasing one must not cut the other.
    fn release(&mut self, pick: impl Fn(&Key) -> bool) -> Vec<NoteMsg> {
        let (gone, kept): (Vec<Key>, Vec<Key>) = self.held.drain(..).partition(|k| pick(k));
        self.held = kept;
        let mut out = Vec::new();
        let mut done: Vec<u8> = Vec::new();
        for &(_, n) in &gone {
            if done.contains(&n) {
                continue;
            }
            done.push(n);
            let sounds = |keys: &[Key], p: u8| keys.iter().any(|&(k, m)| m == n && covers(k, p));
            let silence: Vec<u8> = (0..3).filter(|&p| sounds(&gone, p) && !sounds(&self.held, p)).collect();
            if silence.len() == 3 {
                out.push(NoteMsg::Off { note: n, panel: None });
            } else {
                out.extend(silence.into_iter().map(|p| NoteMsg::Off { note: n, panel: Some(p) }));
            }
        }
        out
    }

    /// The trajectory's fraction at `elapsed` from the start, as [`TrajectoryRunner::tick`] reads
    /// it and [`TrajectoryRunner::next_due`] searches it: f32 seconds over the duration.
    fn fraction_at(&self, elapsed: Duration) -> f32 {
        let total = Duration::from_millis(self.traj.duration_ms);
        (elapsed.as_secs_f32() / total.as_secs_f32()).clamp(0.0, 1.0)
    }

    /// When the next tick has something to send that no tick has sent: the earliest note event
    /// not yet sent, or the end, whose tick sends the final release and finishes the run. `None`
    /// once a tick has finished it. The worker sleeps to this instant ([`crate::engine`]'s
    /// `Worker::next_deadline`), so an event leaves at its own time and not at the next 10 ms tick.
    ///
    /// The instant is the first nanosecond at which `tick` sends the event: `tick` reads time as an
    /// f32 fraction of the duration, so the instant is found on that same reading. An event's
    /// fraction turned back into a time can land short of it, by under a microsecond, and a wake
    /// there would send nothing and wake again at once.
    pub fn next_due(&self) -> Option<Instant> {
        self.due
    }

    // Both the sleep planner and the deadline path ask on every wake.
    // Only consuming an event or reaching the end changes the answer.
    fn compute_due(&self) -> Option<Instant> {
        if self.finished {
            return None;
        }
        let total = Duration::from_millis(self.traj.duration_ms);
        let end = self.started + total;
        let next = self.traj.events_in(self.last_t, f32::INFINITY).next().map_or(f32::INFINITY, |e| e.time_norm);
        // No event left, or none the run reaches before its end (a zero duration reads NaN).
        let before_end = next <= self.fraction_at(total);
        if !before_end {
            return Some(end);
        }
        let reaches = |ns: u64| self.fraction_at(Duration::from_nanos(ns)) >= next;
        if reaches(0) {
            return Some(self.started);
        }
        // reaches(lo) is false and reaches(hi) true throughout; the fraction never falls as time
        // grows, so `hi` ends at the first nanosecond that reaches the event.
        let (mut lo, mut hi) = (0u64, u64::try_from(total.as_nanos()).unwrap_or(u64::MAX));
        while hi - lo > 1 {
            let mid = lo + (hi - lo) / 2;
            if reaches(mid) {
                hi = mid;
            } else {
                lo = mid;
            }
        }
        Some(self.started + Duration::from_nanos(hi))
    }

    pub fn tick(&mut self, now: Instant) -> RunnerTick {
        let elapsed = now.saturating_duration_since(self.started);
        let total = Duration::from_millis(self.traj.duration_ms);
        let t = self.fraction_at(elapsed);
        let finished = elapsed >= total;
        self.finished |= finished;

        let refresh = finished || self.due.is_some_and(|d| now >= d) || self.last_t.is_some_and(|last| t < last);
        let events: Vec<_> = if refresh || self.last_t.is_none() {
            self.traj.events_in(self.last_t, t).cloned().collect()
        } else {
            Vec::new()
        };
        let duration_ms = self.traj.duration_ms as f64;
        let mut notes = Vec::new();
        let mut due_ms = Vec::new();
        for e in events {
            let panel = e.panel;
            let due = (f64::from(e.time_norm) * duration_ms).clamp(0.0, duration_ms);
            match e.cluster.action {
                NoteAction::Hold => {
                    for &n in &e.cluster.notes {
                        if !self.held.contains(&(panel, n)) {
                            self.held.push((panel, n));
                            notes.push(NoteMsg::On { note: n, velocity: e.cluster.velocity, panel });
                        }
                    }
                }
                NoteAction::Release => {
                    let list = e.cluster.notes;
                    notes.extend(self.release(|&(k, m)| list.contains(&m) && (panel.is_none() || k == panel)));
                }
                NoteAction::ReleaseAll => notes.extend(self.release(|&(k, _)| panel.is_none() || k == panel)),
            }
            due_ms.resize(notes.len(), due);
        }
        self.last_t = Some(t);
        if refresh {
            self.due = self.compute_due();
        }
        if finished && self.traj.release_notes_at_end {
            notes.extend(self.release(|_| true));
            due_ms.resize(notes.len(), duration_ms);
        }
        RunnerTick {
            sound: self.traj.sample(t),
            notes,
            due_ms,
            progress: t,
            elapsed_ms: elapsed.as_millis().min(u128::from(self.traj.duration_ms)) as u64,
            finished,
        }
    }

    /// Stop now; returns note-offs for everything still held.
    pub fn abort(&mut self) -> Vec<NoteMsg> {
        self.release(|_| true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ps3300_core::semantic::{PartialPanelParams, PartialSemanticPatch};
    use ps3300_core::trajectory::{EasingCurve, NoteCluster, TrajectoryKeyframe, TrajectoryNoteEvent, TrajectorySpec};

    fn spec() -> TrajectorySpec {
        let cutoff = |v| PartialSemanticPatch {
            all_panels: Some(PartialPanelParams { cutoff: Some(v), ..Default::default() }),
            ..Default::default()
        };
        TrajectorySpec {
            name: "sweep".into(),
            duration_ms: 1000,
            keyframes: vec![
                TrajectoryKeyframe {
                    time_norm: 0.0,
                    easing: EasingCurve::Linear,
                    patch_target: cutoff(0.0),
                    note_events: vec![NoteCluster { notes: vec![50, 57], velocity: 90, action: NoteAction::Hold }],
                    physical: None,
                },
                TrajectoryKeyframe {
                    time_norm: 1.0,
                    easing: EasingCurve::Linear,
                    patch_target: cutoff(1.0),
                    note_events: vec![],
                    physical: None,
                },
            ],
            audition_notes: vec![],
            release_notes_at_end: true,
        }
    }

    #[test]
    fn ticks_emit_sweep_notes_once_and_release_at_end() {
        let t0 = Instant::now();
        let mut r = TrajectoryRunner::new(spec().resolve(&SemanticPatch::default()).unwrap(), t0);
        let first = r.tick(t0);
        assert_eq!(first.notes, vec![on(50, None), on(57, None)]);
        assert_eq!(first.sound.panels[0].cutoff, 0.0);
        let mut last_cutoff = 0.0;
        for ms in (10..1000).step_by(10) {
            let tick = r.tick(t0 + Duration::from_millis(ms));
            assert!(tick.notes.is_empty(), "notes fire once");
            assert!(tick.sound.panels[0].cutoff >= last_cutoff);
            last_cutoff = tick.sound.panels[0].cutoff;
            assert!(!tick.finished);
        }
        let mid = r.clone().tick(t0 + Duration::from_millis(500));
        assert!((mid.progress - 0.5).abs() < 0.01);
        let end = r.tick(t0 + Duration::from_millis(1000));
        assert!(end.finished);
        assert_eq!(end.sound.panels[0].cutoff, 1.0);
        assert_eq!(end.notes, vec![off(50, None), off(57, None)]);
        assert!(r.held_notes().is_empty());
    }

    #[test]
    fn abort_returns_held_notes() {
        let t0 = Instant::now();
        let mut r = TrajectoryRunner::new(spec().resolve(&SemanticPatch::default()).unwrap(), t0);
        r.tick(t0);
        assert_eq!(r.abort(), vec![off(50, None), off(57, None)]);
        assert!(r.abort().is_empty());
    }

    fn on(note: u8, panel: Option<u8>) -> NoteMsg {
        NoteMsg::On { note, velocity: 90, panel }
    }

    fn off(note: u8, panel: Option<u8>) -> NoteMsg {
        NoteMsg::Off { note, panel }
    }

    /// A 1000 ms trajectory with these note events and no sound change.
    fn with_events(events: Vec<(f32, Vec<u8>, NoteAction, Option<u8>)>) -> TrajectoryRunner {
        let mut s = spec();
        s.keyframes[0].note_events.clear();
        s.audition_notes = events
            .into_iter()
            .map(|(time_norm, notes, action, panel)| TrajectoryNoteEvent { time_norm, notes, velocity: 90, action, panel })
            .collect();
        TrajectoryRunner::new(s.resolve(&SemanticPatch::default()).unwrap(), Instant::now())
    }

    fn notes_at(r: &mut TrajectoryRunner, ms: u64) -> Vec<NoteMsg> {
        let t0 = r.started;
        r.tick(t0 + Duration::from_millis(ms)).notes
    }

    #[test]
    fn panel_notes_start_and_end_on_their_own_panel() {
        // Panel 3 (index 2) holds 60 while panel 1 plays 64; the release names panel 3.
        let mut r = with_events(vec![
            (0.0, vec![60], NoteAction::Hold, Some(3)),
            (0.0, vec![64], NoteAction::Hold, Some(1)),
            (0.5, vec![60], NoteAction::Release, Some(3)),
        ]);
        assert_eq!(notes_at(&mut r, 0), vec![on(60, Some(2)), on(64, Some(0))]);
        assert_eq!(r.held_notes(), vec![60, 64]);
        assert_eq!(notes_at(&mut r, 500), vec![off(60, Some(2))]);
        assert_eq!(notes_at(&mut r, 1000), vec![off(64, Some(0))], "the end releases what is left, on its panel");
    }

    #[test]
    fn a_panel_release_leaves_other_panels_holding_the_same_note() {
        let mut r = with_events(vec![
            (0.0, vec![60], NoteAction::Hold, Some(1)),
            (0.0, vec![60], NoteAction::Hold, Some(2)),
            (0.3, vec![60], NoteAction::Release, Some(1)),
            (0.6, vec![60], NoteAction::Release, Some(1)),
        ]);
        assert_eq!(notes_at(&mut r, 0), vec![on(60, Some(0)), on(60, Some(1))]);
        assert_eq!(notes_at(&mut r, 300), vec![off(60, Some(0))]);
        assert!(notes_at(&mut r, 600).is_empty(), "panel 1 holds nothing more");
        assert_eq!(r.held_notes(), vec![60]);
        assert_eq!(r.abort(), vec![off(60, Some(1))]);
    }

    #[test]
    fn an_all_panel_note_and_a_panel_note_on_one_key_do_not_cut_each_other() {
        // 60 on every panel, and 60 on panel 2 as well. Ending the all-panel
        // note keeps panel 2 sounding; ending the panel-2 note then silences it.
        let mut r = with_events(vec![
            (0.0, vec![60], NoteAction::Hold, None),
            (0.1, vec![60], NoteAction::Hold, Some(2)),
            (0.3, vec![60], NoteAction::Release, None),
        ]);
        notes_at(&mut r, 0);
        assert_eq!(notes_at(&mut r, 100), vec![on(60, Some(1))]);
        // A release without a panel ends the note everywhere, the panel-2 key included.
        assert_eq!(notes_at(&mut r, 300), vec![off(60, None)]);
        assert!(r.held_notes().is_empty());

        let mut r = with_events(vec![
            (0.0, vec![60], NoteAction::Hold, None),
            (0.1, vec![60], NoteAction::Hold, Some(2)),
            (0.3, vec![], NoteAction::ReleaseAll, Some(1)),
            (0.5, vec![60], NoteAction::Release, Some(2)),
        ]);
        notes_at(&mut r, 100);
        assert!(notes_at(&mut r, 300).is_empty(), "panel 1 started nothing");
        assert!(notes_at(&mut r, 500).is_empty(), "the all-panel note still holds panel 2");
        assert_eq!(r.abort(), vec![off(60, None)]);

        // Ending the all-panel note while panel 2 still holds its own: only panels 1 and 3 go quiet.
        let mut r = with_events(vec![(0.0, vec![60], NoteAction::Hold, None), (0.0, vec![60], NoteAction::Hold, Some(2))]);
        notes_at(&mut r, 0);
        let all = r.release(|&(k, _)| k.is_none());
        assert_eq!(all, vec![off(60, Some(0)), off(60, Some(2))]);
        assert_eq!(r.abort(), vec![off(60, Some(1))]);
    }

    /// `next_due` names the first instant a tick sends each event: a tick a nanosecond before it
    /// sends nothing and a tick at it sends the event; after the last event the end is due, then
    /// nothing once a tick has finished the run. Events sit at fractions whose time is not a whole
    /// tick, over a 100 ms run, a 1 s run and a 59.3 s one (the longest is 60 s), where the f32
    /// fraction a tick reads moves in steps of microseconds. On the 100 ms run each fraction turned
    /// back into a time (`total.mul_f64`) lands short of the first instant that sends it. Seen
    /// failing with that conversion in place of the search: the 100 ms run's first event was not
    /// sent at the instant it gave.
    #[test]
    fn next_due_is_the_first_instant_a_tick_sends_the_event() {
        let runs = [(100, [0.015_369f32, 0.030_738, 0.050_369]), (1000, [0.003, 0.5, 0.5053]), (59_300, [0.123_456_7, 0.777_777_7, 0.999_999_9])];
        for (duration_ms, fractions) in runs {
            let mut s = spec();
            s.duration_ms = duration_ms;
            s.keyframes[0].note_events.clear();
            s.release_notes_at_end = true;
            s.audition_notes = fractions
                .iter()
                .enumerate()
                .map(|(k, &time_norm)| TrajectoryNoteEvent { time_norm, notes: vec![60 + k as u8], velocity: 90, action: NoteAction::Hold, panel: None })
                .collect();
            let t0 = Instant::now();
            let mut r = TrajectoryRunner::new(s.resolve(&SemanticPatch::default()).unwrap(), t0);
            for k in 0..fractions.len() {
                let due = r.next_due().expect("an event is due");
                assert!(r.clone().tick(due - Duration::from_nanos(1)).notes.is_empty(), "{duration_ms} ms run, event {k}: nothing a nanosecond early");
                assert_eq!(r.tick(due).notes, vec![on(60 + k as u8, None)], "{duration_ms} ms run, event {k} at {:?}", due - t0);
            }
            let end = t0 + Duration::from_millis(duration_ms);
            assert_eq!(r.next_due(), Some(end), "the end, for the final release");
            assert!(r.tick(end).finished);
            assert_eq!(r.next_due(), None);
        }
    }

    #[test]
    fn cached_deadline_survives_empty_ticks_late_wakes_and_simultaneous_panels() {
        let mut r = with_events(vec![
            (0.125, vec![60], NoteAction::Hold, Some(1)),
            (0.125, vec![60], NoteAction::Hold, Some(2)),
            (0.125, vec![60], NoteAction::Hold, Some(3)),
            (0.75, vec![60], NoteAction::Release, None),
        ]);
        let start = r.started;
        for ms in [0, 1, 80, 124, 143, 144, 410, 750, 820, 1000] {
            let now = start + Duration::from_millis(ms);
            let tick = r.tick(now);
            assert_eq!(r.next_due(), r.compute_due());
            assert_eq!(tick.notes.len(), match ms { 143 => 3, 750 => 1, _ => 0 });
        }
        assert!(r.held_keys().is_empty());
    }

    #[test]
    fn a_release_and_a_new_note_in_one_tick_keep_their_order() {
        // Before, every note-on of a tick went out ahead of every note-off, so
        // a key released and struck again in one tick ended silent.
        let mut r = with_events(vec![(0.0, vec![60], NoteAction::Hold, None), (0.5, vec![60], NoteAction::Release, None), (0.505, vec![60], NoteAction::Hold, None)]);
        notes_at(&mut r, 0);
        assert_eq!(notes_at(&mut r, 510), vec![off(60, None), on(60, None)]);
    }
}
