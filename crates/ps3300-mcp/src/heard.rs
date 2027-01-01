//! Check the sound: one short note on each panel, listened for on the synth's input, and what came
//! back in words a person can act on. The window's button and the measure tool's `check` both call
//! [`Check::prepare`] and [`Check::run`], and both show [`Heard::says`] and [`Heard::advice`].
//!
//! It moves no knob, writes no undo step, opens no input and leaves Call, the mixer and the speaker
//! saver as they are. It never reads an input that is a microphone's.
//!
//! What ends a check, each asked for every 50 ms while it runs ([`Running::may_go_on`]). The note
//! under way is let go at once, no later one is played, and the recorder and the level guard go:
//! - Stop, a use of the window, or its PANIC: the window tells [`Stopper::stop`] what it was. For an
//!   assistant's check the window ends its control, which is seen here too.
//! - a PANIC from anywhere else, or `cancel_job` for a check run as a job.
//! - a key pressed or a knob turned on the synth. No PANIC is sent, so the person's own key sounds on.
//! - other notes held for a fixed time, `audition_chord` by the assistant whose check it is included.
//! - a MIDI file, a movement or a mode that starts.
//! - another assistant that takes the synth from the one whose check this is.
//! - the synth lost, or its connection changed.
//! - Call opened, since people on it would hear the notes.
//! - the input lost or changed for another.
//! - the level guard, which sends PANIC when the input stands at full scale.
//! - the app's exit or a dropped future: the note, the recorder and the guard each go with a drop.

use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use ps3300_audio::analysis::{CLIP_DBFS, PREFLIGHT_MIN_SNR_DB};
use ps3300_audio::looper::LoopState;
use ps3300_audio::{HubInput, Role};
use ps3300_core::cc::{PANEL_NAMES, mixer, panel};
use ps3300_core::codec::cc_to_unit;
use ps3300_core::curves;
use ps3300_core::hardware::{CcTarget, HardwarePatch};
use ps3300_midi::operation::Operation;
use ps3300_midi::{ConnectionStatus, Engine, EngineStatus, Refusal};
use serde::Serialize;

use crate::clock::unix_ms;
use crate::measure::{self, HeldNote, LevelCheck, LevelStep, NoteLevel};
use crate::poison::lock;
use crate::server::{MidiMode, Ps3300McpServer, Use};
use crate::settings_tools::home_of;

/// The name the check goes by in the log and in what the level guard says.
pub const NAME: &str = "Check the sound";
/// C4, in the middle of the synth's keys.
const KEY: u8 = 60;
const HOLD_MS: u64 = 1500;
/// All the sound a check plays with its gaps at their shortest, which is what an assistant is charged.
pub(crate) const SOUND: Duration = Duration::from_secs(6);
/// The sound and the input have to stand still for this long before the first note: a change of
/// sound can click on the input.
const STILL: Duration = Duration::from_secs(1);
/// How long a check waits for the input to go quiet before it gives up.
const QUIET_WAIT: Duration = Duration::from_secs(3);
/// Louder than this before the first note, something else sounds, peak dBFS.
const QUIET_DBFS: f32 = -50.0;
/// Under this over the silence before a note, nothing of it came back, dB.
const HEARD_DB: f32 = 10.0;
/// Under this, it is hard to hear.
const WELL_DB: f32 = 20.0;
/// A note that still rises by more than this in its last 0.2 s had not reached its level.
const RISING_DB: f32 = 3.0;
/// A channel volume further down than this can be the reason a panel is faint, dB.
const LOW_VOLUME_DB: f64 = -30.0;
const TOO_LOUD: &str = "The sound was too loud, so the app stopped it.";

/// Why a check does not start. Nothing was played.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CannotRun {
    pub why: String,
    /// Call has to be muted first, so the page can offer that.
    pub mute_call: bool,
    /// What the app or the device said, for the log.
    raw: String,
}

impl CannotRun {
    pub fn because(why: impl Into<String>) -> Self {
        Self { why: why.into(), ..Default::default() }
    }

    fn raw(self, raw: impl Into<String>) -> Self {
        Self { raw: raw.into(), ..self }
    }

    fn log(self) -> Self {
        if self.raw.is_empty() {
            tracing::warn!("check the sound refused: {}", self.why);
        } else {
            tracing::warn!("check the sound refused: {} ({})", self.why, self.raw);
        }
        self
    }
}

fn cannot(why: impl Into<String>) -> CannotRun {
    CannotRun::because(why)
}

/// How the note of one panel came back.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Came {
    Heard,
    Faint,
    Nothing,
    TooLoud,
    /// The note before still sounded, so it cannot be told apart.
    StillRinging,
    /// Heard, and still rising as the note ended.
    StillGrowing,
}

impl Came {
    /// `floor` is the input before the first note.
    fn of(l: &NoteLevel, floor: f32) -> Self {
        let rise = l.level_dbfs - l.before_dbfs;
        let [earlier, last] = l.grew_db;
        if l.peak_dbfs >= CLIP_DBFS {
            Came::TooLoud
        } else if l.before_dbfs > floor + measure::BACK_WITHIN_DB && rise < WELL_DB {
            Came::StillRinging
        } else if rise < HEARD_DB {
            Came::Nothing
        } else if last > RISING_DB && earlier > 0.0 {
            Came::StillGrowing
        } else if rise < WELL_DB {
            Came::Faint
        } else {
            Came::Heard
        }
    }

    pub fn is_heard(self) -> bool {
        matches!(self, Came::Heard | Came::Faint | Came::TooLoud | Came::StillGrowing)
    }
}

/// One panel as the mixer has it and as it came back.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PanelHeard {
    /// 0 LEFT, 1 CENTER, 2 RIGHT; `None` for one note on all of them.
    pub panel: Option<u8>,
    pub switched_on: bool,
    /// Its channel volume, 0 to 100.
    pub volume_percent: u8,
    /// How long its ATTACK takes to rise, seconds.
    pub rise_s: f64,
    /// What the speaker saver holds the volume to, when it stands there.
    pub held_to_percent: Option<u8>,
    pub before_dbfs: f32,
    pub level_dbfs: f32,
    pub peak_dbfs: f32,
    pub came: Came,
}

impl PanelHeard {
    fn name(&self) -> &'static str {
        self.panel.map_or("The synth", |p| PANEL_NAMES[usize::from(p.min(2))])
    }

    /// The mixer lets it through.
    fn open(&self) -> bool {
        self.switched_on && self.volume_percent > 0
    }

    fn slow(&self) -> bool {
        self.rise_s * 1000.0 > HOLD_MS as f64
    }
}

/// What a check found.
#[derive(Debug, Clone, Serialize)]
pub struct Heard {
    pub at_unix_ms: u64,
    /// "you", or the assistant's name.
    pub by: String,
    pub device: String,
    /// The device's channel, 1-based.
    pub channel: u16,
    pub sample_rate: u32,
    /// The input's silence before the first note.
    pub before_dbfs: f32,
    /// The synth and the app may be set to different MIDI modes.
    pub modes_may_differ: bool,
    /// Every panel sounds on every note in the synth's MIDI mode, so one was played.
    pub all_at_once: bool,
    pub panels: Vec<PanelHeard>,
    /// Every sample was exactly zero.
    pub exact_silence: bool,
    /// Why it ended before all panels were checked.
    pub ended: Option<String>,
    #[serde(skip)]
    input: std::sync::Weak<HubInput>,
}

/// `at_unix_ms` as the clock on the wall shows it.
pub fn wall_clock(at_unix_ms: u64) -> String {
    let at = i64::try_from(at_unix_ms).ok().and_then(|ms| jiff::Timestamp::from_millisecond(ms).ok()).unwrap_or_default();
    at.to_zoned_datetime(jiff::tz::TimeZone::system()).strftime("%H:%M").to_string()
}

/// "LEFT", "LEFT and RIGHT", "LEFT, CENTER and RIGHT".
pub fn listed(names: &[&str]) -> String {
    match names {
        [] => String::new(),
        [one] => (*one).into(),
        [most @ .., last] => format!("{} and {last}", most.join(", ")),
    }
}

impl Heard {
    /// The input this check listened on is `now`.
    pub fn listened_on(&self, now: &Arc<HubInput>) -> bool {
        self.input.upgrade().is_some_and(|i| Arc::ptr_eq(&i, now))
    }

    fn input_named(&self) -> String {
        format!("input {} on {}", self.channel, self.device)
    }

    /// When it was, and a line for each panel.
    pub fn says(&self) -> Vec<String> {
        let who = if self.by == "you" { "Checked".into() } else { format!("An assistant ({}) checked", self.by) };
        let mut lines = vec![format!("{who} at {}.", wall_clock(self.at_unix_ms))];
        for (i, p) in self.panels.iter().enumerate() {
            let name = p.name();
            lines.push(if p.panel.is_some() && !p.switched_on {
                format!("{name}: switched off.")
            } else {
                match p.came {
                    Came::Heard => format!("{name}: heard."),
                    Came::Faint => format!("{name}: heard, but very quiet."),
                    Came::Nothing => format!("{name}: not heard."),
                    Came::TooLoud => format!("{name}: too loud for the input. Turn down the gain knob for {}.", self.input_named()),
                    Came::StillGrowing => format!("{name}: heard. It was still getting louder when the note ended, so this sound starts slowly."),
                    Came::StillRinging => {
                        let before = i.checked_sub(1).map_or("another sound", |b| self.panels[b].name());
                        format!("{name}: cannot tell. {before} was still sounding when it was played.")
                    }
                }
            });
        }
        if let Some(why) = &self.ended {
            let missed: Vec<&str> = if self.all_at_once { vec!["The synth"] } else { PANEL_NAMES[self.panels.len().min(3)..].to_vec() };
            lines.push(match missed.len() {
                0 => format!("Stopped. {why}"),
                1 => format!("Stopped. {} was not checked. {why}", missed[0]),
                _ => format!("Stopped. {} were not checked. {why}", listed(&missed)),
            });
        }
        lines
    }

    /// Every panel the mixer lets through was heard well, and there is one.
    fn open_ones_heard(&self) -> bool {
        let mut open = self.panels.iter().filter(|p| p.open()).peekable();
        open.peek().is_some() && open.all(|p| matches!(p.came, Came::Heard | Came::StillGrowing))
    }

    /// It ran to its end and heard all it could. A panel that is off is the player's own choice.
    pub fn is_fine(&self) -> bool {
        self.ended.is_none() && self.open_ones_heard()
    }

    /// What to look at, the likeliest first.
    pub fn advice(&self) -> Vec<String> {
        let mut out = Vec::new();
        if self.ended.as_deref() == Some(TOO_LOUD) {
            out.push(format!("Turn down the gain knob for {}, then check again.", self.input_named()));
        }
        if self.modes_may_differ {
            out.push(
                "The synth and the app may be set to different MIDI modes, so a note can reach the wrong panel or none. Press Settings: line 2 \
                 of Set up says how to change it."
                    .into(),
            );
        }
        if self.ended.is_some() {
            return out;
        }
        if self.all_at_once {
            self.look_at_all(&mut out);
            return out;
        }
        let named = |of: &dyn Fn(&&PanelHeard) -> bool| self.panels.iter().filter(of).map(PanelHeard::name).collect::<Vec<_>>();
        if self.panels.iter().all(|p| !p.open()) {
            out.push(
                "All three panels are switched off or at zero in the SIGNAL MIXER, so no sound was to be expected. The cable was not tested.".into(),
            );
            return out;
        }
        if self.open_ones_heard() {
            out.push(IT_HEARS.into());
        }
        for (i, p) in self.panels.iter().enumerate().filter(|(_, p)| !p.switched_on) {
            out.push(format!(
                "{0} is switched off in the synth's SIGNAL MIXER, so it makes no sound. To hear it, turn on the SIGNAL SWITCH of channel {1}, \
                 on the synth or in this window.",
                p.name(),
                i + 1
            ));
        }
        for p in self.panels.iter().filter(|p| p.switched_on && p.volume_percent == 0) {
            out.push(format!("{} has its volume at zero in the SIGNAL MIXER. The app has not changed it.", p.name()));
        }
        let open = || self.panels.iter().filter(|p| p.open());
        let silent: Vec<&PanelHeard> = open().filter(|p| p.came == Came::Nothing).collect();
        for p in silent.iter().filter(|p| p.slow()) {
            out.push(starts_slowly(p));
        }
        if let Some(heard) = open().find(|p| p.came.is_heard()) {
            let why: Vec<&&PanelHeard> = silent.iter().filter(|p| !p.slow()).collect();
            if !why.is_empty() {
                let names: Vec<&str> = why.iter().map(|p| p.name()).collect();
                let levels: Vec<String> = why.iter().map(|p| format!("{} is on at {} percent", p.name(), p.volume_percent)).collect();
                let own = if names.len() == 1 { "its own sound" } else { "their own sounds" };
                let they = if names.len() == 1 { "It" } else { "Each" };
                out.push(format!(
                    "The cable and the input work, because {} was heard. {}, so the reason is in {own}. {they} can be silent on this note, too \
                     short, or start too slowly for a short note. To find out, press another PROG button on the synth and check again. That \
                     replaces the sound you have now, so save it first if you want to keep it.",
                    heard.name(),
                    levels.join(", and ")
                ));
            }
        } else if !silent.is_empty() {
            self.nothing_came(&mut out);
        }
        let faint: Vec<&PanelHeard> = open().filter(|p| p.came == Came::Faint).collect();
        if !faint.is_empty() {
            self.too_faint(&faint, &mut out);
        }
        let ringing = named(&|p| p.open() && p.came == Came::StillRinging);
        if !ringing.is_empty() {
            out.push(format!(
                "{} could not be told apart from the sound before. Switch off the panel that rings on in the SIGNAL MIXER, and check again.",
                listed(&ringing)
            ));
        }
        out
    }

    /// One note was played, on every panel at once.
    fn look_at_all(&self, out: &mut Vec<String>) {
        let Some(p) = self.panels.first() else { return };
        match p.came {
            _ if !p.open() => out.push(
                "All three panels are switched off or at zero in the SIGNAL MIXER, so no sound was to be expected. The cable was not tested.".into(),
            ),
            Came::Nothing => self.nothing_came(out),
            _ => {
                out.push("The app hears the PS-3300, but cannot tell which panel. In this MIDI mode all three play together.".into());
                if p.came == Came::Faint {
                    self.too_faint(&[p], out);
                }
            }
        }
        out.push("To check each panel by itself, press Settings: line 2 of Set up says how to change the MIDI mode.".into());
    }

    /// No open panel was heard.
    fn nothing_came(&self, out: &mut Vec<String>) {
        if self.exact_silence {
            out.push(format!(
                "{} sends the app complete silence, not even noise. Either macOS does not let the app listen, or that input is off. Open System \
                 Settings, Privacy & Security, Microphone, and see that the app is switched on there.",
                self.device
            ));
            return;
        }
        out.extend([
            "The app played the notes but heard none. It cannot tell these three apart, so look at them in turn.".into(),
            format!("1. The cable: it goes from the synth's main audio output to {}. The SIGNAL OUT jacks are not the main output.", self.input_named()),
            "2. TOTAL VOLUME on the synth: the app cannot see where it stands. Turn it up a little.".into(),
            "3. The input: the synth may be plugged into another one. Choose it in Settings and check again.".into(),
        ]);
    }

    fn too_faint(&self, faint: &[&PanelHeard], out: &mut Vec<String>) {
        out.push(format!(
            "Turn up the gain knob for {}, the box the synth's cable goes into, or TOTAL VOLUME on the synth.",
            self.input_named()
        ));
        for p in faint {
            if curves::CH_VOLUME.forward(f64::from(p.volume_percent) / 100.0).value < LOW_VOLUME_DB {
                out.push(format!("{} is at {} percent in the SIGNAL MIXER.", p.name(), p.volume_percent));
            }
            if let Some(cap) = p.held_to_percent {
                out.push(format!(
                    "The speaker saver holds {} at {cap} percent to protect speakers. That makes it quieter but never silent.",
                    p.name()
                ));
            }
        }
    }

    /// The panels by how they came back, in one or two short sentences for a page's own line.
    pub fn in_short(&self) -> String {
        let at = wall_clock(self.at_unix_ms);
        if self.all_at_once {
            return match self.panels.first() {
                Some(p) if p.came != Came::Nothing => format!("At {at} the synth came back {}.", short(p.came)),
                _ => format!("At {at} nothing came back."),
            };
        }
        let open: Vec<&PanelHeard> = self.panels.iter().filter(|p| p.open()).collect();
        let Some(first) = open.first() else { return format!("At {at} every panel was switched off or at zero.") };
        let named = |of: &dyn Fn(&&PanelHeard) -> bool| self.panels.iter().filter(of).map(PanelHeard::name).collect::<Vec<_>>();
        let mut silent = String::new();
        for (names, one, more) in [
            (named(&|p| !p.switched_on), "is switched off", "are switched off"),
            (named(&|p| p.switched_on && p.volume_percent == 0), "has its volume at zero", "have their volumes at zero"),
        ] {
            if !names.is_empty() {
                silent += &format!(" {} {}.", listed(&names), if names.len() == 1 { one } else { more });
            }
        }
        if open.iter().all(|p| p.came == Came::Nothing) {
            return format!("At {at} nothing came back.{silent}");
        }
        if open.len() == 3 && open.iter().all(|p| p.came == first.came) {
            return format!("At {at} all three came back {}.", short(first.came));
        }
        let mut said: Vec<(Came, Vec<&str>)> = Vec::new();
        for p in &open {
            match said.iter_mut().find(|(c, _)| *c == p.came) {
                Some((_, names)) => names.push(p.name()),
                None => said.push((p.came, vec![p.name()])),
            }
        }
        // What was heard first: "RIGHT not at all" needs a verb before it.
        said.sort_by_key(|(c, _)| !c.is_heard());
        let parts: Vec<String> = said.iter().enumerate().map(|(i, (c, n))| format!("{}{} {}", listed(n), if i == 0 { " came back" } else { "" }, short(*c))).collect();
        format!("At {at} {}.{silent}", parts.join(", "))
    }

    /// What came back in a few words, for a line with little room.
    pub fn in_brief(&self) -> String {
        let heard: Vec<&str> = self.panels.iter().filter(|p| p.open() && p.came.is_heard()).map(PanelHeard::name).collect();
        let what = match heard.len() {
            _ if self.all_at_once && !heard.is_empty() => "the synth".into(),
            0 => "nothing".into(),
            3 => "all three".into(),
            _ => listed(&heard),
        };
        format!("heard {what} at {}", wall_clock(self.at_unix_ms))
    }

    /// The numbers behind the words.
    pub fn details(&self) -> String {
        let levels: Vec<String> = self.panels.iter().map(|p| format!("{} {:.0} dBFS", p.name(), p.level_dbfs)).collect();
        let mut said = format!("Last check: {}. Silence {:.0} dBFS.", levels.join(", "), self.before_dbfs);
        let low: Vec<String> = self
            .panels
            .iter()
            .filter(|p| p.open() && p.came.is_heard() && p.level_dbfs - p.before_dbfs < PREFLIGHT_MIN_SNR_DB)
            .map(|p| format!("{} has {:.0}", p.name(), p.level_dbfs - p.before_dbfs))
            .collect();
        if !low.is_empty() {
            said += &format!(" Measurements need {PREFLIGHT_MIN_SNR_DB:.0} dB over the silence. {}.", low.join(", "));
        }
        said
    }
}

const IT_HEARS: &str = "The app hears the PS-3300. If you do not hear it yourself, check your headphones or speakers: the app does not carry the \
                        sound to you.";

fn short(came: Came) -> &'static str {
    match came {
        Came::Heard => "at a good level",
        Came::StillGrowing => "slowly",
        Came::Faint => "very quiet",
        Came::TooLoud => "too loud",
        Came::Nothing => "not at all",
        Came::StillRinging => "too close to the note before to tell",
    }
}

fn starts_slowly(p: &PanelHeard) -> String {
    format!(
        "{} starts slowly: it takes about {:.0} seconds to rise, and the test note lasts one and a half.",
        p.name(),
        p.rise_s.max(2.0)
    )
}

/// How far a running check is, for the page.
#[derive(Debug, Clone, Default)]
struct Progress {
    playing: Option<Option<u8>>,
    before_dbfs: f32,
    read: Vec<(Option<u8>, NoteLevel)>,
}

/// Ends a check from outside it, with the reason a person reads.
#[derive(Clone)]
pub struct Stopper {
    why: Arc<OnceLock<String>>,
    note: HeldNote,
    progress: Arc<Mutex<Progress>>,
}

impl Stopper {
    /// End it: the note is let go now, and the check returns within 50 ms.
    pub fn stop(&self, why: &str) {
        let _ = self.why.set(why.to_owned());
        self.note.let_go();
    }

    /// The panel that sounds now, or that sounded last, as a page names it.
    pub fn playing(&self) -> Option<&'static str> {
        lock(&self.progress, "sound check").playing.map(|p| p.map_or("all three panels", |p| PANEL_NAMES[usize::from(p.min(2))]))
    }
}

/// The input to listen on, or why there is none that can be.
fn synth_input(server: &Ps3300McpServer) -> Result<Arc<HubInput>, CannotRun> {
    let hub = server.hub();
    let open = hub.input(Role::Synth);
    if let Some(why) = changing_over(server.engine()) {
        return Err(cannot(why));
    }
    if let Some(home) = home_of(server.engine())
        && let (Some((device, _)), Some(raw)) = (home.synth_changes_to(), home.waiting_for(Role::Synth))
    {
        return Err(cannot(not_delivering(&device)).raw(raw));
    }
    let Some(input) = open else {
        return Err(cannot("The app has no input to listen on. Press Settings and choose the input the synth is plugged into."));
    };
    if hub.synth_input_note().is_some() || input.was_microphone() {
        return Err(cannot(
            "The input chosen for the synth looks like a microphone, so the app will not record it. Choose the input the synth is plugged into \
             in Settings.",
        )
        .raw(hub.synth_input_note().unwrap_or_default()));
    }
    if let Some(raw) = input.not_live_reason() {
        return Err(cannot(not_delivering(&input.device)).raw(raw));
    }
    Ok(input)
}

fn not_delivering(device: &str) -> String {
    format!("{device} is chosen, but no sound comes from it. See that it is plugged in and switched on. The app opens it again by itself.")
}

/// What a page says while the input the person chose is still to take the place of the one before. An
/// input that is waited for, because its device is gone, is not on its way.
pub fn changing_over(engine: &Arc<Engine>) -> Option<String> {
    let home = home_of(engine)?;
    let (device, channel) = home.synth_changes_to().filter(|_| home.waiting_for(Role::Synth).is_none())?;
    Some(changes_to(&device, channel))
}

/// The same for a choice that is not saved yet.
pub fn changes_to(device: &str, channel: u16) -> String {
    format!("The app is changing over to {device}, input {channel}. Wait until its meter moves.")
}

/// Why nobody may play a test note now, in words for the person.
fn something_else(server: &Ps3300McpServer, status: &EngineStatus) -> Option<String> {
    let engine = server.engine();
    let playing = |what: &str| Some(format!("{what} is playing. Stop it first, then check again."));
    if !status.keyboard_notes_seen.held.is_empty() || status.audition.as_ref().is_some_and(|a| a.until_ms > unix_ms()) {
        return Some("A key is held down. Let go of it and press Check the sound again.".into());
    }
    if let Some(p) = engine.policy_status() {
        return playing(match (p.phrase.is_some(), p.from_window) {
            (true, _) => "A saved sentence",
            (_, true) => "A mode on Stage",
            _ => "An assistant's sound",
        });
    }
    if status.trajectory.is_some() {
        return playing("A movement");
    }
    if status.midi_playback.is_some() {
        return playing("A MIDI file");
    }
    let busy = |what: &str| Some(format!("The app is busy with {what}. Wait for it to end, or stop it, then check again."));
    if let Some(tool) = server.other_job() {
        return busy(&format!("a job ({})", tool.replace('_', " ")));
    }
    if server.records_now() {
        return busy("a recording");
    }
    if server.hub().looper().is_some_and(|l| matches!(l.status().state, LoopState::Recording | LoopState::Overdubbing)) {
        return busy("recording a loop");
    }
    if engine.policy_return().0 || server.run_still_lives().is_some() {
        return busy("ending what played before");
    }
    None
}

/// A check that may start.
pub struct Check {
    server: Ps3300McpServer,
    stopper: Stopper,
}

impl Check {
    /// A check that can run now, for the session `server` stands for. It takes no control, plays
    /// nothing and charges nothing. The first thing that stands in the way is said, and logged.
    pub fn prepare(server: &Ps3300McpServer) -> Result<Self, CannotRun> {
        Self::may_run(server).map_err(CannotRun::log)?;
        let stopper = Stopper { why: Arc::default(), note: HeldNote::new(server.engine()), progress: Arc::default() };
        Ok(Self { server: server.clone(), stopper })
    }

    /// Whether [`Self::prepare`] would give one, with nothing written to the log.
    pub fn may_run(server: &Ps3300McpServer) -> Result<(), CannotRun> {
        let engine = server.engine();
        let status = engine.status();
        if !status.on_hardware() {
            return Err(cannot(
                "The app has not found the PS-3300, so it cannot play a note. See that the synth is on and that both ends of the USB cable are \
                 in. Then press Settings and Detect again.",
            )
            );
        }
        if !status.mode_detected || !engine.has_edit_buffer() {
            let why = match status.mode_probe_error {
                Some(_) => "The synth did not answer when the app read it. Press Settings: line 2 of Set up says what to look at.",
                None => "The app has not read the synth yet. Wait a moment and press Check the sound again.",
            };
            return Err(cannot(why).raw(status.mode_probe_error.unwrap_or_default()));
        }
        synth_input(server)?;
        let hub = server.hub();
        if hub.call_output().is_some() && !hub.call_private() {
            let why = "People on a call would hear the test notes. Press Mute Call first, then check again.";
            return Err(CannotRun { mute_call: true, ..cannot(why) });
        }
        if let Some(why) = something_else(server, &status) {
            return Err(cannot(why));
        }
        Ok(())
    }

    /// What ends it from outside.
    pub fn stopper(&self) -> Stopper {
        self.stopper.clone()
    }

    /// Play the notes and read what comes back. A check that was ended says so and what it had
    /// found by then. A finished one is kept for the pages ([`Ps3300McpServer::last_heard`]).
    pub async fn run(self) -> Result<Heard, CannotRun> {
        self.listens().await.map_err(CannotRun::log)
    }

    async fn listens(&self) -> Result<Heard, CannotRun> {
        let server = &self.server;
        let engine = server.engine().clone();
        let _slot = engine.try_lock_slot_write().ok_or_else(|| {
            cannot("The app is busy with writing a sound to the synth. Wait for it to end, or stop it, then check again.")
        })?;
        let mut admitted = server.admit(Use::Record(SOUND)).map_err(cannot)?;
        let charge = server.charge_of(&mut admitted);
        let input = synth_input(server)?;
        let status = engine.status();
        let run = Running {
            server,
            input: input.clone(),
            patch: engine.live_patch(),
            strikes: status.keyboard_notes_seen.note_ons,
            route: engine.route_generation(),
            panics: engine.panic_count(),
            stop: self.stopper.why.clone(),
            note: self.stopper.note.clone(),
        };
        let op = Operation::current().unwrap_or_else(|| Operation::new(run.panics));
        op.bind_route(run.route);
        let since = unix_ms();
        let one_by_one = MidiMode::of(&status).per_panel;
        let quiet = run.settle().await?;
        let took = match quiet {
            Ok(()) => {
                charge.started();
                let take = Operation::scope(Some(op), self.listen(&run, one_by_one));
                // By hand and not through `?`: what was read before the end is kept.
                let (out, _) = server.guarded_take_on(NAME, None, input.channel, take).await;
                out
            }
            Err(why) => Err(why),
        };
        let ended = match took {
            Ok(()) => None,
            Err(raw) => Some(match server.guard_stop(NAME, since).await {
                Some(t) if t.blind.is_some() => format!("The input {} stopped.", input.device),
                Some(_) => TOO_LOUD.to_owned(),
                None => self.stopper.why.get().cloned().unwrap_or(raw),
            }),
        };
        let heard = self.heard(&run, &status, ended);
        match &heard.ended {
            Some(why) => tracing::warn!("check the sound ended: {why}, {} of {} panels played", heard.panels.len(), if heard.all_at_once { 1 } else { 3 }),
            None => {
                tracing::info!("check the sound on {} input {}: {}", heard.device, heard.channel, heard.details());
                server.keep_heard(&heard);
            }
        }
        Ok(heard)
    }

    async fn listen(&self, run: &Running<'_>, one_by_one: bool) -> Result<(), String> {
        let check = LevelCheck {
            key: KEY,
            hold_ms: HOLD_MS,
            panels: if one_by_one { (0..3).map(Some).collect() } else { vec![None] },
            channel: run.input.channel,
            panics: run.panics,
            note: self.stopper.note.clone(),
        };
        let progress = &self.stopper.progress;
        let on = |step: LevelStep| {
            let mut p = lock(progress, "sound check");
            match step {
                LevelStep::Silence(db) => p.before_dbfs = db,
                LevelStep::Playing(panel) => p.playing = Some(panel),
                LevelStep::Read(panel, level) => p.read.push((panel, level)),
            }
        };
        measure::levels_since(self.server.engine().clone(), self.server.hub().clone(), check, || run.may_go_on(), on).await
    }

    fn heard(&self, run: &Running, status: &EngineStatus, ended: Option<String>) -> Heard {
        let caps = self.server.engine().read(|s| s.limiter).ceilings(&run.patch);
        let read = lock(&self.stopper.progress, "sound check").clone();
        let set = |cc| run.patch.get(CcTarget::Mixer, cc);
        let percent = |v: u8| (cc_to_unit(v) * 100.0).round() as u8;
        let one = |p: usize| (cc_to_unit(set(mixer::CH_ON[p])) >= 0.5, set(mixer::CH_VOLUME[p]), rise_s(&run.patch, p as u8), caps[p]);
        let panels = read.read.iter().map(|(panel, l)| {
            let (switched_on, volume, rise_s, cap) = match panel {
                Some(p) => one(usize::from(*p)),
                // The first panel that is open stands for the one note on all of them.
                None => (0..3).map(one).find(|(on, v, ..)| *on && *v > 0).unwrap_or_else(|| one(0)),
            };
            PanelHeard {
                panel: *panel,
                switched_on,
                // A volume of 1 of 127 is not zero.
                volume_percent: percent(volume).max(u8::from(volume > 0)),
                rise_s,
                held_to_percent: cap.filter(|c| volume >= *c).map(percent),
                before_dbfs: l.before_dbfs,
                level_dbfs: l.level_dbfs,
                peak_dbfs: l.peak_dbfs,
                came: Came::of(l, read.before_dbfs),
            }
        });
        Heard {
            at_unix_ms: unix_ms(),
            by: self.server.who(),
            device: run.input.device.clone(),
            channel: run.input.channel + 1,
            sample_rate: run.input.sample_rate,
            before_dbfs: read.before_dbfs,
            modes_may_differ: matches!(status.connection, ConnectionStatus::SingleChannelWarning { .. }),
            all_at_once: !MidiMode::of(status).per_panel,
            panels: panels.collect(),
            exact_silence: !read.read.is_empty() && read.read.iter().all(|(_, l)| l.exact_silence),
            ended,
            input: Arc::downgrade(&run.input),
        }
    }
}

/// How long a panel's ATTACK takes to rise, seconds.
fn rise_s(patch: &HardwarePatch, p: u8) -> f64 {
    let knob = f64::from(cc_to_unit(patch.get(CcTarget::Panel(p), panel::EM_ATTACK)));
    curves::EM_ATTACK.forward(knob).value.max(0.0) / 1000.0
}

/// What a running check started from, and has to find unchanged.
struct Running<'a> {
    server: &'a Ps3300McpServer,
    input: Arc<HubInput>,
    patch: HardwarePatch,
    strikes: [u64; 16],
    route: u64,
    panics: u64,
    stop: Arc<OnceLock<String>>,
    note: HeldNote,
}

impl Running<'_> {
    /// `Err` says in words for the person why the check ends now.
    fn may_go_on(&self) -> Result<(), String> {
        let engine = self.server.engine();
        if let Some(why) = self.stop.get() {
            return Err(why.clone());
        }
        // The lease first: a use of the window ends it and then sends a PANIC.
        match self.server.principal().check() {
            Err(Refusal::TakenByWindow { what, .. }) => return Err(used_in_the_window(&what)),
            Err(Refusal::HeldBy { .. }) => return Err("Another assistant took the synth.".into()),
            Ok(()) => {}
        }
        let status = engine.status();
        if !status.on_hardware() || engine.route_generation() != self.route {
            return Err("The synth was disconnected.".into());
        }
        if engine.panic_count() != self.panics {
            return Err("PANIC was pressed.".into());
        }
        if Operation::check(engine).is_err() {
            return Err("It was cancelled.".into());
        }
        let hub = self.server.hub();
        if !hub.input(Role::Synth).is_some_and(|i| Arc::ptr_eq(&i, &self.input)) {
            return Err("The synth's input was changed.".into());
        }
        if !self.input.is_live() {
            return Err(format!("The input {} stopped.", self.input.device));
        }
        if hub.call_output().is_some() && !hub.call_private() {
            return Err("Call was opened, and people on it would hear the test notes.".into());
        }
        let keys = &status.keyboard_notes_seen;
        if !keys.held.is_empty() || keys.note_ons != self.strikes {
            return Err("A key was pressed.".into());
        }
        if self.note.others_sound(&status) {
            return Err("Other notes were played on the synth.".into());
        }
        if status.midi_playback.is_some() {
            return Err("A MIDI file started to play.".into());
        }
        if status.trajectory.is_some() {
            return Err("A movement started to play.".into());
        }
        if engine.policy_status().is_some() {
            return Err("A mode started to play.".into());
        }
        if engine.live_patch() != self.patch {
            return Err("A knob was turned, or the sound was changed.".into());
        }
        Ok(())
    }

    /// Wait until the sound has stood still and the input is quiet. The inner error is an end.
    async fn settle(&self) -> Result<Result<(), String>, CannotRun> {
        let began = Instant::now();
        loop {
            if let Err(why) = self.may_go_on() {
                return Ok(Err(why));
            }
            let quiet = self.input.level_reading(0.2).is_some_and(|db| db <= QUIET_DBFS);
            if quiet && began.elapsed() >= STILL {
                return Ok(Ok(()));
            }
            if began.elapsed() >= QUIET_WAIT {
                return Err(cannot(already_sounds(&self.input.device, self.input.channel + 1)));
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
}

/// What a check plays in the synth's MIDI mode as it is now: in one short sentence, and with where the
/// notes sound and about how long it takes.
pub fn plays(status: &EngineStatus) -> [&'static str; 2] {
    if MidiMode::of(status).per_panel {
        [
            "plays three short notes and listens for them. It changes nothing.",
            "Plays three short notes, one on each panel, and listens for them. It takes about ten seconds and changes nothing.",
        ]
    } else {
        [
            "plays one short note and listens for it. It changes nothing.",
            "Plays one short note, on all three panels together, and listens for it. It takes a few seconds and changes nothing.",
        ]
    }
}

/// The input did not go quiet. A sound that rings on and a hum that never ends read the same there, so
/// both are named.
pub fn already_sounds(device: &str, channel: u16) -> String {
    format!(
        "Something is already sounding on {device}, input {channel}, so the app could not tell a test note from it. If you hear the synth, wait \
         until it is quiet and check again. If you hear nothing from it, this is hum or hiss: turn down the gain knob for input {channel}, and \
         see that the synth's cable is pushed in at both ends."
    )
}

/// The end a control of the window makes, named as the window names it.
pub fn used_in_the_window(what: &str) -> String {
    format!("Something else was used in the window: {what}.")
}

#[cfg(test)]
mod tests;
