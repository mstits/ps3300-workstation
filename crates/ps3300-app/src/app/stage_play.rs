//! Stage as one instrument over the synth's own keyboard, for someone who stands at the keys a metre and
//! a half from the screen. One page for every mode, PATCH (no mode) included.
//!
//! From the left: what to do now, in two rows that are the two ways in, KEYS and VOICE; the mode's own
//! face; and under that the way out, the three panels through their volumes to the synth's jack. The
//! mode's controls stand under the orders, the nine modes on the keyboard, and the keyboard plays. SET UP
//! takes the room between the header and the modes, for what is set between songs ([`setup`]).
//!
//! Everything across stands on one measure, the three white keys under a mode's button
//! ([`Plan::centre`]): the controls, the rule before the face, the header's buttons, the face's columns
//! and the line the three panels meet in.
//!
//! What turns is a knob with a fluted skirt, and what is pressed is ivory. WEIRD's nine knobs
//! turn automatically. Their numbers are readouts and a dash marks an unavailable position.
//! A lamp is on or off, a level is a bar, and an unknown value has no bar and no needle.
//! Every word of a mode is in one table ([`words`]).
//!
//! This is the drawing with its answers: [`Player`] is what it is drawn from and [`Ask`] what a hand
//! asked of it. It keeps nothing between two frames and reaches nothing by itself. `stage_view` fills
//! the one from the app and sends the other on.

use eframe::egui::epaint::text::{LayoutJob, TextFormat};
use eframe::egui::{Color32, FontId, Pos2, Rect, Response, Role, Sense, Shape, Stroke, StrokeKind, Ui, Vec2, WidgetInfo, vec2};
use ps3300_audio::looper::{LoopState, LoopStatus, MAX_LAYERS};
use ps3300_core::settings::{EchoPreset, SingKey, SingScale, Tonic, VocoderCharacter};
use ps3300_core::voice_mix::{DIALS, VoiceMix};

use super::figures::Look;
use super::panel_pen::{PANEL, SILK, SILK_SOFT, lerp_color};
use super::rings::NoteOrder;
use super::stage_parts::{Cap, FAINT, Lay, Page, Press, Range, Turn};
use super::stage_switch::{Articulation, RETURN_SKIPPED, START_SENSITIVITY_DB, StageMode};
use super::stage_view::View;
use ps3300_audio::vocoder::{MonitorState, VocoderMonitor};
use crate::widgets::{KORG_ORANGE, LED_RED, WARN_ORANGE};

mod faces;
mod setup;
#[cfg(test)]
mod tests;
pub(super) mod words;

use words::{Row, Shut, Tells, WORDS, Way, key_name};

/// The white of a bar and of a key.
const WHITE: Color32 = Color32::from_rgb(240, 240, 236);
/// A bar that is under what it has to reach.
const GREY: Color32 = Color32::from_rgb(150, 150, 147);
const SLOT: Color32 = Color32::from_rgb(14, 14, 15);
const SLOT_EDGE: Color32 = Color32::from_rgb(72, 72, 75);
const IVORY_INK: Color32 = Color32::from_rgb(34, 34, 35);
const CASE: Color32 = Color32::from_rgb(70, 42, 27);

/// The synth's keyboard, C3 to C7.
const KEYS: (u8, u8) = (48, 96);
/// White keys under one mode's button.
const GROUP: usize = 3;
/// What the voice's bar shows, dB about the gate.
const VOICE_DB: (f32, f32) = (-24.0, 24.0);
/// What the synth's bar shows, dBFS.
const SOUND_DB: (f32, f32) = (-60.0, 0.0);
/// The least lettering, points at the page's own size.
const LEAST: f32 = 15.0;
/// The large page is drawn from this window up, the small one under it.
const LARGE_FROM: Vec2 = vec2(1404.0, 882.0);
/// How far the page grows into a window that is higher than it, a share of its own height.
const GROW: f32 = 0.2;

/// What the page is drawn from. The app fills it once a frame.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Player {
    pub mode: StageMode,
    pub on_leave: OnLeave,
    pub analog: Option<Articulation>,
    /// A live synth input is bound to the active analog performance's privacy guard.
    pub private_instrument: bool,
    pub sending_instrument: bool,
    /// The name of the patch, which PATCH has as its title.
    pub patch: String,
    /// A synth is connected.
    pub linked: bool,
    pub simulator: bool,
    /// What keeps the page from playing.
    pub trouble: Trouble,
    pub plays: Plays,
    /// A custom policy has no factory face. Show its progress and the
    /// keys routed to each panel without implying that the notes sound.
    pub custom_run: Option<CustomRun>,
    /// How an agent came by the synth, and what ends that. Empty while none has it.
    pub lease: String,
    /// The newest notice, while it is new.
    pub news: Option<String>,
    /// A line that stands for as long as it is true: what is wrong with the take that runs (true), or
    /// what an agent does beside the modes.
    pub standing: Option<(String, bool)>,
    /// A key pressed on the drawn keyboard plays the patch or the mode. In an agent's mode it does not,
    /// and the keyboard only shows.
    pub plays_here: bool,
    /// The keys held on the synth and on this page, lowest first.
    pub held: Vec<u8>,
    /// A key is down that the engine let go of, at PANIC or a port change.
    pub forgotten: bool,
    /// Why there is no voice while `voice` is None.
    pub no_mic: NoMic,
    /// The voice, dB over the gate where SENSITIVITY has it. None while the microphone is closed.
    pub voice: Option<f32>,
    /// The current Vocoder run's width cue, independent of the saved dials.
    pub spread: Option<ps3300_core::policy::LiveSpread>,
    /// The voice is heard: over the gate, or a moment ago. The bar follows every syllable, the words do
    /// not.
    pub heard: bool,
    /// The synth as its own audio input reads it, dBFS. None while that input is closed.
    pub sound: Option<f32>,
    /// Keys are held, a panel is open and `sound` has stayed at nothing: the app judges it, over time.
    pub quiet: bool,
    /// The keys of this mode are silent without a voice, by the run's own policy.
    pub voice_first: bool,
    /// They are silent now, for want of one.
    pub waits: bool,
    /// A sentence was stopped with a key down. It is silent until the lift and then ends.
    pub rests: bool,
    /// LEFT, CENTER and RIGHT as they were last sent to the mixer.
    pub sent: [Sent; 3],
    /// Current SCALE positions. The names on the face are MIDI keys.
    pub witness_scale: Option<[ps3300_core::codec::OctaveFootage; 3]>,
    /// Why each is shut, once that has stood long enough to be read ([`words::why_shut`]).
    pub shut: [Option<Shut>; 3],
    /// The record of the run, settled. None before there is one.
    pub look: Option<Look>,
    /// CHIRP's energy, 0 to 1, while a key performs.
    pub energy: Option<f32>,
    /// CHIRP's phrase and syllable, together from one published performance.
    pub phrase: Option<(u64, u64)>,
    /// The player has reached the three-key chord and is lifting fingers.
    pub lifting_chord: bool,
    /// What CHIRP has sung: seconds ago, newest first, and the note, none in a rest.
    pub sung: Vec<(f32, Option<f32>)>,
    /// WEIRD's jaw, mouth and highest key, 0 to 1.
    pub speeds: [Option<f32>; 3],
    /// The key SING is in, set or found: "D minor".
    pub sing_key: Option<String>,
    /// Where OUTPUT goes next is independent of what opened.
    pub words: WordsOut,
    pub monitor: VocoderMonitor,
    pub call_private: bool,
    pub looped: LoopStatus,
    /// How long the take has run, seconds, while one does.
    pub take_s: Option<f32>,
    /// Whether RECORD would add a separate mic track to a new take.
    pub next_take_mic: bool,
    /// The recorder is still at the last button's work and takes no other.
    pub busy: bool,
    pub set: Set,
    /// What stands in the face's place: the mode's face, or one of the views SET UP's DISPLAY names.
    pub view: View,
    pub setup: Option<SetUp>,
}

/// What leaving does to the window's mode, independent of the current notice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum OnLeave {
    Panel,
    CancelStart,
    KeepMode,
}

#[derive(Debug, Clone, PartialEq)]
pub(super) enum Trouble {
    None,
    NoSynth,
    /// A mode is starting, and what it waits for.
    Starting(String),
    /// The same where the wait may be a long one.
    Waiting(String),
    /// A refusal or an alarm: it stands whole until it is read, or while it lasts.
    Refused { title: &'static str, lines: Vec<String>, dismiss: bool },
}

/// What there is in place of an open microphone.
#[derive(Debug, Clone, PartialEq, Default)]
pub(super) enum NoMic {
    /// Nothing asks for it.
    #[default]
    Closed,
    Opening,
    /// The mode reads a voice, has no microphone and goes on from its keys: the whole of why.
    Missing(String),
}

/// Who plays.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Plays {
    Person,
    /// An assistant has the lease.
    Agent,
    /// An assistant runs the mode, and the keys and the voice go to it.
    AgentsMode,
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct CustomRun {
    pub elapsed: String,
    pub changes: u64,
    pub keys: Result<[u128; 3], (&'static str, &'static str)>,
}

/// A panel's volume as sent, 0 to 1, and its switch on the mixer.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Sent {
    pub volume: f32,
    pub on: bool,
}

/// Where VOCODER's words are heard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum WordsTo {
    Computer,
    /// The interface the synth is plugged in to.
    Synth,
    /// Local listening off. Call has independent privacy controls.
    Calls,
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct WordsOut {
    pub to: WordsTo,
    /// The computer choice, used to avoid offering the same interface twice.
    pub computer: String,
    /// The synth's interface, where it has outputs.
    pub synth: Option<String>,
}

impl WordsOut {
    /// Where one press takes them.
    fn next(&self) -> WordsTo {
        match self.to {
            WordsTo::Computer if self.synth.is_some() => WordsTo::Synth,
            WordsTo::Computer | WordsTo::Synth => WordsTo::Calls,
            WordsTo::Calls => WordsTo::Computer,
        }
    }
}

impl Player {
    fn local_off(&self) -> bool {
        self.monitor.state == MonitorState::Off ||
            (self.monitor.state == MonitorState::Stopped && self.words.to == WordsTo::Calls)
    }

    fn monitor_rows(&self, p: &Page<'_>, room: f32) -> Vec<String> {
        use MonitorState::*;
        let m = &self.monitor;
        if self.local_off() {
            return vec!["LOCAL OFF".into(), if self.call_private { "CALL MUTED" } else { "CHECK CALL" }.into()];
        }
        let target = || m.target.as_deref().unwrap_or("System output").to_uppercase();
        match m.state {
            Active | Fallback => {
                let Some(name) = &m.active else { return vec!["NO CALLBACK".into()]; };
                let name = name.to_uppercase();
                if m.state == Fallback { vec!["FALLBACK".into(), name] } else { in_two(p, &name, LEAST, room) }
            }
            Starting => vec!["STARTING".into()],
            Opening => vec!["OPENING".into(), target()],
            Failed => vec!["OPEN FAILED".into(), target()],
            Waiting => vec!["WAITING".into(), target()],
            Stalled => vec!["NO UPDATE".into(), target()],
            Unavailable => vec!["UNAVAILABLE".into(), "CHECK SET UP".into()],
            Stopped | Off => vec!["NOT PLAYING".into()],
        }
    }

    fn monitor_tip(&self) -> String {
        let m = &self.monitor;
        let mut tip = if self.local_off() {
            "Local listening is off.".into()
        } else if matches!(m.state, MonitorState::Stopped | MonitorState::Starting) {
            "No local output confirmed.".into()
        } else {
            let requested = m.requested.as_deref().unwrap_or("system default");
            let target = m.target.as_deref().unwrap_or("unavailable");
            let active = m.active.as_deref().unwrap_or("none");
            format!("Requested {requested}\nLocal target {target}\nRecent callback on {active}")
        };
        if let Some(why) = &m.problem { tip.push_str(&format!("\n{why}")); }
        tip.push_str(if self.call_private { "\nCall is muted." } else { "\nCheck Call separately." });
        tip.push_str("\nA callback cannot confirm audible sound.\nOUTPUT cycles local devices and local off.");
        tip
    }
}

/// The settings the page's controls stand at. The app keeps them all.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Set {
    pub sensitivity_db: f32,
    /// 0 is off.
    pub sloppy_pct: f32,
    pub voice: VoiceMix,
    pub talkbox_panels: usize,
    /// The names CHARACTER goes through in VOCODER and in CHIRP, what each is, and the one that plays.
    pub characters: Vec<String>,
    pub about: Vec<String>,
    /// The ones whose file does not load, and why.
    pub unread: Vec<(String, String)>,
    pub character: Option<usize>,
    /// What plays while none of them does, and why: a voice of the dials' own, or CHIRP's own character
    /// where the one chosen is gone.
    pub other: (String, String),
    /// What is sounding now and what will start after the last key comes up.
    pub pending_character: Option<(String, String)>,
    pub chirp_chord_size: bool,
    pub key: SingKey,
    pub quick: bool,
    pub corrected: bool,
    /// The patch's three panel volumes as the mixer has them, 0 to 127.
    pub volumes: [f32; 3],
}

impl Set {
    fn release_cue(&self) -> Option<String> {
        self.pending_character.as_ref().map(|(_, next)| format!("Release keys to play {}", next.to_uppercase()))
    }
}

/// What SET UP shows, while it is open.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct SetUp {
    pub leaf: usize,
    pub mic: String,
    /// It is closed, and OPEN opens it.
    pub mic_opens: bool,
    /// What the mode has learned of the voice.
    pub learned: String,
    pub synth_input: String,
    pub echo: EchoPreset,
    /// How much synth the microphone hears, 0 to 1, and where AUTO begins; in few words, in full, and
    /// whether there is something to do about it.
    pub echo_level: Option<f32>,
    pub echo_from: f32,
    pub echo_says: String,
    pub echo_whole: String,
    pub echo_warns: bool,
    /// What was timed, how, and whether it is over the budget.
    pub latency: String,
    pub latency_tip: String,
    pub latency_warns: bool,
    /// How long the mode has run, and until when it does.
    pub ran: Option<(String, &'static str)>,
    /// The last key of the synth's own keyboard, and how long ago.
    pub last_key: Option<String>,
    pub keys_tip: String,
    /// The beat SING counts, "2 of 4".
    pub counts: Option<String>,
    pub clock: Option<String>,
    /// The beat an agent holds between two panels, and what more there is to say of it.
    pub beat: Option<(String, String)>,
    /// The scenes to press, the mode each has, the one that is on, the one being changed to, and the name
    /// being typed.
    pub scenes: Vec<String>,
    pub scene_modes: Vec<String>,
    pub scene: Option<usize>,
    pub coming: Option<usize>,
    pub scene_name: String,
    pub loop_db: f32,
    pub mic_track: bool,
    /// The last take's name, for SHOW FILES.
    pub last_take: Option<String>,
    /// The take that runs, in full, and whether something is wrong with it.
    pub take: Option<(String, bool)>,
    pub order: NoteOrder,
    pub beats: u8,
    pub bpm: f32,
    /// The tempo SING counts by: the outside clock's while one runs.
    pub bpm_played: f32,
}

/// What a hand asked for.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Ask {
    Push(f32),
    Panic,
    Leave,
    SetUp(bool),
    Leaf(usize),
    Mode(StageMode),
    /// This key of the drawn keyboard is down in this frame. A frame without it has let go.
    Key(u8),
    /// This key is under a finger that was down before the keys played, and is silent until it is
    /// pressed again.
    Resting(u8),
    /// The loop's one button: it acts as it goes down.
    LoopPress,
    Loop(LoopAsk),
    LoopLevel(f32),
    Record,
    KeepLastMinute,
    ShowFiles,
    CompareTakes,
    MicTrack(bool),
    OpenMic,
    Dismiss,
    Settings,
    Sensitivity(f32),
    Sloppy(f32),
    /// A panel's volume in the patch, 0 to 127. It goes the way the front panel's knob goes, through the
    /// speaker saver.
    Volume(usize, f32),
    /// A dial of the vocoder, by its place in `voice_mix::DIALS`.
    Voice(usize, f32),
    Voices,
    Character(usize),
    ChirpChordSize(bool),
    Words(WordsTo),
    Panels(usize),
    /// SING's key: its scale from the page, its root from SET UP.
    SingKey(SingKey),
    Quick(bool),
    Corrected(bool),
    Beats(u8),
    Bpm(f32),
    Echo(EchoPreset),
    View(View),
    Order(NoteOrder),
    Scene(usize),
    SceneName(String),
    SaveScene,
    SetList,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum LoopAsk {
    Stop,
    Undo,
    Redo,
    Clear,
    Keep,
}

/// What a frame of the page gives back.
#[derive(Debug, Default)]
pub(super) struct Answer {
    pub asks: Vec<Ask>,
    /// The face's place, while a view of the app's own stands in it.
    pub place: Option<Place>,
    /// The place of the mode's controls under Pulse, where PATCH has none.
    pub free: Option<Rect>,
}

/// Room for a view: where it is, the points of one unit of the page, and whether the page is the large
/// one.
#[derive(Debug, Clone, Copy)]
pub(super) struct Place {
    pub rect: Rect,
    pub k: f32,
    pub big: bool,
}

impl Place {
    pub(super) fn inner(self) -> Rect {
        self.rect.shrink(8.0 * self.k)
    }
}

/// A box of the page, in its units.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Cell {
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
}

impl Cell {
    const fn new(x0: f32, y0: f32, x1: f32, y1: f32) -> Self {
        Self { x0, y0, x1, y1 }
    }

    fn w(&self) -> f32 {
        self.x1 - self.x0
    }

    fn h(&self) -> f32 {
        self.y1 - self.y0
    }

    fn mid(&self) -> (f32, f32) {
        ((self.x0 + self.x1) / 2.0, (self.y0 + self.y1) / 2.0)
    }

    fn inset(&self, x: f32, y: f32) -> Self {
        Self::new(self.x0 + x, self.y0 + y, self.x1 - x, self.y1 - y)
    }
}

/// One of the two pages' measures, each in units of its own.
#[derive(Clone, Copy)]
struct Plan {
    size: Vec2,
    /// The panel, and how far lettering stands in from its edge.
    panel: Cell,
    margin: f32,
    /// The rules: under the header, over the controls and over the modes.
    head: f32,
    controls: f32,
    modes: f32,
    /// The title's middle and height, and the line of news under it.
    title: (f32, f32),
    news: (f32, f32),
    /// The character beside the title: its name's middle and height, and its button.
    character: (f32, f32, f32, Cap),
    /// The middle of LOOP, RECORD, SET UP and LEAVE STAGE, their size, and the line under them.
    presses: (f32, Cap, f32),
    leave: &'static str,
    panic: [f32; 5],
    /// The order rows' middles, the lettering of an order and of its line, how far that stands under it,
    /// and the lamp.
    rows: [f32; 2],
    order: f32,
    line: f32,
    under: f32,
    lamp: f32,
    /// The voice's bar.
    voice: Vec2,
    /// A control: its title's height, its middle, its radius and its value's height.
    knob: (f32, f32, f32, f32),
    legend: f32,
    /// The way out: its lettering, and the bar's height.
    small: f32,
    bar: f32,
    /// OUTPUT and DISMISS.
    change: Cap,
    /// What a voice adds, over the modes: the title's middle, the words' and their brackets. Then the
    /// modes' buttons' middle and size.
    adds: (f32, f32, f32),
    mode: (f32, Cap),
    whites: (f32, f32),
}

const LARGE: Plan = Plan {
    size: vec2(1560.0, 980.0),
    panel: Cell::new(40.0, 14.0, 1520.0, 958.0),
    margin: 32.0,
    head: 148.0,
    controls: 506.0,
    modes: 684.0,
    title: (70.0, 96.0),
    news: (128.0, 19.0),
    character: (46.0, 30.0, 94.0, Cap { w: 128.0, h: 34.0, px: 18.0 }),
    presses: (88.0, Cap { w: 74.0, h: 36.0, px: 19.0 }, 126.0),
    leave: "LEAVE STAGE",
    panic: [1368.0, 81.0, 240.0, 100.0, 48.0],
    rows: [220.0, 388.0],
    order: 80.0,
    line: 28.0,
    under: 64.0,
    lamp: 10.0,
    voice: vec2(190.0, 14.0),
    knob: (529.0, 602.0, 42.0, 667.0),
    legend: 26.0,
    small: 20.0,
    bar: 18.0,
    change: Cap { w: 104.0, h: 30.0, px: 18.0 },
    adds: (697.0, 714.0, 725.0),
    mode: (804.0, Cap { w: 96.0, h: 32.0, px: 24.0 }),
    whites: (836.0, 946.0),
};

const SMALL: Plan = Plan {
    size: vec2(900.0, 600.0),
    panel: Cell::new(22.0, 8.0, 878.0, 590.0),
    margin: 20.0,
    head: 86.0,
    controls: 300.0,
    modes: 424.0,
    title: (40.0, 56.0),
    news: (74.0, 15.0),
    character: (26.0, 19.0, 50.0, Cap { w: 94.0, h: 22.0, px: 15.0 }),
    presses: (58.0, Cap { w: 48.0, h: 18.0, px: 15.0 }, 76.0),
    leave: "LEAVE\nSTAGE",
    panic: [784.0, 47.0, 148.0, 68.0, 30.0],
    rows: [122.0, 222.0],
    order: 46.0,
    line: 17.0,
    under: 38.0,
    lamp: 7.0,
    voice: vec2(110.0, 9.0),
    knob: (316.0, 360.0, 23.0, 407.0),
    legend: 16.0,
    small: 15.0,
    bar: 11.0,
    change: Cap { w: 70.0, h: 22.0, px: 15.0 },
    adds: (433.0, 447.0, 456.0),
    mode: (510.0, Cap { w: 60.0, h: 18.0, px: 15.0 }),
    whites: (526.0, 584.0),
};

impl Plan {
    fn left(&self) -> f32 {
        self.panel.x0 + self.margin
    }

    fn right(&self) -> f32 {
        self.panel.x1 - self.margin
    }

    /// The width of a white key.
    fn white(&self) -> f32 {
        (self.right() - self.left()) / (KEYS.0..=KEYS.1).filter(|n| is_white(*n)).count() as f32
    }

    /// The left end of mode `i`'s three white keys.
    fn edge(&self, i: usize) -> f32 {
        self.left() + self.white() * (GROUP * i) as f32
    }

    /// The middle of mode `i`'s button, over its three white keys.
    fn centre(&self, i: usize) -> f32 {
        (self.edge(i) + self.edge(i + 1)) / 2.0
    }

    /// The rule before the face, over the sixth button: the first five have the controls.
    fn split(&self) -> f32 {
        self.centre(5)
    }

    /// Its cells: the header, the orders, the controls, the face, the way out, and the modes with the keys.
    fn cells(&self) -> [Cell; 6] {
        let (Cell { x0, y0, x1, y1 }, s) = (self.panel, self.split());
        [
            Cell::new(x0, y0, x1, self.head),
            Cell::new(x0, self.head, s, self.controls),
            Cell::new(x0, self.controls, s, self.modes),
            Cell::new(s, self.head, x1, self.controls),
            Cell::new(s, self.controls, x1, self.modes),
            Cell::new(x0, self.modes, x1, y1),
        ]
    }

    /// `by` more height: some to the orders and the face, some to the controls and the way out, and the
    /// rest to the keys.
    fn grow(&mut self, by: f32) {
        self.size.y += by;
        self.panel.y1 += by;
        self.whites.1 += by;
        self.rows[0] += 0.08 * by;
        self.rows[1] += 0.27 * by;
        self.controls += 0.35 * by;
        for y in [&mut self.knob.0, &mut self.knob.1, &mut self.knob.3] {
            *y += 0.475 * by;
        }
        for y in [&mut self.modes, &mut self.adds.0, &mut self.adds.1, &mut self.adds.2, &mut self.mode.0, &mut self.whites.0] {
            *y += 0.6 * by;
        }
    }
}

/// The page's plan for `room`, whether it is the large one, and where it stands. In a window of another
/// shape the page grows by up to [`GROW`] of its height, and then the wood has the rest.
fn fit(room: Rect) -> (Plan, bool, Rect) {
    let large = room.width() >= LARGE_FROM.x && room.height() >= LARGE_FROM.y;
    let mut plan = if large { LARGE } else { SMALL };
    let k = (room.width() / plan.size.x).min(room.height() / plan.size.y);
    plan.grow((room.height() / k - plan.size.y).clamp(0.0, plan.size.y * GROW));
    (plan, large, Rect::from_center_size(room.center(), plan.size * k))
}

/// The page, over `room`. Gives what was asked of it.
pub(super) fn page(ui: &mut Ui, room: Rect, at: &Player) -> Answer {
    let (plan, large, stands) = fit(room);
    ui.painter().rect_filled(room, 0.0, CASE);
    let mut p = Page::new(ui, stands, plan.size, if large { 0.86 } else { 0.66 }, large);
    p.least = LEAST;
    let mut answer = Answer::default();
    let Cell { x0, y0, x1, y1 } = plan.panel;
    let (dx, dy) = ((stands.left() - room.left()) / p.k, (stands.top() - room.top()) / p.k);
    p.pen.at(-dx, -dy).case(plan.size.x + 2.0 * dx, plan.size.y + 2.0 * dy, x0 + dx, y0 + dy, plan.size.y - y1 + dy);
    p.pen.rule(x0, plan.head, x1, plan.head);
    p.pen.rule(x0, plan.modes, x1, plan.modes);
    header(&p, &plan, at, &mut answer.asks);
    if let Some(set) = &at.setup {
        setup::body(&mut p, &plan, at, set, &mut answer.asks);
    } else {
        let split = plan.split();
        // Keep refusals, alarms and their dismiss button above a silent plan.
        let pulse = at.view == View::Pulse && !matches!(at.trouble, Trouble::Refused { .. });
        p.pen.rule(split, if pulse { plan.controls } else { plan.head }, split, plan.modes);
        if !pulse {
            orders(&p, &plan, at, &mut answer.asks);
        }
        let [_, _, controls_in, face_in, out_in, _] = plan.cells();
        if pulse && at.mode == StageMode::Off {
            let c = controls_in.inset(plan.margin, plan.margin * 0.5);
            answer.free = Some(p.pen.rect(c.x0, c.y0, c.x1, c.y1));
        }
        // PATCH's face is its way out: a panel's knob stands in that panel's line.
        let one = at.mode == StageMode::Off && at.view == View::Face;
        p.pen.rule(x0, plan.controls, if one { split } else { x1 }, plan.controls);
        if one {
            patch_out(&p, &plan, Cell { y1: out_in.y1, ..face_in }, at, &mut answer.asks);
        } else {
            if pulse {
                answer.place = Some(Place { rect: p.pen.rect(x0 + 3.0, plan.head + 2.0, x1 - 3.0, plan.controls - 2.0), k: p.k, big: large });
            } else if at.view == View::Face || at.view == View::Pulse {
                faces::face(&p, &plan, face_in.inset(plan.margin, plan.margin * 0.8), at);
            } else {
                answer.place = Some(Place { rect: p.pen.rect(face_in.x0 + 2.0, face_in.y0 + 2.0, face_in.x1 - 2.0, face_in.y1 - 2.0), k: p.k, big: large });
            }
            way_out(&p, &plan, out_in, at, &mut answer.asks);
        }
        controls(&p, &plan, at, &mut answer.asks);
    }
    modes(&p, &plan, at, &mut answer.asks);
    keyboard(&p, &plan, at, &mut answer.asks);
    answer
}

// ----- parts the page has over stage_parts ----------------------------------------------------

/// The width of the panel's own rule, points. No line of the page is thicker.
fn hair(p: &Page<'_>) -> f32 {
    p.pen.l(1.8).max(0.8)
}

fn stroke(p: &Page<'_>, a: (f32, f32), b: (f32, f32), color: Color32) {
    p.pen.painter.line_segment([p.pen.p(a.0, a.1), p.pen.p(b.0, b.1)], Stroke::new(hair(p), color));
}

/// Dashes that end where the line ends, so two dashed lines meet.
fn dashes(p: &Page<'_>, a: (f32, f32), b: (f32, f32), color: Color32) {
    let long = (b.0 - a.0).hypot(b.1 - a.1);
    let n = (long / 9.0).round().max(1.0) as usize * 2 - 1;
    let at = |t: f32| (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t);
    for i in (0..n).step_by(2) {
        stroke(p, at(i as f32 / n as f32), at((i + 1) as f32 / n as f32), color);
    }
}

/// `text` at `px`, or smaller where it is wider than `room`, down to `least`; past that it is cut short
/// with the whole of it on hover.
#[allow(clippy::too_many_arguments)]
fn fitted(p: &Page<'_>, x: f32, y: f32, px: f32, least: f32, room: f32, text: &str, color: Color32, lay: Lay) -> Rect {
    let px = (px * (0.985 * room / p.wide(text, px)).min(1.0)).max(least);
    p.say(x, y, px, room, text, color, lay, "").rect
}

/// `text` wrapped to the cell from its top, in `color`. Gives how high it stands, in units.
fn wrapped(p: &Page<'_>, cell: Cell, px: f32, text: &str, color: Color32) -> f32 {
    wrapped_as(p, cell, px, text, text, color)
}

/// The same, called `says` in place of what is printed, which is then on hover.
fn wrapped_as(p: &Page<'_>, cell: Cell, px: f32, text: &str, says: &str, color: Color32) -> f32 {
    let galley = lines(p, px, cell.w(), text, color);
    let rect = Rect::from_min_size(p.pen.p(cell.x0, cell.y0), galley.size());
    p.pen.painter.galley(rect.min, galley, color);
    p.named(rect, says, if says == text { "" } else { says });
    rect.height() / p.k
}

fn lines(p: &Page<'_>, px: f32, width: f32, text: &str, color: Color32) -> std::sync::Arc<eframe::egui::Galley> {
    p.pen.painter.layout_job(line_job(p, px, width, text, color))
}

fn line_job(p: &Page<'_>, px: f32, width: f32, text: &str, color: Color32) -> LayoutJob {
    let mut job = LayoutJob::default();
    job.append(text, 0.0, TextFormat { font_id: FontId::proportional(px * p.k), color, line_height: Some(px * 1.32 * p.k), ..Default::default() });
    job.wrap.max_width = width * p.k;
    job
}

/// An ivory button with its word on it.
fn labelled(p: &Page<'_>, x: f32, y: f32, cap: Cap, word: &str, says: &str, tip: &str) -> Response {
    let rect = Rect::from_center_size(p.pen.p(x, y), vec2(cap.w, cap.h) * p.k);
    let resp = p.ui.interact(rect, p.ui.scope_id().with(("play", says)), Sense::click());
    p.ivory_cap(rect, &resp, true, false, false);
    p.focus(&resp);
    p.ink_as(x, y, cap.px, word, IVORY_INK, Lay::Middle);
    resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, says));
    resp.on_hover_text(tip)
}

/// A slot that lies in `cell`, filled from its left to `share`. Nothing in it: no value.
fn slot(p: &Page<'_>, cell: Cell, share: Option<f32>, color: Color32) {
    let rect = p.pen.rect(cell.x0, cell.y0, cell.x1, cell.y1);
    p.pen.painter.rect_filled(rect, 0.0, SLOT);
    if let Some(share) = share.filter(|s| *s > 0.0) {
        let inner = rect.shrink(1.5 * p.k);
        p.pen.painter.rect_filled(Rect::from_min_size(inner.min, vec2(inner.width() * share.min(1.0), inner.height())), 0.0, color);
    }
    p.pen.painter.rect_stroke(rect, 0.0, Stroke::new(hair(p).min(1.2), SLOT_EDGE), StrokeKind::Inside);
}

// ----- the header ------------------------------------------------------------------------------

/// The name of what plays: the mode's, or the patch's own.
pub(super) fn title_of(at: &Player) -> String {
    if let Some(variation) = at.analog {
        return variation.title().to_uppercase();
    }
    if at.mode == StageMode::Off { at.patch.to_uppercase() } else { words::title(at.mode) }
}

fn character_of(at: &Player) -> String {
    if let Some((current, _)) = &at.set.pending_character {
        return printed_character(at.mode, current);
    }
    printed_character(at.mode, at.set.character.and_then(|i| at.set.characters.get(i)).unwrap_or(&at.set.other.0))
}

/// A character's name as the page prints it. "Clear" alone over a button reads as a command.
fn printed_character(mode: StageMode, name: &str) -> String {
    if mode == StageMode::Vocoder && name == VocoderCharacter::Clear.label() { "CLEAR VOICE".into() } else { name.to_uppercase() }
}

/// The names the header keeps room for: the built-in ones a mode's button goes through, and a voice of
/// the dials' own while it plays. A voice chosen in the Voices window can be wider than these.
fn kept_names(at: &Player) -> Vec<String> {
    let mut names: Vec<String> = match at.mode {
        StageMode::Chirp => ps3300_core::character::NAMES.map(|name| printed_character(at.mode, name)).into(),
        StageMode::Vocoder => VocoderCharacter::ALL.map(|c| printed_character(at.mode, c.label())).into(),
        _ => Vec::new(),
    };
    if at.mode == StageMode::Vocoder && at.set.character.is_none() {
        names.push(at.set.other.0.to_uppercase());
    }
    names
}

/// The width the header keeps for a character: its button's own, or the longest of `names` in the
/// least lettering.
fn character_room(p: &Page<'_>, cap: Cap, names: &[String]) -> f32 {
    names.iter().map(|name| p.wide(name, LEAST) / 0.98).fold(cap.w, f32::max)
}

/// The character of VOCODER or CHIRP over the button that goes on to the next one. A name too long for a
/// row has two smaller ones. A character called as its mode is has the title for its name, and the button
/// says what it is.
fn character(p: &Page<'_>, plan: &Plan, x: f32, room: f32, at: &Player, asks: &mut Vec<Ask>) {
    let (name_y, px, y, cap) = plan.character;
    let name = character_of(at);
    let titled = name == title_of(at);
    let about = at.set.character.map_or(Some(&at.set.other.1), |i| at.set.about.get(i));
    let cue = at.set.release_cue();
    let about = cue.as_deref().or(about.map(String::as_str)).unwrap_or_default();
    let one = px * (0.985 * room / p.wide(&name, px)).min(1.0);
    if titled {
        // The title is the name.
    } else if one >= LEAST {
        p.say(x, name_y, one, room, &name, KORG_ORANGE, Lay::Middle, about);
    } else {
        for (row, up) in in_two(p, &name, LEAST, room).iter().zip([-0.6, 0.4]) {
            p.say(x, name_y + up * LEAST, LEAST, room, row, KORG_ORANGE, Lay::Middle, about);
        }
    }
    let n = at.set.characters.len().max(1);
    let next = at.set.character.map_or(0, |i| (i + 1) % n);
    let mut tip = at.set.characters.get(next).map_or_else(String::new, |c| format!("On to {}. SET UP lists them all", printed_character(at.mode, c)));
    if titled && !about.is_empty() {
        tip = format!("{about}\n{tip}");
    }
    if labelled(p, x, y, cap, "CHARACTER", "CHANGE CHARACTER", &tip).clicked() {
        asks.push(Ask::Character(next));
    }
}

/// The mode sounds, as far as the page knows: a refusal of something else stops nothing.
fn goes_on(at: &Player) -> bool {
    at.linked && matches!(at.trouble, Trouble::None | Trouble::Refused { .. })
}

/// On the push while no hand is on it.
const HOW_TO_PUSH: &str = "HOLD + SLIDE";

/// What the hand can push in `mode`, if anything.
fn push_of(mode: StageMode) -> Option<&'static ps3300_core::push::Push> {
    if mode == StageMode::Witness { Some(&ps3300_core::policy::witness::PUSH) } else { ps3300_core::push::of(mode.name()) }
}

/// A momentary ribbon. A hold must start here and be renewed on consecutive
/// focused frames. Re-entering a mode with the same key down cannot start it.
fn spring(p: &Page<'_>, plan: &Plan, x: f32, w: f32, push: &ps3300_core::push::Push, asks: &mut Vec<Ask>) {
    use eframe::egui::{Event, Key};
    let (y, size) = plan.title;
    let h = size * 0.76;
    let rect = p.pen.rect(x, y - h / 2.0, x + w, y + h / 2.0);
    let id = p.ui.make_persistent_id(("stage-push", push.mode));
    let resp = p.ui.interact(rect, id, Sense::click_and_drag());
    let frame = p.ui.ctx().cumulative_frame_nr();
    let prev = p.ui.data(|d| d.get_temp::<(u64, bool)>(id));
    let held = prev.filter(|(n, _)| frame.saturating_sub(*n) <= 1).map(|(_, keyboard)| keyboard);
    let focused = resp.has_focus();
    let on = resp.is_pointer_button_down_on();
    let amount = p.ui.input(|i| {
        if !i.focused { return None; }
        let hit = i.events.iter().any(|e| matches!(e, Event::Key { key: Key::Space, pressed: true, repeat: false, .. }));
        if focused && i.key_down(Key::Space) && (hit || held == Some(true)) {
            return Some((true, 1.0));
        }
        if on && i.pointer.primary_down() && (i.pointer.primary_pressed() || held == Some(false)) {
            let pos = i.pointer.interact_pos()?;
            return Some((false, ((pos.x - rect.left()) / rect.width()).clamp(0.0, 1.0)));
        }
        None
    });
    let value = amount.map_or(0.0, |(_, v)| v);
    if let Some((keyboard, _)) = amount {
        p.ui.data_mut(|d| d.insert_temp(id, (frame, keyboard)));
        p.ui.ctx().request_repaint_after(std::time::Duration::from_millis(40));
    } else {
        p.ui.data_mut(|d| d.remove::<(u64, bool)>(id));
    }
    if amount.is_some() || held.is_some() {
        asks.push(Ask::Push(value));
    }
    let painter = &p.pen.painter;
    painter.rect_filled(rect, 3.0, SLOT);
    painter.rect_stroke(rect, 3.0, Stroke::new(hair(p), SLOT_EDGE), StrokeKind::Inside);
    let px = plan.news.1;
    let title = if amount.is_some() { format!("PUSH  {:.0}%", value * 100.0) } else { HOW_TO_PUSH.into() };
    p.ink_as(x + w / 2.0, y - h * 0.21, px, &title, KORG_ORANGE, Lay::Middle);
    let word = push.word.to_uppercase();
    p.ink_as(x + w / 2.0, y + h * 0.17, px.min(px * (w - 6.0) / p.wide(&word, px)), &word, SILK, Lay::Middle);
    // The track the hand fills, there before it is touched.
    let (from, long) = (x + h * 0.08, w - h * 0.16);
    let track = |share: f32, color: Color32| painter.rect_filled(p.pen.rect(from, y + h * 0.38, from + long * share, y + h * 0.45), 1.0, color);
    track(1.0, SLOT_EDGE);
    if value > 0.0 {
        track(value, KORG_ORANGE);
    }
    p.focus(&resp);
    resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, format!("PUSH {}", push.word)));
    resp.on_hover_text(format!("Hold and slide right for more, or focus and hold Space for full push. Release to return.\n{}", push.moves));
}

fn record_button(at: &Player) -> Press<'static> {
    let active = at.take_s.is_some();
    let button = if active {
        Press::new("STOP REC", "Stop recording and keep this take").says("STOP RECORDING")
    } else if at.next_take_mic {
        Press::new("RECORD", "Record the synth and microphone in separate files")
    } else {
        Press::new("RECORD", "Record the synth alone. To add a microphone, turn on Mic Track in Set Up")
    };
    button.key("record").lamp(active).ready(!at.busy).ink(if active { LED_RED } else { SILK })
}

fn header(p: &Page<'_>, plan: &Plan, at: &Player, asks: &mut Vec<Ask>) {
    let (y, cap, under) = plan.presses;
    let xs = [4, 5, 6, 7].map(|i| plan.centre(i));
    let left = plan.left();
    // LOOP's longest name begins here.
    let first = xs[0] - p.wide("CLOSE LOOP", cap.px) / 2.0 - plan.margin * 0.4;
    let named = matches!(at.mode, StageMode::Vocoder | StageMode::Chirp);
    // Over the fourth button, or beside LOOP where that is nearer.
    // Kept before the title and PUSH are fitted.
    let character_width = character_room(p, plan.character.3, &kept_names(at));
    let cx = plan.centre(3).min(first - character_width / 2.0);
    let half = first - cx;
    let room = if named { cx - half } else { first } - left - plan.margin * 0.4;
    let available = at.linked && at.plays_here && at.trouble == Trouble::None && matches!(at.plays, Plays::Person)
        && at.setup.is_none() && at.view == View::Face;
    // The temporary recipes have no PUSH. Use that space for the same stop as PATCH.
    let title_room = if at.analog.is_some() {
        let cap = Cap { h: plan.change.h * 1.28, ..plan.change };
        if labelled(p, left + room - cap.w / 2., plan.title.0, cap, "STOP", "STOP ANALOG SPEECH", "Release the keys, then stop analog speech").clicked() {
            asks.push(Ask::Mode(StageMode::Off));
        }
        room - cap.w - plan.margin * 0.4
    } else if let Some(push) = push_of(at.mode) {
        // Beside a character it is as wide as its words, and the title has the rest. Its place is kept
        // while it is away, so the title is one size whatever else the page shows.
        let words = p.wide(HOW_TO_PUSH, plan.news.1).max(p.wide(&push.word.to_uppercase(), plan.news.1)) + plan.margin * 0.5;
        let width = if named { words } else { (plan.title.1 * 2.55).min(room * 0.52).max(words) };
        if available {
            spring(p, plan, left + room - width, width, push, asks);
        }
        room - width - plan.margin * 0.35
    } else {
        room
    };
    fitted(p, left, plan.title.0, plan.title.1, plan.title.1 * 0.36, title_room, &title_of(at), SILK, Lay::Left);
    if named {
        character(p, plan, cx, 2.0 * half, at, asks);
    }
    // What the orders' place says, where SET UP covers it.
    let covered = at.setup.is_some() || at.view == View::Pulse;
    let trouble = match &at.trouble {
        Trouble::Refused { title, .. } if at.setup.is_some() => Some((format!("{title}. Close SET UP to read why"), WARN_ORANGE)),
        Trouble::NoSynth if covered && at.mode != StageMode::Off => {
            let why = if at.simulator { "MIDI off" } else { "NO SYNTH" };
            Some((format!("{why}. {} starts when it is on", words::title(at.mode)), WARN_ORANGE))
        }
        Trouble::NoSynth if covered && !at.simulator && at.view != View::Pulse => Some(("NO SYNTH. Switch it on, or connect its USB".into(), WARN_ORANGE)),
        Trouble::Starting(what) | Trouble::Waiting(what) if covered => Some((format!("It starts: {what}"), SILK)),
        _ => None,
    };
    // Connection context must never displace an alarm, lease notice or active take.
    let context = match &at.trouble {
        Trouble::NoSynth if at.simulator && (covered || at.mode != StageMode::Off) => Some("OFFLINE  /  MIDI off"),
        Trouble::NoSynth if at.view == View::Pulse => Some("Synth disconnected  /  offline plan"),
        Trouble::None if at.simulator => Some("OFFLINE  /  MIDI off"),
        Trouble::None if at.sending_instrument => Some("CALL ON  /  SYNTH ONLY"),
        Trouble::None if at.private_instrument => Some("CALL MUTED  /  SYNTH INPUT"),
        _ => None,
    };
    let agents = match &at.plays {
        // The orders' place says it of a run that is none of the modes.
        Plays::AgentsMode if at.mode != StageMode::Off || covered || at.trouble != Trouble::None => {
            let whole = format!("{}: {}", words::ASSISTANT_PLAYS, words::take_over(at));
            // The pointer on PATCH says what else it stops.
            let fits = p.wide(&whole, plan.news.1) <= first - left;
            Some((if fits { whole.clone() } else { format!("{}: press PATCH", words::ASSISTANT_PLAYS) }, whole))
        }
        Plays::Agent if covered || at.trouble != Trouble::None => Some((words::ASSISTANT_HOLDS.into(), words::ASSISTANT_HOLDS.into())),
        _ => None,
    };
    let standing = |wrong: bool| at.standing.clone().filter(|(_, w)| *w == wrong).map(|(text, _)| (text, if wrong { WARN_ORANGE } else { SILK_SOFT }));
    // In the page's words, with the app's own under the pointer. Some of it the page shows already.
    let news = at.news.as_ref().map(|n| (words::short(n), n)).filter(|(short, _)| !short.is_empty());
    // What is printed, its colour, the whole of it and what more there is to say.
    let plain = |line: Option<(String, Color32)>| line.map(|(text, ink)| (text.clone(), ink, text, ""));
    let agents = agents.map(|(text, whole): (String, String)| (text, SILK, whole, at.lease.as_str()));
    let room = first - left;
    // Two spaces stand before what a take records and at what rate. With no room for it, it is on hover.
    let quietly = standing(false).map(|(whole, ink)| {
        let fits = p.wide(&whole, plan.news.1) <= room;
        let text = if fits { whole.as_str() } else { whole.split("  ").next().unwrap_or_default() };
        (text.to_owned(), ink, whole.clone(), "")
    });
    let quiet = trouble.is_none() && at.standing.as_ref().is_none_or(|(_, wrong)| !wrong);
    let mut spare_line = false;
    if let (None, Some((short, whole))) = (&trouble, &news) {
        p.say_as(left, plan.news.0, plan.news.1, room, short, whole, SILK_SOFT, Lay::Left, "");
    } else if let (true, None, NoMic::Missing(whole)) = (quiet, at.voice, &at.no_mic) {
        p.say_as(left, plan.news.0, plan.news.1, room, &words::short(whole), whole, WARN_ORANGE, Lay::Left, "");
    } else if let Some((text, ink, whole, tip)) = plain(trouble.or(standing(true))).or(agents).or(quietly) {
        p.say_as(left, plan.news.0, plan.news.1, room, &text, &whole, ink, Lay::Left, tip);
    } else if let Some(line) = context {
        p.say(left, plan.news.0, plan.news.1, room, line, SILK, Lay::Left, "");
    } else {
        spare_line = true;
    }

    let (name, says, tip) = loop_words(&at.looped);
    let recording = matches!(at.looped.state, LoopState::Recording | LoopState::Overdubbing);
    let full = at.looped.state == LoopState::Playing && at.looped.layers >= MAX_LAYERS;
    let tip = if full { "The loop holds as many layers as it can. Undo one first" } else { tip };
    let resp = p.press(xs[0], y, cap, &Press::new(name, tip).says(says).key("loop").lamp(recording).ready(!full));
    // As the mouse goes down; a key or a screen reader clicks without one.
    let (down, up) = p.ui.input(|i| (i.pointer.primary_pressed(), i.pointer.primary_released()));
    if !full && ((down && resp.contains_pointer()) || (resp.clicked() && !up)) {
        asks.push(Ask::LoopPress);
    }
    if let Some(time) = loop_time(&at.looped) {
        p.say(xs[0], under, plan.small.min(18.0), xs[1] - xs[0], &time, SILK_SOFT, Lay::Middle, "");
    }
    if p.press(xs[1], y, cap, &record_button(at)).clicked() {
        asks.push(Ask::Record);
    }
    if let Some(s) = at.take_s {
        p.say(xs[1], under, plan.small.min(18.0), xs[1] - xs[0], &format!("{}:{:02}", s as u32 / 60, s as u32 % 60), LED_RED, Lay::Middle, "");
    }
    let open = at.setup.is_some();
    let setup_tip = "Scenes, microphone, echo, loop layers, recorder and display";
    let setup = if matches!(at.looped.state, LoopState::Recording | LoopState::Playing | LoopState::Overdubbing) {
        // Stack two labelled caps in the SET UP column. Keep the loop, recorder,
        // exit and PANIC under the same fingers through every transport change.
        let key = if p.big { Cap { w: 128.0, h: 38.0, ..cap } } else { Cap { w: 86.0, h: 25.0, ..cap } };
        let tip = if at.looped.state == LoopState::Recording {
            "Stop the first layer. A loop shorter than a quarter second is discarded."
        } else {
            "Stop the loop and keep its layers. Play Loop starts it from the beginning."
        };
        let top = plan.panel.y0 + key.h * 0.72;
        if labelled(p, xs[2], top, key, "STOP LOOP", "STOP LOOP", tip).clicked() {
            asks.push(Ask::Loop(LoopAsk::Stop));
        }
        let x = xs[2];
        // Leave space for the exit cue below the two caps in a small window.
        let face_y = if p.big { y } else { y - 2.0 };
        let rect = Rect::from_center_size(p.pen.p(x, face_y), vec2(key.w, key.h) * p.k);
        let resp = p.ui.interact(rect, p.press_id(x, y, "SET UP"), Sense::click());
        p.ivory_cap(rect, &resp, true, open, false);
        p.lamp(x - key.w * 0.35, face_y, open, 4.0);
        p.ink_as(x + key.w * 0.08, face_y, key.px, "SET UP", IVORY_INK, Lay::Middle);
        p.focus(&resp);
        resp.widget_info(|| WidgetInfo::selected(Role::Button, true, open, "SET UP"));
        resp.on_hover_text(if open { "Close Set Up" } else { setup_tip })
    } else {
        p.press(xs[2], y, cap, &Press::new("SET UP", setup_tip).lamp(open))
    };
    if setup.clicked() {
        asks.push(Ask::SetUp(!open));
    }
    let warning = "PATCH stops. LEAVE STAGE keeps it running.";
    let (cue, tip) = match at.on_leave {
        OnLeave::Panel => (None, "Back to the front panel"),
        OnLeave::CancelStart => (Some("Cancels start"), "Return to the panel and cancel the pending mode"),
        OnLeave::KeepMode => (Some("Mode continues"), warning),
    };
    let leave = p.press(xs[3], y, cap, &Press::new(plan.leave, tip).says("LEAVE STAGE"));
    if let Some(cue) = cue {
        // The news row may already carry a warning. Use the space below
        // the exit instead, clear of both clocks and the edge of PANIC.
        let right = plan.panic[0] - plan.panic[2] * 0.5 - plan.margin * 0.3;
        let x = xs[3].min(right - p.wide(cue, cap.px) / 2.0);
        p.say(x, under + 1.0, cap.px, xs[3] - xs[1], cue, KORG_ORANGE, Lay::Middle, tip);
    }
    if at.on_leave == OnLeave::KeepMode && spare_line && (leave.hovered() || leave.has_focus()) {
        fitted(p, left, plan.news.0, plan.news.1, LEAST, room, warning, KORG_ORANGE, Lay::Left);
    }
    if leave.clicked() {
        asks.push(Ask::Leave);
    }
    let [x, y, w, h, px] = plan.panic;
    if p.panic(x, y, w, h, px).clicked() {
        asks.push(Ask::Panic);
    }
}

/// What the loop's one button does next: its print, its name and its tip.
fn loop_words(s: &LoopStatus) -> (&'static str, &'static str, &'static str) {
    match s.state {
        LoopState::Empty => ("LOOP", "START LOOP", "Record what is played next, and repeat it from the second press. It acts as you press, not as you let go"),
        LoopState::Recording => ("CLOSE LOOP", "CLOSE LOOP", "The loop ends here and plays from its beginning"),
        LoopState::Playing => ("ADD LAYER", "ADD LAYER", "Record what is played next on top of the loop"),
        LoopState::Overdubbing => ("END LAYER", "END LAYER", "Stop recording this layer. The loop plays on"),
        LoopState::Stopped => ("PLAY LOOP", "PLAY LOOP", "Play the loop from its beginning"),
    }
}

/// Where the loop is, in few words.
fn loop_time(s: &LoopStatus) -> Option<String> {
    match s.state {
        LoopState::Empty => None,
        LoopState::Recording if s.waiting => Some("on the beat".into()),
        LoopState::Recording => Some(format!("{:.1} s", s.position_s)),
        LoopState::Playing | LoopState::Overdubbing if s.length_s >= 100.0 => Some(format!("{:.0} of {:.0}", s.position_s, s.length_s)),
        LoopState::Playing | LoopState::Overdubbing => Some(format!("{:.1} of {:.1}", s.position_s, s.length_s)),
        LoopState::Stopped => Some("stopped".into()),
    }
}

// ----- what to do now --------------------------------------------------------------------------

/// The order rows, and the lines that take the two ways in to the face, each through a switch that
/// closes when its input has come.
fn orders(p: &Page<'_>, plan: &Plan, at: &Player, asks: &mut Vec<Ask>) {
    let rows = words::rows(at);
    let middle = (plan.rows[0] + plan.rows[1]) / 2.0;
    if let Trouble::Refused { dismiss, lines, .. } = &at.trouble {
        return refusal(p, plan, &rows[0], &lines.join("\n"), *dismiss, asks);
    }
    let ys = if rows.len() == 1 { vec![middle] } else { plan.rows.to_vec() };
    let split = plan.split();
    let join = split - plan.order * 0.8;
    let mut joined = false;
    for (row, y) in rows.iter().zip(ys) {
        let lamped = row.way != Way::None && at.trouble == Trouble::None;
        let x = plan.left() + if lamped { plan.order * 0.62 } else { 0.0 };
        if lamped {
            let on = match row.way {
                Way::Keys => !at.held.is_empty(),
                _ => row.closed == Some(true),
            };
            p.lamp(plan.left() + plan.lamp, y, on, plan.lamp);
        }
        // What may be done too is said smaller, so there is one thing to do first.
        let secondary = if at.analog.is_some() { Way::Keys } else { Way::Voice };
        let px = if row.way == secondary { plan.order * 0.66 } else { plan.order };
        let ink = match row.tells {
            Tells::Notes => KORG_ORANGE,
            Tells::Offer => SILK_SOFT,
            Tells::Order | Tells::Fact => SILK,
        };
        let (a, b) = (join - plan.order * 1.5, join - plan.order * 0.8);
        let room = if row.closed.is_some() { a - plan.order * 0.5 } else { split - plan.margin } - x;
        let end = fitted(p, x, y, px, plan.line, room, &row.text, ink, Lay::Left);
        if let Some(closed) = row.closed {
            let wire = |a: (f32, f32), b: (f32, f32)| if row.needed { stroke(p, a, b, SILK_SOFT) } else { dashes(p, a, b, SILK_SOFT) };
            wire((p.across(end.right()) + plan.order * 0.3, y), (a, y));
            contact(p, plan, (a, b), y, closed);
            wire((b, y), (join, y));
            if y != middle {
                wire((join, y), (join, middle));
            }
            joined = true;
        }
        let under = y + plan.under;
        let mut x = x;
        if row.way == Way::Voice && at.voice.is_some() && !at.waiting_for_audio() {
            x += voice_bar(p, plan, x, under, at) + plan.line * 0.7;
        }
        let check_return = row.line == words::QUIET_RETURN;
        fitted(p, x, under, plan.line, LEAST, split - plan.margin - x, &row.line, if check_return { SILK } else { SILK_SOFT }, Lay::Left);
    }
    if joined {
        stroke(p, (join, middle), (split, middle), SILK_SOFT);
        p.flow((join + split) / 2.0, middle);
    }
}

/// A switch from `a` to `b`: closed it is the line, open its lever stands up.
fn contact(p: &Page<'_>, plan: &Plan, (a, b): (f32, f32), y: f32, closed: bool) {
    let tip = if closed { (b, y) } else { (a + (b - a) * 0.88, y - (b - a) * 0.48) };
    stroke(p, (a, y), tip, SILK);
    for x in [a, b] {
        p.pen.painter.circle(p.pen.p(x, y), plan.lamp * 0.42 * p.k, PANEL, Stroke::new(hair(p), SILK));
    }
}

/// The voice against its gate: grey under it, white over it. Gives its width.
fn voice_bar(p: &Page<'_>, plan: &Plan, x: f32, y: f32, at: &Player) -> f32 {
    let Vec2 { x: w, y: h } = plan.voice;
    let share = |db: f32| (db - VOICE_DB.0) / (VOICE_DB.1 - VOICE_DB.0);
    let db = at.voice.unwrap_or(VOICE_DB.0);
    let cell = Cell::new(x, y - h / 2.0, x + w, y + h / 2.0);
    slot(p, cell, Some(share(db)), if db >= 0.0 { WHITE } else { GREY });
    let gate = x + w * share(0.0);
    stroke(p, (gate, y - h), (gate, y + h), SILK);
    let says = if db >= 0.0 { "The voice is over the gate" } else { "The voice is under the gate" };
    p.named(p.pen.rect(cell.x0, cell.y0, cell.x1, cell.y1), says, "The mark is the gate. SENSITIVITY moves it");
    w
}

/// A refusal or an alarm in the orders' place, `whole` for a screen reader and under the pointer.
fn refusal(p: &Page<'_>, plan: &Plan, row: &Row, whole: &str, dismiss: bool, asks: &mut Vec<Ask>) {
    let (left, right) = (plan.left(), plan.split() - plan.margin);
    let bottom = plan.controls - plan.margin * 0.4;
    // An alarm is no mode's name: it has its own colour, and its text the page's brightest.
    let alarm = matches!(row.text.as_str(), "WARNING" | "LEVEL GUARD");
    let (head_ink, body_ink) = if alarm { (WARN_ORANGE, SILK) } else { (SILK, SILK_SOFT) };
    // Settings cannot restore fine values. Keep that shortcut for input and port problems,
    // including a simultaneous connection warning, and for an alarm that names a setting.
    // The System Settings are not the app's.
    let settings = if dismiss { whole != RETURN_SKIPPED } else { whole.replace("System Settings", "").contains("Settings") };
    let buttons = usize::from(dismiss) + usize::from(settings);
    let foot = bottom - if buttons > 0 { plan.change.h + plan.margin * 0.25 } else { 0.0 };
    let high = |px: f32| lines(p, px, right - left, &row.line, SILK).size().y / p.k;
    // The longest take the title's room too, before their letters are under the least.
    let sizes = [1.0, 0.92, 0.84, 0.76, 0.68].map(|s| (0.8, (plan.line * s).max(LEAST))).into_iter().chain([(0.5, LEAST)]);
    let places = sizes.map(|(title, px)| (title, px, plan.head + plan.order * (0.9 * title - if title < 0.8 { 0.08 } else { 0.0 }), plan.order * 0.775 * title));
    let places: Vec<_> = places.collect();
    let fits = places.iter().find(|(_, px, y, under)| high(*px) <= foot - y - under);
    let (title, px, y, under) = *fits.unwrap_or(&places[places.len() - 1]);
    let cap = Cap { w: plan.change.w * 1.08, ..plan.change };
    let gap = plan.margin * 0.6;
    // The longest of all has the buttons' room as well, and they stand after the title.
    let beside = buttons > 0 && fits.is_none();
    let room = right - left - if beside { (cap.w + gap) * buttons as f32 } else { 0.0 };
    fitted(p, left, y, plan.order * title, plan.line, room, &row.text, head_ink, Lay::Left);
    // Once the buttons move beside the title, measure the ink against the
    // divider again. The last line's trailing whitespace needs no room.
    if fits.is_some() || lines(p, px, right - left, &row.line, SILK_SOFT).mesh_bounds.bottom() <= (plan.controls - y - under) * p.k {
        wrapped_as(p, Cell::new(left, y + under, right, bottom), px, &row.line, whole, body_ink);
    } else {
        // A combined alarm can be longer than the entire orders area. Keep the
        // full message for hover and accessibility, and leave the controls clear.
        let area = p.pen.rect(left, y + under, right, bottom);
        let mut job = line_job(p, px, right - left, &row.line, body_ink);
        job.wrap.max_rows = ((bottom - y - under) / (px * 1.32)).floor().max(1.0) as usize;
        let galley = p.pen.painter.layout_job(job);
        let rect = Rect::from_min_size(area.min, galley.size()).intersect(area);
        p.pen.painter.with_clip_rect(area).galley(area.min, galley, body_ink);
        p.named(rect, whole, whole);
    }
    let across = (cap.w + gap) * buttons as f32 - gap;
    let (x, y) = if beside { (right - across, y) } else { (left, bottom - cap.h / 2.0) };
    if dismiss && labelled(p, x + cap.w / 2.0, y, cap, "DISMISS", "DISMISS", "It has been read").clicked() {
        asks.push(Ask::Dismiss);
    }
    if settings {
        let x = x + across - cap.w / 2.0;
        if labelled(p, x, y, cap, "SETTINGS", "SETTINGS", "The microphone, the synth's input and the ports").clicked() {
            asks.push(Ask::Settings);
        }
    }
}

// ----- the way out -----------------------------------------------------------------------------

/// Where the way out stands: the middles of the three panels' rows, of the line on to the jack and of the
/// word under it, the panels' triangles from base to tip and half their height, and the line they meet in.
struct Lines {
    rows: [f32; 3],
    line: f32,
    note: f32,
    tri: (f32, f32),
    half: f32,
    bus: f32,
}

/// The three panels through their volumes to the synth's jack, and in VOCODER the words to theirs. The
/// two lines never meet.
fn way_out(p: &Page<'_>, plan: &Plan, cell: Cell, at: &Player, asks: &mut Vec<Ask>) {
    let speaks = at.mode == StageMode::Vocoder;
    let px = plan.small;
    let y = |share: f32| cell.y0 + cell.h() * share;
    let left = cell.x0 + plan.margin;
    let bus = plan.edge(7);
    let (rows, line, note, step) = if speaks { ([0.09, 0.235, 0.38], 0.515, 0.62, 0.145) } else { ([0.13, 0.345, 0.56], 0.765, 0.89, 0.215) };
    let way = Lines {
        rows: rows.map(y),
        line: y(line),
        note: y(note),
        tri: (left + p.wide("CENTER", px) + px, bus - px * 0.5),
        half: cell.h() * step * 0.42,
        bus,
    };
    for (name, y) in super::activity::PANEL_NAMES.iter().zip(way.rows) {
        p.ink_as(left, y, px, name, if at.linked { SILK } else { FAINT }, Lay::Left);
    }
    panels_out(p, plan, cell, &way, at);
    if speaks {
        let foot = y(0.695);
        p.pen.rule(cell.x0, foot, cell.x1, foot);
        let y = (foot + cell.y1) / 2.0;
        let cap = Cap { h: plan.change.h.min((cell.y1 - foot) * 0.7), ..plan.change };
        let end = p.across(p.ink_as(left, y, px, "WORDS", SILK, Lay::Left).right());
        // Under the triangles' bases, or nearer where the name needs the room.
        let jack = if p.big { way.tri.0 + px } else { end + px * 1.2 };
        stroke(p, (end + px * 0.4, y), (jack, y), SILK_SOFT);
        p.pen.jack_face(jack, y, false);
        let from = jack + px * 1.1;
        let right = cell.x1 - plan.margin;
        let room = right - cap.w - px * 0.5 - from;
        let rows = at.monitor_rows(p, room);
        let tip = at.monitor_tip();
        let ups: &[f32] = if rows.len() == 1 { &[0.0] } else { &[-0.55, 0.55] };
        for (row, up) in rows.iter().zip(ups) {
            let size = if rows.len() == 1 { (px * (0.985 * room / p.wide(row, px)).min(1.0)).max(LEAST) } else { LEAST };
            p.say(from, y + up * LEAST, size, room, row, KORG_ORANGE, Lay::Left, &tip);
        }
        if labelled(p, right - cap.w / 2.0, y, cap, "OUTPUT", "CHANGE WHERE THE WORDS PLAY", &tip).clicked() {
            asks.push(Ask::Words(at.words.next()));
        }
    }
}

/// PATCH's face and way out in one: a row for each panel, its volume a knob that stands in the line to the
/// jack.
fn patch_out(p: &Page<'_>, plan: &Plan, cell: Cell, at: &Player, asks: &mut Vec<Ask>) {
    let y = |share: f32| cell.y0 + cell.h() * share;
    let (left, px) = (cell.x0 + plan.margin, plan.legend);
    let r = plan.knob.2 * 1.15;
    let (x, bus) = (plan.edge(7), plan.edge(8));
    let way = Lines {
        rows: [0.15, 0.4, 0.65].map(y),
        line: y(0.86),
        note: y(0.94),
        tri: (x + r * 1.55, bus - plan.small * 0.5),
        half: r * 0.6,
        bus,
    };
    for (i, (name, y)) in super::activity::PANEL_NAMES.iter().zip(way.rows).enumerate() {
        let v = at.set.volumes[i];
        let ink = if at.linked { SILK } else { FAINT };
        // As the panel's own dial reads it, 0 to 10, in the mixer's own steps.
        let reads = |v: f32| format!("{:.1}", v / 12.7);
        p.ink_as(left, y - px * 0.62, px, name, ink, Lay::Left);
        p.ink_as(left, y + px * 0.62, px, &reads(v), ink, Lay::Left);
        let says = format!("{name} VOLUME");
        let tip = if at.plays == Plays::AgentsMode {
            "Changing this volume takes control from the assistant."
        } else {
            "How loud this panel is in the patch"
        };
        let turn = Turn { x, y, r: r / p.part(1.0), says: &says, ready: at.linked, tip };
        asks.extend(p.knob(turn, v, Range { low: 0.0, high: 127.0, start: 100.0 }, &PLAIN, reads).map(|v| Ask::Volume(i, v)));
    }
    panels_out(p, plan, cell, &way, at);
}

/// Each panel's triangle, as full as its volume lets it through, why a shut one is shut, and the line of
/// the open ones to the synth's jack, with one level that only the synth's own input may fill.
fn panels_out(p: &Page<'_>, plan: &Plan, cell: Cell, way: &Lines, at: &Player) {
    let linked = at.linked;
    let small = plan.small.max(LEAST);
    let px = plan.small;
    let ((tri, tip), half, bus) = (way.tri, way.half, way.bus);
    let right = cell.x1 - plan.margin;
    let after = bus + px * 0.6;
    let is_open = |i: usize| linked && at.sent[i].on && at.sent[i].volume > 0.0;
    // Three panels shut for one reason have it once.
    let one = (0..3).all(|i| !is_open(i) && at.shut[i].is_some() && at.shut[i] == at.shut[0]);
    let mut first = None;
    for (i, (name, y)) in super::activity::PANEL_NAMES.iter().zip(way.rows).enumerate() {
        stroke(p, (tri - px * 0.6, y), (tri, y), SILK_SOFT);
        let points = |share: f32| {
            let (x, h) = (tri + (tip - tri) * share, half * (1.0 - share));
            vec![p.pen.p(tri, y - half), p.pen.p(x, y - h), p.pen.p(x, y + h), p.pen.p(tri, y + half)]
        };
        let volume = at.sent[i].volume.min(0.999);
        if is_open(i) {
            // Half the volume fills half of it.
            p.pen.painter.add(Shape::convex_polygon(points(1.0 - (1.0 - volume).sqrt()), WHITE, Stroke::NONE));
        }
        let [a, _, _, b] = points(0.0)[..] else { unreachable!() };
        p.pen.painter.add(Shape::closed_line(vec![a, p.pen.p(tip, y), b], Stroke::new(hair(p), SILK_SOFT)));
        let mut says = if linked { format!("{name} shut") } else { format!("{name} disconnected") };
        if is_open(i) {
            stroke(p, (tip, y), (bus, y), SILK_SOFT);
            first = first.or(Some(y));
            says = format!("{name} open, mixer set to {:.1} of 10", 10.0 * at.sent[i].volume);
        } else if linked {
            let ends = right + plan.margin * 0.5;
            let why = at.shut[i].filter(|_| !one || i == 1).map(|why| why.says(one));
            let whole = why.map(|why| format!("SHUT, {why}")).filter(|text| !one && after + p.wide(text, small) <= ends);
            let shut = p.across(p.ink_as(after, y, small, whole.as_deref().unwrap_or("SHUT"), SILK_SOFT, Lay::Left).right());
            if let Some(why) = why {
                says = format!("{name} shut, {why}");
                let beside = shut + small;
                if one && beside + p.wide(why, small) <= ends {
                    p.ink_as(beside, y, small, why, SILK_SOFT, Lay::Left);
                } else if whole.is_none() {
                    // Under it, where the row is high enough for that: PATCH's.
                    wrapped(p, Cell::new(after, y + small * 0.6, ends, y), small, why, SILK_SOFT);
                }
            }
        }
        p.named(p.pen.rect(tri, y - half, tip, y + half), &says, &says);
    }
    if let Some(y) = first {
        stroke(p, (bus, y), (bus, way.line), SILK_SOFT);
    }

    let y = way.line;
    let name = p.across(p.ink_as(right, y, px, "SYNTH", if linked { SILK } else { FAINT }, Lay::Right).left());
    let jack = name - px * 0.9;
    stroke(p, (bus, y), (jack, y), SILK_SOFT);
    p.pen.jack_face(jack, y, false);
    let (x0, x1) = (bus + px, jack - px * 1.4);
    // WEIRD's dials can move with all three panels shut. Label the
    // controller settings and the independent audio reading separately.
    let label_sources = linked && at.mode == StageMode::Weird && at.view == View::Face;
    if label_sources {
        let mid = (cell.x0 + plan.margin + bus) * 0.5;
        p.say(mid, way.note, small, bus - cell.x0 - plan.margin, "MIDI MIXER", SILK, Lay::Middle,
            "Each triangle shows a MIDI volume setting. Check SYNTH INPUT for the synth's sound.");
    }
    match at.sound.filter(|_| linked) {
        Some(db) => {
            let bar = Cell::new(x0, y - plan.bar / 2.0, x1, y + plan.bar / 2.0);
            slot(p, bar, Some((db - SOUND_DB.0) / (SOUND_DB.1 - SOUND_DB.0)), WHITE);
            let mut area = p.pen.rect(bar.x0, bar.y0, bar.x1, bar.y1);
            if label_sources {
                area = area.union(p.ink_as((x0 + x1) * 0.5, way.note, small, "SYNTH INPUT", SILK, Lay::Middle));
            }
            let says = format!("Synth input, {db:.0} dBFS peak");
            p.named(area, &says, &says);
        }
        None if linked => {
            let whole = "NO SYNTH AUDIO: choose it in SET UP";
            let says = if p.wide(whole, small) <= right - x0 { whole } else { "NO SYNTH AUDIO" };
            p.say(x0, way.note, small, right - x0, says, SILK, Lay::Left, "The app hears nothing from the synth. Open SET UP, press SETTINGS and choose the synth's input.");
        }
        None => {}
    }
}

/// `text` as one row where that fits, or broken between its words where the halves are most alike.
fn in_two(p: &Page<'_>, text: &str, px: f32, room: f32) -> Vec<String> {
    if p.wide(text, px) <= room {
        return vec![text.to_owned()];
    }
    let halves = text.match_indices(' ').map(|(i, _)| (text[..i].to_owned(), text[i + 1..].to_owned()));
    let widest = |(a, b): &(String, String)| p.wide(a, px).max(p.wide(b, px));
    halves.min_by(|a, b| widest(a).total_cmp(&widest(b))).map_or_else(|| vec![text.to_owned()], |(a, b)| vec![a, b])
}

// ----- the controls ----------------------------------------------------------------------------

const PLAIN: [&str; 11] = [""; 11];

/// A knob with its name over it and its value under it.
#[allow(clippy::too_many_arguments)]
fn knob(p: &Page<'_>, plan: &Plan, x: f32, name: &str, v: f32, range: Range, reads: &str, ready: bool, tip: &str) -> Option<f32> {
    let (title, y, r, value) = plan.knob;
    let ink = if ready { SILK } else { FAINT };
    p.ink_as(x, title, plan.legend, name, ink, Lay::Middle);
    p.ink_as(x, value, plan.legend, reads, ink, Lay::Middle);
    p.knob(Turn { x, y, r: r / p.part(1.0), says: name, ready, tip }, v, range, &PLAIN, |_| reads.to_owned())
}

/// The mode's own controls over the first three buttons; SLOPPY and SENSITIVITY always over the next two.
/// A place the mode has nothing for stays plain panel. What only shows is on the face.
fn controls(p: &Page<'_>, plan: &Plan, at: &Player, asks: &mut Vec<Ask>) {
    let set = &at.set;
    let x = |i: usize| plan.centre(i);
    match at.mode {
        StageMode::Vocoder => {
            for (i, dial) in [0, 2, 1].into_iter().enumerate() {
                let (d, v) = (DIALS[dial], f32::from(set.voice.values()[dial]));
                let range = Range { low: f32::from(d.lowest), high: 100.0, start: f32::from(VoiceMix::default().values()[dial]) };
                let reads = if d.lowest < 0 && v != 0.0 { format!("{v:+.0}") } else { format!("{v:.0}") };
                asks.extend(knob(p, plan, x(i), d.label, v, range, &reads, true, d.hint).map(|v| Ask::Voice(dial, v)));
            }
        }
        StageMode::Talkbox => {
            let names = ["1", "2", "3"];
            asks.extend(switch(p, plan, x(0), "PANELS", &names, set.talkbox_panels.clamp(1, 3) - 1, true).map(|i| Ask::Panels(i + 1)));
        }
        StageMode::Sing => {
            let at = SingScale::ALL.iter().position(|s| *s == set.key.scale).unwrap_or(0);
            asks.extend(switch(p, plan, x(0), "KEY", &["NONE", "MAJOR", "MINOR", "AUTO"], at, false).map(|i| Ask::SingKey(SingKey { scale: SingScale::ALL[i], ..set.key })));
            asks.extend(switch(p, plan, x(1), "CHORDS", &["STEADY", "QUICK"], usize::from(set.quick), false).map(|i| Ask::Quick(i == 1)));
            asks.extend(switch(p, plan, x(2), "PITCH", &["AS SUNG", "EXACT"], usize::from(set.corrected), false).map(|i| Ask::Corrected(i == 1)));
        }
        StageMode::Witness => {
            if let Some([l, c, r]) = at.witness_scale {
                use ps3300_core::codec::SelectorEnum;
                let labels = format!("LEFT {}    CENTER {}    RIGHT {}", l.label(), c.label(), r.label());
                p.ink(x(2), plan.knob.0, plan.legend, &labels);
                if l == c && l == r {
                    p.ink(x(2), plan.knob.1, plan.legend, "SCALE matches across all three panels");
                } else {
                    p.ink_as(x(2), plan.knob.1, plan.legend, "Match SCALE for close thirds", KORG_ORANGE, Lay::Middle);
                }
            }
            p.ink(x(2), plan.knob.3, plan.legend, "Release keys, then press PATCH to stop");
            return;
        }
        StageMode::Chirp => {
            if at.owns_chirp() {
                let size = set.chirp_chord_size;
                asks.extend(switch(p, plan, x(0), "GESTURE", &["SPEED", "CHORD SIZE"], usize::from(size), false)
                    .map(|i| Ask::ChirpChordSize(i == 1)));
                let (top, y, r, below) = plan.knob;
                let width = x(2) - x(1);
                let n = at.held.len();
                let keys = n.to_string();
                let energy = at.energy.map_or_else(|| "-".into(), |e| format!("{:.0}%", 100.0 * e));
                for (i, title, value, tip) in [
                    (1, "HELD KEYS", keys, "Distinct keys on the instrument and the screen together"),
                    (2, "ENERGY", energy, "The character follows your gesture gradually. Its energy steers the next syllable."),
                ] {
                    let w = width * 0.92;
                    fitted(p, x(i), top, plan.legend, LEAST, w, title, SILK, Lay::Middle);
                    let display = p.pen.rect(x(i) - w / 2., y - r * 0.7, x(i) + w / 2., y + r * 0.7);
                    p.pen.painter.rect_filled(display, 2. * p.k, Color32::from_gray(12));
                    fitted(p, x(i), y, plan.legend * 1.5, LEAST, w * 0.92, &value,
                        if n == 0 { SILK_SOFT } else { KORG_ORANGE }, Lay::Middle);
                    let name = if i == 2 { "CHARACTER ENERGY" } else { title };
                    p.named(display, &format!("{name} {value}"), tip);
                }
                let hint = if size { "1 CALM   3+ WILD" } else { "TRY CHORD SIZE" };
                fitted(p, (x(1) + x(2)) / 2., below, plan.small, LEAST, width * 1.9, hint, SILK_SOFT, Lay::Middle);
            }
        }
        StageMode::Off | StageMode::Sentence | StageMode::Movement => return,
        StageMode::Weird | StageMode::Voice | StageMode::Match | StageMode::Robot => {}
    }
    let reads = if set.sloppy_pct > 0.0 { format!("{:.0}", set.sloppy_pct) } else { "OFF".into() };
    let tip = "How differently each key comes out, and how far the knobs drift. At 0 every key is exact";
    asks.extend(knob(p, plan, x(3), "SLOPPY", set.sloppy_pct, Range { low: 0.0, high: 100.0, start: 50.0 }, &reads, true, tip).map(Ask::Sloppy));
    let tip = "Raise it until the bar passes its mark when you talk";
    let range = Range { low: -12.0, high: 12.0, start: START_SENSITIVITY_DB };
    asks.extend(knob(p, plan, x(4), "SENSITIVITY", set.sensitivity_db, range, &format!("{:+.0} dB", set.sensitivity_db), true, tip).map(Ask::Sensitivity));
}

impl Player {
    fn waiting_for_audio(&self) -> bool {
        use ps3300_core::policy::SpreadPhase::{Missing, Stale};
        self.spread.is_some_and(|s| matches!(s.phase, Missing | Stale))
    }

    fn owns_chirp(&self) -> bool {
        self.mode == StageMode::Chirp && self.linked && self.plays_here
            && self.plays == Plays::Person && self.trouble == Trouble::None
    }

    /// Keep both counts on the same published tick. A job can still show the
    /// previous performance for a moment after a key or character changes.
    pub(super) fn live_phrase(&self, job: impl FnOnce() -> Option<serde_json::Value>) -> Option<(u64, u64)> {
        if !self.owns_chirp() || self.view != View::Face || self.setup.is_some() || self.set.pending_character.is_some() {
            return None;
        }
        let lead = self.held.iter().max()?;
        let selected = self.set.characters.get(self.set.character?)?;
        let job = job()?;
        let c = &job["live"]["character"];
        if job["state"] != "running" || c["playing"] != true || c["name"] != selected.as_str()
            || c["hold_phrase"] != self.set.chirp_chord_size || c["key"] != *lead || c["held_keys"] != self.held.len()
        {
            return None;
        }
        Some((c["phrases"].as_u64()?, c["syllables"].as_u64()?))
    }
}

/// Share the key view's routing and its uncertainty. A long chord gets
/// a count with its full list under the pointer and in accessibility.
fn custom_activity(p: &Page<'_>, plan: &Plan, run: &CustomRun) {
    let left = plan.left();
    let room = plan.split() - plan.margin - left;
    let y = |f| plan.controls + (plan.modes - plan.controls) * f;
    let px = plan.small.max(LEAST);
    let changes = if run.changes == 1 { "1 change to the sound".into() } else { format!("{} changes to the sound", run.changes) };
    p.say(left, y(0.19), px, room * 0.46, &run.elapsed, SILK, Lay::Left, "Run time and scheduled length");
    p.say(left + room, y(0.19), px, room * 0.52, &changes, SILK_SOFT, Lay::Right, "How many times this run has asked for a knob or a switch to move");
    let keys = match run.keys {
        Ok(keys) => keys,
        Err((why, detail)) => {
            p.say(left, y(0.65), plan.line, room, why, WARN_ORANGE, Lay::Left, detail);
            return;
        }
    };
    let column = room / 3.0;
    for (i, (panel, bits)) in super::activity::PANEL_NAMES.into_iter().zip(keys).enumerate() {
        let x = left + column * (i as f32 + 0.5);
        let width = column * 0.95;
        let names = super::rings::keys_in(bits).map(key_name).collect::<Vec<_>>();
        let all = if names.is_empty() { "idle".into() } else { names.join(" ") };
        let short = if p.wide(&all, plan.line) > width { format!("{} keys", names.len()) } else { all.clone() };
        let ink = if bits == 0 { SILK_SOFT } else { KORG_ORANGE };
        p.say(x, y(0.48), px, width, panel, SILK_SOFT, Lay::Middle, "Keys held on the instrument or sent to this panel");
        p.say_as(x, y(0.78), plan.line, width, &short, &format!("{panel} keys {all}"), ink, Lay::Middle, "");
    }
}

/// PATCH has no live mode controls. Use their space to teach the first
/// gesture. The same button still owns the click and the active lamp.
fn mode_guide(p: &Page<'_>, plan: &Plan, mode: StageMode) {
    let left = plan.left();
    let room = plan.split() - plan.margin - left;
    let y = |fraction| plan.controls + (plan.modes - plan.controls) * fraction;
    let title = if mode == StageMode::Off { "PLAYING GUIDE".to_owned() } else { format!("TRY {}", words::title(mode)) };
    let [first, second] = words::exercise(mode);
    let line = |at, px, text, color| fitted(p, left, y(at), px, LEAST, room, text, color, Lay::Left);
    line(0.16, plan.legend, &title, KORG_ORANGE);
    line(0.40, plan.line, first, SILK);
    line(0.60, plan.line, second, SILK);
    line(0.85, plan.small, "Modes can open the mic. PATCH stops the mode.", SILK_SOFT);
}

/// A rotary switch: a tick for each position and the one that is on in orange. `printed` has every name
/// at its tick; else the one that is on stands under it. A press goes on to the next.
fn switch(p: &Page<'_>, plan: &Plan, x: f32, title: &str, names: &[&str], at: usize, printed: bool) -> Option<usize> {
    let (title_y, y, r, value) = plan.knob;
    p.ink(x, title_y, plan.legend, title);
    let c = p.pen.p(x, y);
    let span = 45.0 * (names.len() - 1) as f32;
    let deg = |i: usize| -span / 2.0 + 45.0 * i as f32;
    let resp = p.ui.interact(Rect::from_center_size(c, Vec2::splat(2.2 * r * p.k)), p.ui.scope_id().with(("play", title)), Sense::click());
    // With names round it the cap is smaller, so that they stand clear of the title.
    let cap = if printed { r * 0.74 } else { r };
    let (y, c) = if printed { (y + r * 0.2, c + vec2(0.0, r * 0.2 * p.k)) } else { (y, c) };
    for (i, name) in names.iter().enumerate() {
        let d = faces::direction(deg(i));
        let ink = if i == at { super::stage_parts::SELECTED } else { SILK };
        let tick = p.pen.l(6.0);
        p.pen.painter.line_segment([c + d * (cap * p.k + tick * 0.7), c + d * (cap * p.k + tick * 1.7)], Stroke::new(hair(p), ink));
        if printed {
            let at = d * (cap + tick / p.k * 2.0 + plan.small * 0.62);
            p.ink_as(x + at.x * 1.06, y + at.y, plan.small, name, ink, Lay::Middle);
        }
    }
    p.pen.selector_cap(x, y, cap / p.part(1.0), (deg(at) - 90.0).to_radians(), resp.hovered() || resp.has_focus());
    p.focus(&resp);
    let reads = if printed { ["LEFT", "LEFT, CENTER", "ALL THREE"].get(at).copied().unwrap_or_default() } else { names[at] };
    p.ink_as(x, value, if printed { plan.small } else { plan.legend }, reads, super::stage_parts::SELECTED, Lay::Middle);
    resp.widget_info(|| WidgetInfo { current_text_value: Some(names[at].to_owned()), ..WidgetInfo::labeled(Role::ComboBox, true, title) });
    if title == "GESTURE" {
        resp.clone().on_hover_text("Click to switch. Speed follows how you play. Chord size follows the number of different keys you hold. One is calm, two are in the middle, three or more are wild.");
    }
    resp.clicked().then_some((at + 1) % names.len())
}

// ----- the modes and the keys ------------------------------------------------------------------

fn is_white(key: u8) -> bool {
    [0, 2, 4, 5, 7, 9, 11].contains(&(key % 12))
}

/// The nine modes, each over three white keys, and over them what a voice adds: the title on a bracket
/// over the eight it is about, and a word on a bracket of its own under that.
fn modes(p: &Page<'_>, plan: &Plan, at: &Player, asks: &mut Vec<Ask>) {
    let white = plan.white();
    let (y, cap) = plan.mode;
    let guide = at.mode == StageMode::Off && at.view == View::Face && at.setup.is_none()
        && at.linked && at.trouble == Trouble::None && at.plays == Plays::Person;
    let (mut hovered, mut focused) = (None, None);
    let mut new_focus = false;
    for (i, w) in WORDS.iter().enumerate() {
        let name = words::title(w.mode);
        let agent_run = at.plays == Plays::AgentsMode;
        // An unlisted policy has no matching lamp. PATCH is the way out.
        let on = at.mode == w.mode && !(w.mode == StageMode::Off && agent_run);
        let says = format!("MODE {name}");
        let tip = if agent_run && w.mode == StageMode::Off {
            "Take over from the assistant. PATCH sends PANIC, which stops its run and the loop.".into()
        } else if on && agent_run {
            format!("An assistant runs this mode. {}", w.hint)
        } else if on && at.analog.is_some() {
            "Speak or sing. A key sets the pitch. Release the keys before choosing PATCH to stop.".into()
        } else {
            w.hint.to_owned()
        };
        // The one that is on is asked for too: what that does goes by who runs it.
        let button = p.press(plan.centre(i), y, cap, &Press::new(&name, &tip).says(&says).lamp(on));
        if button.hovered() {
            hovered = Some(w.mode);
        }
        if button.has_focus() {
            focused = Some(w.mode);
            new_focus = button.gained_focus();
        }
        if button.clicked() {
            asks.push(Ask::Mode(w.mode));
        }
    }
    if guide {
        // A parked mouse should not mask Tab. Give the pointer priority
        // again as soon as it moves, without taking focus from the button.
        let id = p.ui.scope_id().with("stage guide keyboard");
        let moved = p.ui.input(|i| i.pointer.delta() != Vec2::ZERO);
        let keyboard = p.ui.data_mut(|d| {
            if new_focus || moved || focused.is_none() {
                d.insert_temp(id, new_focus);
            }
            d.get_temp::<bool>(id).unwrap_or_default()
        });
        let selected = if keyboard { focused } else { hovered.or(focused) };
        mode_guide(p, plan, selected.unwrap_or(StageMode::Off));
    } else if let Some(run) = &at.custom_run
        && at.setup.is_none() && at.view == View::Face && at.trouble == Trouble::None {
        custom_activity(p, plan, run);
    }
    let (title, word_y, line) = plan.adds;
    let end = |i: usize, side: f32| plan.edge(i) + side * white * 0.3;
    let px = LEAST;
    let (a, b) = (end(1, 1.0), end(WORDS.len(), -1.0));
    let text = p.ink_as((a + b) / 2.0, title, px, words::VOICE_ADDS, SILK_SOFT, Lay::Middle);
    let tick = (line - word_y) * 0.4;
    for (end, side) in [(a, p.across(text.left()) - px * 0.5), (b, p.across(text.right()) + px * 0.5)] {
        stroke(p, (end, title), (side, title), SILK_SOFT);
        stroke(p, (end, title), (end, title + tick), SILK_SOFT);
    }
    for (from, to, word) in words::BRACKETS {
        let (a, b) = (end(from, 1.0), end(to + 1, -1.0));
        p.ink_as((a + b) / 2.0, word_y, px, word, SILK_SOFT, Lay::Middle);
        stroke(p, (a, line), (b, line), SILK_SOFT);
        for end in [a, b] {
            stroke(p, (end, line), (end, line + tick), SILK_SOFT);
        }
    }
}

/// The synth's own 49 keys, the ones held in orange, and dimmed where a press here plays nothing. The key
/// under a pressed pointer is asked for in every frame, and so follows a drag.
fn keyboard(p: &Page<'_>, plan: &Plan, at: &Player, asks: &mut Vec<Ask>) {
    let whites: Vec<u8> = (KEYS.0..=KEYS.1).filter(|n| is_white(*n)).collect();
    let (x0, wide) = (plan.left(), plan.white());
    let (top, foot) = plan.whites;
    // On whole points, so every gap between two keys is as wide as the next.
    let white = |i: usize| {
        let edge = |i: usize| p.pen.p(x0 + i as f32 * wide, top).x.round();
        let gap = (plan.lamp * 0.13 * p.k).max(1.0);
        Rect::from_min_max(Pos2::new(edge(i) + gap, p.pen.p(x0, top).y), Pos2::new(edge(i + 1) - gap, p.pen.p(x0, foot).y))
    };
    let black_tip = top + (foot - top) * 0.60;
    let black = |i: usize| {
        let x = x0 + (i + 1) as f32 * wide;
        p.pen.rect(x - wide * 0.29, top, x + wide * 0.29, black_tip)
    };
    let blacks: Vec<(usize, u8)> = whites.iter().enumerate().map(|(i, n)| (i, n + 1)).filter(|(_, n)| !is_white(*n) && *n < KEYS.1).collect();
    let (linked, plays) = (at.linked, at.linked && at.plays_here);
    // Custom policies have no factory face. Follow accepted notes on
    // their read-only keyboard without feeding them back as key presses.
    let mut lit = super::rings::key_bits(&at.held);
    if let Some(CustomRun { keys: Ok([left, center, right]), .. }) = &at.custom_run {
        lit |= left | center | right;
    }
    let down = |key: u8| lit & (1u128 << key) != 0;
    let next = words::chord_cue(at).map(|(key, _)| key);
    // A key held on the synth is as bright where the page's own do not play.
    let live = |c: Color32, on: bool| if plays || linked && on { c } else { lerp_color(PANEL, c, 0.42) };
    for (i, n) in whites.iter().enumerate() {
        let (r, on) = (white(i), down(*n));
        p.pen.painter.rect_filled(r, 1.5 * p.k, live(if on { KORG_ORANGE } else { WHITE }, on));
        let lip = Rect::from_min_max(Pos2::new(r.left(), r.bottom() - 5.0 * p.k), r.max);
        p.pen.painter.rect_filled(lip, 1.5 * p.k, live(if on { Color32::from_rgb(178, 76, 28) } else { Color32::from_rgb(208, 208, 202) }, on));
        let target = Some(*n) == next;
        if n % 12 == 0 || target {
            let px = plan.small.max(LEAST);
            let x = p.across(r.center().x);
            let y = (foot - 7.0 - px * 0.6).max(if target { black_tip + px * 0.60 } else { top });
            let ink = if target {
                // A printed tag, never the orange fill reserved for a held note.
                let tag = Rect::from_center_size(p.pen.p(x, y), vec2(r.width() - 3.0 * p.k, px * 1.04 * p.k));
                p.pen.painter.rect_filled(tag, 2.0 * p.k, IVORY_INK);
                WHITE
            } else if on { Color32::BLACK } else { Color32::from_gray(70) };
            p.ink_as(x, y, px, &key_name(*n), ink, Lay::Middle);
        }
    }
    for (i, n) in &blacks {
        let dark = live(Color32::from_rgb(20, 20, 21), false);
        p.pen.painter.rect_filled(black(*i), 1.5 * p.k, dark);
        // The rim stays dark, or a black key held beside a white one held would be one shape with it.
        if down(*n) {
            p.pen.painter.rect_filled(black(*i).shrink((plan.lamp * 0.3 * p.k).max(1.5)), 1.0 * p.k, live(KORG_ORANGE, true));
        }
    }
    let area = p.pen.rect(x0, top, plan.right(), foot);
    let resp = p.ui.interact(area, p.ui.scope_id().with("play-keys"), if plays { Sense::click_and_drag() } else { Sense::hover() });
    resp.widget_info(|| WidgetInfo::labeled(Role::Button, plays, "Keyboard C3 to C7"));
    let (held, focused, pos) = p.ui.input(|i| (i.pointer.primary_down(), i.focused, i.pointer.latest_pos()));
    // A finger that was down while the keys played nothing, as a mode started or stopped, is no press
    // once they do.
    let late = p.ui.scope_id().with("play-keys-late");
    let was_late = p.ui.data(|d| d.get_temp(late).unwrap_or(false));
    let is_late = held && (!plays || was_late);
    p.ui.data_mut(|d| d.insert_temp(late, is_late));
    if plays
        && held
        && focused
        && if is_late { resp.contains_pointer() } else { resp.is_pointer_button_down_on() }
        && let Some(pos) = pos
    {
        let key = blacks.iter().find(|(i, _)| black(*i).contains(pos)).map(|(_, n)| *n);
        // A point in the gap between two keys is the key on its left.
        let key = key.or_else(|| area.contains(pos).then(|| (0..whites.len()).rev().find(|i| white(*i).left() <= pos.x).map_or(whites[0], |i| whites[i])));
        asks.extend(key.map(if is_late { Ask::Resting } else { Ask::Key }));
    }
}

/// The tonics' names, as SET UP prints them.
fn tonic_names() -> [&'static str; 12] {
    Tonic::ALL.map(Tonic::label)
}
