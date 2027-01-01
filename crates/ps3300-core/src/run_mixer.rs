//! The player's own sound while a policy runs, and the level the run holds under each volume.
//!
//! # Two sounds
//!
//! While a run goes on the live patch is what sounds: the run moves it, and the synth is sent it. What
//! the player has is kept beside it and read by [`SynthEngineState::own_patch`]. A stop brings that
//! back, a preset saves it, and Undo and Redo go through it. Nobody works it out from the live patch
//! and a list of what the run wrote, which gave a history step the sound of the middle of a word.
//!
//! - A run writes by one door, [`SynthEngineState::set_run_ccs`]. It moves what sounds and never the
//!   player's.
//! - An edit, a load, a history step and a read of the synth go through the other (`as_set`). It works
//!   on the player's sound, and then what the run holds goes back over each control it did not move.
//!   One it moved stands as the edit left it, during the run until the run writes it again and after
//!   the stop. A sound loaded takes every control.
//! - The window draws [`SynthEngineState::shown_patch`]: what sounds, each volume where it is set.
//!
//! # The level
//!
//! Each volume a person set is the most a run may reach on that panel. The run goes on asking for
//! the volumes it would ask for alone, and each ask sounds as many dB below the setting as it would
//! sound below a full knob, on the channel's measured level law ([`curves::volume_under`]). So a
//! swell keeps its shape and its depth in dB at any setting, as under a fader after the synth. A
//! clip at the setting would flatten every swell above it, and a share of the knob's travel would
//! deepen the quiet end, because the law is steepest there: from CC 100 to 50 it falls 10.6 dB, from
//! 50 to 25 another 18. The law was read up to CC 100, and at or over that a setting takes nothing
//! off but its own value as a ceiling. The speaker saver then judges the level like any other
//! volume, on the value that leaves; it never lowers the setting.
//!
//! # What a run starts with
//!
//! A setting is a limit once the person set that volume: by a knob, in the window or on the synth,
//! since the sound was loaded, with the volume still where they left it or where the speaker saver
//! alone lowered it to. The limit is then where they set it. A volume the sound came
//! with is no limit, whatever it is, so a run on a sound with a channel at 0 or low plays as loud as
//! it does with that channel full, until somebody sets that volume. Then that is the limit, from
//! that moment.
//!
//! # A panel switched off
//!
//! A run does not switch on a panel the person switched off since the sound was loaded
//! ([`SynthEngineState::set_run_ccs`] leaves that switch out of its writes). One that the sound came
//! with off is switched on by a mode whose setup does so.
//!
//! # What the setting goes through
//!
//! - A stop, a PANIC, a playback starting, another mode: the volume and switch go back where the
//!   person left them, and a volume they set limits the next run too.
//! - Another policy swapped into the run: the setting, its limit and the switch stand.
//! - The speaker saver: it holds the level lower and leaves the setting and its limit. With no run
//!   it lowers the volume itself, and the next run starts from where the person set it.
//! - A sound loaded, or a program changed: the new sound's volumes are the settings and limit
//!   nothing, and its switches stand. A volume or a switch set after a program change and before the
//!   synth's answer belongs to the new program and stays set by hand, whether a run goes on, stops
//!   before the answer or starts after it.
//! - Undo and redo: the value they bring back is the setting, and it limits if it was set by hand at
//!   that point. Each undo entry keeps which volumes and switches were ([`HandMarks`]), so undoing a
//!   load brings those back too, and undoing the only turn of a knob ends its limit.
//! - The XY pad moves the setting, and it limits as it did before.
//! - A/B is refused while a run goes on ([`NO_COMPARE_IN_RUN`]): the run's next write would end the
//!   compare. A mode that starts while A/B shows the stored patch ends that compare.
//! - A preset, a scene or a program slot written during the run takes the player's own sound.
//! - PULL during the run: a volume it reads, or any control the run holds, is the run's own there, so
//!   the player's stands. Every other control is taken.
//! - A connect: a volume the run has sent to the synth reads back as a level, so there the setting
//!   goes over it, during the run and after its stop. One it has not sent yet is the synth's own and
//!   becomes the setting, unless somebody set that volume. A volume knob turned on the synth while
//!   the cable was out is not seen after the run has sent that volume.
//! - The synth's echo of a level: known by its value for 60 ms after the write, and no setting. A
//!   knob that crosses the run's own level looks the same, so that step is heard only once the synth
//!   shows it sends no echoes, or at the knob's next step. An echo later than 60 ms counts as a
//!   knob; how late the synth echoes, or whether it does, was not measured.
//! - An agent's edit of a volume in a run is a setting like the person's, also where it names the
//!   value the volume stands at, but not where the person's hand is on that knob ([`crate::hands`]).
//! - The app closing ends it: a mark that a volume was set by hand is not stored.

use serde::{Deserialize, Serialize};

use crate::cc::mixer;
use crate::curves;
use crate::hardware::{CcTarget, HardwarePatch};
use crate::state::SynthEngineState;

/// Why A/B is refused in a run, for the window and the tool.
pub const NO_COMPARE_IN_RUN: &str = "A/B waits while a mode or a policy runs, since it moves the patch A/B would compare. Stop it first. Nothing changed";

/// A volume set by hand.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
struct Mark {
    /// Where the person set it.
    set: u8,
    /// Where it stands: `set`, or what the speaker saver alone lowered it to.
    at: u8,
}

/// The volumes and switches set by hand on a sound. An undo entry keeps them with its patch.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandMarks {
    /// Each counts only while the volume stands where the mark says.
    volume: [Option<Mark>; 3],
    /// The switches turned off. Each counts only while the switch is off.
    off: [bool; 3],
}

impl HandMarks {
    /// Volume `p`'s mark, if a volume that stands at `now` is still where it was left.
    fn on(&self, p: usize, now: u8) -> Option<Mark> {
        self.volume[p].filter(|m| m.at == now)
    }
}

/// What was set by hand since the sound was loaded, kept from one run to the next.
#[derive(Debug, Clone, Default)]
pub(crate) struct ByHand {
    pub(crate) marks: HandMarks,
    /// What the speaker saver last lowered each volume from, if its last look did.
    lowered: [Option<u8>; 3],
    /// Whether each volume was set since the last program change.
    volume_since_program: [bool; 3],
    /// The same for each switch.
    switch_since_program: [bool; 3],
}

/// The player's own sound under a run, and what the run holds over it ([`crate::run_mixer`]). A
/// volume's setting is the most the run may reach while its mark in [`ByHand`] counts.
#[derive(Debug, Clone)]
pub(crate) struct RunMixer {
    /// Every control as the player has it, untouched by the run and the speaker saver. Only its rows
    /// count: the cords and the name are the live patch's.
    own: HardwarePatch,
    /// What the run last asked for of each volume.
    asked: [Option<u8>; 3],
    /// The controls that sound where the run put them, each once. One it put where the player has it
    /// is here too.
    holds: Vec<(CcTarget, u8)>,
    /// Those of them somebody set since, and each volume and switch set in the run: what its stop
    /// says it kept.
    taken: Vec<(CcTarget, u8)>,
    /// The controls the run carries a turn on ([`SynthEngineState::ride`]).
    ridden: Vec<(CcTarget, u8)>,
    /// The last turn of each of them, and how many values of a knob came in since the run began.
    turned: Vec<KnobTurn>,
    came_in: u32,
}

impl RunMixer {
    fn hold(&mut self, target: CcTarget, cc: u8) {
        if !self.holds.contains(&(target, cc)) {
            self.holds.push((target, cc));
        }
    }

    /// Somebody set this control. It sounds as the player has it until the run writes it again.
    fn give(&mut self, target: CcTarget, cc: u8) {
        let held = self.holds.iter().position(|&c| c == (target, cc)).map(|i| self.holds.remove(i));
        let mixer = volume_of(target, cc).is_some() || switch_of(target, cc).is_some();
        if (held.is_some() || mixer) && !self.taken.contains(&(target, cc)) {
            self.taken.push((target, cc));
        }
    }
}

/// A knob turned on the synth under a run that carries it. Only a control change that came in from the
/// synth makes one: an edit in the app, a sound laid and the run's own writes do not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KnobTurn {
    pub target: CcTarget,
    pub cc: u8,
    /// Where the hand put it.
    pub value: u8,
    /// Its place among the values that came in since the run began, from 1. A reader that has seen a
    /// later one has seen this one.
    pub count: u32,
}

/// What a run's tick reads of the state ([`SynthEngineState::run_sees`]).
#[derive(Debug, Clone)]
pub struct RunSees {
    /// Each channel's effective hand limit, full travel where none is set.
    pub limits: [u8; 3],
    /// The live patch: what sounds.
    pub sounds: HardwarePatch,
    /// The same with each volume as the run asked for it ([`SynthEngineState::run_view`]).
    pub asked: HardwarePatch,
    /// Each channel's volume as it is set, whatever the run asked for.
    pub set: [u8; 3],
    /// Sounds loaded so far (`SynthEngineState::sounds_loaded`): another count is another sound.
    pub loaded: u64,
}

/// One mixer channel under a run, for the window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct ChannelUnderRun {
    /// The volume as set, 0 to 127: where its knob stands.
    pub set: u8,
    /// The volume the run holds now, 0 to 127, as the synth is sent it.
    pub level: u8,
    /// Whether the setting is the most the run may reach. False while it is the sound's own.
    pub limits: bool,
    /// Whether the channel is on.
    pub on: bool,
}

/// What the end of a run did ([`SynthEngineState::end_run`]).
#[derive(Debug, Clone, Default)]
pub struct RunOver {
    /// Each control that went back, as (row, CC, what sounded, the player's own value).
    pub back: Vec<(CcTarget, u8, u8, u8)>,
    /// What somebody set in the run and the run did not take again: the volumes and switches, and of
    /// the other controls those the run had held.
    pub kept: Vec<(CcTarget, u8, u8)>,
    /// The volumes set since a program change that still waits for its edit buffer.
    pub since_program: Vec<u8>,
}

/// How a change to the sound bears on the settings.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Change {
    /// A control was set: a volume it moved is a limit from here.
    Control,
    /// The whole sound moved: a volume limits as it did.
    Sound,
    /// The synth's edit buffer was read: nobody moved anything.
    Read,
    /// An undo or a redo, with its marks in place already ([`SynthEngineState::marks_back`]).
    History,
    /// Another sound was loaded.
    Load,
}

/// `CH-1 VOLUME` to `CH-3 VOLUME` as 0 to 2.
fn volume_of(target: CcTarget, cc: u8) -> Option<usize> {
    mixer::CH_VOLUME.iter().position(|&c| target == CcTarget::Mixer && c == cc)
}

/// The channel switches as 0 to 2.
fn switch_of(target: CcTarget, cc: u8) -> Option<usize> {
    mixer::CH_ON.iter().position(|&c| target == CcTarget::Mixer && c == cc)
}

/// Whether `cc` of `target` is one of the three channel volumes.
pub fn is_volume(target: CcTarget, cc: u8) -> bool {
    volume_of(target, cc).is_some()
}

fn volumes(patch: &HardwarePatch) -> [u8; 3] {
    mixer::CH_VOLUME.map(|cc| patch.get(CcTarget::Mixer, cc))
}

fn put_volumes(patch: &mut HardwarePatch, v: [u8; 3]) {
    for (cc, v) in mixer::CH_VOLUME.into_iter().zip(v) {
        patch.set(CcTarget::Mixer, cc, v);
    }
}

fn switches(patch: &HardwarePatch) -> [u8; 3] {
    mixer::CH_ON.map(|cc| patch.get(CcTarget::Mixer, cc))
}

/// Every control of `from` into `patch`, whose cords and name stay.
fn put_rows(patch: &mut HardwarePatch, from: &HardwarePatch) {
    (patch.panels, patch.mixer) = (from.panels, from.mixer);
}

/// The volume CC that sounds as far below `most` as `asked` sounds below a full knob.
pub fn level_under(asked: u8, most: u8) -> u8 {
    let off = curves::volume_db(most);
    if off <= curves::SILENCE_DB {
        return 0;
    }
    let knob = curves::volume_under(f64::from(asked) / 127.0, off) * 127.0;
    (knob.round() as u8).min(most)
}

impl SynthEngineState {
    /// Whether channel `p`'s setting under `run` is the most the run may reach.
    fn limits(&self, run: &RunMixer, p: usize) -> bool {
        self.by_hand.marks.on(p, volumes(&run.own)[p]).is_some()
    }

    fn levels(&self, run: &RunMixer) -> [u8; 3] {
        let set = volumes(&run.own);
        std::array::from_fn(|p| match run.asked[p] {
            Some(asked) if self.limits(run, p) => level_under(asked, set[p]),
            Some(asked) => asked,
            None => set[p],
        })
    }

    /// Volume `p` standing at `now`, taken as a setting: where the person set it, if the speaker
    /// saver alone moved it since.
    fn taken_as_set(&mut self, p: usize, now: u8) -> u8 {
        let Some(mark) = self.by_hand.marks.on(p, now) else { return now };
        self.by_hand.marks.volume[p] = Some(Mark { at: mark.set, ..mark });
        mark.set
    }

    /// The speaker saver's look at the live patch, which every change to it ends with. A volume set
    /// by hand that it lowers stays set where it was. Returns the saver's notices.
    pub(crate) fn saver_looks(&mut self) -> Vec<String> {
        let before = volumes(&self.live_patch);
        let warnings = self.limiter.enforce(&mut self.live_patch);
        let after = volumes(&self.live_patch);
        self.by_hand.lowered = [None; 3];
        // Under a run it lowers a level, and the settings are the run's record.
        for p in (0..3).filter(|&p| self.run_mixer.is_none() && after[p] != before[p]) {
            self.by_hand.lowered[p] = Some(before[p]);
            let mark = &mut self.by_hand.marks.volume[p];
            match mark {
                Some(m) if m.at == before[p] => m.at = after[p],
                // Another value brought down to where this one stands is not it.
                Some(m) if m.at == after[p] => *mark = None,
                _ => {}
            }
        }
        warnings
    }

    /// A run begins. The sound as it stands is the player's own from here, whatever the run writes.
    pub fn begin_run(&mut self) {
        let mut own = self.as_left(self.live_patch.clone());
        let now = volumes(&own);
        put_volumes(&mut own, std::array::from_fn(|p| self.taken_as_set(p, now[p])));
        self.run_mixer = Some(RunMixer { own, asked: [None; 3], holds: Vec::new(), taken: Vec::new(), ridden: Vec::new(), turned: Vec::new(), came_in: 0 });
    }

    /// The run plays a phrase, which carries a knob turned on one of `controls` on top of its own
    /// movement ([`crate::phrase::Turned`]). Such a turn is not taken from the run and is no edit of the
    /// sound under it, which the stop puts back. Over with the run; nothing with none. The engine's
    /// `ride` is the way in.
    pub fn ride(&mut self, controls: Vec<(CcTarget, u8)>) {
        if let Some(run) = &mut self.run_mixer {
            run.turned.retain(|t| controls.contains(&(t.target, t.cc)));
            run.ridden = controls;
        }
    }

    pub fn ridden(&self) -> &[(CcTarget, u8)] {
        self.run_mixer.as_ref().map_or(&[], |run| &run.ridden)
    }

    /// A knob on the synth sent `value` for `cc` of `target`. Where the run carries that control, it
    /// sounds there and is the run's: true, and the player's own value stays under it for the stop.
    /// False for any other control, with nothing changed.
    pub fn knob_came_in(&mut self, target: CcTarget, cc: u8, value: u8) -> bool {
        let stood = self.live_patch.get(target, cc);
        let Some(run) = self.run_mixer.as_mut().filter(|run| run.ridden.contains(&(target, cc))) else { return false };
        if stood != value {
            run.came_in += 1;
            run.turned.retain(|t| (t.target, t.cc) != (target, cc));
            run.turned.push(KnobTurn { target, cc, value, count: run.came_in });
            run.hold(target, cc);
            self.xy_pos = None;
            self.live_patch.set(target, cc, value);
            self.saver_looks();
        }
        true
    }

    /// The last turn of each control the run carries.
    pub fn knobs_turned(&self) -> Vec<KnobTurn> {
        self.run_mixer.as_ref().map_or(Vec::new(), |run| run.turned.clone())
    }

    /// The run is over: the player's own sound is the live patch again, for every way a run ends.
    /// Returns what that moved; `None` with no run.
    pub fn end_run(&mut self) -> Option<RunOver> {
        let run = self.run_mixer.take()?;
        let sounded = self.live_patch.clone();
        let mut over = RunOver::default();
        over.back.extend(sounded.diff(&run.own).map(|(target, cc, was)| (target, cc, was, run.own.get(target, cc))));
        for &(target, cc) in &run.taken {
            let value = run.own.get(target, cc);
            if volume_of(target, cc).is_some() || switch_of(target, cc).is_some() || sounded.get(target, cc) == value {
                over.kept.push((target, cc, value));
            }
        }
        over.since_program.extend((0..3).filter(|&p| self.by_hand.volume_since_program[p]).map(|p| mixer::CH_VOLUME[p]));
        if !over.back.is_empty() {
            self.xy_pos = None;
            put_rows(&mut self.live_patch, &run.own);
            self.saver_looks();
        }
        Some(over)
    }

    /// Which channels the synth holds at a level of a run's and not where they are set, once the
    /// volumes last sent to it are `sent`: one a run asked for and that left, until the setting has
    /// left after it. `None` if that is as it was.
    pub fn levels_on_synth_after(&self, sent: [Option<u8>; 3]) -> Option<[bool; 3]> {
        let live = volumes(&self.live_patch);
        let now = std::array::from_fn(|p| match &self.run_mixer {
            _ if sent[p] != Some(live[p]) => self.levels_on_synth[p],
            Some(run) => self.levels_on_synth[p] || run.asked[p].is_some(),
            None => false,
        });
        (now != self.levels_on_synth).then_some(now)
    }

    /// Put into `read`, the edit buffer a connect read, each volume that is a level of a run's, where
    /// it is set. Under a run one the person set stands too. Any other is the synth's own, and
    /// becomes the setting. Returns how many were put in.
    pub fn settings_over_levels(&self, read: &mut HardwarePatch) -> usize {
        let theirs = |p: usize| self.run_mixer.as_ref().is_some_and(|run| self.limits(run, p));
        let ours: Vec<usize> = (0..3).filter(|&p| self.levels_on_synth[p] || theirs(p)).collect();
        for &p in &ours {
            let cc = mixer::CH_VOLUME[p];
            read.set(CcTarget::Mixer, cc, self.setting(CcTarget::Mixer, cc));
        }
        ours.len()
    }

    /// Whether a run goes on, so that what sounds and the player's own sound are two.
    pub fn run_going(&self) -> bool {
        self.run_mixer.is_some()
    }

    /// Whether the run holds `cc` of `target`: it sounds where the run put it.
    pub fn run_holds(&self, target: CcTarget, cc: u8) -> bool {
        self.run_mixer.as_ref().is_some_and(|run| run.holds.contains(&(target, cc)))
    }

    /// The three channels as a run holds them; `None` with no run.
    pub fn channels_under_run(&self) -> Option<[ChannelUnderRun; 3]> {
        let run = self.run_mixer.as_ref()?;
        let (set, level, on) = (volumes(&run.own), volumes(&self.live_patch), switches(&self.live_patch));
        Some(std::array::from_fn(|p| ChannelUnderRun { set: set[p], level: level[p], limits: self.limits(run, p), on: on[p] >= 64 }))
    }

    /// The player's own sound: every control as they have it, whatever a run writes over it, and the
    /// FINE a held pulse trims where they left it. What Save files, what every undo step holds and
    /// what the stop of a run brings back. [`Self::live_patch`] is what sounds.
    pub fn own_patch(&self) -> HardwarePatch {
        let mut patch = self.live_patch.clone();
        match &self.run_mixer {
            Some(run) => {
                put_rows(&mut patch, &run.own);
                patch
            }
            None => self.as_left(patch),
        }
    }

    /// The player's own sound as it would play if the run stopped here: [`Self::own_patch`], where a
    /// volume may be set higher than the speaker saver lets it play, through the saver. With no run it
    /// is the live patch, with the FINE a held pulse trims where they left it. A page that shows a sound
    /// and works on it reads this one: what sounds moves under it at every tick of a run.
    pub fn stopped_patch(&self) -> HardwarePatch {
        let mut patch = self.own_patch();
        self.limiter.enforce(&mut patch);
        patch
    }

    /// What the window draws: the live patch, so a run's movement shows on the knobs, with each volume
    /// where the player set it and not at the level the run holds under that.
    pub fn shown_patch(&self) -> HardwarePatch {
        let mut patch = self.as_left(self.live_patch.clone());
        if let Some(run) = &self.run_mixer {
            put_volumes(&mut patch, volumes(&run.own));
        }
        patch
    }

    /// `cc` of `target` as the player has it.
    pub fn setting(&self, target: CcTarget, cc: u8) -> u8 {
        self.run_mixer.as_ref().map_or(&self.live_patch, |run| &run.own).get(target, cc)
    }

    /// Where `cc` of `target` stands: as it sounds, and a volume where it is set.
    pub(crate) fn stands_at(&self, target: CcTarget, cc: u8) -> u8 {
        if is_volume(target, cc) { self.setting(target, cc) } else { self.live_patch.get(target, cc) }
    }

    /// The live patch as the run knows it: each volume as it asked for it, so what it reads back is
    /// what it wrote and is not scaled twice. One it has not asked for reads as the ask that sounds
    /// the setting.
    pub fn run_view(&self) -> HardwarePatch {
        let mut patch = self.live_patch.clone();
        if let Some(run) = &self.run_mixer {
            let set = volumes(&run.own);
            let full = |p: usize| if self.limits(run, p) { 127 } else { set[p] };
            put_volumes(&mut patch, std::array::from_fn(|p| run.asked[p].unwrap_or_else(|| full(p))));
        }
        patch
    }

    /// What a run's tick reads, both patches from one moment.
    pub fn run_sees(&self) -> RunSees {
        let set = mixer::CH_VOLUME.map(|cc| self.setting(CcTarget::Mixer, cc));
        let limits = self.run_mixer.as_ref().map_or([127; 3], |run| {
            std::array::from_fn(|p| if self.limits(run, p) { set[p] } else { 127 })
        });
        RunSees { sounds: self.live_patch.clone(), asked: self.run_view(), limits, set, loaded: self.sounds_loaded }
    }

    /// A copy with [`Self::run_view`] as its live patch and no run, to try a run's setup on.
    pub fn run_trial(&self) -> Self {
        let mut trial = self.clone();
        trial.live_patch = self.run_view();
        trial.run_mixer = None;
        trial
    }

    /// Write a run's own CCs, with no undo entry: a volume as what the run asks for, and anything
    /// else as it is. This is the run's one door. It moves what sounds and never the player's own
    /// sound. A switch the person turned off stays off, and what they keep stays as it is
    /// ([`crate::keep`]): a volume at the level it had when they said so, which is its setting when
    /// that was before the run. Returns the speaker saver's notices and the channel switches left
    /// off (0 LEFT to 2 RIGHT).
    pub fn set_run_ccs(&mut self, ccs: &[(CcTarget, u8, u8)]) -> (Vec<String>, Vec<usize>) {
        self.xy_pos = None;
        let mut left_off = Vec::new();
        for &(target, cc, value) in ccs {
            if let Some(held) = self.hands.held(target, cc) {
                // A run that asks for a volume in full asks for its setting.
                if value != self.stands_at(target, cc) && !(is_volume(target, cc) && value >= 127) {
                    self.hands.job_tried(held);
                }
            } else if let (Some(run), Some(p)) = (&mut self.run_mixer, volume_of(target, cc)) {
                run.asked[p] = Some(value.min(127));
            } else if let Some(p) = switch_of(target, cc).filter(|&p| value >= 64 && self.off_by_hand(p)) {
                left_off.push(p);
            } else {
                self.live_patch.set(target, cc, value);
                if let Some(run) = &mut self.run_mixer {
                    run.hold(target, cc);
                }
            }
        }
        self.levels_over();
        (self.saver_looks(), left_off)
    }

    /// Put the levels a run holds into the live patch; nothing with no run.
    fn levels_over(&mut self) {
        if let Some(levels) = self.run_mixer.as_ref().map(|run| self.levels(run)) {
            put_volumes(&mut self.live_patch, levels);
        }
    }

    /// Whether the person switched channel `p` (0 to 2) off and it is off still.
    pub fn off_by_hand(&self, p: usize) -> bool {
        self.by_hand.marks.off[p] && self.setting(CcTarget::Mixer, mixer::CH_ON[p]) < 64
    }

    /// The person set this control, in the window or on the synth, and it stands where they left it,
    /// or where the speaker saver put it: call it right after the write. A volume is a limit for a
    /// run from here, also where it did not move. One they keep sounds where they set it: the run
    /// asks nothing more of it.
    pub fn set_by_hand(&mut self, target: CcTarget, cc: u8) {
        if let Some(p) = volume_of(target, cc).filter(|_| self.hands.pinned(target, cc))
            && let Some(run) = &mut self.run_mixer
        {
            run.asked[p] = None;
        }
        self.sounds_as_set(&[(target, cc)]);
        self.stands_by_hand(target, cc);
        self.no_longer_the_assistants(target, cc);
    }

    /// Somebody named these controls, so under a run each sounds as the player has it, also where
    /// that did not move: the run may hold it elsewhere.
    fn sounds_as_set(&mut self, named: &[(CcTarget, u8)]) {
        if self.run_mixer.is_some() {
            self.as_set(Change::Control, named, |_| ());
        }
    }

    /// [`Self::set_by_hand`] for a control that counts as set by hand and was not just moved.
    fn stands_by_hand(&mut self, target: CcTarget, cc: u8) {
        let at = self.setting(target, cc);
        if let Some(p) = volume_of(target, cc) {
            let set = if self.run_mixer.is_some() { at } else { self.by_hand.lowered[p].unwrap_or(at) };
            self.by_hand.marks.volume[p] = Some(Mark { set, at });
            self.by_hand.volume_since_program[p] = true;
            if let Some(run) = &mut self.run_mixer {
                run.give(target, cc);
                self.levels_over();
                self.saver_looks();
            }
        } else if let Some(p) = switch_of(target, cc) {
            self.by_hand.marks.off[p] = at < 64;
            self.by_hand.switch_since_program[p] = true;
            if let Some(run) = &mut self.run_mixer {
                run.give(target, cc);
            }
        }
    }

    /// An agent's write is over and left `cc` of `target` under the person's hand as it was, with
    /// `was` set by hand before the write: it is theirs still, on a sound the write loaded too.
    pub(crate) fn still_by_hand(&mut self, target: CcTarget, cc: u8, was: &HandMarks) {
        self.stands_by_hand(target, cc);
        self.mark_again(target, cc, was);
    }

    /// The volume `cc` of `target` stands where it did before a write: so does its mark, as `was`
    /// has it. The write may have had the speaker saver bring another value down to the same one.
    pub(crate) fn mark_again(&mut self, target: CcTarget, cc: u8, was: &HandMarks) {
        let Some(p) = volume_of(target, cc) else { return };
        if let Some(mark) = was.on(p, self.setting(target, cc)) {
            self.by_hand.marks.volume[p] = Some(mark);
        }
    }

    /// An edit named these mixer controls. In a run each is set from here, also where it did not
    /// move; with no run an edit sets nothing by hand.
    pub(crate) fn named_in_run(&mut self, named: impl IntoIterator<Item = u8>) {
        if self.run_mixer.is_some() {
            named.into_iter().for_each(|cc| self.stands_by_hand(CcTarget::Mixer, cc));
        }
    }

    /// Before an undo or a redo brings `patch` back: what was set by hand on it, as `marks` has it,
    /// is so again. A volume or a switch that `patch` does not move keeps the mark it has.
    pub(crate) fn marks_back(&mut self, patch: &HardwarePatch, marks: &HandMarks) {
        let (volume, on) = (volumes(patch), switches(patch));
        for p in 0..3 {
            let stands = self.setting(CcTarget::Mixer, mixer::CH_VOLUME[p]) == volume[p];
            let kept = self.by_hand.marks.on(p, volume[p]).filter(|_| stands);
            let off = on[p] < 64 && (marks.off[p] || self.off_by_hand(p));
            self.by_hand.marks.volume[p] = marks.on(p, volume[p]).or(kept);
            self.by_hand.marks.off[p] = off;
        }
    }

    /// The synth changed program and its edit buffer is still to come.
    pub fn program_changed(&mut self) {
        (self.by_hand.volume_since_program, self.by_hand.switch_since_program) = ([false; 3], [false; 3]);
    }

    /// [`Self::load_patch`] for the program the synth changed to: a volume or a switch set since
    /// the change was set on it, and stays, with a run going or not.
    pub fn load_program(&mut self, label: impl Into<String>, patch: HardwarePatch) -> crate::state::EditOutcome {
        const M: CcTarget = CcTarget::Mixer;
        // Each with whether it was set by hand and not moved since by another edit.
        let mut kept: Vec<(u8, u8, bool)> = Vec::new();
        for p in 0..3 {
            let (volume, switch) = (mixer::CH_VOLUME[p], mixer::CH_ON[p]);
            if self.by_hand.volume_since_program[p] {
                let now = self.setting(M, volume);
                let mark = self.by_hand.marks.on(p, now);
                kept.push((volume, mark.map_or(now, |m| m.set), mark.is_some()));
            }
            if self.by_hand.switch_since_program[p] {
                let now = self.setting(M, switch);
                kept.push((switch, now, now >= 64 || self.off_by_hand(p)));
            }
        }
        // A caller that asked for the program tagged it before its dump came. For one the person
        // picked the engine takes the tag off after this.
        let said = self.history.tag();
        let outcome = self.load_patch(label, patch);
        self.history.set_tag(said);
        for (cc, v, by_hand) in kept {
            self.live_as_set(Change::Sound, &[], |s| s.live_patch.set(M, cc, v));
            if by_hand {
                self.set_by_hand(M, cc);
            }
        }
        outcome
    }

    /// Another sound is loaded: nothing on it was set by hand yet.
    pub(crate) fn forget_by_hand(&mut self) {
        self.by_hand = ByHand::default();
    }

    /// Run `f` on the player's own sound, with no run and with the speaker saver left out. This is
    /// the player's one door: every edit, load, undo and pad step goes through it, whoever makes it.
    /// What `f` leaves is the player's own sound from here. What sounds takes each control that `f`
    /// moved, and each of `named` also where it did not move, and stays as the run has it for the
    /// rest. A load takes every control. Returns what `f` did and what the saver says of the volumes
    /// it left. With no run, `f` runs as it is.
    ///
    /// The saver is left out of `f` because it would lower a setting for a peak the run raised, and
    /// it judges the levels here before anything reads them.
    pub(crate) fn as_set<R>(&mut self, change: Change, named: &[(CcTarget, u8)], f: impl FnOnce(&mut Self) -> R) -> (R, Vec<String>) {
        let Some(mut run) = self.run_mixer.take() else { return (f(self), Vec::new()) };
        let prior = (self.live_patch.clone(), self.by_hand.clone());
        let limited: [bool; 3] = std::array::from_fn(|p| self.limits(&run, p));
        let saver = self.limiter;
        // What the saver says of these volumes as they are set, over what sounds.
        let says = |set: [u8; 3], sounds: &HardwarePatch| {
            let mut judged = sounds.clone();
            put_volumes(&mut judged, set);
            saver.enforce(&mut judged)
        };
        let said = says(volumes(&run.own), &prior.0);
        put_rows(&mut self.live_patch, &run.own);
        self.limiter.speaker_saver = false;
        // An edit can unwind through the state lock. Its next reader must
        // never inherit the temporary unguarded levels or lose the run.
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(self)));
        self.limiter = saver;
        let done = match result {
            Ok(done) => done,
            Err(payload) => {
                (self.live_patch, self.by_hand) = prior;
                self.run_mixer = Some(run);
                std::panic::resume_unwind(payload);
            }
        };
        let (stood, on) = (volumes(&run.own), switches(&run.own));
        let (mut set, on_now) = (volumes(&self.live_patch), switches(&self.live_patch));
        for p in (0..3).filter(|_| change != Change::Load) {
            if change == Change::History {
                set[p] = self.taken_as_set(p, set[p]);
            }
            if set[p] != stood[p] {
                if change == Change::Control || (change == Change::Sound && limited[p]) {
                    self.by_hand.marks.volume[p] = Some(Mark { set: set[p], at: set[p] });
                }
                if change != Change::Read {
                    self.by_hand.volume_since_program[p] = true;
                }
            }
            if on_now[p] != on[p] && change == Change::Control {
                self.by_hand.marks.off[p] = on_now[p] < 64;
                self.by_hand.switch_since_program[p] = true;
            }
        }
        put_volumes(&mut self.live_patch, set);
        let left = self.live_patch.clone();
        // The cords and the name stay as `f` left them.
        put_rows(&mut self.live_patch, if change == Change::Load { &left } else { &prior.0 });
        if change == Change::Load {
            run.holds.clear();
            run.taken.clear();
        } else {
            let moved: Vec<(CcTarget, u8, u8)> = left.diff(&run.own).collect();
            for (target, cc, value) in moved {
                self.live_patch.set(target, cc, value);
                // A volume read back from the synth is nobody's setting.
                if change != Change::Read || !is_volume(target, cc) {
                    run.give(target, cc);
                }
            }
            for &(target, cc) in named {
                // The FINE a held pulse trims sounds where the pulse put it.
                let trimmed = cc == crate::cc::panel::SG_FINE && self.trimmed_fine.is_some_and(|(p, _)| target == CcTarget::Panel(p));
                if !trimmed && !is_volume(target, cc) && run.holds.contains(&(target, cc)) {
                    self.live_patch.set(target, cc, left.get(target, cc));
                    run.give(target, cc);
                }
            }
        }
        // A sound that was loaded has its own FINE, whatever a pulse trimmed on the one before.
        run.own = if change == Change::Load { left } else { self.as_left(left) };
        let mut warnings = says(volumes(&run.own), &self.live_patch);
        warnings.retain(|w| !said.contains(w));
        self.run_mixer = Some(run);
        self.levels_over();
        self.saver_looks();
        (done, warnings)
    }

    /// Somebody's edit was turned away from controls the run held: each sounds where it did, as the
    /// run's.
    pub(crate) fn held_again(&mut self, sounds: &[(CcTarget, u8, u8)]) {
        let Some(run) = &mut self.run_mixer else { return };
        for &(target, cc, value) in sounds {
            self.live_patch.set(target, cc, value);
            run.hold(target, cc);
        }
        self.saver_looks();
    }

    /// Put into `read`, an edit buffer the synth sent, what the run holds as the player has it: the
    /// synth was sent the run's values, and the run may have written on since. A knob turned there
    /// comes in by itself ([`Self::knob_came_in`]). With no run it is left as it is.
    pub(crate) fn keep_settings(&self, read: &mut HardwarePatch) {
        let Some(run) = &self.run_mixer else { return };
        put_volumes(read, volumes(&run.own));
        for &(target, cc) in &run.holds {
            read.set(target, cc, run.own.get(target, cc));
        }
    }

    /// The synth was read at a connect, and holds `sounds` with the run's values among it: what sounds
    /// goes on from there, over the player's own sound as [`Self::follow_connect`] left it. `runs` are
    /// the controls the run holds from here.
    pub(crate) fn sounds_at_connect(&mut self, sounds: &HardwarePatch, runs: &[(CcTarget, u8)]) {
        let Some(run) = &mut self.run_mixer else { return };
        run.holds.retain(|c| runs.contains(c));
        runs.iter().for_each(|&(target, cc)| run.hold(target, cc));
        put_rows(&mut self.live_patch, sounds);
        self.levels_over();
        self.saver_looks();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cc::panel;
    use crate::safety::{CAP_SINGLE, CAP_STACKED};
    use std::time::{Duration, Instant};

    const M: CcTarget = CcTarget::Mixer;
    const VOL: [u8; 3] = mixer::CH_VOLUME;

    fn on_sound(volume: [u8; 3]) -> SynthEngineState {
        let mut s = SynthEngineState::default();
        let mut patch = HardwarePatch::default();
        put_volumes(&mut patch, volume);
        mixer::CH_ON.into_iter().for_each(|cc| patch.set(M, cc, 127));
        s.load_patch("sound", patch);
        s
    }

    fn hand(s: &mut SynthEngineState, cc: u8, v: u8) {
        s.set_cc_live(M, cc, v);
        s.set_by_hand(M, cc);
    }

    fn ask(s: &mut SynthEngineState, v: u8) -> [u8; 3] {
        s.set_run_ccs(&VOL.map(|cc| (M, cc, v)));
        volumes(&s.live_patch)
    }

    #[test]
    fn a_failed_edit_never_leaves_the_saver_off_or_the_mixer_unowned() {
        let mut s = on_sound([80; 3]);
        s.limiter.speaker_saver = true;
        s.begin_run();
        ask(&mut s, 40);
        let before = s.live_patch.clone();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            s.edit("failed", |p| {
                put_volumes(p, [127; 3]);
                panic!("interrupted edit");
            });
        }));
        assert!(result.is_err());
        assert!(s.limiter.speaker_saver);
        assert_eq!(s.live_patch, before);
        assert_eq!(channels(&s).map(|c| c.set), [80; 3]);
    }

    fn channels(s: &SynthEngineState) -> [ChannelUnderRun; 3] {
        s.channels_under_run().unwrap()
    }

    /// Under a setting a swell keeps its depth in dB, never passes the setting and reaches it at a
    /// full ask; it never turns back on itself.
    #[test]
    fn a_swell_keeps_its_shape_under_the_setting() {
        for most in [40u8, 64, 90, 100, 127] {
            assert_eq!(level_under(127, most), most);
            assert_eq!(level_under(0, most), 0);
            let mut last = 0;
            for asked in 0..=127u8 {
                let level = level_under(asked, most);
                assert!(level <= most && level >= last, "{asked} under {most}: {level} after {last}");
                last = level;
                let want = curves::volume_db(asked) + curves::volume_db(most);
                // Under -35 dB one CC step is over a dB.
                if want > -35.0 && level < most {
                    let got = curves::volume_db(level);
                    assert!((got - want).abs() < 0.75, "{asked} under {most}: {got} dB for {want}");
                }
            }
        }
        assert_eq!((0..=127).map(|a| level_under(a, 0)).max(), Some(0));
    }

    /// A sound's own volume, at zero, low or full, holds no run down; one the person set does, from
    /// the first write, also at the value the sound came with.
    #[test]
    fn only_a_volume_somebody_set_limits_a_run() {
        for own in [0, 30, 127] {
            let mut s = on_sound([own; 3]);
            s.begin_run();
            assert_eq!(ask(&mut s, 100), [100; 3], "the sound has {own}");
            hand(&mut s, VOL[1], 50);
            assert_eq!(volumes(&s.live_patch), [100, 50, 100], "from the moment it is set");
            assert_eq!(channels(&s).map(|c| (c.set, c.level, c.limits)), [(own, 100, false), (50, 50, true), (own, 100, false)]);
        }
        let mut s = on_sound([60; 3]);
        s.set_by_hand(M, VOL[0]);
        s.begin_run();
        assert_eq!(ask(&mut s, 100), [60, 100, 100]);
    }

    /// The end of a run gives back the settings, and a volume set in it limits the next run, until a
    /// sound is loaded.
    #[test]
    fn a_setting_outlives_the_run() {
        let mut s = on_sound([80; 3]);
        s.begin_run();
        ask(&mut s, 20);
        hand(&mut s, VOL[2], 50);
        let over = s.end_run().unwrap();
        assert_eq!(over.back.iter().map(|b| (b.1, b.3)).collect::<Vec<_>>(), [(VOL[0], 80), (VOL[1], 80), (VOL[2], 50)]);
        assert_eq!(over.kept, [(M, VOL[2], 50)]);
        assert_eq!(volumes(&s.live_patch), [80, 80, 50]);
        s.begin_run();
        assert_eq!(ask(&mut s, 100), [100, 100, 50]);
        s.load_patch("next", HardwarePatch::default());
        assert!(channels(&s).iter().all(|c| !c.limits));
        assert_eq!(volumes(&s.live_patch), [100; 3], "the run goes on over the next sound");
    }

    /// The saver lowers the level that leaves, and the setting stays for when the peaks are gone.
    #[test]
    fn the_speaker_saver_holds_the_level_and_not_the_setting() {
        let mut s = on_sound([127; 3]);
        s.begin_run();
        hand(&mut s, VOL[0], 120);
        let hot = |v| (0..3).flat_map(move |p| [(CcTarget::Panel(p), panel::DLPF_PEAK, v), (CcTarget::Panel(p), panel::RESO_INT, v)]);
        s.set_run_ccs(&hot(120).collect::<Vec<_>>());
        assert_eq!(ask(&mut s, 127), [CAP_STACKED; 3]);
        let warnings = s.set_cc_live(M, VOL[0], 124);
        assert!(warnings.iter().any(|w| w.contains("CH 1 volume")), "{warnings:?}");
        s.set_cc_live(CcTarget::Panel(2), panel::DLPF_PEAK, 10);
        assert_eq!(volumes(&s.live_patch), [CAP_SINGLE, CAP_SINGLE, 127]);
        s.set_run_ccs(&hot(10).collect::<Vec<_>>());
        assert_eq!(volumes(&s.live_patch), [124, 127, 127]);
        assert_eq!(channels(&s)[0].set, 124);
    }

    /// A run cannot switch on a panel somebody switched off, before it or in it. One the sound came
    /// with off it can.
    #[test]
    fn a_panel_switched_off_stays_off() {
        let mut s = on_sound([100; 3]);
        s.live_patch.set(M, mixer::CH3_ON, 0);
        hand(&mut s, mixer::CH1_ON, 0);
        s.begin_run();
        hand(&mut s, mixer::CH2_ON, 0);
        let (_, off) = s.set_run_ccs(&mixer::CH_ON.map(|cc| (M, cc, 127)));
        assert_eq!(off, [0, 1]);
        assert_eq!(channels(&s).map(|c| c.on), [false, false, true]);
        assert_eq!(s.end_run().unwrap().kept, [(M, mixer::CH2_ON, 0)]);
        hand(&mut s, mixer::CH1_ON, 127);
        s.begin_run();
        assert_eq!(s.set_run_ccs(&[(M, mixer::CH1_ON, 127)]).1, [0usize; 0]);
    }

    /// Undo in a run goes through settings: back to the sound's own volume the limit is gone, and
    /// back to one somebody set it is not. No step holds a level of the run's.
    #[test]
    fn undo_steps_through_settings_and_not_levels() {
        let mut s = on_sound([0, 90, 90]);
        s.begin_run();
        ask(&mut s, 100);
        for v in [60, 40] {
            s.begin_gesture("CH-1 VOLUME");
            hand(&mut s, VOL[0], v);
            assert_eq!(volumes(&s.live_patch), [v, 100, 100]);
        }
        ask(&mut s, 80);
        s.undo();
        assert_eq!(channels(&s).map(|c| c.set), [60, 90, 90]);
        assert!(channels(&s)[0].limits);
        s.undo();
        assert_eq!(channels(&s).map(|c| (c.set, c.level, c.limits)), [(0, 80, false), (90, 80, false), (90, 80, false)]);
        s.redo();
        assert_eq!(channels(&s)[0], ChannelUnderRun { set: 60, level: level_under(80, 60), limits: true, on: true });
    }

    /// Whatever makes an undo point in a run, it holds a control the run moved where that stands under
    /// the run, or where somebody put it in the run: read in the player's own sound, since the run's
    /// value goes on sounding after the step. Once the run is over it holds what is there.
    #[test]
    fn no_undo_lands_where_a_run_had_a_knob() {
        const LEFT: CcTarget = CcTarget::Panel(0);
        let run = |s: &mut SynthEngineState, v: u8| drop(s.set_run_ccs(&[(LEFT, panel::DLPF_CUTOFF, v)]));
        let start = || {
            let mut s = on_sound([90; 3]);
            s.set_cc_live(LEFT, panel::DLPF_CUTOFF, 70);
            s.begin_run();
            run(&mut s, 63);
            s
        };
        let at = |s: &SynthEngineState| s.own_patch().get(LEFT, panel::DLPF_CUTOFF);
        let edit = |s: &mut SynthEngineState| drop(s.edit("an attack", |hw| hw.set(LEFT, panel::EM_ATTACK, 64)));
        let knob = |s: &mut SynthEngineState| {
            s.begin_gesture("an attack");
            s.set_cc_live(LEFT, panel::EM_ATTACK, 64);
        };
        let load = |s: &mut SynthEngineState| drop(s.load_patch("another", HardwarePatch::default()));
        type Point<'a> = (&'a str, &'a dyn Fn(&mut SynthEngineState));
        let points: [Point; 3] = [("an edit", &edit), ("a knob", &knob), ("a load", &load)];
        for (what, point) in points {
            let mut s = start();
            point(&mut s);
            run(&mut s, 55);
            s.undo();
            assert_eq!(at(&s), 70, "{what}");
        }
        let mut s = start();
        edit(&mut s);
        s.undo();
        run(&mut s, 58);
        s.redo();
        assert_eq!(at(&s), 70, "a redo");
        run(&mut s, 51);
        s.undo();
        assert_eq!(at(&s), 70, "an undo of it");

        let mut s = start();
        s.set_cc_live(LEFT, panel::DLPF_CUTOFF, 44);
        run(&mut s, 40);
        edit(&mut s);
        s.undo();
        assert_eq!(at(&s), 44, "set in the run");

        // A knob on the synth that the run carries is the run's: its stop puts back what was under it.
        let mut s = start();
        s.ride(vec![(LEFT, panel::DLPF_CUTOFF)]);
        for frame in [None, Some(40)] {
            assert!(s.knob_came_in(LEFT, panel::DLPF_CUTOFF, 44), "the run's, so the engine makes no edit of it");
            if let Some(v) = frame {
                run(&mut s, v);
            }
            edit(&mut s);
            s.undo();
            assert_eq!(at(&s), 70, "turned on the synth, then the run at {frame:?}");
        }

        // A sound put in has its own value also where that is the very one the run had there.
        let mut s = start();
        let mut same = HardwarePatch::default();
        same.set(LEFT, panel::DLPF_CUTOFF, 63);
        s.load_patch("the same there", same);
        edit(&mut s);
        s.undo();
        assert_eq!(at(&s), 63, "loaded in the run");
        let mut s = on_sound([90; 3]);
        s.set_cc_live(LEFT, panel::DLPF_CUTOFF, 63);
        s.edit("up", |hw| hw.set(LEFT, panel::DLPF_CUTOFF, 70));
        s.begin_run();
        run(&mut s, 63);
        s.undo();
        edit(&mut s);
        s.undo();
        assert_eq!(at(&s), 63, "undone in the run");

        let mut s = start();
        s.end_run();
        for v in [70, 50] {
            edit(&mut s);
            s.undo();
            assert_eq!(at(&s), v, "the run is over: its stop put the knob back, and what is written now stands");
            run(&mut s, 50);
        }
    }

    /// An edit buffer read in a run holds the run's levels, which are nobody's setting. What is kept
    /// as the stored sound is the settings too.
    #[test]
    fn an_edit_buffer_read_in_a_run_moves_no_setting() {
        let mut s = on_sound([90; 3]);
        s.begin_run();
        hand(&mut s, VOL[0], 70);
        ask(&mut s, 30);
        let dump = s.live_patch.clone();
        ask(&mut s, 100);
        s.follow_dump("PULL", dump);
        assert_eq!(channels(&s).map(|c| (c.set, c.level)), [(70, 70), (90, 100), (90, 100)]);
        assert_eq!(volumes(&s.stored_patch), [70, 90, 90]);
        ask(&mut s, 10);
        s.mark_stored();
        assert_eq!(volumes(&s.stored_patch), [70, 90, 90]);
        s.capture_corner(0);
        assert_eq!(volumes(s.corner_patches[0].as_ref().unwrap()), [70, 90, 90]);
        let (backup, _) = s.compare_stored();
        assert_eq!(volumes(&backup), [70, 90, 90]);
    }

    /// An agent's volume is a setting in a run, but not under the person's hand, where theirs and
    /// its limit stand: also when the agent loads a whole sound.
    #[test]
    fn an_agent_sets_a_volume_but_not_under_the_hand() {
        let now = Instant::now();
        let mut s = on_sound([90; 3]);
        s.begin_run();
        ask(&mut s, 100);
        hand(&mut s, VOL[0], 50);
        s.hands.touched(M, VOL[0], now);
        let write = |s: &mut SynthEngineState| {
            s.edit("agent", |hw| put_volumes(hw, [20, 30, 90]));
        };
        assert_eq!(s.hands_in_the_way(now, [write]).len(), 1);
        let ((), held) = s.around_hands(now, write);
        assert_eq!(held.controls.iter().map(|h| h.name()).collect::<Vec<_>>(), ["mixer.ch1_volume"]);
        assert_eq!(volumes(&s.live_patch), [50, 30, 100]);
        let (_, held) = s.around_hands(now, |s| s.load_patch("agent", HardwarePatch::default()));
        assert_eq!(held.controls.len(), 1);
        assert_eq!(channels(&s).map(|c| (c.set == 50, c.limits)), [(true, true), (false, false), (false, false)]);
        let mut same = HardwarePatch::default();
        put_volumes(&mut same, [50; 3]);
        s.around_hands(now, |s| s.load_patch("agent", same));
        assert_eq!(channels(&s).map(|c| c.limits), [true, false, false], "a sound that has the volume where they left it");
        s.around_hands(now + Duration::from_secs(11), write);
        assert_eq!(volumes(&s.live_patch), [20, 30, 90]);
    }

    /// A program change takes the volumes of the new program, but for one set after the change.
    #[test]
    fn a_volume_set_after_a_program_change_stays_on_the_new_program() {
        let mut s = on_sound([90; 3]);
        s.begin_run();
        ask(&mut s, 100);
        hand(&mut s, VOL[0], 50);
        s.program_changed();
        hand(&mut s, VOL[1], 40);
        let mut program = HardwarePatch::default();
        put_volumes(&mut program, [70; 3]);
        s.load_program("program", program);
        assert_eq!(channels(&s).map(|c| (c.set, c.level, c.limits)), [(70, 100, false), (40, 40, true), (70, 100, false)]);
    }

    fn stop(s: &mut SynthEngineState) {
        s.end_run().unwrap();
    }

    /// Undone in a run, a volume set before the run is the sound's own again and limits neither that
    /// run nor the next.
    #[test]
    fn undo_takes_back_a_limit_set_before_the_run() {
        let mut s = on_sound([0; 3]);
        for cc in VOL {
            s.begin_gesture("CH VOLUME");
            hand(&mut s, cc, 60);
        }
        s.begin_run();
        assert_eq!(ask(&mut s, 100), [level_under(100, 60); 3]);
        for _ in 0..3 {
            s.undo();
        }
        assert_eq!(channels(&s).map(|c| (c.set, c.level, c.limits)), [(0, 100, false); 3]);
        stop(&mut s);
        s.begin_run();
        assert_eq!(ask(&mut s, 100), [100; 3], "the next run");
        s.redo();
        assert_eq!(channels(&s).map(|c| (c.set, c.limits)), [(60, true), (0, false), (0, false)]);
    }

    /// Undoing a load brings back what was set by hand on the sound before it, with a run going or
    /// not: a volume still limits and a panel switched off stays off.
    #[test]
    fn undoing_a_load_brings_back_what_was_set_by_hand() {
        for in_run in [true, false] {
            let mut s = on_sound([90; 3]);
            if in_run {
                s.begin_run();
            }
            hand(&mut s, VOL[0], 40);
            hand(&mut s, mixer::CH2_ON, 0);
            let mut other = HardwarePatch::default();
            put_volumes(&mut other, [90; 3]);
            mixer::CH_ON.into_iter().for_each(|cc| other.set(M, cc, 127));
            s.load_patch("another", other);
            s.undo();
            if !in_run {
                s.begin_run();
            }
            let on = mixer::CH_ON.map(|cc| (M, cc, 127));
            assert_eq!(s.set_run_ccs(&on).1, [1], "in a run {in_run}");
            ask(&mut s, 127);
            assert_eq!(channels(&s).map(|c| (c.set, c.level, c.limits, c.on)), [(40, 40, true, true), (90, 127, false, false), (90, 127, false, true)], "in a run {in_run}");
        }
    }

    /// A volume the person set that the saver alone lowered limits the next run where they set it,
    /// and so it does where the stop of a run gave it back to the saver.
    #[test]
    fn the_saver_takes_no_limit_away() {
        let hot = |v| (0..3).flat_map(move |p| [(CcTarget::Panel(p), panel::DLPF_PEAK, v), (CcTarget::Panel(p), panel::RESO_INT, v)]).collect::<Vec<_>>();
        for case in ["set, then hot", "set on a hot sound", "set in a run on a hot sound"] {
            let mut s = on_sound([80; 3]);
            if case != "set, then hot" {
                s.set_ccs_live(&hot(120));
            }
            if case == "set in a run on a hot sound" {
                s.begin_run();
                ask(&mut s, 127);
            }
            hand(&mut s, VOL[0], 95);
            if case == "set in a run on a hot sound" {
                stop(&mut s);
            }
            s.set_ccs_live(&hot(120));
            assert_eq!(volumes(&s.live_patch)[0], CAP_STACKED, "{case}");
            s.set_ccs_live(&hot(10));
            s.begin_run();
            assert_eq!(ask(&mut s, 127), [95, 127, 127], "{case}");
            stop(&mut s);
            // An edit that sets the volume to the saver's own value is no longer the person's.
            s.set_ccs_live(&hot(120));
            s.edit("agent", |hw| hw.set(M, VOL[0], 120));
            s.set_ccs_live(&hot(10));
            s.begin_run();
            assert_eq!(ask(&mut s, 127), [127; 3], "{case}");
        }
    }

    /// A volume or a switch set between a program change and the synth's answer holds on the new
    /// program for a run started later too, and where a run stopped in between.
    #[test]
    fn what_was_set_after_a_program_change_holds_with_no_run() {
        for stopped_between in [false, true] {
            let mut s = on_sound([90; 3]);
            if stopped_between {
                s.begin_run();
                ask(&mut s, 100);
            }
            s.program_changed();
            hand(&mut s, VOL[0], 40);
            hand(&mut s, mixer::CH3_ON, 0);
            if stopped_between {
                stop(&mut s);
            }
            let mut program = HardwarePatch::default();
            put_volumes(&mut program, [75; 3]);
            mixer::CH_ON.into_iter().for_each(|cc| program.set(M, cc, 127));
            s.load_program("program", program);
            assert_eq!(volumes(&s.live_patch), [40, 75, 75], "stopped between {stopped_between}");
            s.begin_run();
            assert_eq!(s.set_run_ccs(&mixer::CH_ON.map(|cc| (M, cc, 127))).1, [2]);
            assert_eq!(ask(&mut s, 100), [level_under(100, 40), 100, 100], "stopped between {stopped_between}");
        }
    }

    /// An agent's edit that names a volume sets it in a run also where it already stood there.
    #[test]
    fn an_edit_that_names_a_volume_limits_it_where_it_stands() {
        let mut s = on_sound([0, 90, 90]);
        s.begin_run();
        ask(&mut s, 100);
        let partial: crate::semantic::PartialSemanticPatch = serde_json::from_value(serde_json::json!({ "mixer": { "ch1_volume": 0.0 } })).unwrap();
        s.apply_semantic("agent", &partial);
        assert_eq!(channels(&s).map(|c| (c.set, c.level, c.limits)), [(0, 0, true), (90, 100, false), (90, 100, false)]);
    }

    /// What a run reads back is what it asked for, so a switch that puts a volume back does not
    /// scale it twice.
    #[test]
    fn a_run_reads_back_what_it_asked_for() {
        let mut s = on_sound([90; 3]);
        hand(&mut s, VOL[0], 50);
        s.begin_run();
        let saved = s.run_view().get(M, VOL[0]);
        ask(&mut s, 0);
        assert_eq!(volumes(&s.run_view()), [0; 3]);
        s.set_run_ccs(&[(M, VOL[0], saved)]);
        assert_eq!(volumes(&s.live_patch), [50, 0, 0]);
    }

    /// RESONATOR 1 of LEFT, which the runs below move, and CUTOFF of RIGHT.
    const RESO: (CcTarget, u8) = (CcTarget::Panel(0), panel::RESO_1);
    const CUTOFF: (CcTarget, u8) = (CcTarget::Panel(2), panel::DLPF_CUTOFF);

    fn at(patch: &HardwarePatch, f: (CcTarget, u8)) -> u8 {
        patch.get(f.0, f.1)
    }

    fn runs(s: &mut SynthEngineState, f: (CcTarget, u8), v: u8) {
        s.set_run_ccs(&[(f.0, f.1, v)]);
    }

    /// Undo and Redo while a run moves a knob go through the player's sounds, and none of them holds
    /// what the run had there. Seen failing with `own_patch` reading what sounds: the player's own
    /// sound held the run's 80 for their 40.
    #[test]
    fn steps_in_a_run_go_through_the_players_sounds() {
        for back in [1, 2] {
            let mut s = on_sound([80; 3]);
            s.edit("first", |p| p.set(RESO.0, RESO.1, 40));
            s.edit("second", |p| p.set(CUTOFF.0, CUTOFF.1, 90));
            let own = s.live_patch.clone();
            s.begin_run();
            runs(&mut s, RESO, 71);
            for _ in 0..back {
                s.undo().unwrap();
                runs(&mut s, RESO, 75);
            }
            for _ in 0..back {
                s.redo().unwrap();
                runs(&mut s, RESO, 80);
            }
            assert_eq!((at(&s.live_patch, RESO), s.own_patch()), (80, own.clone()), "{back} back, in the run");
            s.end_run().unwrap();
            assert_eq!(s.live_patch, own, "{back} back, after it");
            s.undo().unwrap();
            assert_eq!((at(&s.live_patch, RESO), at(&s.live_patch, CUTOFF)), (40, HardwarePatch::default().get(CUTOFF.0, CUTOFF.1)));
        }
    }

    /// A run and the speaker saver edit nothing. What a page works on in a run is what the stop leaves,
    /// and whether it was edited reads the same before the run, in it and after it: also with a volume
    /// set over what the saver allows, and with a sound saved in the run, which keeps it as it was set.
    #[test]
    fn what_a_run_and_the_saver_do_is_no_edit() {
        const LEFT: CcTarget = CcTarget::Panel(0);
        let mut s = on_sound([80; 3]);
        s.set_ccs_live(&[panel::DLPF_PEAK, panel::RESO_INT].map(|cc| (LEFT, cc, 110)));
        hand(&mut s, VOL[0], 127);
        s.mark_stored();
        for save in [false, true] {
            assert!(!s.edited_since_load(), "before");
            s.begin_run();
            runs(&mut s, RESO, 71);
            runs(&mut s, (LEFT, panel::DLPF_PEAK), 20);
            ask(&mut s, 0);
            if save {
                s.mark_stored();
            }
            let (page, edited) = (s.stopped_patch(), s.edited_since_load());
            assert_eq!((volumes(&s.own_patch())[0], volumes(&page)[0], edited), (127, CAP_SINGLE, false), "saved {save}");
            s.end_run().unwrap();
            assert_eq!((s.live_patch == page, s.edited_since_load()), (true, false), "saved {save}, after");
        }
        let stored = at(&s.stored_patch, RESO);
        s.begin_run();
        s.edit("a knob", |p| p.set(RESO.0, RESO.1, 40));
        runs(&mut s, RESO, stored);
        assert!(s.edited_since_load(), "their own knob, where the run plays the stored value");
        s.end_run().unwrap();
        assert!(s.edited_since_load());
    }

    /// An edit in a run moves the control it names and leaves the rest where the run has it. Seen
    /// failing with `as_set` laying the player's sound over all that sounds: the run's knob jumped.
    #[test]
    fn an_edit_in_a_run_moves_only_what_it_names() {
        let mut s = on_sound([80; 3]);
        s.edit("own", |p| p.set(RESO.0, RESO.1, 40));
        s.begin_run();
        runs(&mut s, RESO, 71);
        s.edit("a knob", |p| p.set(CUTOFF.0, CUTOFF.1, 90));
        assert_eq!((at(&s.live_patch, RESO), at(&s.live_patch, CUTOFF)), (71, 90));
        assert_eq!((at(&s.own_patch(), RESO), at(&s.own_patch(), CUTOFF)), (40, 90));
        // The run's own knob, taken in the middle of it: heard at once, and the player's afterwards.
        s.set_cc_live(RESO.0, RESO.1, 55);
        assert_eq!(at(&s.live_patch, RESO), 55);
        runs(&mut s, RESO, 60);
        assert_eq!((at(&s.live_patch, RESO), at(&s.own_patch(), RESO)), (60, 55));
        let over = s.end_run().unwrap();
        assert_eq!((at(&s.live_patch, RESO), at(&s.live_patch, CUTOFF)), (55, 90));
        assert_eq!(over.back, [(RESO.0, RESO.1, 60, 55)]);
    }

    /// A sound loaded in a run takes every control, what the run held among them, and one Undo is the
    /// player's sound from before. Seen failing with `as_set` working on what sounds: Undo gave 71.
    #[test]
    fn a_sound_loaded_in_a_run_replaces_the_players() {
        let mut s = on_sound([80; 3]);
        s.edit("own", |p| p.set(RESO.0, RESO.1, 40));
        let own = s.live_patch.clone();
        let mut preset = own.clone();
        preset.set(CUTOFF.0, CUTOFF.1, 33);
        s.begin_run();
        runs(&mut s, RESO, 71);
        s.load_patch("preset", preset.clone());
        assert_eq!((s.own_patch(), at(&s.live_patch, RESO)), (preset.clone(), 40));
        s.end_run().unwrap();
        assert_eq!(s.live_patch, preset);
        s.undo().unwrap();
        assert_eq!(s.live_patch, own);
    }

    /// A sound put in under a run that has a knob exactly where the run holds it is the player's there
    /// too, and the stop leaves it. Seen failing with a value that reads as it sounds taken for the
    /// run's: the 96 from before the run came back.
    #[test]
    fn a_sound_that_meets_the_runs_value_is_the_players() {
        let mut s = on_sound([80; 3]);
        s.edit("own", |p| p.set(CUTOFF.0, CUTOFF.1, 96));
        s.begin_run();
        runs(&mut s, CUTOFF, 33);
        let mut pad = s.own_patch();
        pad.set(CUTOFF.0, CUTOFF.1, 33);
        s.set_sound_live(&crate::SemanticPatch::from_hardware(&pad));
        s.end_run().unwrap();
        assert_eq!(at(&s.live_patch, CUTOFF), 33);
    }

    /// The change of an assistant is noted from the player's value and not from what a run had there.
    /// Seen failing with `own_patch` reading what sounds: 118 came back.
    #[test]
    fn an_assistants_change_in_a_run_is_taken_back_to_the_players_value() {
        let mut s = on_sound([80; 3]);
        s.edit("own", |p| p.set(CUTOFF.0, CUTOFF.1, 90));
        s.begin_run();
        runs(&mut s, CUTOFF, 118);
        s.by_assistant("a change", |s| s.edit("assistant", |p| p.set(CUTOFF.0, CUTOFF.1, 64)));
        s.end_run().unwrap();
        assert_eq!(at(&s.live_patch, CUTOFF), 64);
        s.undo_assistant().unwrap();
        assert_eq!(at(&s.live_patch, CUTOFF), 90);
    }

    /// An agent's edit that names a control at the value the player has there takes it from the run.
    /// Seen failing with the names left out of the edit: the run's 71 sounded on.
    #[test]
    fn an_edit_that_names_a_control_at_its_own_value_is_heard() {
        let mut s = on_sound([80; 3]);
        s.edit("own", |p| p.set(RESO.0, RESO.1, 64));
        s.begin_run();
        runs(&mut s, RESO, 71);
        let same = crate::SemanticPatch::from_hardware(&s.own_patch()).panels[0].reso_1;
        let panel_1 = crate::semantic::PartialPanelParams { reso_1: Some(same), ..Default::default() };
        s.apply_semantic("agent", &crate::semantic::PartialSemanticPatch { panel_1: Some(panel_1), ..Default::default() });
        assert_eq!((at(&s.live_patch, RESO), at(&s.own_patch(), RESO)), (64, 64));
    }
}
