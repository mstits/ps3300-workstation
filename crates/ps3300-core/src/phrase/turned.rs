//! A knob the player turns on the synth while a phrase moves it.
//!
//! The table writes the resonators and the low-pass up to 100 times a second, so a knob turned under
//! it would be written over at the next change. Here the turn stays on top of the movement:
//! - While the knob turns, the control is the hand's and the run writes it nothing.
//! - Once it has rested for [`REST_S`] the movement comes back, over [`BACK_S`], around where the
//!   knob was left. The knob sets the middle of the movement: what the hand left, less the mean of
//!   the table over the frames its panel sounds in ([`Phrase::middle`]), is a number of steps that is
//!   added to every later frame. The value the table had at that moment would not do: RESO 2 on LEFT
//!   goes from 27 to 96 within one built-in sentence, so the same knob position would give another
//!   sound every time.
//! - A second turn of the same knob takes the place of the first. A press, another key and a move of
//!   the controls leave it. Another phrase, or `as_it_was` in [`super::PhraseMove`], forgets it.
//!
//! A resonator or low-pass knob that stands still in the phrase ([`STILL`]) stays where the hand puts
//! it, since nothing writes over it. It is listed and kept too: a copy takes it into its patch.
//!
//! What came in from the synth is a turn and nothing else is ([`KnobTurn`]): an edit in the app, a
//! sound laid, the run's own writes and what the synth echoes of them are none. The engine tells an echo
//! by its value, so a knob that stands within a step of what the run wrote there in the last 250 ms is
//! seen at its next step.
//!
//! What it does not do: PITCH stays the key's, and a volume turned by hand has its own rule
//! (`policy::phrase`).

use super::*;
use crate::run_mixer::KnobTurn;

/// The movement comes back once a knob has rested this long, s. A starting value, not a measured one.
const REST_S: f64 = 0.25;
/// And it comes back over this long, so that the sound does not jump, s. A starting value too.
const BACK_S: f64 = 0.15;
/// The other knobs of a panel's resonators and low-pass, which most tables leave where the patch has
/// them.
const STILL: [u8; 3] = [panel::RESO_INT, panel::DLPF_PEAK, panel::DLPF_CUTOFF];

/// A panel, 0 LEFT to 2 RIGHT, and a control of it.
type At = (u8, u8);

/// A knob turned on a phrase.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Turned {
    /// The panel, and the knob in the words printed beside it: "LEFT RESONATOR 1".
    pub control: String,
    /// Where the hand left it, on the knob's own dial of 0 to 10.
    pub left_at: f64,
    /// How far that moves what the phrase does there, in steps of 127.
    pub steps: i16,
    #[serde(skip)]
    at: At,
    #[serde(skip)]
    turn: Turn,
}

impl Turned {
    /// The control it is.
    pub(crate) fn on(&self) -> (CcTarget, u8) {
        (CcTarget::Panel(self.at.0), self.at.1)
    }
}

/// What a copy of the phrase `name` with turned knobs is called unless somebody says otherwise.
pub fn by_hand(name: &str) -> String {
    const ENDS: &str = " by hand";
    let room = NAME_MAX - ENDS.len();
    format!("{}{ENDS}", name.chars().take(room).collect::<String>().trim_end())
}

fn in_words((p, cc): At) -> String {
    let knob = match cc {
        panel::DLPF_CUTOFF => "CUT OFF".to_owned(),
        panel::DLPF_PEAK => "PEAK".to_owned(),
        panel::RESO_INT => "RESONANCE INTENSITY".to_owned(),
        _ => format!("RESONATOR {}", BANDS.iter().position(|&b| b == cc).map_or(0, |b| b + 1)),
    };
    format!("{} {knob}", crate::cc::PANEL_NAMES[usize::from(p)])
}

/// What a low-pass goes by besides its knob.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Under {
    /// The key its panel sounds.
    key: u8,
    /// What that key does to the corner in the table, a ratio.
    corner: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Turn {
    /// Where the hand left it, and when.
    hand: u8,
    at_s: f64,
    /// From where the phrase has the control, or from the middle of its movement.
    steps: i16,
    /// None for a knob that stands still in the phrase.
    under: Option<Under>,
}

/// The knobs turned in a run.
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct Turns {
    turns: BTreeMap<At, Turn>,
    /// The last turn of each knob as the engine has them, and how many it had counted at the last look.
    /// The first look only counts: what was turned before the phrase began was turned on another.
    knobs: Vec<KnobTurn>,
    seen: Option<u32>,
    /// The player took the turns back. They go at the next look, with what a knob sent until then.
    forget: bool,
    /// Knobs that stand still in the phrase, on their way back to it.
    back: Vec<Setting>,
}

impl Turns {
    pub(super) fn knobs(&mut self, turned: Vec<KnobTurn>) {
        self.knobs = turned;
    }

    /// Take in what a hand did since the last tick. `keys` are those the panels sound, `corner` what
    /// those keys alone do to a low-pass, and `tract` the formants' ratio.
    pub(super) fn look(&mut self, phrase: &Phrase, tract: f64, keys: [u8; 3], corner: f64, now_s: f64, live: &HardwarePatch) {
        let newest = self.knobs.iter().map(|k| k.count).fold(self.seen.unwrap_or(0), u32::max);
        let seen = self.seen.replace(newest).unwrap_or(newest);
        for k in self.knobs.iter().filter(|k| k.count > seen) {
            let CcTarget::Panel(p) = k.target else { continue };
            let at = (p, k.cc);
            let under = phrase.moves(at).then(|| Under { key: keys[usize::from(p)], corner });
            let middle = under.map_or_else(|| phrase.stands_at(at), |u| phrase.middle(at, tract, u).round() as i16);
            self.turns.insert(at, Turn { hand: k.value, at_s: now_s, steps: i16::from(k.value) - middle, under });
        }
        // A knob that stands still is as the hand left it for as long as nothing else has moved it.
        self.turns.retain(|&(p, cc), t| t.under.is_some() || (t.steps != 0 && live.get(CcTarget::Panel(p), cc) == t.hand));
        if std::mem::take(&mut self.forget) {
            self.put_back();
        }
    }

    /// `wanted`, what the table asks for on this tick, with the turns on it. `sent` is told where a hand
    /// has a control. With CENTER set `for_noise` its low-pass is open, which is not in the table.
    pub(super) fn over(&mut self, laws: &PhraseLaws, for_noise: bool, wanted: &mut Vec<Setting>, now_s: f64, sent: &mut BTreeMap<At, u8>) {
        wanted.retain_mut(|(target, cc, value)| {
            let CcTarget::Panel(p) = *target else { return true };
            let at = (p, *cc);
            let turn = self.turns.get(&at).filter(|_| !(for_noise && at == (CENTER as u8, panel::DLPF_CUTOFF)));
            let Some(t) = turn else { return true };
            let hand = f64::from(t.hand);
            let back = ((now_s - t.at_s - REST_S) / BACK_S).clamp(0.0, 1.0);
            let on_top = moved_by(laws, at, f64::from(*value), t.steps);
            *value = (hand + (on_top - hand) * back).round() as u8;
            if back == 0.0 {
                sent.insert(at, *value);
            }
            back != 0.0
        });
        wanted.append(&mut self.back);
    }

    /// The sound as it was before any knob was turned, from the next tick on. None is listed from here.
    pub(super) fn forget(&mut self) {
        self.forget = true;
    }

    /// Every turn is over. The table brings its own controls back.
    fn put_back(&mut self) {
        for ((p, cc), t) in std::mem::take(&mut self.turns) {
            if t.under.is_none() {
                self.back.push((CcTarget::Panel(p), cc, (i16::from(t.hand) - t.steps) as u8));
            }
        }
    }

    pub(super) fn list(&self) -> Vec<Turned> {
        let dial = |hand: u8| (f64::from(hand) / 127.0 * 100.0).round() / 10.0;
        let turns = self.turns.iter().filter(|_| !self.forget);
        turns.map(|(&at, &turn)| Turned { control: in_words(at), left_at: dial(turn.hand), steps: turn.steps, at, turn }).collect()
    }
}

/// `value` of a control moved by `steps`, as far as its knob goes. The low-pass keeps to the range its
/// law was measured in, since a copy has to hold it in Hz.
fn moved_by(laws: &PhraseLaws, at: At, value: f64, steps: i16) -> f64 {
    let [lo, hi] = if at.1 == panel::DLPF_CUTOFF { laws.low_pass_knob } else { [0.0, 1.0] };
    (value + f64::from(steps)).clamp((lo * 127.0).ceil(), (hi * 127.0).floor())
}

/// The mean of the values that sound, or of all of them where none does.
fn mean_sounding(of: &[(f64, u8)]) -> Option<f64> {
    let mean = |v: Vec<f64>| (!v.is_empty()).then(|| v.iter().sum::<f64>() / v.len() as f64);
    mean(of.iter().filter(|v| v.1 > 0).map(|v| v.0).collect()).or_else(|| mean(of.iter().map(|v| v.0).collect()))
}

impl Phrase {
    /// The controls a turn is carried on: the resonators and low-pass its table moves, and those of
    /// [`STILL`] it leaves alone.
    pub fn turnable(&self) -> Vec<(CcTarget, u8)> {
        let moving = (0..3).flat_map(|p| BANDS.into_iter().chain([panel::DLPF_CUTOFF]).map(move |cc| (p, cc))).filter(|&at| self.moves(at));
        let still = (0..3).flat_map(|p| STILL.map(|cc| (p, cc))).filter(|&(p, cc)| !self.writes().any(|w| w == (CcTarget::Panel(p), cc)));
        moving.chain(still).map(|(p, cc)| (CcTarget::Panel(p), cc)).collect()
    }

    /// Whether its table moves a control that a turn is carried on.
    pub(crate) fn moves(&self, at: At) -> bool {
        !self.table(at).is_empty()
    }

    /// Where its patch has a control, 0 to 127.
    fn stands_at(&self, (p, cc): At) -> i16 {
        let sound = SemanticPatch::from_hardware(&HardwarePatch::default()).applied(&self.file.patch);
        sound.to_hardware(Default::default()).get(CcTarget::Panel(p), cc).into()
    }

    /// What the table holds for a resonator in steps of 127, or for a low-pass as the octave of its
    /// corner, each with the volume its panel has there.
    fn table(&self, (p, cc): At) -> Vec<(f64, u8)> {
        let (p, f) = (usize::from(p), &self.file.frames);
        let volume = [&f.left.volume, &f.center.volume, &f.right.volume][p];
        if let Some(b) = BANDS.iter().position(|&b| b == cc) {
            let bands = [&f.left.bands, &f.center.bands, &f.right.bands][p];
            return bands.iter().zip(volume).filter_map(|(k, &v)| Some((f64::from(k.as_ref()?[b]), v))).collect();
        }
        if cc != panel::DLPF_CUTOFF || p == RIGHT {
            return Vec::new();
        }
        let corners = if p == LEFT { &f.left.corner_hz } else { &f.center.corner_hz };
        corners.iter().zip(volume).filter_map(|(hz, &v)| Some(((*hz)?.log2(), v))).collect()
    }

    /// The middle of what the table does to a control, in steps of 127: the mean over the frames its
    /// panel sounds in, with the vocal tract at `tract`. The low-pass goes by the mean of its corner
    /// over the octaves.
    fn middle(&self, at: At, tract: f64, under: Under) -> f64 {
        let (p, laws, mean) = (usize::from(at.0), &self.file.laws, mean_sounding(&self.table(at)));
        match BANDS.iter().position(|&b| b == at.1) {
            Some(b) => laws.band_moved(p, b, mean.unwrap_or(64.0) / 127.0, tract) * 127.0,
            None => laws.low_pass_for(p, mean.map_or(1000.0, f64::exp2) * tract * under.corner, under.key) * 127.0,
        }
    }

    /// A copy of this phrase with `turned` in it. With its controls at rest it plays what a hand made of
    /// this one, with nothing turned. The low-pass is kept as a corner in Hz, worked out on the key that
    /// was held, so on another key it stays where it sounds and not where the knob stood. A knob that
    /// stands still goes into the patch.
    pub fn with_turned(&self, turned: &[Turned]) -> PhraseFile {
        let mut file = self.file.clone();
        let laws = &self.file.laws;
        let f = &mut file.frames;
        for &Turned { at, turn: Turn { hand, steps, under, .. }, .. } in turned {
            let p = usize::from(at.0);
            let Some(under) = under else {
                let on = (CcTarget::Panel(at.0), at.1);
                let mut stands = HardwarePatch::default();
                stands.set(on.0, on.1, hand);
                file.patch.merge(&SemanticPatch::from_hardware(&stands).only(|t, cc| (t, cc) == on));
                continue;
            };
            if let Some(b) = BANDS.iter().position(|&b| b == at.1) {
                let bands = match p {
                    LEFT => &mut f.left.bands,
                    CENTER => &mut f.center.bands,
                    _ => &mut f.right.bands,
                };
                for knobs in bands.iter_mut().flatten() {
                    knobs[b] = moved_by(laws, at, f64::from(knobs[b]), steps) as u8;
                }
            } else {
                let corners = if p == LEFT { &mut f.left.corner_hz } else { &mut f.center.corner_hz };
                for hz in corners.iter_mut().flatten() {
                    let knob = moved_by(laws, at, laws.low_pass_for(p, *hz * under.corner, under.key) * 127.0, steps);
                    *hz = (laws.corner_hz(p, knob / 127.0, under.key) / under.corner).clamp(20.0, 48_000.0);
                }
            }
        }
        let by_hand: Vec<String> = turned.iter().map(|t| format!("{} {:+}", t.control, t.steps)).collect();
        file.made_by = format!("Turned by hand on {}: {}. {}", self.name, by_hand.join(", "), self.file.made_by).trim_end().to_owned();
        file
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RESO_1: (CcTarget, u8) = (CcTarget::Panel(LEFT as u8), panel::RESO_1);
    const CUTOFF: (CcTarget, u8) = (CcTarget::Panel(LEFT as u8), panel::DLPF_CUTOFF);
    const KEY: u8 = 60;

    /// A phrase on a synth that holds what it is sent and what its knobs are turned to, one tick
    /// every 10 ms.
    struct Rig {
        phrase: Phrase,
        run: PhraseRun,
        live: HardwarePatch,
        now: f64,
        /// The knobs turned so far, as the engine tells them.
        knobs: Vec<KnobTurn>,
        came_in: u32,
        /// A control the player keeps as it is: the run's writes do not reach it.
        kept: Option<(CcTarget, u8)>,
    }

    impl Rig {
        fn of(phrase: Phrase) -> Self {
            let live = SemanticPatch::from_hardware(&HardwarePatch::default()).applied(phrase.patch()).to_hardware(Default::default());
            let mut rig = Self { phrase, run: PhraseRun::default(), live, now: 0.0, knobs: Vec::new(), came_in: 0, kept: None };
            rig.ticks(SETTLE_TICKS + 1, &[]);
            rig
        }

        fn named(name: &str) -> Self {
            Self::of(built_in(name).unwrap().unwrap())
        }

        fn tick(&mut self, keys: &[u8]) -> Vec<Setting> {
            self.now += FRAME_S;
            self.run.knobs(self.knobs.clone());
            let sent = self.run.step(&self.phrase, self.now, Hands { keys, restruck: false }, &self.live, |_, volume| volume);
            for &(target, cc, value) in sent.iter().filter(|s| self.kept != Some((s.0, s.1))) {
                self.live.set(target, cc, value);
            }
            sent
        }

        fn ticks(&mut self, n: u32, keys: &[u8]) {
            (0..n).for_each(|_| drop(self.tick(keys)));
        }

        /// A knob on the synth goes to `value`, as [`crate::state::SynthEngineState::knob_came_in`] tells it.
        fn turn(&mut self, (target, cc): (CcTarget, u8), value: u8) {
            self.came_in += 1;
            self.knobs.retain(|k| (k.target, k.cc) != (target, cc));
            self.knobs.push(KnobTurn { target, cc, value, count: self.came_in });
            self.edit((target, cc), value);
        }

        /// Something in the app sets it.
        fn edit(&mut self, (target, cc): (CcTarget, u8), value: u8) {
            self.live.set(target, cc, value);
        }

        fn at(&self, (target, cc): (CcTarget, u8)) -> u8 {
            self.live.get(target, cc)
        }

        fn turned(&self) -> Vec<(String, i16)> {
            self.run.live(&self.phrase).turned.into_iter().map(|t| (t.control, t.steps)).collect()
        }

        /// The controls that stand elsewhere than on `other`.
        fn apart(&self, other: &Self) -> Vec<(CcTarget, u8)> {
            self.live.diff(&other.live).map(|d| (d.0, d.1)).collect()
        }
    }

    /// Two runs of the same phrase, on the same clock.
    fn pair() -> [Rig; 2] {
        [Rig::named("Black cat"), Rig::named("Black cat")]
    }

    /// `n` ticks on each of them.
    fn on_each<const N: usize>(rigs: [&mut Rig; N], n: u32, keys: &[u8]) {
        rigs.into_iter().for_each(|r| r.ticks(n, keys));
    }

    /// Ticks from the last move of a knob until its movement is all there again.
    const BACK: u32 = ((REST_S + BACK_S) / FRAME_S) as u32 + 2;

    #[test]
    fn a_knob_turned_under_a_key_moves_that_control_by_the_same_steps_and_no_other() {
        let [mut plain, mut rig] = pair();
        on_each([&mut plain, &mut rig], 40, &[KEY]);
        for hand in 66..=78 {
            rig.turn(RESO_1, hand);
            let sent = rig.tick(&[KEY]);
            plain.tick(&[KEY]);
            assert!(!sent.iter().any(|s| (s.0, s.1) == RESO_1) && rig.at(RESO_1) == hand, "the run took the knob from the hand at {hand}");
        }
        let middle = rig.phrase.middle((0, panel::RESO_1), 1.0, Under { key: KEY, corner: 1.0 });
        let steps = 78 - middle.round() as i16;
        assert_eq!((rig.turned(), steps > 15), (vec![("LEFT RESONATOR 1".to_owned(), steps)], true), "the middle is {middle}");
        on_each([&mut plain, &mut rig], BACK, &[KEY]);
        // To the end of this phrase, a rest, and the whole of the next one.
        let mut moved = std::collections::BTreeSet::new();
        for n in 0..300 {
            let keys: &[u8] = if (90..100).contains(&n) { &[] } else { &[KEY] };
            on_each([&mut plain, &mut rig], 1, keys);
            let (was, now) = (plain.at(RESO_1), rig.at(RESO_1));
            assert_eq!(i16::from(now), i16::from(was) + steps, "tick {n}");
            assert!(rig.apart(&plain).iter().all(|c| *c == RESO_1), "tick {n}: {:?}", rig.apart(&plain));
            moved.insert(now);
        }
        assert!(moved.len() > 15 && rig.run.live(&rig.phrase).phrases == 2, "it hardly moved: {moved:?}");
    }

    /// The table goes on under the hand, so the place the phrase has reached makes no difference to
    /// what a knob position does. RESO 2 moves over more than half its travel in this phrase.
    #[test]
    fn the_same_knob_position_gives_the_same_sound_whenever_it_is_turned() {
        let reso_2 = (CcTarget::Panel(LEFT as u8), panel::RESO_2);
        let steps = [5, 25, 45, 65, 85, 105, 125].map(|after| {
            let mut rig = Rig::named("Fresh bread");
            rig.ticks(after, &[KEY]);
            let stood = rig.at(reso_2);
            rig.turn(reso_2, if stood == 90 { 91 } else { 90 });
            rig.tick(&[KEY]);
            rig.turn(reso_2, 92);
            rig.tick(&[KEY]);
            (rig.turned(), stood)
        });
        assert!(steps.iter().all(|s| s.0 == steps[0].0 && s.0.len() == 1), "{steps:?}");
        let stood = steps.iter().map(|s| s.1);
        assert!(stood.clone().max() > stood.min().map(|least| least + 40), "it was turned at like places: {steps:?}");
    }

    #[test]
    fn a_second_turn_takes_the_place_of_the_first_and_a_press_keeps_it() {
        let mut rig = Rig::named("Black cat");
        rig.ticks(20, &[KEY]);
        rig.turn(RESO_1, 80);
        rig.ticks(60, &[KEY]);
        let first = rig.turned();
        // Turned with nothing sounding it counts too, from the next press on.
        rig.ticks(10, &[]);
        rig.turn(RESO_1, 70);
        rig.ticks(2, &[]);
        let second = rig.turned();
        assert_eq!((first[0].1 - second[0].1, second.len()), (10, 1));
        rig.ticks(40, &[67]);
        assert_eq!(rig.turned(), second, "a press and another key leave it");
        // Another phrase has another table.
        rig.run.recast(PhraseMove::default());
        assert!(rig.turned().is_empty());
    }

    /// CENTER waits with its low-pass open for a noise, before the switch that makes it goes on.
    #[test]
    fn a_turned_low_pass_stands_open_while_a_noise_waits() {
        let cutoff = (CcTarget::Panel(CENTER as u8), panel::DLPF_CUTOFF);
        let [mut plain, mut rig] = [0; 2].map(|_| Rig::of(from_a_noise(CENTER)));
        on_each([&mut plain, &mut rig], 50, &[KEY]);
        rig.turn(cutoff, 40);
        on_each([&mut plain, &mut rig], BACK, &[KEY]);
        assert_eq!(rig.turned().len(), 1);
        on_each([&mut plain, &mut rig], 5, &[]);
        for tick in 0..50 {
            on_each([&mut plain, &mut rig], 1, &[]);
            assert_eq!([plain.at(cutoff), rig.at(cutoff)], [knob_cc(CENTER_NOISE_CUTOFF); 2], "tick {tick} of the wait");
        }
    }

    /// What anything but a knob on the synth does to the live patch is no turn: an edit of one control in
    /// the app, the patch laid again, and a control the player keeps as it is, which stands still under
    /// the run's writes.
    #[test]
    fn only_a_knob_on_the_synth_is_a_turn() {
        let [mut plain, mut rig] = pair();
        on_each([&mut plain, &mut rig], 40, &[KEY]);
        rig.edit(RESO_1, 90);
        on_each([&mut plain, &mut rig], 30, &[KEY]);
        assert_eq!((rig.turned(), rig.at(RESO_1)), (Vec::new(), plain.at(RESO_1)), "the table goes on over it");
        rig.live = SemanticPatch::from_hardware(&rig.live).applied(rig.phrase.patch()).to_hardware(Default::default());
        rig.tick(&[KEY]);
        assert!(rig.turned().is_empty(), "{:?}", rig.turned());
        let mut rig = Rig::named("Black cat");
        rig.kept = Some(RESO_1);
        rig.ticks(100, &[KEY]);
        assert!(rig.turned().is_empty(), "{:?}", rig.turned());
    }

    /// A gesture that has the low-pass brighter at this moment makes no difference to what a knob
    /// position does.
    #[test]
    fn a_knob_position_gives_the_same_sound_wherever_a_gesture_is() {
        let steps = [-1.0, -0.5, 0.0, 0.5, 1.0].map(|octaves| {
            let mut rig = Rig::named("Black cat");
            rig.run.carry(Carried { octaves, ..Default::default() });
            rig.ticks(40, &[KEY]);
            let stood = rig.at(CUTOFF);
            rig.turn(CUTOFF, 61);
            rig.tick(&[KEY]);
            (rig.turned(), stood)
        });
        assert!(steps.iter().all(|s| s.0 == steps[2].0 && s.0.len() == 1), "{steps:?}");
        assert!(steps[4].1 > steps[0].1 + 10, "the gesture did not move it: {steps:?}");
    }

    /// The resonator and low-pass knobs that the table leaves alone: the run writes nothing over one, the
    /// copy has it in its patch, and `as_it_was` puts it back.
    #[test]
    fn a_knob_that_stands_still_in_the_phrase_is_kept_too() {
        let left = CcTarget::Panel(LEFT as u8);
        let (intensity, right) = ((left, panel::RESO_INT), (CcTarget::Panel(RIGHT as u8), panel::DLPF_CUTOFF));
        let [mut plain, mut rig] = pair();
        on_each([&mut plain, &mut rig], 40, &[KEY]);
        let was = [rig.at(intensity), rig.at(right)];
        let to = was.map(|v| if v > 60 { v - 30 } else { v + 30 });
        rig.turn(intensity, to[0]);
        rig.turn(right, to[1]);
        on_each([&mut plain, &mut rig], 250, &[KEY]);
        on_each([&mut plain, &mut rig], 5, &[]);
        assert_eq!(rig.apart(&plain), [intensity, right], "nothing else moved");
        let by = |i: usize| i16::from(to[i]) - i16::from(was[i]);
        assert_eq!(rig.turned(), [("LEFT RESONANCE INTENSITY".to_owned(), by(0)), ("RIGHT CUT OFF".to_owned(), by(1))]);
        let file = rig.phrase.with_turned(&rig.run.live(&rig.phrase).turned);
        let copy = Rig::of(Phrase::new("By hand", file).unwrap());
        assert_eq!([copy.at(intensity), copy.at(right)], to);
        assert_eq!(copy.apart(&Rig::of(rig.phrase.clone())), [intensity, right]);
        rig.run.moved(&PhraseMove { as_it_was: true, ..Default::default() });
        rig.tick(&[]);
        assert_eq!(([rig.at(intensity), rig.at(right)], rig.turned()), (was, Vec::new()));
        // Moved in the app after the hand, it is no longer what the hand made.
        rig.turn(intensity, to[0]);
        rig.tick(&[]);
        rig.edit(intensity, 3);
        rig.tick(&[]);
        assert_eq!((rig.turned(), rig.at(intensity)), (Vec::new(), 3));
    }

    #[test]
    fn a_copy_plays_what_the_hand_made_and_the_first_one_is_as_it_was() {
        let mut rig = Rig::named("Black cat");
        let original = rig.phrase.clone();
        rig.ticks(30, &[KEY]);
        for (at, to) in [
            (RESO_1, 78),
            (CUTOFF, 20),
            ((CcTarget::Panel(CENTER as u8), panel::RESO_3), 90),
            ((CcTarget::Panel(CENTER as u8), panel::DLPF_CUTOFF), 60),
            ((CcTarget::Panel(RIGHT as u8), panel::RESO_2), 60),
        ] {
            rig.turn(at, to);
            rig.tick(&[KEY]);
        }
        rig.ticks(BACK, &[KEY]);
        rig.ticks(5, &[]);
        let turned = rig.run.live(&rig.phrase).turned;
        assert_eq!(turned.len(), 5, "{turned:?}");
        let file = rig.phrase.with_turned(&turned);
        assert_eq!(rig.phrase, original);
        let steps = |control: &str| turned.iter().find(|t| t.control == control).unwrap().steps;
        let (down, up) = (steps("LEFT CUT OFF"), steps("LEFT RESONATOR 1"));
        assert!(down < 0 && up > 0, "one went down and one up: {turned:?}");
        let start = format!("Turned by hand on Black cat: LEFT CUT OFF {down}, LEFT RESONATOR 1 +{up}, ");
        assert!(file.made_by.starts_with(&start), "{}", file.made_by);
        let mut copy = Rig::of(Phrase::new("Bright cat", file).unwrap());
        let mut plain = Rig::of(original);
        // Cut off on the same tick as the first, so RIGHT waits for its next noise on all three alike.
        on_each([&mut copy, &mut plain], 35 + BACK, &[KEY]);
        on_each([&mut copy, &mut plain], 5, &[]);
        let mut from_plain = 0;
        for n in 0..rig.phrase.frames() {
            on_each([&mut rig, &mut copy, &mut plain], 1, &[KEY]);
            for (target, cc) in rig.apart(&copy) {
                assert_eq!(cc, panel::DLPF_CUTOFF, "tick {n}, {target:?}");
                let [there, here] = [&rig, &copy].map(|r| r.at((target, cc)));
                assert!(there.abs_diff(here) <= 1, "tick {n}: the low-pass of {target:?} is at {here} in the copy and was at {there}, {} in the plain one", plain.at((target, cc)));
            }
            from_plain += usize::from(rig.apart(&plain).len() > 2);
        }
        assert!(copy.turned().is_empty());
        assert!(from_plain > 100, "the turns were heard in {from_plain} ticks");
    }

    #[test]
    fn as_it_was_goes_back_to_the_table() {
        let [mut plain, mut rig] = pair();
        on_each([&mut plain, &mut rig], 30, &[KEY]);
        rig.turn(RESO_1, 90);
        on_each([&mut plain, &mut rig], BACK + 10, &[KEY]);
        assert_eq!(rig.apart(&plain), [RESO_1]);
        // In a rest the run sends LEFT nothing. It takes the turn back with the next frame that speaks.
        let speaks = |rig: &Rig| rig.live.get(CcTarget::Mixer, mixer::CH_VOLUME[LEFT]) > 0;
        while !speaks(&plain) {
            on_each([&mut plain, &mut rig], 1, &[KEY]);
        }
        rig.run.moved(&PhraseMove { as_it_was: true, ..Default::default() });
        for n in 0..100 {
            on_each([&mut plain, &mut rig], 1, &[KEY]);
            assert!(rig.apart(&plain).is_empty(), "tick {n}");
        }
        assert!(rig.turned().is_empty());
    }

    /// The last step of a knob can come in between two ticks together with the press that takes the turn
    /// back. It goes with the rest, for a knob the table moves and for one it leaves alone. A run that ends
    /// before its next tick has nothing turned either. Seen failing with the turns forgotten before that
    /// step is read, when it stood as a new turn from then on, and with the list told as before.
    #[test]
    fn as_it_was_takes_back_a_step_that_comes_in_with_the_press() {
        for knob in [RESO_1, (CcTarget::Panel(LEFT as u8), panel::DLPF_PEAK)] {
            let [mut plain, mut rig] = pair();
            on_each([&mut plain, &mut rig], 30, &[KEY]);
            rig.turn(knob, 69);
            on_each([&mut plain, &mut rig], 1, &[KEY]);
            assert_eq!(rig.turned().len(), 1);
            rig.turn(knob, 70);
            rig.run.moved(&PhraseMove { as_it_was: true, ..Default::default() });
            assert_eq!(rig.turned(), Vec::new(), "{knob:?}, before the next tick");
            on_each([&mut plain, &mut rig], 2, &[KEY]);
            assert_eq!((rig.turned(), rig.apart(&plain)), (Vec::new(), Vec::new()), "{knob:?}");
        }
    }

    /// Every resonator and low-pass knob, but for those the run writes from elsewhere than its table:
    /// CENTER's PEAK and RIGHT's RESONANCE INTENSITY, and RIGHT's resonators in a sound that shapes none.
    #[test]
    fn it_carries_what_the_table_moves_and_what_it_leaves_alone() {
        let mut phrase = built_in("Black cat").unwrap().unwrap();
        let names = |phrase: &Phrase| -> Vec<String> {
            let of = |target| if let CcTarget::Panel(p) = target { p } else { panic!("a volume") };
            phrase.turnable().into_iter().map(|(target, cc)| in_words((of(target), cc))).collect()
        };
        let all = names(&phrase);
        let still = ["LEFT RESONANCE INTENSITY", "LEFT PEAK", "CENTER RESONANCE INTENSITY", "RIGHT PEAK", "RIGHT CUT OFF"];
        assert_eq!((all.len(), &all[..5], &all[11..]), (16, &["LEFT RESONATOR 1", "LEFT RESONATOR 2", "LEFT RESONATOR 3", "LEFT CUT OFF", "CENTER RESONATOR 1"].map(String::from)[..], &still.map(String::from)[..]));
        phrase.file.frames.right.bands.fill(None);
        assert_eq!(names(&phrase), all.into_iter().filter(|n| !n.starts_with("RIGHT RESONATOR")).collect::<Vec<_>>());
    }

    #[test]
    fn a_copy_has_a_name_that_fits() {
        assert_eq!(by_hand("Black cat"), "Black cat by hand");
        assert_eq!(by_hand(&"é".repeat(NAME_MAX)).chars().count(), NAME_MAX);
    }
}
