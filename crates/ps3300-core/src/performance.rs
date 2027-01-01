//! A performance: one local file with everything a played sound needs, so it opens after the app was
//! closed, and on a computer whose other folders are empty. It holds the whole patch with its
//! cords, the policy that plays the keys, copies of the sentence or sound, the movement and the
//! character that policy names ([`Carried`]), and what it was tuned under ([`MadeOn`]).
//!
//! [`check`] says what the file asks for that is not here now, each in one sentence with what to
//! do. Only what cannot be played stops an opening. When the tuning was measured again since,
//! [`Performance::fit`] works out the knobs that sound the saved pitch today, and how far the saved
//! knobs would be off; the player chooses, and nothing is fitted unasked.
//!
//! A [`Store`] keeps performances in one folder, by the names of their files, and never writes over
//! one.

use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::cc::{NOTE_MAX, NOTE_MIN, panel};
use crate::character::{Character, Loaded};
use crate::codec::{bipolar_to_ten_bit, cc_to_bipolar, ten_bit_to_bipolar, ten_bit_to_cc};
use crate::curves::Range;
use crate::expression::Expression;
use crate::hardware::{CcTarget, HardwarePatch};
use crate::learned::Held;
use crate::phrase::{Phrase, PhraseFile, PhraseMove, PhraseTuning, check_name};
use crate::policy::{Files, GestureMove, KEYBOARD_VELOCITY, NoteEvent, Policy, PolicyInputs, PolicySpec, Runner, TICK_HZ, stage_mode};
use crate::pot_law::PotLaw;
use crate::profile::{PanelCorrection, UnitIdentity, now_unix_s};
use crate::save_jail::{self, SaveJail};
use crate::scala::{PITCH_CLASS_NAMES, TuningCorrection, pot_for, pot_sounds};
use crate::scene::Binding;
use crate::semantic::SemanticPatch;
use crate::settings::Singing;
use crate::state::SynthEngineState;
use crate::trajectory::NoteSwoop;

pub const FORMAT: &str = "ps3300-performance";
pub const VERSION: u32 = 1;
/// How the file's name ends, after the performance's own name.
pub const EXTENSION: &str = ".performance.json";
/// FINE and the TEMPERAMENT pots reach this far either way, cents.
const TRIM_CENTS: f32 = 100.0;
const PANELS: [&str; 3] = ["LEFT", "CENTER", "RIGHT"];
/// Two tuning measurements that put every key this close are taken for one, cents.
const SAME_CENTS: f32 = 0.05;
/// From here on the player is told that the tuning has moved, and asked which to open with, cents.
pub const TELL_CENTS: f32 = 0.5;

/// A performance as its file holds it. Its name is the file's.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Performance {
    pub format: String,
    pub version: u32,
    /// What it does, for a list.
    pub says: String,
    /// The version of the app that kept it.
    pub app: String,
    pub saved_at_unix_s: u64,
    pub made_on: MadeOn,
    /// Every control and every cord, in the synth's 7-bit steps.
    pub patch: HardwarePatch,
    /// The controls the app had read from the synth at 10 bits. One that is not here stands at its
    /// step in `patch`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ten_bit: Vec<TenBit>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note_swoop: Option<NoteSwoop>,
    /// What plays the keys. None for a sound that is played as it stands.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy: Option<PolicySpec>,
    /// Copies of the files the policy names.
    #[serde(default, skip_serializing_if = "Carried::is_empty")]
    pub carried: Carried,
    #[serde(default)]
    pub assigned: Assigned,
    /// The private recording it came from. Never copied, and never needed to play it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub take: Option<PathBuf>,
}

/// One control at the 10 bits the synth holds it at, 0 to 1023.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TenBit {
    pub on: CcTarget,
    pub cc: u8,
    pub value: u16,
}

/// The synth and the tuning a performance was made under.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MadeOn {
    /// The synth as it named itself. Two of the same model give the same name, so only the tuning
    /// tells them apart.
    pub unit: Option<UnitIdentity>,
    /// Each panel had a MIDI channel of its own.
    pub per_panel: bool,
    /// Which panels' TEMPERAMENT pots were set through a measured table, LEFT to RIGHT.
    pub measured_pots: [bool; 3],
    /// Each panel's tuning measurement, LEFT to RIGHT.
    pub tuning: [Option<Tuned>; 3],
    /// What its sentence added to the keys. Left out where it added nothing.
    #[serde(default, skip_serializing_if = "PhraseTuning::is_plain")]
    pub sentence: PhraseTuning,
}

/// One panel's tuning measurement: [`TuningCorrection`] with its date, as a file can hold it.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Tuned {
    pub measured_at_unix_s: u64,
    pub minutes_since_power_on: Option<f32>,
    pub fine_cents: f32,
    pub pot_cents: [f32; 12],
    pub pot_gain: [Option<f32>; 12],
    pub target_cents: [f32; 12],
    pub table_offset_cents: Option<[f32; 12]>,
}

impl Tuned {
    pub fn of(c: &PanelCorrection, now_unix_s: u64) -> Self {
        let TuningCorrection { fine_cents, pot_cents, pot_gain, target_cents, table_offset_cents } = c.correction;
        Self {
            measured_at_unix_s: now_unix_s.saturating_sub(c.age_s),
            minutes_since_power_on: c.minutes_since_power_on,
            fine_cents,
            pot_cents,
            pot_gain,
            target_cents,
            table_offset_cents,
        }
    }

    pub fn correction(&self) -> TuningCorrection {
        TuningCorrection {
            fine_cents: self.fine_cents,
            pot_cents: self.pot_cents,
            pot_gain: self.pot_gain,
            target_cents: self.target_cents,
            table_offset_cents: self.table_offset_cents,
        }
    }
}

/// Copies of the files a policy names, by the name it gives them. A policy compiled with them
/// ([`Files::carried`]) looks here before anywhere else, so a performance plays the sentence it was
/// kept with though the app's own of that name has changed since.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Carried {
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub phrases: BTreeMap<String, PhraseFile>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub characters: BTreeMap<String, Character>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub expressions: BTreeMap<String, Expression>,
}

impl Carried {
    fn is_empty(&self) -> bool {
        self.phrases.is_empty() && self.characters.is_empty() && self.expressions.is_empty()
    }

    /// What `policy` plays by, taken from the policy itself: a file may have changed since it was
    /// read.
    fn of(policy: &Policy) -> Self {
        let spec = policy.spec();
        let phrase = spec.phrase.as_ref().zip(policy.performed_phrase());
        let character = spec.character.as_ref().zip(policy.performed_character());
        let movement = spec.gesture.as_ref().and_then(|g| g.expression.name()).zip(policy.performed_expression());
        Self {
            expressions: movement.map(|(name, e)| (name.to_owned(), e.clone())).into_iter().collect(),
            phrases: phrase.map(|(asked, p)| (asked.name.trim().to_owned(), p.file().clone())).into_iter().collect(),
            characters: character.map(|(asked, c)| (asked.name.trim().to_owned(), c.character.clone())).into_iter().collect(),
        }
    }

    pub fn phrase(&self, name: &str) -> Option<Result<Arc<Phrase>, String>> {
        self.phrases.get(name).map(|f| Phrase::new(name, f.clone()).map(Arc::new))
    }

    pub fn character(&self, name: &str) -> Option<Result<Held, String>> {
        self.characters.get(name).map(|c| Loaded::new(c.clone()).map(|l| Held::Kept(Arc::new(l))))
    }

    pub fn expression(&self, name: &str) -> Option<Result<Arc<Expression>, String>> {
        self.expressions.get(name).map(|e| e.check().map(|()| Arc::new(e.clone())))
    }
}

/// What was assigned around the sound.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Assigned {
    /// The Stage mode it was played in, by its name in [`stage_mode`]. None: no mode.
    pub stage_mode: Option<String>,
    /// What the pedals and pads did.
    pub bindings: Vec<Binding>,
}

/// What stands here now, for [`check`] and [`Performance::fit`].
#[derive(Debug, Clone)]
pub struct Here {
    pub unit: Option<UnitIdentity>,
    pub per_panel: bool,
    pub tuning: [Option<TuningCorrection>; 3],
    pub laws: [PotLaw; 3],
    /// A microphone is open.
    pub mic: bool,
    /// Call is muted, so nobody on a call hears what plays.
    pub call_muted: bool,
    /// What keeps the app from hearing how loud the synth is, with what to do.
    pub synth_unheard: Option<&'static str>,
}

/// What nobody on a call may hear unasked, and what each needs of Call before it starts. Every page,
/// tool and file that starts one asks here, so they refuse alike and in the same words.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OffCall {
    /// A saved sentence or sound: Call carries what the synth says.
    Sentence,
    /// Analog speech, which has a microphone open while it runs.
    AnalogSpeech,
}

impl OffCall {
    /// What `policy` is of these. Its spec tells a sentence. It does not tell analog speech, which only
    /// the Stage page starts, and which no file holds.
    pub fn of(policy: &Policy) -> Option<Self> {
        policy.spec().phrase.is_some().then_some(Self::Sentence)
    }

    /// `Err` says what to do first, in the player's words.
    pub fn may_start(self, call_muted: bool) -> Result<(), &'static str> {
        match self {
            _ if call_muted => Ok(()),
            Self::Sentence => Err("Mute Call first, so that nobody on a call hears this."),
            Self::AnalogSpeech => Err("Mute Call first. An open Call can carry your original voice."),
        }
    }
}

/// Why a sentence that played went silent once Call was no longer muted. Each place that shows it says
/// after this what can be done there.
pub const CALL_OPENED: &str = "Call was opened";

/// What a finding is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum About {
    Call,
    SynthInput,
    Synth,
    Tuning,
    Cords,
    ChannelMode,
    Microphone,
    StageMode,
    Pedals,
    Recording,
}

/// Something a performance asks for that is not here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Missing {
    pub about: About,
    /// One plain sentence.
    pub says: String,
    pub to_do: String,
    /// It cannot be played until this is done.
    pub stops_it: bool,
}

/// How to open a performance whose synth was tuned again since.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Tuning {
    /// Every knob where it was.
    #[default]
    AsSaved,
    /// FINE and the TEMPERAMENT pots moved, so the keys sound the pitch they had.
    Fitted,
}

/// One panel's FINE and pots under today's tuning measurement.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PanelFit {
    pub fine_cents: f32,
    /// How much higher FINE has to stand than it did. A sentence sets that knob itself and adds this to it.
    pub fine_moves_cents: f32,
    pub pots_cents: [f32; 12],
    /// How far the saved knobs would sound from the saved pitch today, cents, at the key that moved
    /// most.
    pub apart_cents: f32,
    /// Knobs that reached the end of their travel, so the pitch they had is not reached.
    pub at_the_end: Vec<String>,
}

/// One thing a performance sends, at a tick of 10 ms from its start.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sent {
    pub tick: u64,
    pub what: What,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum What {
    Control(CcTarget, u8, u8),
    Note(NoteEvent),
}

fn later_version(version: u32) -> String {
    format!("this performance was kept by a newer app (file version {version}, and this app reads up to {VERSION}). Update the app to open it")
}

impl Performance {
    /// `patch` played by `policy`, as it stands now on `made_on`.
    pub fn new(patch: HardwarePatch, policy: Option<&Policy>, made_on: MadeOn) -> Self {
        let says = match policy {
            Some(p) => p.performed_phrase().map_or_else(|| p.name().to_owned(), |said| said.says().to_owned()),
            None if patch.metadata.name.trim().is_empty() => "A sound to play from the keys".to_owned(),
            None => patch.metadata.name.trim().to_owned(),
        };
        Self {
            format: FORMAT.into(),
            version: VERSION,
            says,
            app: env!("CARGO_PKG_VERSION").into(),
            saved_at_unix_s: now_unix_s(),
            made_on,
            patch,
            ten_bit: Vec::new(),
            note_swoop: None,
            policy: policy.map(|p| p.spec().clone()),
            carried: policy.map(Carried::of).unwrap_or_default(),
            assigned: Assigned::default(),
            take: None,
        }
    }

    /// Start its sentence with the dials where `moved` left them, over where its run began, and
    /// wait for a key: opened again, it says nothing unasked. Its movement starts where `gesture`
    /// left that. Nothing for a performance that has neither.
    pub fn set_dials(&mut self, moved: &PhraseMove, gesture: &GestureMove) {
        let Some(policy) = &mut self.policy else { return };
        if let Some(p) = &mut policy.phrase {
            p.set = PhraseMove { say: false, ..p.set.then(moved) };
        }
        if let Some(g) = &mut policy.gesture {
            g.begin_at(gesture);
        }
    }

    /// Its sentence is `copy` from here on, called `name`: the one that played, with the knobs a hand
    /// turned on it. The dials stay. Nothing for a performance that has no sentence.
    pub fn play_the_copy(&mut self, name: String, copy: PhraseFile) {
        let Some(phrase) = self.policy.as_mut().and_then(|p| p.phrase.as_mut()) else { return };
        self.carried.phrases = BTreeMap::from([(name.clone(), copy)]);
        phrase.name = name;
    }

    /// Read a file. A later version is refused in words before anything else is read.
    pub fn from_json(text: &str) -> Result<Self, String> {
        #[derive(Deserialize)]
        struct Head {
            #[serde(default)]
            format: String,
            #[serde(default)]
            version: u32,
        }
        let head: Head = serde_json::from_str(text).map_err(|e| format!("not a performance: {e}"))?;
        if head.format != FORMAT {
            return Err(format!("not a performance: its format is {:?}", head.format));
        }
        if head.version > VERSION {
            return Err(later_version(head.version));
        }
        let p: Self = serde_json::from_str(text).map_err(|e| format!("this performance cannot be read: {e}"))?;
        p.check_values()?;
        Ok(p)
    }

    /// The file's text: its format and version are its first lines, and each of its parts has one.
    pub fn to_json(&self) -> Result<Vec<u8>, String> {
        self.check_values()?;
        let mut out = Vec::new();
        self.serialize(&mut serde_json::Serializer::with_formatter(&mut out, OnePartALine::default())).map_err(|e| e.to_string())?;
        out.push(b'\n');
        Ok(out)
    }

    fn check_values(&self) -> Result<(), String> {
        let mut errors = Vec::new();
        if self.format != FORMAT || self.version != VERSION {
            errors.push(format!("it is {:?} version {}", self.format, self.version));
        }
        if self.patch.panels.iter().flatten().chain(&self.patch.mixer).any(|&v| v > 127) {
            errors.push("a knob is over 127".into());
        }
        if self.ten_bit.iter().any(|t| t.value > 1023 || t.cc > 127 || matches!(t.on, CcTarget::Panel(3..))) {
            errors.push("a 10-bit value is not a control's".into());
        }
        errors.extend(self.patch.virtual_cables.iter().filter_map(|c| c.validate().err()).map(|e| format!("a cord: {e}")));
        errors.extend(self.plays().err());
        if errors.is_empty() { Ok(()) } else { Err(format!("this performance cannot be played: {}", errors.join("; "))) }
    }

    /// The policy that plays it, compiled from the file's own copies; none for a sound alone.
    pub fn plays(&self) -> Result<Option<Policy>, String> {
        let files = Files { carried: Some(&self.carried), ..Files::default() };
        self.policy.clone().map(|spec| Policy::with_files(spec, files)).transpose()
    }

    /// The key to try it with: the sentence's own, else middle C.
    pub fn try_key(&self) -> u8 {
        let phrase = self.policy.as_ref().and_then(|p| p.phrase.as_ref()).and_then(|p| self.carried.phrases.get(p.name.trim()));
        phrase.map_or(60, |f| f.key).clamp(NOTE_MIN, NOTE_MAX)
    }

    /// A pitch knob of panel `i`, cents, at 10 bits where the file has them.
    fn cents(&self, i: usize, cc: u8) -> f32 {
        let on = CcTarget::Panel(i as u8);
        match self.ten_bit.iter().find(|t| t.on == on && t.cc == cc) {
            Some(t) => ten_bit_to_bipolar(t.value, TRIM_CENTS),
            None => cc_to_bipolar(self.patch.get(on, cc), TRIM_CENTS),
        }
    }

    /// Each panel's FINE and pots under the tuning measured since, where both measurements are
    /// there and differ. What the player set on top of the saved measurement (a detune, a
    /// temperament) stays, as a replayed session keeps it.
    pub fn fit(&self, here: &Here) -> [Option<PanelFit>; 3] {
        std::array::from_fn(|i| {
            let (old, new, law) = (self.made_on.tuning[i]?.correction(), here.tuning[i]?, here.laws[i]);
            if same_tuning(&old, &new) || !old.readable_under(law) || !new.readable_under(law) {
                return None;
            }
            let fine = self.cents(i, panel::SG_FINE);
            let mut at_the_end = Vec::new();
            let mut stop = |what: String, to: f32, past: bool| {
                if past || to.abs() > TRIM_CENTS {
                    at_the_end.push(what);
                }
                to.clamp(-TRIM_CENTS, TRIM_CENTS)
            };
            let mut apart = 0f64;
            let pots_cents = std::array::from_fn(|k| {
                let pot = self.cents(i, panel::TEMPERAMENT[k]);
                let sounded = pot_sounds(law, pot, k, Some(&old));
                let sounds = pot_sounds(law, pot, k, Some(&new)) + f64::from(old.fine_cents - new.fine_cents);
                apart = apart.max((sounds - sounded).abs());
                let (to, range) = pot_for(law, sounded, k, Some(&new));
                stop(format!("{} TEMPERAMENT {}", PANELS[i], PITCH_CLASS_NAMES[k]), to as f32, range == Range::Clamped)
            });
            let fine_moves_cents = new.fine_cents - old.fine_cents;
            let fine_cents = stop(format!("{} FINE", PANELS[i]), fine + fine_moves_cents, false);
            Some(PanelFit { fine_cents, fine_moves_cents, pots_cents, apart_cents: apart as f32, at_the_end })
        })
    }

    /// What its sentence adds to the keys: as it was kept, and what `fit` moves FINE by on top.
    pub fn sentence(&self, fit: &[Option<PanelFit>; 3]) -> PhraseTuning {
        let kept = self.made_on.sentence;
        let moves = |p: usize| fit[p].as_ref().map_or(0.0, |f| f64::from(f.fine_moves_cents));
        PhraseTuning { fine_cents: std::array::from_fn(|p| kept.fine_cents[p] + moves(p)), ..kept }
    }

    /// The patch and the 10-bit values to open it with: as saved, but for the panels `fit` moves.
    /// The cords come back unchecked, since only a hand can plug one.
    pub fn laid(&self, fit: &[Option<PanelFit>; 3]) -> (HardwarePatch, Vec<TenBit>) {
        let (mut patch, mut ten) = (self.patch.clone(), self.ten_bit.clone());
        patch.virtual_cables.iter_mut().for_each(|c| c.acknowledged_by_user = false);
        for (i, fit) in fit.iter().enumerate().filter_map(|(i, f)| Some((i, f.as_ref()?))) {
            let on = CcTarget::Panel(i as u8);
            let pots = panel::TEMPERAMENT.into_iter().zip(fit.pots_cents);
            for (cc, cents) in pots.chain([(panel::SG_FINE, fit.fine_cents)]) {
                let value = bipolar_to_ten_bit(cents, TRIM_CENTS);
                patch.set(on, cc, ten_bit_to_cc(value));
                ten.retain(|t| (t.on, t.cc) != (on, cc));
                ten.push(TenBit { on, cc, value });
            }
        }
        (patch, ten)
    }
}

/// What `patch` played by `policy` sends while `key` is held over the ticks `held`, for `ticks`
/// ticks of 10 ms: where the controls stand first, then everything in the order it goes. `sentence` is
/// what its sentence adds to the keys. It is worked out on the app's own run and mixer with no synth. The
/// key is in it as LEFT's note, since LEFT sounds from the synth's keyboard by itself. Nobody sings here,
/// so a performance that follows a voice sends only what its keys do.
pub fn rehearse(patch: &HardwarePatch, policy: Option<&Policy>, sentence: PhraseTuning, key: u8, held: std::ops::Range<u64>, ticks: u64) -> (HardwarePatch, Vec<Sent>) {
    let mut patch = patch.clone();
    if let Some(setup) = policy.and_then(|p| p.spec().setup.as_ref()) {
        SemanticPatch::from_hardware(&patch).applied(setup).write_into(&mut patch);
    }
    let mut synth = SynthEngineState::default();
    synth.load_patch("rehearsal", patch);
    synth.begin_run();
    let start = synth.live_patch.clone();
    let mut runner = policy.cloned().map(Runner::new);
    if let Some(runner) = &mut runner {
        runner.tune_phrase_to(sentence);
    }
    let (mut stands, mut out) = (start.clone(), Vec::new());
    for tick in 0..ticks {
        // A tick stands for the clock here: the run is told each one is exactly 10 ms.
        let now = tick as f64 / TICK_HZ;
        if tick == held.start || tick == held.end {
            let velocity = if tick == held.start { KEYBOARD_VELOCITY } else { 0 };
            out.push(Sent { tick, what: What::Note(NoteEvent { panel: 0, note: key, velocity }) });
        }
        let Some(runner) = &mut runner else { continue };
        let keys = if held.contains(&tick) { vec![key] } else { Vec::new() };
        let inputs = PolicyInputs { keys, time_s: now, ..Default::default() };
        let ccs: Vec<_> = runner.tick_in_run(now, &inputs, &synth.run_sees()).into_iter().map(|w| (w.target, w.cc, w.value)).collect();
        synth.set_run_ccs(&ccs);
        out.extend(synth.live_patch.diff(&stands).map(|(t, cc, value)| Sent { tick, what: What::Control(t, cc, value) }));
        stands = synth.live_patch.clone();
        out.extend(runner.take_notes().into_iter().map(|n| Sent { tick, what: What::Note(n) }));
    }
    (start, out)
}

/// Whether two measurements put every knob in the same place.
fn same_tuning(a: &TuningCorrection, b: &TuningCorrection) -> bool {
    let near = |x: f32, y: f32| (x - y).abs() <= SAME_CENTS;
    let all = |x: &[f32; 12], y: &[f32; 12]| x.iter().zip(y).all(|(x, y)| near(*x, *y));
    let offsets = match (&a.table_offset_cents, &b.table_offset_cents) {
        (Some(x), Some(y)) => all(x, y),
        (None, None) => true,
        _ => false,
    };
    near(a.fine_cents, b.fine_cents) && all(&a.pot_cents, &b.pot_cents) && all(&a.target_cents, &b.target_cents) && a.pot_gain == b.pot_gain && offsets
}

/// What `p` asks for that is not here, what stops it first.
pub fn check(p: &Performance, here: &Here) -> Vec<Missing> {
    let mut out = Vec::new();
    let mut note = |about, says: String, to_do: &str, stops_it| out.push(Missing { about, says, to_do: to_do.to_owned(), stops_it });
    let policy = p.plays().ok().flatten();
    if let Some(sound) = policy.as_ref().and_then(OffCall::of) {
        if let Err(why) = sound.may_start(here.call_muted) {
            note(About::Call, why.into(), "Then open it again.", true);
        }
        if let Some(why) = here.synth_unheard {
            note(About::SynthInput, why.into(), "Then open it again.", true);
        }
    }
    if !here.per_panel && policy.as_ref().is_some_and(Policy::plays_notes) {
        note(
            About::ChannelMode,
            "This performance plays each panel by itself, and the synth now plays all three as one.".into(),
            "Switch the synth off. Hold PANEL while you switch it on, press PROG 11, then PROG 16. Then start the app again.",
            true,
        );
    } else if here.per_panel != p.made_on.per_panel {
        note(About::ChannelMode, "The synth's MIDI mode is not the one this was kept in.".into(), "Play it and listen: the three panels may answer the keys another way.", false);
    }
    if let Some(policy) = policy.as_ref().filter(|p| p.needs_voice() && !here.mic) {
        let alone = policy.keys_suffice();
        note(
            About::Microphone,
            if alone { "This performance also follows a voice, and no microphone is open.".into() } else { "This performance follows a voice, and no microphone is open.".into() },
            if alone { "Play it from the keys, or choose a microphone in Settings." } else { "Choose a microphone in Settings, then open it again." },
            !alone,
        );
    }
    if let (Some(was), Some(is)) = (&p.made_on.unit, &here.unit)
        && was.key != is.key
    {
        note(About::Synth, format!("This was made on another synth: {}.", was.description), "Play it and listen. The knobs go to the same places, and the sound may differ.", false);
    }
    tuning_changed(p, here, &mut note);
    let cords: Vec<String> = p.patch.virtual_cables.iter().map(|c| format!("{} to {}", c.from.label(), c.to.label())).collect();
    if !cords.is_empty() {
        let n = cords.len();
        note(
            About::Cords,
            format!("This sound needs {n} patch cord{}, and only your hands can plug {}.", if n == 1 { "" } else { "s" }, if n == 1 { "it" } else { "them" }),
            &format!("Plug in: {}.", cords.join("; ")),
            false,
        );
    }
    if let Some(mode) = p.assigned.stage_mode.as_deref().filter(|m| stage_mode(m, 0.0, Singing::default()).is_none()) {
        note(About::StageMode, format!("It was played in a Stage mode this app does not know: {mode}."), "Nothing. What that mode played is in the file.", false);
    }
    if !p.assigned.bindings.is_empty() {
        let set: Vec<String> = p.assigned.bindings.iter().map(|b| b.on.label()).collect();
        note(About::Pedals, format!("It was played with a pedal or pad: {}.", set.join("; ")), "Set it again in the Set list window if you want it. The sound plays without it.", false);
    }
    if p.take.as_ref().is_some_and(|t| !t.is_file()) {
        note(About::Recording, "The private recording this came from is not on this computer.".into(), "Nothing. It plays without the recording.", false);
    }
    out
}

fn tuning_changed(p: &Performance, here: &Here, note: &mut impl FnMut(About, String, &str, bool)) {
    let (was, is) = (&p.made_on.tuning, &here.tuning);
    let fits = p.fit(here);
    let most = fits.iter().flatten().map(|f| f.apart_cents).fold(0f32, f32::max);
    if fits.iter().any(Option::is_some) {
        if most < TELL_CENTS {
            return;
        }
        note(
            About::Tuning,
            format!("The synth's tuning was measured again since. With the knobs as saved, a key can sound up to {most:.0} cents from where it was."),
            "Choose \"Fitted to today\" for the pitch you kept, or \"As saved\" for the knobs you kept. 100 cents is one key.",
            false,
        );
    } else if was.iter().any(Option::is_none) && is.iter().any(Option::is_some) {
        note(About::Tuning, "This was kept before the tuning was measured, so the app cannot tell how far the pitch has moved.".into(), "Play it and listen. If it is out of tune, turn FINE and keep it again.", false);
    } else if was.iter().zip(is).any(|(was, is)| was.is_some() && is.is_none()) {
        note(About::Tuning, "The synth's tuning has not been measured here, so the app cannot fit the pitch.".into(), "Play it as saved, or measure the tuning first.", false);
    } else if was.iter().zip(is).any(|(was, is)| was.zip(*is).is_some_and(|(was, is)| !same_tuning(&was.correction(), &is))) {
        note(About::Tuning, "The synth's tuning was measured another way since, so the app cannot compare the two.".into(), "Play it as saved and listen, or measure the tuning again.", false);
    }
}

/// JSON with one line for each of the object's own fields and none inside them.
#[derive(Default)]
struct OnePartALine {
    depth: usize,
}

impl serde_json::ser::Formatter for OnePartALine {
    fn begin_object<W: ?Sized + std::io::Write>(&mut self, w: &mut W) -> std::io::Result<()> {
        self.depth += 1;
        w.write_all(b"{")
    }

    fn end_object<W: ?Sized + std::io::Write>(&mut self, w: &mut W) -> std::io::Result<()> {
        self.depth -= 1;
        w.write_all(if self.depth == 0 { b"\n}" } else { b"}" })
    }

    fn begin_object_key<W: ?Sized + std::io::Write>(&mut self, w: &mut W, first: bool) -> std::io::Result<()> {
        w.write_all(match (first, self.depth) {
            (true, 1) => b"\n  ",
            (false, 1) => b",\n  ",
            (true, _) => b"",
            (false, _) => b", ",
        })
    }

    fn begin_object_value<W: ?Sized + std::io::Write>(&mut self, w: &mut W) -> std::io::Result<()> {
        w.write_all(b": ")
    }
}

/// A performance in the store's folder.
#[derive(Debug, Clone, PartialEq)]
pub struct Listed {
    pub name: String,
    /// When it was kept and what it does, or why it cannot be opened.
    pub kept: Result<(u64, String), String>,
}

/// Performances in one folder, by the names of their files. Nothing is read or written outside it.
#[derive(Debug, Clone)]
pub struct Store {
    dir: PathBuf,
}

impl Store {
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn jail(&self) -> SaveJail {
        SaveJail::new("this performance", Some(self.dir.clone()), Vec::new())
    }

    /// Every performance file here with when it changed and its size, by name. A list is read again
    /// only when one of these moved.
    pub fn files(&self) -> Vec<crate::phrase::Seen> {
        let mut files: Vec<(String, Option<SystemTime>, u64)> = std::fs::read_dir(&self.dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().to_string_lossy().strip_suffix(EXTENSION)?.to_owned();
                let about = e.metadata().ok()?;
                Some((name, about.modified().ok(), about.len()))
            })
            .collect();
        files.sort_unstable();
        files
    }

    /// Every performance here, those that cannot be opened with the reason.
    pub fn listed(&self) -> Vec<Listed> {
        let row = |(name, ..): crate::phrase::Seen| Listed { kept: self.load(&name).map(|p| (p.saved_at_unix_s, p.says)), name };
        self.files().into_iter().map(row).collect()
    }

    pub fn load(&self, name: &str) -> Result<Performance, String> {
        let name = name.trim();
        check_name(name)?;
        let file = format!("{name}{EXTENSION}");
        if std::fs::symlink_metadata(self.dir.join(&file)).is_err() {
            let there: Vec<String> = self.files().into_iter().map(|f| f.0).collect();
            let there = if there.is_empty() { "None has been kept yet".to_owned() } else { format!("There are: {}", there.join(", ")) };
            return Err(format!("no performance is called {name:?}. {there}"));
        }
        let path = self.jail().resolve_existing(&file).map_err(|e| e.to_string())?;
        let text = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        Performance::from_json(&text)
    }

    /// Keep `p` as `name`, or as the next free "`name` 2" when that is taken: no performance is
    /// written over. Returns the name it got.
    pub fn keep(&self, name: &str, p: &Performance) -> Result<String, String> {
        let name = name.trim();
        check_name(name)?;
        let bytes = p.to_json()?;
        for n in 1..=999u32 {
            let number = if n == 1 { String::new() } else { format!(" {n}") };
            let room = crate::phrase::NAME_MAX - number.len();
            let got = format!("{}{number}", name.chars().take(room).collect::<String>().trim_end());
            if self.write_new(&format!("{got}{EXTENSION}"), &bytes)?.is_some() {
                return Ok(got);
            }
        }
        Err(format!("there are 999 called {name:?}. Give this one another name"))
    }

    /// Write an export of the performance `name` beside it: `midi`, if there is one, and the text
    /// `settings` makes when told that file's name. Both are called "`name` (export)", or have the next
    /// number that neither file has. No performance is called so, since a name has no brackets.
    /// Returns the text file and the MIDI file.
    pub fn export(&self, name: &str, midi: Option<&[u8]>, settings: impl Fn(Option<&str>) -> String) -> Result<(PathBuf, Option<PathBuf>), String> {
        let name = name.trim();
        check_name(name)?;
        for n in 1..=999u32 {
            let stem = if n == 1 { format!("{name} (export)") } else { format!("{name} (export {n})") };
            let files = [format!("{stem}.mid"), format!("{stem}.settings.txt")];
            if files.iter().any(|file| std::fs::symlink_metadata(self.dir.join(file)).is_ok()) {
                continue;
            }
            let [mid, text] = &files;
            let written = match midi {
                Some(bytes) => match self.write_new(mid, bytes)? {
                    Some(path) => Some(path),
                    None => continue,
                },
                None => None,
            };
            if let Some(path) = self.write_new(text, settings(written.as_ref().map(|_| mid.as_str())).as_bytes())? {
                return Ok((path, written));
            }
        }
        Err(format!("there are 999 exports of {name:?}. Move some of them out of {}", self.dir.display()))
    }

    /// Write `file` in the folder. `None` when there is one: nothing here is written over.
    fn write_new(&self, file: &str, bytes: &[u8]) -> Result<Option<PathBuf>, String> {
        let path = self.jail().resolve(file).map_err(|e| e.to_string())?;
        match save_jail::write_new(&path, bytes) {
            Ok(()) => Ok(Some(path)),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => Ok(None),
            Err(e) => Err(format!("{}: {e}. It was not written", path.display())),
        }
    }
}

#[cfg(test)]
mod tests;
