//! Plays a `NoteSequence` (a MIDI file performance) against wall-clock time:
//! per-panel note-ons and note-offs plus timed patch changes.

use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

use ps3300_core::hardware::{CcTarget, HardwarePatch, PatchMetadata};
use ps3300_core::semantic::PartialSemanticPatch;
use ps3300_core::state::SynthEngineState;
use ps3300_core::trajectory::{NoteSequence, PotDump};

use crate::layout::WireLayout;
use crate::messages;

/// Most note messages the worker sends from its note queues in one 10 ms span of logical time,
/// from one grid tick to the next, however many wakes the span holds: the sequencer's notes and a
/// connect's released notes share it. Extra messages wait for the next span in order; none are
/// dropped. A note for every panel costs three messages in multi-channel mode and goes whole
/// ([`take_notes`]), so one that starts with one or two messages of a span left carries the span
/// up to two over.
pub const MAX_NOTE_MESSAGES_PER_TICK: usize = 24;

/// A note message before channel routing. `panel` is zero-based; `None` is
/// every panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoteMsg {
    On { note: u8, velocity: u8, panel: Option<u8> },
    Off { note: u8, panel: Option<u8> },
}

impl NoteMsg {
    pub fn is_off(&self) -> bool {
        matches!(self, NoteMsg::Off { .. })
    }
}

/// Channels a note goes to: the panel's own channel in multi-channel mode,
/// else every channel that plays notes.
pub fn note_targets(layout: &WireLayout, panel: Option<u8>) -> Vec<u8> {
    match panel {
        Some(p) if layout.multi_channel => vec![ps3300_core::cc::PANEL_CHANNELS[usize::from(p.min(2))]],
        _ => layout.note_channels(),
    }
}

/// Wire bytes for one note message.
pub fn encode_note(layout: &WireLayout, m: NoteMsg) -> Vec<[u8; 3]> {
    match m {
        NoteMsg::On { note, velocity, panel } => {
            note_targets(layout, panel).into_iter().map(|ch| messages::note_on(ch, note, velocity)).collect()
        }
        NoteMsg::Off { note, panel } => note_targets(layout, panel).into_iter().map(|ch| messages::note_off(ch, note)).collect(),
    }
}

/// Take messages from the front of `queue` until `budget` wire messages are
/// used. At least one message always goes, so the queue cannot stall.
pub fn drain_notes(queue: &mut VecDeque<NoteMsg>, layout: &WireLayout, budget: usize) -> Vec<[u8; 3]> {
    take_notes(queue, layout, budget).into_iter().flat_map(|m| encode_note(layout, m)).collect()
}

/// The note messages `drain_notes` sends this tick, before routing.
pub fn take_notes(queue: &mut VecDeque<NoteMsg>, layout: &WireLayout, budget: usize) -> Vec<NoteMsg> {
    let mut out = Vec::new();
    let mut used = 0;
    while let Some(&m) = queue.front() {
        let cost = encode_note(layout, m).len();
        if used > 0 && used + cost > budget {
            break;
        }
        queue.pop_front();
        used += cost;
        out.push(m);
    }
    out
}

/// Take from `queue` the note-offs that may go to the wire ahead of this tick's patch changes,
/// up to `budget` wire messages: every off whose key has no note-on queued before it. Those keys
/// were sounding before this tick, so the off ends them sooner and nothing else moves. An off
/// behind a note-on of its key stays, so a key is never released before it starts. Everything
/// left keeps its order.
pub fn drain_releases(queue: &mut VecDeque<NoteMsg>, layout: &WireLayout, budget: usize) -> Vec<[u8; 3]> {
    take_releases(queue, layout, budget).into_iter().flat_map(|m| encode_note(layout, m)).collect()
}

/// The note-offs `drain_releases` sends this tick, before routing.
pub fn take_releases(queue: &mut VecDeque<NoteMsg>, layout: &WireLayout, budget: usize) -> Vec<NoteMsg> {
    let overlaps = |a: Option<u8>, b: Option<u8>| a.is_none() || b.is_none() || a == b;
    let mut out = Vec::new();
    let mut used = 0;
    let mut started: Vec<(u8, Option<u8>)> = Vec::new();
    let mut kept = VecDeque::with_capacity(queue.len());
    for m in queue.drain(..) {
        match m {
            NoteMsg::On { note, panel, .. } => {
                started.push((note, panel));
                kept.push_back(m);
            }
            NoteMsg::Off { note, panel } => {
                let behind_its_on = started.iter().any(|&(n, p)| n == note && overlaps(p, panel));
                let cost = encode_note(layout, m).len();
                if behind_its_on || used + cost > budget {
                    // Held back: a later off of the same key must not pass it either.
                    started.push((note, panel));
                    kept.push_back(m);
                } else {
                    used += cost;
                    out.push(m);
                }
            }
        }
    }
    *queue = kept;
    out
}

#[derive(Debug, Clone)]
enum Step {
    Off { note: u8, panel: Option<u8> },
    Control(usize),
    On { note: u8, velocity: u8, panel: Option<u8> },
}

impl Step {
    /// Order at equal times: releases, then patch changes, then new notes.
    fn rank(&self) -> u8 {
        match self {
            Step::Off { .. } => 0,
            Step::Control(_) => 1,
            Step::On { .. } => 2,
        }
    }
}

/// What one tick produced.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SequenceTick {
    /// In send order.
    pub notes: Vec<NoteMsg>,
    /// Patches due this tick, in order.
    pub controls: Vec<PartialSemanticPatch>,
    /// Control changes due this tick, in order. [`apply_controls`] sets each step's own after that
    /// step's patch.
    pub ccs: Vec<(CcTarget, u8, u8)>,
    /// Panels' pots at 10 bits due this tick, in order, for 41h dumps. Their patches are in
    /// `controls` too.
    pub pot_dumps: Vec<PotDump>,
    /// How many control steps this tick took, each with everything it sets.
    pub control_steps: u32,
    /// When the first of them was due, ms from the start.
    pub first_control_ms: Option<u64>,
    /// When the last of them was due.
    pub last_control_ms: Option<u64>,
    pub progress: f32,
    pub elapsed_ms: u64,
    pub finished: bool,
}

/// One control step: the semantic patch, the raw CCs it sets and its pots for a dump.
type ControlStep = (PartialSemanticPatch, Vec<(CcTarget, u8, u8)>, Option<PotDump>);

#[derive(Debug, Clone)]
pub struct SequencePlayer {
    name: String,
    steps: Vec<(u64, Step)>,
    patches: Vec<ControlStep>,
    next: usize,
    /// Where the last tick began: the steps from here to `next` are the ones it took.
    taken_from: usize,
    started: Instant,
    duration_ms: u64,
    /// Sounding (panel, note) keys and how many sequence notes hold each. A
    /// note on a held key retriggers it; the key is released only when the
    /// last note holding it ends, so overlapping notes on one key (two tracks
    /// on a panel, or two notes folded onto one key) neither stick nor cut
    /// each other short.
    held: HashMap<(Option<u8>, u8), usize>,
}

impl SequencePlayer {
    /// `started` may lie in the future (a lead-in); nothing plays before it.
    pub fn new(seq: NoteSequence, started: Instant) -> Self {
        let seq = seq.sanitized();
        let duration_ms = seq.duration_ms();
        let mut steps: Vec<(u64, Step)> = Vec::with_capacity(seq.notes.len() * 2 + seq.controls.len());
        // `sanitized` makes every hold at least one tick, so each note's Off
        // sorts after its On.
        for n in &seq.notes {
            steps.push((n.start_ms, Step::On { note: n.note, velocity: n.velocity, panel: n.panel }));
            steps.push((n.start_ms.saturating_add(n.hold_ms), Step::Off { note: n.note, panel: n.panel }));
        }
        let mut patches = Vec::with_capacity(seq.controls.len());
        for c in seq.controls {
            steps.push((c.at_ms, Step::Control(patches.len())));
            patches.push((c.patch, c.ccs, c.pot_dump));
        }
        steps.sort_by_key(|(t, s)| (*t, s.rank()));
        Self { name: seq.name, steps, patches, next: 0, taken_from: 0, started, duration_ms, held: HashMap::new() }
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn duration_ms(&self) -> u64 {
        self.duration_ms
    }

    /// The instant the playback's clock counts from.
    pub fn started(&self) -> Instant {
        self.started
    }

    /// When the next step no tick has played is due: its time from the start, in the whole
    /// milliseconds the sequence holds, so a tick at that instant plays it. `None` once every step
    /// has played. The worker sleeps to this instant (`Worker::next_deadline` in
    /// [`crate::engine`]), so a note or a control leaves at its own time and not at the next 10 ms
    /// tick.
    pub fn next_due(&self) -> Option<Instant> {
        self.steps.get(self.next).map(|&(at, _)| self.started + Duration::from_millis(at))
    }

    /// Keys sounding now.
    pub fn sounding(&self) -> usize {
        self.held.len()
    }

    /// Keys sounding now as (panel, note), sorted.
    pub fn held_keys(&self) -> Vec<(Option<u8>, u8)> {
        let mut keys: Vec<(Option<u8>, u8)> = self.held.keys().copied().collect();
        keys.sort_unstable();
        keys
    }

    /// Note-offs that end `note` on the panels a released `panel` key covered, except those another
    /// held key on the note still sounds on. An all-panel key and a one-panel key share that panel's
    /// channel, so ending one must not cut the other; the trajectory runner keeps the same rule.
    fn silence(&self, panel: Option<u8>, note: u8) -> Vec<NoteMsg> {
        self.offs_for(panel, note, false)
    }

    /// Note-offs for the panels a `panel` key on `note` covers that no other held key on the note
    /// still sounds on: one all-panel off when that is every panel, one off per panel otherwise.
    /// With `skip`, the key's own held entry does not count as another key. The retrigger path
    /// uses that, because its entry is still in `held` while it re-attacks.
    fn offs_for(&self, panel: Option<u8>, note: u8, skip: bool) -> Vec<NoteMsg> {
        let covers = |key: Option<u8>, p: u8| key.is_none_or(|k| k == p);
        let quiet: Vec<u8> = (0..3).filter(|&p| covers(panel, p) && !self.held.keys().any(|&(k, n)| n == note && covers(k, p) && !(skip && k == panel))).collect();
        if quiet.len() == 3 {
            vec![NoteMsg::Off { note, panel: None }]
        } else {
            quiet.into_iter().map(|p| NoteMsg::Off { note, panel: Some(p) }).collect()
        }
    }

    pub fn tick(&mut self, now: Instant) -> SequenceTick {
        self.taken_from = self.next;
        let Some(elapsed) = now.checked_duration_since(self.started) else {
            return SequenceTick::default();
        };
        let elapsed_ms = elapsed.as_millis().min(u128::from(u64::MAX)) as u64;
        let mut out = SequenceTick::default();
        while let Some((at, step)) = self.steps.get(self.next) {
            if *at > elapsed_ms {
                break;
            }
            match *step {
                Step::On { note, velocity, panel } => {
                    let holders = self.held.get_mut(&(panel, note)).copied().unwrap_or(0);
                    let reattack = holders > 0;
                    if reattack {
                        // A re-attack must not cut a panel another held key on the note still sounds
                        // on: an all-panel retrigger beside a one-panel key would end that panel's
                        // voice mid-sound, the way every release path avoids. The offs name only the
                        // panels this key covered alone; the on below re-attacks every panel it covers.
                        let offs = self.offs_for(panel, note, true);
                        out.notes.extend(offs);
                    }
                    self.held.insert((panel, note), holders + 1);
                    out.notes.push(NoteMsg::On { note, velocity, panel });
                }
                Step::Off { note, panel } => {
                    if let Some(holders) = self.held.get_mut(&(panel, note)) {
                        *holders -= 1;
                        if *holders == 0 {
                            self.held.remove(&(panel, note));
                            out.notes.extend(self.silence(panel, note));
                        }
                    }
                }
                Step::Control(i) => {
                    let (patch, ccs, dump) = &self.patches[i];
                    if !patch.is_empty() {
                        out.controls.push(patch.clone());
                    }
                    out.ccs.extend_from_slice(ccs);
                    out.pot_dumps.extend(*dump);
                    out.control_steps += 1;
                    out.first_control_ms.get_or_insert(*at);
                    out.last_control_ms = Some(*at);
                }
            }
            self.next += 1;
        }
        out.finished = self.next >= self.steps.len();
        out.elapsed_ms = elapsed_ms.min(self.duration_ms);
        out.progress = if self.duration_ms == 0 { 1.0 } else { (elapsed_ms as f32 / self.duration_ms as f32).min(1.0) };
        out
    }

    /// The control steps the last tick took, in order: the semantic patch and the raw CCs of each.
    fn taken(&self) -> impl Iterator<Item = (&PartialSemanticPatch, &[(CcTarget, u8, u8)])> {
        self.steps[self.taken_from..self.next].iter().filter_map(|(_, step)| match *step {
            Step::Control(i) => Some((&self.patches[i].0, self.patches[i].1.as_slice())),
            _ => None,
        })
    }

    /// Stop now; returns note-offs for everything still sounding.
    pub fn abort(&mut self) -> Vec<NoteMsg> {
        self.next = self.steps.len();
        self.taken_from = self.next;
        self.held.drain().map(|((panel, note), _)| NoteMsg::Off { note, panel }).collect()
    }
}

/// The CC rows of `patch` alone. It copies no name and no cable, so the worker allocates nothing
/// for it.
fn cc_rows(patch: &HardwarePatch) -> HardwarePatch {
    HardwarePatch { panels: patch.panels, mixer: patch.mixer, virtual_cables: Vec::new(), metadata: PatchMetadata::default() }
}

/// Put the control steps of `player`'s last tick into the live patch, without undo entries. The
/// worker and `timeline` both call this, so a rendered playback changes the patch as a played
/// one does. Returns whether anything was due.
///
/// The steps go in one at a time, in their order, and the speaker saver judges the patch after each,
/// so a tick that comes late and takes several leaves the patch as ticks on time would: a value set
/// while a panel was hot stays held down after the panel has cooled, and of a raw CC and a semantic
/// patch that set one control the later stands.
///
/// `seen` gets each move of each step, as (channel, CC, from, to) in the scheduler's layout: every
/// CC of the live patch the step changed, a volume the saver pulled down among them. A late tick's
/// patch keeps only the last value of each CC; the moves are how the others are counted.
pub fn apply_controls(st: &mut SynthEngineState, player: &SequencePlayer, mut seen: impl FnMut(u8, u8, u8, u8)) -> bool {
    let mut any = false;
    for (patch, ccs) in player.taken() {
        let before = cc_rows(&st.live_patch);
        if !patch.is_empty() {
            let mut sem = st.semantic();
            sem.apply(patch);
            st.set_sound_by_job(&sem);
            any = true;
        }
        if !ccs.is_empty() {
            st.set_ccs_by_job(ccs);
            any = true;
        }
        for (target, cc, to) in st.live_patch.diff(&before) {
            seen(target.channel(), cc, before.get(target, cc), to);
        }
    }
    any
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    use ps3300_core::semantic::PartialPanelParams;
    use ps3300_core::trajectory::{TimedControl, TimedNote};

    fn note(start_ms: u64, hold_ms: u64, note: u8, panel: Option<u8>) -> TimedNote {
        TimedNote { start_ms, hold_ms, note, velocity: 100, panel }
    }

    fn vibrato(depth: f32) -> PartialSemanticPatch {
        let mut p = PartialSemanticPatch::default();
        *p.panel_mut(2) = PartialPanelParams { sg_mod_mg1: Some(depth), ..Default::default() };
        p
    }

    /// Run at 10 ms ticks and collect (tick ms, notes, controls).
    fn run(seq: NoteSequence) -> Vec<(u64, Vec<NoteMsg>, Vec<PartialSemanticPatch>)> {
        let t0 = Instant::now();
        let mut p = SequencePlayer::new(seq, t0);
        let mut out = Vec::new();
        for ms in (0..).step_by(10) {
            let tick = p.tick(t0 + Duration::from_millis(ms));
            if !tick.notes.is_empty() || !tick.controls.is_empty() {
                out.push((ms, tick.notes, tick.controls));
            }
            if tick.finished {
                assert_eq!(p.sounding(), 0, "nothing left sounding at the end");
                return out;
            }
            assert!(ms < 100_000, "sequence never finished");
        }
        unreachable!()
    }

    /// The moves of the steps one late tick takes, CC by CC, and what of them merges once they are
    /// all taken before one flush. A value set twice and a value the CC already holds are no moves;
    /// one the speaker saver holds at the volume the CC has is none either. The saver judges each
    /// step: its pull on a volume as the panel turns hot is a move, and a volume held down stays
    /// there when the panel cools. Seen failing with the saver judging the tick's last step alone:
    /// "held down twice, left: (2, 1, 1), right: (0, 0, 0)"; and with the moves of raw CCs alone:
    /// "one patch, left: (0, 0, 0), right: (1, 0, 0)".
    #[test]
    fn a_tick_s_control_changes_merge_only_where_a_cc_moves_twice() {
        use ps3300_core::cc::{mixer, panel};
        let (left, mix, volume) = (CcTarget::Panel(0), CcTarget::Mixer, mixer::CH1_VOLUME);
        let mut start = HardwarePatch::default();
        for (target, cc, v) in [(left, 34, 64), (mix, volume, 100), (mix, mixer::CH1_ON, 127), (left, panel::RESO_INT, 120), (left, panel::DLPF_PEAK, 20)] {
            start.set(target, cc, v);
        }
        let mut hot = start.clone();
        hot.set(left, panel::DLPF_PEAK, 120);
        // (moves, replaced, cancelled), and the live patch after. One step a millisecond, one tick.
        type Set = (PartialSemanticPatch, Vec<(CcTarget, u8, u8)>);
        let run = |from: &HardwarePatch, steps: Vec<Set>| {
            let controls = (0..).zip(steps).map(|(at_ms, (patch, ccs))| TimedControl { at_ms, patch, ccs, pot_dump: None }).collect();
            let t0 = Instant::now();
            let mut player = SequencePlayer::new(NoteSequence { name: "n".into(), notes: vec![], controls }, t0);
            assert!(player.tick(t0 + Duration::from_secs(1)).finished);
            let mut st = SynthEngineState::default();
            st.live_patch = from.clone();
            let (mut sched, mut moves) = (crate::scheduler::OutputScheduler::default(), 0);
            apply_controls(&mut st, &player, |ch, cc, from, to| {
                moves += 1;
                sched.step(ch, cc, from, to);
            });
            let u = sched.take_unsent();
            ((moves, u.steps_replaced, u.steps_cancelled), st.live_patch)
        };
        let raw = |from: &HardwarePatch, ccs: &[(CcTarget, u8, u8)]| run(from, ccs.iter().map(|&c| (PartialSemanticPatch::default(), vec![c])).collect());
        let count = |ccs: &[(CcTarget, u8, u8)]| raw(&start, ccs).0;
        assert_eq!(count(&[(left, 34, 102)]), (1, 0, 0), "one move");
        assert_eq!(count(&[(left, 34, 64), (left, 34, 102), (left, 34, 102)]), (1, 0, 0), "the held value, and one twice");
        assert_eq!(count(&[(left, 34, 102), (left, 34, 64)]), (2, 1, 1), "there and back");
        assert_eq!(count(&[(left, 34, 102), (left, 34, 64), (left, 34, 102)]), (3, 1, 1), "there, back and there");
        assert_eq!(count(&[(left, 34, 65), (CcTarget::Panel(1), 34, 66), (left, 35, 1)]), (3, 0, 0), "three CCs");
        assert_eq!(count(&[(left, 3, 65), (mix, 34, 65)]), (0, 0, 0), "CCs no control has");

        assert_eq!(raw(&hot, &[(mix, volume, 120), (mix, volume, 110)]).0, (0, 0, 0), "held down twice");
        assert_eq!(raw(&hot, &[(mix, volume, 90), (mix, volume, 120)]).0, (2, 1, 1), "back to the ceiling");
        assert_eq!(count(&[(mix, volume, 120), (left, panel::DLPF_PEAK, 120)]), (3, 1, 1), "up, then pulled back as the panel turns hot");
        let (moves, end) = raw(&hot, &[(mix, volume, 90), (mix, volume, 120), (left, panel::DLPF_PEAK, 20)]);
        assert_eq!((moves, end.get(mix, volume)), ((3, 1, 1), 100), "held at the ceiling, and there once the panel cools");

        let start_depth = ps3300_core::semantic::SemanticPatch::from_hardware(&start).panels[2].sg_mod_mg1;
        assert_eq!(run(&start, vec![(vibrato(0.9), vec![])]).0, (1, 0, 0), "one patch");
        let (moves, end) = run(&start, vec![(vibrato(0.9), vec![]), (vibrato(start_depth), vec![])]);
        assert_eq!((moves, end), ((2, 1, 1), start.clone()), "a patch there and back");
    }

    #[test]
    fn notes_route_to_their_panel_and_release_on_time() {
        let seq = NoteSequence { name: "n".into(), notes: vec![note(0, 500, 60, Some(2)), note(200, 100, 36, None)], controls: vec![] };
        let ev = run(seq);
        assert_eq!(ev[0], (0, vec![NoteMsg::On { note: 60, velocity: 100, panel: Some(2) }], vec![]));
        assert_eq!(ev[1].0, 200);
        assert_eq!(ev[1].1, vec![NoteMsg::On { note: 48, velocity: 100, panel: None }], "folded into range");
        assert_eq!(ev[2], (300, vec![NoteMsg::Off { note: 48, panel: None }], vec![]));
        assert_eq!(ev[3], (500, vec![NoteMsg::Off { note: 60, panel: Some(2) }], vec![]));
    }

    #[test]
    fn a_retriggered_note_is_never_stuck_or_cut_short() {
        // The second 62 starts while the first is held; the first's release must
        // not cut the second, and the second's release must still come.
        let seq = NoteSequence {
            name: "r".into(),
            notes: vec![note(0, 400, 62, Some(1)), note(100, 600, 62, Some(1)), note(100, 50, 62, Some(0))],
            controls: vec![],
        };
        let ev = run(seq);
        let at = |ms| ev.iter().find(|e| e.0 == ms).map(|e| e.1.clone()).unwrap_or_default();
        assert_eq!(
            at(100),
            vec![
                NoteMsg::Off { note: 62, panel: Some(1) },
                NoteMsg::On { note: 62, velocity: 100, panel: Some(1) },
                NoteMsg::On { note: 62, velocity: 100, panel: Some(0) },
            ]
        );
        assert_eq!(at(150), vec![NoteMsg::Off { note: 62, panel: Some(0) }], "other panels are separate keys");
        assert!(at(400).is_empty(), "the second note still holds the key");
        assert_eq!(at(700), vec![NoteMsg::Off { note: 62, panel: Some(1) }]);
        let ons = ev.iter().flat_map(|e| &e.1).filter(|m| !m.is_off()).count();
        let offs = ev.iter().flat_map(|e| &e.1).filter(|m| m.is_off()).count();
        assert_eq!(ons, offs, "every note-on has its note-off");
    }

    #[test]
    fn an_all_panel_note_and_a_panel_note_on_one_key_do_not_cut_each_other() {
        // 60 on every panel from 0 to 300 ms, and on panel 2 alone from 100 to 600 ms. Ending the
        // all-panel note leaves panel 2 sounding; ending both in one tick sends one all-panel off.
        let seq = NoteSequence { name: "a".into(), notes: vec![note(0, 300, 60, None), note(100, 500, 60, Some(1))], controls: vec![] };
        let ev = run(seq);
        let at = |ms| ev.iter().find(|e| e.0 == ms).map(|e| e.1.clone()).unwrap_or_default();
        assert_eq!(at(300), vec![NoteMsg::Off { note: 60, panel: Some(0) }, NoteMsg::Off { note: 60, panel: Some(2) }]);
        assert_eq!(at(600), vec![NoteMsg::Off { note: 60, panel: Some(1) }]);

        for notes in [vec![note(0, 300, 60, Some(1)), note(0, 300, 60, None)], vec![note(0, 300, 60, None), note(0, 300, 60, Some(1))]] {
            let ev = run(NoteSequence { name: "b".into(), notes, controls: vec![] });
            let at = |ms| ev.iter().find(|e| e.0 == ms).map(|e| e.1.clone()).unwrap_or_default();
            let wire: usize = at(300).iter().map(|m| encode_note(&WireLayout { global_channel: 0, multi_channel: true }, *m).len()).sum();
            assert_eq!(wire, 3, "one note-off per panel channel: {:?}", at(300));
        }
    }

    #[test]
    fn an_all_panel_retrigger_does_not_cut_a_panel_key_on_the_note() {
        // 60 on every panel from 0 ms and on panel 2 alone from 500 ms; the all-panel note
        // retriggers at 1000. The retrigger's offs must name only the panels no other key still
        // sounds on: a bare all-panel off would cut panel 2's voice on the shared channel
        // mid-sound. Seen failing with the old retrigger off back in place, which sent
        // Off { panel: None } whatever else held.
        let seq = NoteSequence {
            name: "r2".into(),
            notes: vec![note(0, 2000, 60, None), note(500, 2000, 60, Some(2)), note(1000, 300, 60, None)],
            controls: vec![],
        };
        let ev = run(seq);
        let at = |ms| ev.iter().find(|e| e.0 == ms).map(|e| e.1.clone()).unwrap_or_default();
        assert_eq!(
            at(1000),
            vec![
                NoteMsg::Off { note: 60, panel: Some(0) },
                NoteMsg::Off { note: 60, panel: Some(1) },
                NoteMsg::On { note: 60, velocity: 100, panel: None },
            ]
        );
        assert!(at(1300).is_empty(), "the first all-panel note still holds the key");
        let end = at(2000);
        assert_eq!(end.len(), 2, "{end:?}");
        // Panel 2's voice is the one-panel key's own, so the all-panel note's note-off may not
        // name it: the offs go to the panels the note covered alone.
        assert!(end.iter().any(|m| matches!(m, NoteMsg::Off { note: 60, panel: Some(0) })), "{end:?}");
        assert!(end.iter().any(|m| matches!(m, NoteMsg::Off { note: 60, panel: Some(1) })), "{end:?}");
    }

    #[test]
    fn a_short_note_inside_a_long_one_on_the_same_key_does_not_cut_it() {
        // A pad holds 60 on panel 1 from 0 to 4000 ms; a melody track on the
        // same panel hits 60 from 1000 to 1200 ms. The key retriggers at 1000
        // and stays down until the pad ends.
        let seq = NoteSequence { name: "p".into(), notes: vec![note(0, 4000, 60, Some(0)), note(1000, 200, 60, Some(0))], controls: vec![] };
        let ev = run(seq);
        let at = |ms| ev.iter().find(|e| e.0 == ms).map(|e| e.1.clone()).unwrap_or_default();
        assert_eq!(at(1000), vec![NoteMsg::Off { note: 60, panel: Some(0) }, NoteMsg::On { note: 60, velocity: 100, panel: Some(0) }]);
        assert!(at(1200).is_empty(), "the pad still holds the key");
        assert_eq!(at(4000), vec![NoteMsg::Off { note: 60, panel: Some(0) }]);

        // Ungrouped: 36 and 48 fold onto one key; the longer one decides the release.
        let seq = NoteSequence { name: "f".into(), notes: vec![note(0, 3000, 48, None), note(500, 100, 36, None)], controls: vec![] };
        let ev = run(seq);
        let offs: Vec<u64> = ev.iter().filter(|e| e.1.last().is_some_and(NoteMsg::is_off)).map(|e| e.0).collect();
        assert_eq!(offs, vec![3000]);
    }

    #[test]
    fn a_zero_length_note_is_still_released() {
        let t0 = Instant::now();
        let seq = NoteSequence { name: "z".into(), notes: vec![note(0, 0, 60, Some(0))], controls: vec![] };
        let mut p = SequencePlayer::new(seq, t0);
        let mut sent = Vec::new();
        for ms in (0..100).step_by(10) {
            let tick = p.tick(t0 + Duration::from_millis(ms));
            sent.extend(tick.notes);
            if tick.finished {
                break;
            }
        }
        assert_eq!(sent, vec![NoteMsg::On { note: 60, velocity: 100, panel: Some(0) }, NoteMsg::Off { note: 60, panel: Some(0) }]);
        assert_eq!(p.sounding(), 0);
    }

    #[test]
    fn controls_fire_at_their_time_before_notes_of_the_same_tick() {
        let seq = NoteSequence {
            name: "v".into(),
            notes: vec![note(1000, 900, 67, Some(2))],
            controls: vec![
                TimedControl { at_ms: 990, patch: vibrato(0.0), ccs: vec![], pot_dump: None },
                TimedControl { at_ms: 1450, patch: vibrato(0.016), ccs: vec![], pot_dump: None },
            ],
        };
        let ev = run(seq);
        assert_eq!(ev[0].0, 990);
        assert_eq!(ev[0].2, vec![vibrato(0.0)]);
        assert_eq!(ev[1].0, 1000);
        assert_eq!(ev[2].0, 1450);
        assert_eq!(ev[2].2, vec![vibrato(0.016)]);
        assert_eq!(ev[3].0, 1900);

        // Same time: the release goes first, then the patch, then the new note.
        let same = NoteSequence {
            name: "s".into(),
            notes: vec![note(0, 100, 60, Some(2)), note(100, 100, 60, Some(2))],
            controls: vec![TimedControl { at_ms: 100, patch: vibrato(0.0), ccs: vec![], pot_dump: None }],
        };
        let ev = run(same);
        assert_eq!(ev[1].0, 100);
        assert_eq!(ev[1].1, vec![NoteMsg::Off { note: 60, panel: Some(2) }, NoteMsg::On { note: 60, velocity: 100, panel: Some(2) }]);
        assert_eq!(ev[1].2.len(), 1);
    }

    #[test]
    fn nothing_plays_before_a_lead_in_and_abort_releases_everything() {
        let t0 = Instant::now();
        let seq = NoteSequence { name: "a".into(), notes: vec![note(0, 5000, 60, Some(0)), note(0, 5000, 64, Some(1))], controls: vec![] };
        let mut p = SequencePlayer::new(seq, t0 + Duration::from_millis(300));
        let early = p.tick(t0 + Duration::from_millis(100));
        assert!(early.notes.is_empty() && !early.finished);
        assert_eq!(p.tick(t0 + Duration::from_millis(300)).notes.len(), 2);
        let mut offs = p.abort();
        offs.sort_by_key(|m| match m {
            NoteMsg::Off { note, .. } | NoteMsg::On { note, .. } => *note,
        });
        assert_eq!(offs, vec![NoteMsg::Off { note: 60, panel: Some(0) }, NoteMsg::Off { note: 64, panel: Some(1) }]);
        assert!(p.tick(t0 + Duration::from_millis(6000)).notes.is_empty(), "aborted means silent");
        assert_eq!(p.sounding(), 0);
    }

    /// `next_due` names each step's own instant, after a lead-in too: a tick a nanosecond before
    /// it plays nothing and a tick at it plays the step; once the last step has played, nothing is
    /// due. Seen failing with `next_due` naming the first step whatever had played: after the
    /// note-on it still named 3 ms, not the control's 17.
    #[test]
    fn next_due_is_the_instant_a_tick_plays_the_next_step() {
        let t0 = Instant::now();
        let seq = NoteSequence {
            name: "d".into(),
            notes: vec![note(3, 40, 60, Some(0))],
            controls: vec![TimedControl { at_ms: 17, patch: vibrato(0.5), ccs: vec![], pot_dump: None }],
        };
        let mut p = SequencePlayer::new(seq, t0 + Duration::from_millis(250));
        let ms = |m: u64| t0 + Duration::from_millis(250 + m);
        for (due, what) in [(3, "the note-on"), (17, "the control"), (43, "the note-off")] {
            assert_eq!(p.next_due(), Some(ms(due)), "{what}");
            let early = p.clone().tick(ms(due) - Duration::from_nanos(1));
            assert!(early.notes.is_empty() && early.controls.is_empty(), "{what}: nothing a nanosecond early");
            let at = p.tick(ms(due));
            assert_eq!(at.notes.len() + at.controls.len(), 1, "{what} plays at its instant");
        }
        assert_eq!(p.next_due(), None);
    }

    #[test]
    fn dense_chords_queue_past_the_budget_without_dropping_a_release() {
        let multi = WireLayout { global_channel: 0, multi_channel: true };
        // Nine harp notes on RIGHT, each a sixteenth long, three times over.
        let mut notes = Vec::new();
        for rep in 0..3u64 {
            for k in 0..9u8 {
                notes.push(note(rep * 120, 120, 60 + k * 2, Some(2)));
            }
        }
        let t0 = Instant::now();
        let mut p = SequencePlayer::new(NoteSequence { name: "harp".into(), notes, controls: vec![] }, t0);
        let mut queue = VecDeque::new();
        let mut wire = Vec::new();
        for ms in (0..1000).step_by(10) {
            queue.extend(p.tick(t0 + Duration::from_millis(ms)).notes);
            let sent = drain_notes(&mut queue, &multi, 8);
            assert!(sent.len() <= 8);
            wire.extend(sent);
        }
        assert!(queue.is_empty());
        let on = wire.iter().filter(|m| m[0] == 0x92 && m[2] > 0).count();
        let off = wire.iter().filter(|m| m[0] == 0x82 || (m[0] == 0x92 && m[2] == 0)).count();
        assert_eq!((on, off), (27, 27), "every note-on gets a note-off");
        assert!(wire.iter().all(|m| m[0] & 0x0F == 2), "RIGHT is MIDI channel 3 only");
        // Within each key, on and off alternate, ending off.
        for k in 0..9u8 {
            let key: Vec<bool> = wire.iter().filter(|m| m[1] == 60 + k * 2).map(|m| m[0] == 0x92 && m[2] > 0).collect();
            assert_eq!(key, vec![true, false, true, false, true, false], "key {}", 60 + k * 2);
        }
    }

    #[test]
    fn single_channel_mode_sends_panel_notes_to_the_global_channel() {
        let single = WireLayout { global_channel: 4, multi_channel: false };
        let multi = WireLayout { global_channel: 4, multi_channel: true };
        assert_eq!(note_targets(&single, Some(2)), vec![4]);
        assert_eq!(note_targets(&multi, Some(1)), vec![1]);
        assert_eq!(note_targets(&multi, None), vec![0, 1, 2]);
        let mut q: VecDeque<NoteMsg> = [NoteMsg::On { note: 60, velocity: 90, panel: None }].into();
        assert_eq!(drain_notes(&mut q, &multi, 1).len(), 3, "one message always goes, even over budget");
    }

    #[test]
    fn releases_go_ahead_only_for_keys_already_sounding() {
        let multi = WireLayout { global_channel: 15, multi_channel: true };
        let on = |note, panel| NoteMsg::On { note, velocity: 90, panel };
        let off = |note, panel| NoteMsg::Off { note, panel };
        let mut q: VecDeque<NoteMsg> =
            [on(62, Some(0)), off(60, Some(1)), off(62, Some(0)), off(64, Some(2)), on(65, None), off(65, Some(1)), off(67, Some(0))].into();
        let wire = drain_releases(&mut q, &multi, 2);
        assert_eq!(wire, vec![messages::note_off(1, 60), messages::note_off(2, 64)], "within the budget, in order");
        assert_eq!(
            Vec::from(q),
            vec![on(62, Some(0)), off(62, Some(0)), on(65, None), off(65, Some(1)), off(67, Some(0))],
            "an off behind its key's on stays, an all-panel on covers every panel, and past the budget the rest wait"
        );
    }
}
