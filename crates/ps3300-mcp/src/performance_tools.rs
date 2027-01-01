//! Kept performances (`ps3300_core::performance`) on a running synth: what plays now is kept in one
//! file, and opened again after a restart it plays from the keys as it did. The window's Keep and
//! Open and the `performances` tool call the same functions here, so both refuse alike. The tool
//! has its own router (`performance_router`).
//!
//! What is kept: the player's own sound, without what a run is moving
//! (`Engine::patch_under_run`), the 10-bit values the app has read of it, and the policy that plays
//! or played last with its sentence's dials where they were left and the cents its sentence added to
//! the keys ([`Played`]), so that it opens at the pitch it had. A sentence kept with no calibration to
//! go by opens in tune by today's, if there is one. Opening lays the
//! sound as one undo step, the pots at 10 bits where they go by dump, and then starts the policy.
//! FINE, CUTOFF and the other controls go back to their 7-bit step, since nothing sends one of them
//! at 10 bits outside the window's own exact edit.
//!
//! An export is a MIDI file, worked out on the app's own run with one key held, and a text file
//! that says what the synth has to be set to. It holds no sound: a WAV is a recording of the synth.

use std::fmt::Write as _;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ps3300_core::cc::{NOTE_MAX, NOTE_MIN, mixer, panel};
use ps3300_core::hardware::{CcTarget, HardwarePatch};
use ps3300_core::performance::{
    About, Assigned, EXTENSION, Here, MadeOn, Missing, OffCall, PanelFit, Performance, Sent, Store, TenBit, Tuned, Tuning, What, check, rehearse,
};
use ps3300_core::parts::{Move, Part};
use ps3300_core::phrase::{FRAME_S, LivePhrase, PhraseFile, PhraseMove, PhraseTuning, Turned, by_hand};
use ps3300_core::policy::{GestureMove, Policy, TICK_HZ};
use ps3300_core::pot_law::PotLaw;
use ps3300_core::profile::now_unix_s;
use ps3300_core::semantic::{MIXER_FIELDS, PANEL_FIELDS};
use ps3300_core::smf;
use ps3300_core::state::SynthEngineState;
use ps3300_core::trajectory::NoteSwoop;
use ps3300_audio::{AudioHub, Role};
use ps3300_midi::sequencer::NoteMsg;
use ps3300_midi::sysex::ProgramImage;
use ps3300_midi::timeline::{Event, Timeline};
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::CallToolResult;
use rmcp::schemars::{self, JsonSchema};
use rmcp::{ErrorData, tool, tool_router};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::beat_tools::every_pitch_field;
use crate::export_tools::tracks_from_timeline;
use crate::made_from::MadeFrom;
use crate::policy_tools::{DEFAULT_POLICY_S, MAX_POLICY_S};
use crate::server::{POT_DUMP_WAIT, Ps3300McpServer, Use, fail, ok};

const PANELS: [&str; 3] = ["LEFT", "CENTER", "RIGHT"];
/// An exported file holds still this long before its key, in ticks of 10 ms, so the sound it sets
/// first has reached the synth.
const LEAD: u64 = 50;
/// How long an exported key is held at the least when no sentence sets the length, and how long the
/// file goes on after it, in ticks.
const HOLD: u64 = 400;
const TAIL: u64 = 60;
const BPM: f64 = 120.0;

/// The policy that plays, or played last, and how its sentence and its movement were moved since it
/// began. It stays after the run has ended, so a performance can be kept once it was stopped, until
/// another sound is loaded.
#[derive(Debug, Clone, Default)]
pub(crate) struct Played(Arc<Mutex<Option<Last>>>, MadeFrom);

#[derive(Debug, Clone)]
struct Last {
    policy: Policy,
    phrase: PhraseMove,
    gesture: GestureMove,
    /// The name of a run no file can hold ([`temporary`]).
    temporary: Option<&'static str>,
    /// The sounds loaded by the end of its run. One loaded since is not the sound it played.
    over_at: Option<u64>,
    /// Where the pots stood then, cents sent.
    pots: [[f32; 12]; 3],
    /// The knobs turned on its sentence on the synth.
    turned: Vec<Turned>,
    /// What the run adds to the keys for a sentence.
    tuning: PhraseTuning,
    /// The recording named by the performance that began it.
    take: Option<PathBuf>,
}

impl Played {
    fn lock(&self) -> std::sync::MutexGuard<'_, Option<Last>> {
        crate::poison::lock(&self.0, "what played last")
    }

    /// A run begins with `policy`. Returns this same record, for the run.
    pub(crate) fn begins(&self, policy: Policy, temporary: Option<&'static str>) -> Self {
        let (phrase, gesture) = (PhraseMove::default(), GestureMove::default());
        let (over_at, pots, turned, tuning, take) = (None, Default::default(), Vec::new(), PhraseTuning::default(), None);
        *self.lock() = Some(Last { policy, phrase, gesture, temporary, over_at, pots, turned, tuning, take });
        self.clone()
    }

    /// The run was begun by a performance that names `take`.
    fn came_from(&self, take: PathBuf) {
        if let Some(last) = &mut *self.lock() {
            last.take = Some(take);
        }
    }

    /// What it adds to the keys for a sentence, one that it gets later too.
    pub(crate) fn tuned(&self, tuning: PhraseTuning) {
        if let Some(last) = &mut *self.lock() {
            last.tuning = tuning;
        }
    }

    /// The run goes on with `policy`, and is as temporary as it was. The knobs were turned on the one
    /// before.
    pub(crate) fn swapped(&self, policy: Policy) {
        if let Some(last) = &mut *self.lock() {
            (last.policy, last.phrase, last.gesture) = (policy, PhraseMove::default(), GestureMove::default());
            last.turned.clear();
            last.take = None;
        }
    }

    /// The knobs turned on its sentence on the synth, as `live` has them.
    pub(crate) fn turned(&self, live: &LivePhrase) {
        if let Some(last) = &mut *self.lock()
            && last.policy.performed_phrase().is_some_and(|p| p.name() == live.name)
        {
            if live.turned.len() > last.turned.len() {
                let knobs: Vec<&str> = live.turned.iter().map(|t| t.control.as_str()).collect();
                tracing::info!("{} moves on around the knobs turned on the synth: {}", live.name, knobs.join(", "));
            }
            last.turned.clone_from(&live.turned);
        }
    }

    /// Its sentence's name and those knobs, if one was turned.
    pub(crate) fn turned_phrase(&self) -> Option<(String, Vec<Turned>)> {
        let last = self.lock();
        let last = last.as_ref().filter(|l| !l.turned.is_empty())?;
        Some((last.policy.performed_phrase()?.name().to_owned(), last.turned.clone()))
    }

    /// Those knobs, and a copy of its sentence with them in its table. The copy is of the sentence, so
    /// it can be had after another sound was loaded too.
    pub(crate) fn as_turned(&self) -> Result<(Vec<Turned>, PhraseFile), String> {
        let last = self.lock().clone().ok_or("no sentence has played yet")?;
        let phrase = last.policy.performed_phrase().ok_or("what plays, or played last, is no sentence")?;
        if last.turned.is_empty() {
            return Err(format!(
                "no knob that can be kept was turned on {}. Turn CUT OFF, PEAK, RESONANCE INTENSITY or RESONATOR 1, 2 or 3 on the synth while it \
                 plays, except PEAK on CENTER and RESONANCE INTENSITY on RIGHT, which it plays itself",
                phrase.name()
            ));
        }
        let file = phrase.with_turned(&last.turned);
        Ok((last.turned, file))
    }

    pub(crate) fn moved(&self, by: &PhraseMove) {
        if let Some(last) = &mut *self.lock() {
            if by.as_it_was {
                last.turned.clear();
            }
            // Taking the knobs back is done once and is no place of a dial.
            last.phrase = PhraseMove { as_it_was: false, ..last.phrase.then(by) };
        }
    }

    pub(crate) fn gesture_moved(&self, by: &GestureMove) {
        if let Some(last) = &mut *self.lock() {
            last.gesture = last.gesture.then(by);
        }
    }

    /// The run has ended, with `loaded` sounds loaded so far and the pots at `pots`.
    pub(crate) fn over(&self, loaded: u64, pots: [[f32; 12]; 3]) {
        if let Some(last) = &mut *self.lock() {
            (last.over_at, last.pots) = (Some(loaded), pots);
        }
    }

    /// Another sound took the place of a sentence's patch and ended it: only that sound is left to
    /// keep.
    pub(crate) fn forget(&self) {
        *self.lock() = None;
    }

    /// The dials of the page that began the run `name` stand at `to`, also when they were turned after it
    /// was over. Any other run that played last keeps its own.
    fn stand_at(&self, name: &str, to: &PhraseMove) {
        if let Some(last) = &mut *self.lock()
            && last.over_at.is_some()
            && last.policy.name() == name
        {
            last.phrase = last.phrase.then(to);
        }
    }

    /// What plays, or played the sound there is now, with `loaded` sounds loaded so far. A temporary
    /// run is nobody's once it is over.
    fn last(&self, loaded: u64) -> Option<Last> {
        self.lock().clone().filter(|last| last.over_at.is_none_or(|at| at == loaded && last.temporary.is_none()))
    }
}

/// The name of a run that no file can hold, since the window starts it with more than its policy
/// says: analog speech holds Call shut for as long as it runs (`holds_call`), and False Witness is
/// only the policy the window's own button makes. Scenes refuse the same two.
pub(crate) fn temporary(policy: &Policy, holds_call: bool) -> Option<&'static str> {
    let witness = policy.push().is_some_and(|p| p.mode == ps3300_core::policy::witness::PUSH.mode);
    if holds_call { Some("Analog speech") } else { witness.then_some("False Witness") }
}

/// How the run of a kept performance tunes its sentence, in words for the log.
pub(crate) fn tuned_as_kept(by: &PhraseTuning) -> String {
    let [left, center, right] = by.fine_cents;
    if by.fine_cents == [0.0; 3] {
        return "Tuned as it was kept.".into();
    }
    format!("Tuned as it was kept, with FINE {left:+.1}, {center:+.1} and {right:+.1} cents.")
}

/// What a keep finds beside the sound.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlayedLast {
    /// Its sentence, or its policy's name.
    pub says: String,
    /// It still runs.
    pub plays: bool,
    /// Its name, where no file can hold it. Only the sound is kept then.
    pub temporary: Option<&'static str>,
}

/// Why a performance cannot be opened here now, in the player's words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refused {
    pub why: String,
    /// It asks for Call to be muted, which one press does.
    pub mute_call: bool,
}

impl From<String> for Refused {
    fn from(why: String) -> Self {
        Self { why, mute_call: false }
    }
}

/// A performance as it stands against the synth here, before anything is changed.
#[derive(Debug, Clone)]
pub struct Look {
    pub performance: Performance,
    pub missing: Vec<Missing>,
    /// Each panel's knobs under today's tuning, where it was measured again since.
    pub fit: [Option<PanelFit>; 3],
}

impl Look {
    /// How far a key can sound from where it was with the knobs as saved, cents. `None` when the
    /// tuning is the one it was kept under, or there is nothing to compare.
    pub fn apart_cents(&self) -> Option<f32> {
        self.fit.iter().flatten().map(|f| f.apart_cents).reduce(f32::max)
    }

    /// The panels that `tuning` moves.
    fn moved_by(&self, tuning: Tuning) -> &[Option<PanelFit>; 3] {
        match tuning {
            Tuning::AsSaved => &[None, None, None],
            Tuning::Fitted => &self.fit,
        }
    }

    /// Why it cannot be opened here, with what to do.
    fn stops(&self) -> Option<Refused> {
        self.missing.iter().find(|m| m.stops_it).map(|m| Refused { why: format!("{} {}", m.says, m.to_do), mute_call: m.about == About::Call })
    }

    fn json(&self) -> Value {
        json!({
            "says": self.performance.says,
            "kept_at": day_and_time(self.performance.saved_at_unix_s),
            "missing": self.missing,
            "tuning": self.apart_cents().map(|c| json!({
                "as_saved_is_off_by_up_to_cents": (f64::from(c) * 10.0).round() / 10.0,
                "fitted_knobs_at_the_end": self.fit.iter().flatten().flat_map(|f| f.at_the_end.clone()).collect::<Vec<_>>(),
            })),
        })
    }
}

/// A performance that was opened.
#[derive(Debug, Clone, Serialize)]
pub struct Opened {
    /// The job of the run that plays it. `None` for a sound alone.
    pub job_id: Option<String>,
    pub tuning: Tuning,
    pub missing: Vec<Missing>,
    pub warnings: Vec<String>,
}

/// The files an export wrote.
#[derive(Debug, Clone, Serialize)]
pub struct Exported {
    pub settings: PathBuf,
    pub midi: Option<PathBuf>,
    /// Why there is no MIDI file.
    pub no_midi: Option<String>,
    pub seconds: f64,
}

/// Seconds since 1970 as a date and time in UTC.
pub fn day_and_time(unix_s: u64) -> String {
    let (days, s) = ((unix_s / 86_400) as i64, unix_s % 86_400);
    // Days counted from 1 March of the year 0, in the 400 year cycle of the calendar.
    let z = days + 719_468;
    let (era, doe) = (z.div_euclid(146_097), z.rem_euclid(146_097));
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let (day, month) = (doy - (153 * mp + 2) / 5 + 1, if mp < 10 { mp + 3 } else { mp - 9 });
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year}-{month:02}-{day:02} {:02}:{:02} UTC", s / 3_600, s % 3_600 / 60)
}

/// The controls of `patch` that `image`, the synth's own copy, holds at 10 bits. One a run has moved
/// away reads otherwise there and is left out.
fn ten_bits(image: &ProgramImage, patch: &HardwarePatch) -> Vec<TenBit> {
    let reads = image.patch();
    let panels = (0..3u8).flat_map(|p| panel::ALL.iter().map(move |&cc| (CcTarget::Panel(p), cc)));
    let all = mixer::ALL.iter().map(|&cc| (CcTarget::Mixer, cc)).chain(panels);
    all.filter(|&(on, cc)| reads.get(on, cc) == patch.get(on, cc)).filter_map(|(on, cc)| Some(TenBit { on, cc, value: image.ten_bit(on, cc)? })).collect()
}

/// What keeps the app from hearing how loud the synth is, with what to do. A sentence and analog speech
/// ask this where the window starts them, and Open asks it of a kept sentence.
pub fn synth_unheard(hub: &AudioHub) -> Option<&'static str> {
    if !hub.input(Role::Synth).is_some_and(|i| i.is_live()) {
        return Some("Choose the Synth audio input in Settings. The app listens to it to keep the level safe.");
    }
    hub.synth_input_note().is_some().then_some("Choose another Synth audio input in Settings. This one looks like a microphone.")
}

/// Each panel whose 12 pots are all in `ten`, with them.
fn pots_at_ten_bits(ten: &[TenBit]) -> Vec<(usize, [u16; 12])> {
    let pot = |p: usize, k: usize| ten.iter().find(|t| t.on == CcTarget::Panel(p as u8) && t.cc == panel::TEMPERAMENT[k]).map(|t| t.value);
    let all = |p: usize| (0..12).all(|k| pot(p, k).is_some());
    (0..3).filter(|&p| all(p)).map(|p| (p, std::array::from_fn(|k| pot(p, k).unwrap_or_default()))).collect()
}

/// What the file sends, as a MIDI file: every control at its start, then the key and what the run
/// does with it.
fn midi_file(name: &str, start: &HardwarePatch, sent: &[Sent], every_panel: bool) -> Vec<u8> {
    let at_the_start = start.implemented_ccs().map(|(channel, cc, value)| (0, Event::Cc { channel, cc, value }));
    let mut events: Vec<(u64, Event)> = at_the_start.collect();
    events.extend(sent.iter().map(|s| {
        let event = match s.what {
            What::Control(on, cc, value) => Event::Cc { channel: on.channel(), cc, value },
            What::Note(n) => {
                let panel = (!every_panel).then_some(n.panel);
                Event::Note(if n.velocity > 0 { NoteMsg::On { note: n.note, velocity: n.velocity, panel } } else { NoteMsg::Off { note: n.note, panel } })
            }
        };
        (s.tick * 1_000 / TICK_HZ as u64, event)
    }));
    let timeline = Timeline { events, note_due_ms: Vec::new(), end_patch: start.clone() };
    smf::write_format_1(name, smf::tempo_us(BPM), &tracks_from_timeline(&timeline, start).0)
}

/// The printed sections of the synth, each by the first of its controls in the tables' order.
const SECTIONS: [(&str, &str); 14] = [
    ("sg_waveform", "SIGNAL GENERATORS"),
    ("sg_mod_reverse", "FREQUENCY MODULATION"),
    ("cutoff", "DYNAMIC LP FILTERS"),
    ("cutoff_mod_on", "CUT OFF FREQ MODULATION"),
    ("em_attack", "ENVELOPE MODIFIERS"),
    ("kbd_volume_balance", "SIGNAL MODIFIERS"),
    ("reso_intensity", "RESONATORS"),
    ("amp_mod", "AMPLITUDE MODULATION"),
    ("mg1_waveform", "MODULATION GENERATOR 1"),
    ("mg2_freq", "MODULATION GENERATOR 2"),
    ("temperament_cents", "TEMPERAMENT ADJUST"),
    ("ch1_on", "SIGNAL MIXER"),
    ("sh_synchro", "SAMPLE & HOLD"),
    ("geg_trigger_auto", "GENERAL ENVELOPE GENERATOR"),
];

/// Every control of `patch` by its printed name and as its own dial reads (`parts::Move::dial`, which the
/// window shows too), a panel at a time and a printed section a line.
fn every_control(patch: &HardwarePatch) -> String {
    let mut out = String::from("\nDials read 0 to 10, or -5 to +5 where 0 is in the middle.\n");
    let places = [CcTarget::Panel(0), CcTarget::Panel(1), CcTarget::Panel(2), CcTarget::Mixer];
    for (on, title) in places.into_iter().zip(["LEFT", "CENTER", "RIGHT", "MIXER"]) {
        let _ = write!(out, "\n{title}");
        for field in if on == CcTarget::Mixer { MIXER_FIELDS } else { PANEL_FIELDS } {
            let mut before = match SECTIONS.iter().find(|(first, _)| *first == field.name) {
                Some((_, section)) => format!("\n  {section}: "),
                None => ", ".to_owned(),
            };
            for &cc in field.cc {
                let (Some(part), value) = (Part::of(on, cc), patch.get(on, cc)) else { continue };
                let control = Move { target: on, cc, part, from: value, to: value };
                let label = control.label();
                // Under its section a pot is told by its note alone.
                let label = if field.cc.len() == 12 { label.rsplit(' ').next().unwrap_or(&label) } else { &label };
                let _ = write!(out, "{before}{label} {}", control.dial(value));
                if let Some(unit) = [("coarse_semitones", "semitones"), ("fine_cents", "cents")].iter().find(|(name, _)| *name == field.name).map(|u| u.1) {
                    let _ = write!(out, " ({} {unit})", control.value(value));
                }
                before = ", ".to_owned();
            }
        }
        out.push('\n');
    }
    out
}

/// The text file: what the synth has to be set to, in the order a person does it.
fn settings_text(name: &str, p: &Performance, start: &HardwarePatch, midi: Option<&str>, key: u8) -> String {
    let mut t = format!("{name}\n{}\nKept {} by version {} of the app.\n\nBEFORE YOU PLAY IT\n", p.says, day_and_time(p.saved_at_unix_s), p.app);
    let mode = if p.made_on.per_panel { "a MIDI channel for each panel. LEFT is 1, CENTER 2, RIGHT 3, and the mixer is on 1" } else { "one MIDI channel for all three panels" };
    let _ = writeln!(t, "1. MIDI mode: {mode}.");
    let cords: Vec<String> = p.patch.virtual_cables.iter().map(|c| format!("{} to {}", c.from.label(), c.to.label())).collect();
    let _ = writeln!(t, "2. Patch cords, plugged by hand: {}.", if cords.is_empty() { "none".to_owned() } else { cords.join("; ") });
    let _ = writeln!(t, "3. Tuning. The pitch knobs below were set for this synth: {}.", p.made_on.unit.as_ref().map_or("not known", |u| u.description.as_str()));
    for (panel, tuned) in PANELS.iter().zip(&p.made_on.tuning) {
        let _ = match tuned {
            Some(m) => writeln!(t, "   {panel}: measured {}. FINE correction {:.1} cents.", day_and_time(m.measured_at_unix_s), m.fine_cents),
            None => writeln!(t, "   {panel}: not measured."),
        };
    }
    let _ = writeln!(t, "4. Speaker saver: on.");
    if midi.is_some() && !p.made_on.per_panel {
        let _ = writeln!(t, "5. The MIDI file needs another MIDI mode than the one in step 1: a MIDI channel for each panel, LEFT 1, CENTER 2, RIGHT 3.");
    }
    let _ = match midi {
        Some(file) => writeln!(
            t,
            "\nTHE MIDI FILE\n{file} sets every control below, waits half a second and holds {} (MIDI key {key}). It is what the app sends for \
             that one key. Another key needs the app.",
            crate::voice_map::note_name(i32::from(key))
        ),
        None => writeln!(t, "\nThere is no MIDI file: this performance follows a voice, and nobody sings in a file."),
    };
    let recorded = if p.policy.as_ref().is_some_and(|spec| spec.vocoder) {
        "synth.wav is the synth, and the words, which the computer makes, go to a file of their own, vocoder.wav"
    } else {
        "that is a recording of the synth"
    };
    let _ = writeln!(t, "There is no sound file in this export. For a WAV, press Record in the app and play it: {recorded}.");
    let _ = write!(t, "\nEVERY CONTROL AT THE START{}", every_control(start));
    t
}

impl Ps3300McpServer {
    /// Where performances are kept. `None` for a run that keeps no files.
    pub fn performance_store(&self) -> Option<&Store> {
        self.performances.as_ref()
    }

    /// The recordings this run of the app knows.
    pub(crate) fn made_from(&self) -> &MadeFrom {
        &self.policies().played.1
    }

    fn performances_folder(&self) -> Result<&Store, String> {
        self.performance_store().ok_or_else(|| "this run of the app keeps no files, so there are no performances".into())
    }

    fn here(&self) -> Here {
        Here {
            unit: self.unit(),
            per_panel: self.midi_mode().per_panel,
            tuning: self.corrections().map(|c| c.map(|c| c.correction)),
            laws: self.engine().pot_law().laws(),
            mic: self.hub().input(Role::Mic).is_some_and(|i| i.is_open()),
            call_muted: self.hub().call_private(),
            synth_unheard: synth_unheard(self.hub()),
        }
    }

    fn last_run(&self) -> Option<Last> {
        self.policies().played.last(self.engine().read(|s| s.sounds_loaded))
    }

    /// What played last and would be kept with the sound.
    pub fn played_last(&self) -> Option<PlayedLast> {
        let Last { policy, temporary, over_at, .. } = self.last_run()?;
        let says = policy.performed_phrase().map_or_else(|| policy.name(), |f| f.says()).to_owned();
        Some(PlayedLast { says, plays: over_at.is_none(), temporary })
    }

    /// Before a keep: the page of the sentence that ran as `run` shows its dials at `to`. A dial turned
    /// after the sentence was over reached no run, and is kept as shown.
    pub fn sentence_dials_stand(&self, run: &str, to: &PhraseMove) {
        self.policies().played.stand_at(run, to);
    }

    /// What there is to keep: the player's own sound, and what plays it unless `sound_only`. Refused
    /// while something plays it that no file can hold.
    fn performance_now(&self, assigned: Assigned, sound_only: bool) -> Result<Performance, String> {
        let (engine, now) = (self.engine(), now_unix_s());
        let played = self.last_run().filter(|_| !sound_only);
        if let Some(name) = played.as_ref().and_then(|last| last.temporary) {
            return Err(format!("{name} is temporary, and no file can hold it. Keep only the knobs and the cords, or turn it off first"));
        }
        let laws = engine.pot_law().laws();
        let sentence = played.as_ref().filter(|last| last.policy.performed_phrase().is_some()).map(|last| {
            // It was not heard with a pot where that was moved to since.
            if last.over_at.is_some() { self.for_the_pots_now(last.tuning, &last.pots) } else { last.tuning }
        });
        let made_on = MadeOn {
            unit: self.unit(),
            per_panel: self.midi_mode().per_panel,
            measured_pots: laws.map(|l| matches!(l, PotLaw::Table(_))),
            tuning: self.corrections().map(|c| c.map(|c| Tuned::of(&c, now))),
            sentence: sentence.unwrap_or_default(),
        };
        let mut p = Performance::new(engine.patch_under_run(), played.as_ref().map(|last| &last.policy), made_on);
        if let Some(last) = &played {
            p.set_dials(&last.phrase, &last.gesture);
            if let Some(phrase) = last.policy.performed_phrase().filter(|_| !last.turned.is_empty()) {
                p.play_the_copy(by_hand(phrase.name()), phrase.with_turned(&last.turned));
            }
        }
        p.ten_bit = engine.image_on_synth().map(|image| ten_bits(&image, &p.patch)).unwrap_or_default();
        // The synth's copy has the pots a mode has detuned where the mode put them.
        for (i, pots) in engine.pots_under_run() {
            let on = CcTarget::Panel(i as u8);
            p.ten_bit.retain(|t| t.on != on || !panel::TEMPERAMENT.contains(&t.cc));
            p.ten_bit.extend(panel::TEMPERAMENT.into_iter().zip(pots).map(|(cc, value)| TenBit { on, cc, value }));
        }
        p.note_swoop = engine.read(|s| s.note_swoop);
        p.assigned = assigned;
        let opened = played.as_ref().and_then(|last| last.take.clone());
        p.take = opened.or_else(|| self.take_of(played.as_ref().map(|last| &last.policy), &p.patch));
        Ok(p)
    }

    /// Keep what plays now, or played last, as `name`. A name in use gets a number and its file
    /// stays. Returns the name it got.
    pub fn keep_performance(&self, name: &str, assigned: Assigned, sound_only: bool) -> Result<String, String> {
        let kept = self.performances_folder().and_then(|store| store.keep(name, &self.performance_now(assigned, sound_only)?));
        match &kept {
            Ok(got) => tracing::info!("performance {got} kept"),
            Err(e) => tracing::warn!("performance {name:?} not kept: {e}"),
        }
        kept
    }

    /// Read a kept performance and what it asks for that is not here. Changes nothing.
    pub fn look_at_performance(&self, name: &str) -> Result<Look, String> {
        let (performance, here) = (self.performances_folder()?.load(name)?, self.here());
        Ok(Look { missing: check(&performance, &here), fit: performance.fit(&here), performance })
    }

    /// [`Self::look_at_performance`], refused in words where it could not be opened here though
    /// nothing else played. The window asks this before it ends what plays. Changes nothing.
    pub fn could_open_performance(&self, name: &str) -> Result<Look, Refused> {
        let could = self.look_at_performance(name).map_err(Refused::from).and_then(|look| {
            look.stops().map_or(Ok(()), Err)?;
            look.performance.plays()?.map_or(Ok(()), |policy| self.could_start_policy_on(&policy))?;
            Ok(look)
        });
        could.inspect_err(|no| tracing::warn!("performance {name:?} not opened, and nothing was ended for it: {}", no.why))
    }

    /// `Err` says what `policy` needs of Call before it may play, where it is one that nobody on a call
    /// may hear unasked ([`OffCall`]). Every start of a run and every swap to another policy asks this.
    pub(crate) fn call_lets(&self, policy: &Policy) -> Result<(), String> {
        let Some(Err(why)) = OffCall::of(policy).map(|sound| sound.may_start(self.hub().call_private())) else { return Ok(()) };
        tracing::warn!("policy {} refused: {why}", policy.name());
        Err(why.trim_end_matches('.').to_owned())
    }

    /// Put a kept performance's sound on the synth, with its pitch knobs `tuning`, and start what
    /// plays it: until it is stopped for the person at the window, for `duration` for an agent.
    /// Refused with nothing changed when it cannot play here. It waits for the pots, a tick or two.
    pub fn open_performance(&self, name: &str, tuning: Tuning, duration: Duration) -> Result<Opened, String> {
        let opened = self.look_at_performance(name).and_then(|look| self.open_looked(name.trim(), &look, tuning, duration));
        match &opened {
            Ok(o) => tracing::info!(job = o.job_id, "performance {name} opened, {tuning:?}, with {} things to see to", o.missing.len()),
            Err(e) => tracing::warn!("performance {name:?} not opened: {e}"),
        }
        opened
    }

    fn open_looked(&self, name: &str, look: &Look, tuning: Tuning, duration: Duration) -> Result<Opened, String> {
        if let Some(no) = look.stops() {
            return Err(no.why);
        }
        let (mut warnings, before) = (Vec::new(), self.engine().patch_under_run());
        let mut lay = || warnings = self.lay_performance(name, look, tuning);
        let job_id = match look.performance.plays()? {
            Some(policy) => {
                let sentence = look.performance.sentence(look.moved_by(tuning));
                // One kept with no calibration to go by is put in tune by today's, as one started by itself
                // is. While there is none, what a fit moves FINE by still reaches it.
                let its_own = sentence.keys.is_some() || (!sentence.is_plain() && self.keys_now().0.is_none());
                Some(self.start_policy_on(policy, its_own.then_some(sentence), duration, lay)?)
            }
            None => {
                lay();
                None
            }
        };
        // Kept once more, it still names its recording. A sentence brings its own sound, so the recording is
        // the sentence's. The file does not say whether that of a movement is the movement's or the sound's,
        // so it goes with the sound, and is named no more once that is gone.
        if let Some(take) = &look.performance.take {
            if look.performance.policy.as_ref().is_some_and(|p| p.phrase.is_some()) {
                self.policies().played.came_from(take.clone());
            } else {
                self.sound_came_from(take, &before);
            }
        }
        // Which tuning has been answered: nothing asks for it again.
        let mut missing = look.missing.clone();
        missing.retain(|m| tuning == Tuning::AsSaved || m.about != About::Tuning);
        for m in missing.iter_mut().filter(|m| m.about == About::Tuning && look.apart_cents().is_some()) {
            m.to_do = "It was opened as saved, with the knobs you kept.".into();
        }
        Ok(Opened { job_id, tuning, missing, warnings })
    }

    /// The sound on the synth, as one undo step, and its warnings. A sound that stands there already
    /// gets its step too: without one, Undo would take back what came before the opening, such as the
    /// sound read at connect. Under a measured pot table the pots follow at the 10 bits they were kept at.
    fn lay_performance(&self, name: &str, look: &Look, tuning: Tuning) -> Vec<String> {
        let p = &look.performance;
        let (patch, ten) = p.laid(look.moved_by(tuning));
        let (outcome, resend) = self.write_pitch(&every_pitch_field(), |s| {
            s.note_swoop = p.note_swoop.and_then(NoteSwoop::sanitised);
            let (label, stands) = (self.undo_label(&format!("Performance: {name}")), s.own_patch());
            if stands == patch {
                s.push_undo(label.clone(), stands);
            }
            let outcome = s.load_patch(label, patch);
            s.assistant_banner.patch_name = name.to_owned();
            s.assistant_banner.rationale = p.says.clone();
            s.assistant_banner.safety_warnings = outcome.warnings.clone();
            outcome
        });
        let mut warnings: Vec<String> = outcome.warnings.into_iter().chain(resend).collect();
        let (engine, mut pots) = (self.engine(), pots_at_ten_bits(&ten));
        if engine.pot_law().table() && engine.has_edit_buffer() {
            let held = engine.read(|s| self.pots_in_hand(s));
            pots.retain(|&(p, _)| {
                if held[p] {
                    let panel = PANELS[p];
                    tracing::warn!("performance {name}: {panel}'s tuning pots stay, since one of them is in the person's hand");
                    warnings.push(format!("{panel}'s tuning pots stay where they are, since the person at the workstation holds one of them"));
                }
                !held[p]
            });
        }
        if engine.pot_law().table() && engine.has_edit_buffer() && !pots.is_empty() {
            // Asked again with the write, since a hand can come down in between.
            let asked = engine.try_write_pots(&pots, |s| {
                let held = self.pots_in_hand(s);
                if pots.iter().any(|&(p, _)| held[p]) { Err("the person at the workstation took hold of one of them".into()) } else { Ok(()) }
            });
            let left = asked.and_then(|((), sent)| sent.recv_timeout(POT_DUMP_WAIT).map_err(|e| e.to_string())?.map(drop));
            if let Err(e) = left {
                tracing::warn!("performance {name}: its pots stand at their 7-bit step: {e}");
                warnings.push(format!("The tuning pots stand within one step of where they were: {e}"));
            }
        }
        warnings
    }

    /// The panels with a TEMPERAMENT pot in the person's hand, which an agent leaves as they are. A dump
    /// carries a panel's 12 pots together, so it leaves out all of them. The window's own Open sets every
    /// pot, as it sets every other control.
    fn pots_in_hand(&self, s: &SynthEngineState) -> [bool; 3] {
        let held = if self.principal().is_window() { Vec::new() } else { s.hands.on(Instant::now()) };
        std::array::from_fn(|p| held.iter().any(|h| h.target == CcTarget::Panel(p as u8) && panel::TEMPERAMENT.contains(&h.cc)))
    }

    /// Write a kept performance as a MIDI file and a text file beside it ([`Store::export`]).
    pub fn export_performance(&self, name: &str) -> Result<Exported, String> {
        let written = self.write_export(name.trim());
        match &written {
            Ok(e) => tracing::info!("performance {name} exported: {}", e.settings.display()),
            Err(e) => tracing::warn!("performance {name:?} not exported: {e}"),
        }
        written
    }

    fn write_export(&self, name: &str) -> Result<Exported, String> {
        let store = self.performances_folder()?;
        let p = store.load(name)?;
        let (policy, key) = (p.plays()?, p.try_key().clamp(NOTE_MIN, NOTE_MAX));
        let patch = p.laid(&[None, None, None]).0;
        // The key is held until the sound and the movement beside it are both over, each at its own speed,
        // and the file goes on until a sound that is held has died away. One that goes round is played once.
        // With no sentence the sound goes on for as long as the key is down, which is HOLD at the least.
        let ticks_of = |s: f64| (s * TICK_HZ).ceil() as u64;
        let says = policy.as_ref().and_then(|p| Some((p.performed_phrase()?, p.spec().phrase.as_ref()?.set.speed.unwrap_or(1.0))));
        let moves = policy.as_ref().and_then(|p| Some((p.performed_expression()?, p.spec().gesture.as_ref()?.speed.unwrap_or(1.0))));
        let sounds = says.map_or(HOLD, |(f, speed)| ticks_of(f.seconds() / speed));
        let hold = sounds.max(moves.map_or(0, |(e, speed)| ticks_of(e.seconds() / speed)));
        let dies_away = says.and_then(|(f, speed)| Some((f.frames() - f.file().keyed.hold?.release_from) as f64 * FRAME_S / speed));
        let ticks = LEAD + hold + dies_away.map_or(TAIL, |s| ticks_of(s).max(TAIL));
        let (start, sent) = rehearse(&patch, policy.as_ref(), p.made_on.sentence, key, LEAD..LEAD + hold, ticks);
        let follows_a_voice = policy.as_ref().is_some_and(|p| p.needs_voice() && !p.keys_suffice());
        let midi = (!follows_a_voice).then(|| midi_file(name, &start, &sent, policy.is_none()));
        let (settings, midi) = store.export(name, midi.as_deref(), |shown| settings_text(name, &p, &start, shown, key))?;
        Ok(Exported {
            settings,
            no_midi: midi.is_none().then(|| "it follows a voice, and nobody sings in a file".into()),
            midi,
            seconds: ticks as f64 / TICK_HZ,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PerformanceAction {
    List,
    Save,
    Open,
    Export,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PerformancesParams {
    /// list, save (what plays now or played last), open or export (a MIDI file and a text file of settings).
    pub action: PerformanceAction,
    /// The performance's name: 1 to 40 letters, digits, spaces, hyphens or underscores. Not for list.
    #[serde(default)]
    pub name: Option<String>,
    /// For save: true keeps the sound without the policy that plays it.
    #[serde(default)]
    pub sound_only: Option<bool>,
    /// For open, when the tuning was measured again since: as_saved (default) or fitted, which moves FINE and the
    /// TEMPERAMENT pots so the keys sound the pitch they had.
    #[serde(default)]
    pub tuning: Option<Tuning>,
    /// For open: true says what is missing here and how far the tuning is off, and changes nothing.
    #[serde(default)]
    pub dry_run: Option<bool>,
    /// For open: how long its policy runs, 1 to 600 s. Default 120.
    #[serde(default)]
    pub duration_s: Option<f64>,
}

#[tool_router(router = performance_router, vis = "pub(crate)")]
impl Ps3300McpServer {
    #[tool(
        description = "Performances kept in one file each: the whole patch with its cords, the policy that plays the keys with \
            its sentence or character, and the tuning it was made under. save keeps what plays now or played last, and a name in use gets \
            a number. open puts it back after a restart and starts its policy as a job: it says what is missing here (cords \
            to plug, another synth, another tuning) and is refused only when it cannot play: a sentence needs Call muted and \
            a synth input heard. export writes a MIDI file of one \
            held key and a text file of settings, and no sound. Only open needs control of the synth.",
        annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = false)
    )]
    async fn performances(&self, params: Parameters<PerformancesParams>) -> Result<CallToolResult, ErrorData> {
        self.mark("performances");
        let p = params.0;
        let name = match (p.action, p.name) {
            (PerformanceAction::List, _) => String::new(),
            (_, Some(name)) => name,
            (_, None) => return fail("give name. Nothing was changed"),
        };
        let server = self.clone();
        match p.action {
            PerformanceAction::List => {
                let listed = crate::jobs::blocking(move || server.performances_folder().map(|s| (s.dir().display().to_string(), s.listed()))).await;
                match listed.map_err(|e| e.to_string()).and_then(|l| l) {
                    Ok((folder, listed)) => ok(json!({ "folder": folder, "performances": listed.into_iter().map(|l| match l.kept {
                        Ok((at, says)) => json!({ "name": l.name, "says": says, "kept_at": day_and_time(at) }),
                        Err(why) => json!({ "name": l.name, "cannot_open": why }),
                    }).collect::<Vec<_>>() })),
                    Err(e) => fail(e),
                }
            }
            PerformanceAction::Save => {
                let sound_only = p.sound_only.unwrap_or(false);
                let saved = crate::jobs::blocking(move || server.keep_performance(&name, Assigned::default(), sound_only)).await;
                match saved.map_err(|e| e.to_string()).and_then(|s| s) {
                    Ok(got) => ok(json!({ "saved": got, "file": format!("{got}{EXTENSION}"), "plays": self.played_last().filter(|_| !sound_only).map(|p| p.says) })),
                    Err(e) => fail(format!("{e}. Nothing was saved")),
                }
            }
            PerformanceAction::Export => {
                let written = crate::jobs::blocking(move || server.export_performance(&name)).await;
                match written.map_err(|e| e.to_string()).and_then(|w| w) {
                    Ok(w) => ok(json!(w)),
                    Err(e) => fail(e),
                }
            }
            PerformanceAction::Open => {
                let seconds = p.duration_s.unwrap_or(DEFAULT_POLICY_S);
                if !(seconds.is_finite() && (1.0..=MAX_POLICY_S).contains(&seconds)) {
                    return fail(format!("duration_s {seconds} is outside 1 to {MAX_POLICY_S}. Nothing was opened"));
                }
                let look = match self.look_at_performance(&name) {
                    Ok(look) => look,
                    Err(e) => {
                        tracing::warn!("performance {name:?} not opened: {e}");
                        return fail(format!("{e}. Nothing was opened"));
                    }
                };
                if p.dry_run.unwrap_or(false) {
                    let mut v = look.json();
                    (v["dry_run"], v["refused"]) = (json!(true), json!(self.could_open_performance(&name).err().map(|no| no.why)));
                    return ok(v);
                }
                // A sound alone is an edit, as a preset is. One that is played is admitted for its
                // length where its run starts, and is refused there while a drone holds its notes.
                let _edit = if look.performance.policy.is_none() {
                    let admitted = match self.admit(Use::Edit) {
                        Ok(admitted) => admitted,
                        Err(e) => return fail(e),
                    };
                    if let Err(e) = self.yield_drone("performances", &every_pitch_field()).await {
                        return fail(e);
                    }
                    Some(admitted)
                } else {
                    None
                };
                let tuning = p.tuning.unwrap_or_default();
                let opened = crate::jobs::blocking(move || server.open_performance(&name, tuning, Duration::from_secs_f64(seconds))).await;
                match opened.map_err(|e| e.to_string()).and_then(|o| o) {
                    Ok(o) => {
                        let mut v = look.json();
                        (v["job_id"], v["tuned"], v["missing"], v["safety_warnings"]) = (json!(o.job_id), json!(o.tuning), json!(o.missing), json!(o.warnings));
                        ok(v)
                    }
                    Err(e) => fail(e),
                }
            }
        }
    }
}

#[cfg(test)]
mod restart_tests;

#[cfg(test)]
mod tests {
    use ps3300_core::cc::panel;
    use ps3300_core::hardware::{CcTarget, HardwarePatch};
    use ps3300_core::policy::{PolicyInputs, Runner};
    use ps3300_core::run_mixer::KnobTurn;

    use super::*;

    fn saying(name: &str) -> Policy {
        Policy::from_json(&json!({ "name": "said", "phrase": { "name": name } })).unwrap()
    }

    /// Between a swap and the next tick, a knob turned on the sentence before is not the new one's:
    /// a keep then would lay it over another table.
    #[test]
    fn a_swapped_sentence_has_no_knob_turned_on_the_one_before() {
        let cat = saying("Black cat");
        let (mut runner, live) = (Runner::new(cat.clone()), HardwarePatch::default());
        let ticks = |runner: &mut Runner, from: u32| {
            for n in from..from + 20 {
                let time_s = f64::from(n) * 0.01;
                runner.tick(time_s, &PolicyInputs { keys: vec![60], time_s, ..Default::default() }, &live);
            }
        };
        ticks(&mut runner, 0);
        runner.knobs(vec![KnobTurn { target: CcTarget::Panel(0), cc: panel::RESO_1, value: 100, count: 1 }]);
        ticks(&mut runner, 20);
        let played = Played::default();
        played.begins(cat, None).turned(&runner.live_phrase().unwrap());
        assert!(played.turned_phrase().is_some(), "the turn was not taken in");

        played.swapped(saying("Fresh bread"));
        assert_eq!(played.turned_phrase().map(|(name, t)| (name, t.len())), None);
    }
}
