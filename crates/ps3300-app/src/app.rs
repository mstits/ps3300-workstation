//! The workstation window: a toolbar and VFD banner above the PS-3300 FS
//! front panel (drawn to the product photo in `front_panel`), the patch-cord
//! overlay and the XY morph pad.
//!
//! The GUI never talks to MIDI directly. Every edit goes into the shared
//! engine state and the engine worker mirrors it to the synth.
//!
//! Agents drive the same engine over MCP while someone may be playing the
//! keys, so the HUD opens with a driver strip that says when an agent, a MIDI
//! file or a measurement is using the synth.

pub(crate) mod activity;
mod signal_path;
mod sound_lab;
mod start;
mod start_check;
mod breath;
pub(crate) mod cast;
mod change_strip;
mod figures;
#[cfg(test)]
mod first_minutes_tests;
mod front_panel;
pub(crate) mod heard_return;
mod keep;
mod listen;
mod loops;
#[cfg(target_os = "macos")]
mod mac_menu;
mod movement;
mod panel_pen;
mod performances;
pub(crate) mod pick_file;
mod recorder;
mod pulse;
mod rings;
#[cfg(test)]
pub(crate) use rings::NoteOrder;
mod saved_speech;
mod say_recording;
mod scenes;
#[cfg(test)]
mod safety_tests;
mod stage;
pub(crate) mod stage_live;
mod stage_parts;
mod stage_play;
mod stage_sound;
mod stage_switch;
mod stage_view;
mod stage_wait;
mod voices;

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use eframe::egui::{self, Align2, Color32, FontId, Key, Pos2, Rect, Role, RichText, Sense, Stroke, StrokeKind, Ui, Vec2, WidgetInfo};
use ps3300_audio::AudioHub;
use ps3300_core::cables::{JackId, VirtualCable};
use ps3300_core::cc::panel as pn;
use ps3300_core::codec::{Mg1Waveform, OctaveFootage, SelectorEnum, SgWaveform};
use ps3300_core::factory;
use ps3300_core::hands::Hands;
use ps3300_core::hardware::{CcTarget, HardwarePatch, ProgramSlot};
use ps3300_core::preset::{Loaded, MotionSummary, PresetFile, PresetLibrary, PresetSummary, group_by_category};
use ps3300_core::run_mixer::ChannelUnderRun;
use ps3300_core::scala::Temperament;
use ps3300_core::semantic::FieldInfo;
#[cfg(test)]
use ps3300_core::semantic::{MIXER_FIELDS, PANEL_FIELDS};
use ps3300_core::state::SynthEngineState;
use ps3300_midi::engine::{PanicFailed, PanicPending, PanicSent, WorkerState, WorkerStatus};
use ps3300_midi::{ConnectionStatus, Engine, EngineStatus, SlotWrite, SlotWriteStep};

use crate::cables_ui::{self, CableAction, CableBay};
use crate::widgets::{self, AGENT_AMBER, APP_BG, KORG_ORANGE, LED_AMBER, LED_GREEN, LED_RED, SILK_DIM, SILK_SOFT, VFD_BG, VFD_CYAN, WARN_ORANGE};
use activity::{AgentActivity, AgentNotes, OwnRuns};
use front_panel::{DESIGN, PanelAction};

#[cfg(target_os = "macos")]
fn menu_history_blocked(ctx: &egui::Context) -> bool {
    crate::settings_ui::blocks_patch_history(ctx) && !ctx.text_edit_focused()
}

/// Window size at launch; macOS shrinks it to fit a smaller screen. The
/// snapshot tests render at this size and at `MIN_WINDOW`.
pub const DEFAULT_WINDOW: [f32; 2] = [1560.0, 980.0];
pub const MIN_WINDOW: [f32; 2] = [900.0, 600.0];
const MCP_PULSE_MS: u64 = 1500;
/// Window for the second click of a two-click action (WRITE, SEND, saver off).
const WRITE_CONFIRM_MS: u64 = 4000;
/// How long a notice stays in the HUD.
const NOTICE_MS: u64 = 4000;
/// Notices kept for the history list.
const NOTICE_HISTORY: usize = 50;
/// Status lines the HUD shows before its "Show all" toggle.
const HUD_LINES: usize = 3;
/// Repaint period: the MG and S&H LEDs blink at their rates and the driver
/// strip and progress bars move.
const FRAME: Duration = Duration::from_millis(50);
/// The recent-call banner updates in whole seconds. Only the dot pulses
/// for the first 1.5 s. A polling client must not keep the panel animating
/// for the rest of the ten-second banner. Worker events still wake it directly,
/// and the meter, recorder and PANIC have independent repaint requests.
fn panel_frame(status: &EngineStatus, agent: Option<&AgentActivity>, tool_age_ms: u64, interactive: bool) -> Duration {
    if interactive
        || agent.is_some_and(|a| a.holds_synth)
        || status.audition.is_some()
        || status.trajectory.is_some()
        || tool_age_ms < MCP_PULSE_MS
    {
        FRAME
    } else {
        Duration::from_millis(250)
    }
}

/// How soon `logic` looks again while a PANIC's answer is pending or the recorder is at work.
const PENDING_LOOK: Duration = Duration::from_millis(250);
/// How long the window waits, as it closes, for the synth to get back what an ended run owes it.
const RETURN_WAIT: Duration = Duration::from_secs(1);
/// The room the second of two toolbar rows takes, up to the end of Speaker saver. With less the toolbar
/// uses three rows, and so it does when its first row takes more than there is (`first_row_w`).
const TWO_ROW_TOOLBAR_W: f32 = 1384.0;
/// The port picker's width in two rows and in three.
const PORT_W: [f32; 2] = [160.0, 130.0];
/// Height of the driver strip at the top of the HUD.
const STRIP_H: f32 = 22.0;
/// What the driver strip keeps for ASSISTANT and its line beside a wait for an audio input.
const AGENT_ROOM: f32 = 240.0;
/// The driver strip's STOP button. A measurement stops on a PANIC as a trajectory and a MIDI
/// file do: it reads the engine's PANIC count before each note and every 20 ms between them.
const STOP_TIP: &str = "Stops everything: all notes off, the measurement, the trajectory and the MIDI file.";
/// The preset list's scroll height: the room below the toolbar less this
/// margin, held between the two bounds.
const PICKER_MARGIN: f32 = 48.0;
const PICKER_MIN_H: f32 = 200.0;
const PICKER_MAX_H: f32 = 640.0;
/// The popup frame's margins around the list.
const PICKER_FRAME: f32 = 16.0;
/// Vowel chart plot width: a quarter of the window, held between these.
const VOWEL_PLOT_MIN_W: f32 = 220.0;
const VOWEL_PLOT_MAX_W: f32 = 300.0;
/// One Voice Field key, points wide. The floor keeps a lit key readable at the minimum window.
const FIELD_CELL_MIN: f32 = 7.0;
const FIELD_CELL_MAX: f32 = 12.0;
/// Listening Glass plot width: four tenths of the window, held between these; half as tall.
const GLASS_PLOT_MIN_W: f32 = 320.0;
const GLASS_PLOT_MAX_W: f32 = 560.0;
/// The patch cords paint on a middle layer that would cross a middle-layer window, so the
/// voice views sit one layer up.
const VIEW_ORDER: egui::Order = egui::Order::Foreground;
/// The views' window titles, each with an (i) beside it for how the view is made.
const VOWEL_TITLE: &str = "Vowel chart";
const FIELD_TITLE: &str = "Voice Field";
const GLASS_TITLE: &str = "Listening Glass";

/// The picker's rows: the library, or the built-in factory set when no file in it loads (the
/// directory is empty or missing, or every file fails, and those are listed beside the set with
/// their errors), as list_presets lists them; loading falls back the same way. Each row's dropped
/// keys and load error get a warn line naming the file, the lines list_presets writes.
fn picker_rows(library: &PresetLibrary) -> Vec<PresetSummary> {
    let mut rows = library.list();
    for row in &rows {
        let file = library.dir.join(&row.file).display().to_string();
        for key in &row.dropped_keys {
            tracing::warn!("preset {file}: {key} dropped, a key this version does not take; the rest loaded");
        }
        if let Some(error) = &row.error {
            tracing::warn!("preset {file} does not load, listed with its error: {error}");
        }
    }
    if rows.iter().all(|r| r.error.is_some()) {
        rows.extend(factory::factory_summaries());
    }
    rows
}

/// One warn line per key a library file held that this version does not take, naming the file
/// and the key's JSON path: the key was dropped and the rest of the file loaded. The MCP server's
/// load_preset writes the same line, so a load from either side leaves one.
fn log_dropped_keys(loaded: &Loaded) {
    let Some(file) = &loaded.file else { return };
    for key in &loaded.dropped_keys {
        tracing::warn!("preset {}: {key} dropped, a key this version does not take; the rest loaded", file.display());
    }
}

/// Hover text for one picker row: the description, then tags and file, then the settings the
/// file holds that this version leaves out when it loads, or why it does not load.
fn picker_tip(p: &PresetSummary) -> String {
    let mut tip = p.description.clone();
    if let Some(motion) = p.motion {
        tip.push_str(if motion.note_events == 0 {
            "\n\nStarts movement immediately. Play your own keys."
        } else {
            "\n\nStarts movement with scheduled note events immediately."
        });
    }
    if !p.tags.is_empty() {
        tip.push_str(&format!("\n\nTags: {}", p.tags.join(", ")));
    }
    tip.push_str(&format!("\nFile: {}", p.file));
    if !p.dropped_keys.is_empty() {
        tip.push_str(&format!("\n\nLeft out when it loads, as this version does not use them: {}", p.dropped_keys.join(", ")));
    }
    if let Some(error) = &p.error {
        tip.push_str(&format!("\n\nThis file does not load: {error}"));
    }
    tip.trim_start().to_string()
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// The tuning correction a preset load in the window adds, per panel: the latest calibrate_tuning
/// run in this process (kept in the engine, saved or not), else the connected unit's profile in
/// `store`. The same choice load_preset makes (`profile::choose_corrections`).
fn window_corrections(engine: &Engine, store: Option<&ps3300_core::profile::ProfileStore>) -> [Option<ps3300_core::profile::PanelCorrection>; 3] {
    use ps3300_core::profile::{UnitIdentity, choose_corrections};
    let unit = engine.status().capabilities.map(|c| UnitIdentity::new(c.identity, &c.manufacturer, c.family, c.member, c.version));
    choose_corrections(engine.session_tuning(), store, unit.as_ref().map(|u| u.key.as_str()), std::time::Instant::now(), |e| {
        tracing::warn!("unit profile not read: {e}");
    })
}

fn field(table: &'static [FieldInfo], name: &str) -> &'static FieldInfo {
    table.iter().find(|f| f.name == name).unwrap_or(&table[0])
}

/// Panel silkscreen for each field.
fn silk(name: &str) -> &'static str {
    match name {
        "sg_waveform" => "WAVE FORM",
        "sg_pwm_intensity" => "PWM INTENSITY",
        "fine_cents" => "FINE",
        "coarse_semitones" => "COARSE",
        "scale" => "SCALE",
        "sg_mod_reverse" => "REVERSE",
        "sg_mod_on" | "cutoff_mod_on" | "amp_mod_on" => "ON",
        "sg_mod_mg1" => "MG1 INTENSITY",
        "sg_mod_ext" => "EXT INTENSITY",
        "cutoff" => "CUT OFF FREQ",
        "peak" => "PEAK",
        "kbd_filter_balance" => "KBD FILTER BAL",
        "expand" => "EXPAND",
        "cutoff_mod_mg1" => "MG1",
        "cutoff_mod_ext" => "EXT",
        "em_attack" => "ATTACK TIME",
        "em_decay" => "DECAY TIME",
        "em_sustain" => "SUSTAIN LEVEL",
        "em_release" => "RELEASE TIME",
        "kbd_volume_balance" => "KBD VOL BAL",
        "reso_intensity" => "RESONANCE INT",
        "reso_1" => "RESONATOR 1",
        "reso_2" => "RESONATOR 2",
        "reso_3" => "RESONATOR 3",
        "reso_mg2_mod_on" => "BY MG2",
        "amp_mod" => "AMPLITUDE MOD",
        "mg1_waveform" => "WAVEFORM",
        "mg1_freq" | "mg2_freq" => "FREQUENCY",
        "ch1_on" => "CH-1 SIGNAL",
        "ch2_on" => "CH-2 SIGNAL",
        "ch3_on" => "CH-3 SIGNAL",
        "ch1_volume" => "CH-1 VOLUME",
        "ch2_volume" => "CH-2 VOLUME",
        "ch3_volume" => "CH-3 VOLUME",
        "sh_synchro" => "SYNCHRO",
        "sh_clock" => "CLOCK FREQ",
        "geg_trigger_auto" => "AUTO",
        "geg_delay" => "DELAY",
        "geg_attack" => "ATTACK",
        "geg_release" => "RELEASE",
        _ => "",
    }
}

/// Position names of a rotary selector. Built once; the panel draws them every frame.
fn selector_steps(name: &str) -> &'static [&'static str] {
    static SG: LazyLock<Vec<&'static str>> = LazyLock::new(|| SgWaveform::ALL.iter().map(|w| w.label()).collect());
    static SCALE: LazyLock<Vec<&'static str>> = LazyLock::new(|| OctaveFootage::ALL.iter().map(|w| w.label()).collect());
    static MG1: LazyLock<Vec<&'static str>> = LazyLock::new(|| Mg1Waveform::ALL.iter().map(|w| w.label()).collect());
    match name {
        "sg_waveform" => &SG,
        "scale" => &SCALE,
        "mg1_waveform" => &MG1,
        _ => &["0", "1"],
    }
}

/// Format `elapsed / total | name` as `00:04.2 / 00:12.0 | name`.
pub fn format_progress(elapsed_ms: u64, duration_ms: u64, name: &str) -> String {
    let fmt = |ms: u64| format!("{:02}:{:04.1}", ms / 60_000, (ms % 60_000) as f32 / 1000.0);
    format!("{} / {} | {}", fmt(elapsed_ms), fmt(duration_ms), name)
}

/// One control change collected during a frame.
struct Edit {
    target: CcTarget,
    cc: u8,
    value: u8,
    discrete: bool,
    label: String,
}

/// Per-frame drawing context.
struct Fx<'a> {
    /// The live patch, with each channel volume where it is set.
    live: &'a HardwarePatch,
    /// The mixer channels while a Stage mode or a policy runs.
    channels: Option<[ChannelUnderRun; 3]>,
    /// What the person keeps as it is.
    hands: Hands,
    stored: &'a HardwarePatch,
    edits: Vec<Edit>,
    actions: Vec<CableAction>,
    panel: Vec<PanelAction>,
}

/// One notice in the history list.
#[derive(Debug, Clone, PartialEq)]
struct LoggedNotice {
    at: u64,
    refused: bool,
    text: String,
}

/// Keep `text` in the history, newest first, at most `NOTICE_HISTORY`. The same text again
/// moves its time instead of filling the list (a key pressed offline, a repeated refusal).
fn log_notice(log: &mut VecDeque<LoggedNotice>, at: u64, refused: bool, text: &str) {
    if let Some(top) = log.front_mut()
        && top.text == text
    {
        top.at = at;
        return;
    }
    log.push_front(LoggedNotice { at, refused, text: text.to_string() });
    log.truncate(NOTICE_HISTORY);
}

/// One status line under the HUD's patch name, in the order they rank for the first
/// `HUD_LINES` places.
#[derive(Debug, Clone, PartialEq)]
enum HudLine {
    /// The MIDI worker down, a PANIC or a send that did not reach the synth: red, until it clears.
    Alarm(String),
    /// The last refusal: red, with a dismiss button, until the next action goes through.
    Refusal(String),
    /// Amber until the instrument connects. Details are in the tooltip.
    Offline(String, String),
    Mismatch,
    Saver(String),
    CableSteps(String),
    /// Cords to patch by hand: how many still need it, of how many.
    Cords { to_patch: usize, total: usize },
}

/// How long ago, for the notice history: "12 s", "3 min", "2 h".
fn ago(ms: u64) -> String {
    match ms / 1000 {
        s if s < 60 => format!("{s} s"),
        s if s < 3600 => format!("{} min", s / 60),
        s => format!("{} h", s / 3600),
    }
}

/// The notice history's button beside the patch name: three painted lines, lit while the list
/// is open, dim while there is nothing in it.
fn history_button(ui: &mut Ui, open: bool, any: bool) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(20.0, 18.0), Sense::click());
    let color = if open || resp.hovered() { VFD_CYAN } else if any { SILK_SOFT } else { SILK_DIM };
    let p = ui.painter();
    if open {
        p.rect_stroke(rect, 3.0, Stroke::new(1.0, VFD_CYAN), StrokeKind::Inside);
    }
    for k in 0..3 {
        let y = rect.top() + 5.0 + 4.0 * k as f32;
        p.line_segment([Pos2::new(rect.left() + 4.0, y), Pos2::new(rect.right() - 4.0, y)], Stroke::new(1.5, color));
    }
    resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, "Notice history"));
    resp.on_hover_text(format!("The last {NOTICE_HISTORY} notices, newest first"))
}

/// No synth is on the port: the amber line shows and a key says it sounded nothing. A port in
/// the MIDI mode mismatch is open, and its notes reach the synth.
fn no_synth(status: &EngineStatus) -> bool {
    !status.connection.is_connected()
}

/// The amber line while no synth answers, and its tooltip. `refusal` is why MIDI was not
/// opened when another program holds it; `None` while the window runs normally. A MIDI worker
/// that is down has its own red line instead.
fn offline_line(status: &EngineStatus, worker: &WorkerStatus, refusal: Option<String>) -> Option<HudLine> {
    if !worker.alive || !no_synth(status) {
        return None;
    }
    let scan = ps3300_midi::engine::SCAN_INTERVAL.as_secs();
    Some(match (status.midi_enabled, refusal) {
        (true, _) => HudLine::Offline(
            format!("No synth found. Turn on the PS-3300 and connect USB. You can edit and draw sounds without one. Checking every {scan} s."),
            "Save your offline patch before connecting. The window reads the current sound from the PS-3300 on connection.".to_string(),
        ),
        (false, Some(why)) => HudLine::Offline(
            "MIDI unavailable. You can edit offline while this window waits for access to the synth.".to_string(),
            format!("MIDI was not opened: {why}. This window asks again before each look for the synth."),
        ),
        (false, None) => HudLine::Offline(
            "MIDI is off in this window. Edits stay local and the keys are silent.".to_string(),
            "The app was started without MIDI. Restart it normally to reach the synth.".to_string(),
        ),
    })
}

pub struct Ps3300App {
    #[cfg(target_os = "macos")]
    menu: Option<mac_menu::Bar>,
    engine: Arc<Engine>,
    library: PresetLibrary,
    presets: Vec<PresetSummary>,
    /// The folder `presets` was listed from, so a move of the library's folder lists again.
    presets_from: PathBuf,
    selected_preset: String,
    save_name: String,
    cables: CableBay,
    defaults: HardwarePatch,
    http_port: u16,
    http_ok: bool,
    gesture_open: bool,
    last_compare_recovery: Option<u64>,
    link_panels: bool,
    start: start::Start,
    lab: sound_lab::Lab,
    keep: keep::Keep,
    movement: movement::Movement,
    show_xy: bool,
    xy: Vec2,
    /// The vowel chart and the Voice Field: read-only views, each toggled from the toolbar.
    show_vowels: bool,
    show_voice_field: bool,
    /// The Listening Glass, also read-only, and the hub whose synth input it shows.
    show_glass: bool,
    glass: listen::Glass,
    hub: Arc<AudioHub>,
    /// Stage Mode: the views and the running policy laid out for performing, in place of the panel.
    stage: bool,
    /// What Stage's page shows: SET UP open or not, and which view the figure's place holds.
    stage_page: stage_view::StagePage,
    /// The rings, one of Stage's views: whether they are open, and what they keep between frames.
    rings: rings::RingsState,
    /// The Stage switch (`StageMode::ALL`) and its sensitivity.
    stage_switch: stage_switch::StageSwitch,
    scenes: scenes::Board,
    performances: performances::Performances,
    recorder: recorder::Recorder,
    /// The loop a snapshot draws, which stands still.
    #[cfg(test)]
    pub(crate) test_loop: Option<ps3300_audio::looper::LoopStatus>,
    slot: ProgramSlot,
    write_armed: Option<(ProgramSlot, u64, u64)>,
    /// A confirmed WRITE: backing up, writing or reading back.
    slot_write: Option<SlotWrite>,
    /// Where WRITE keeps the backups; `None` refuses every WRITE.
    backups_dir: Option<PathBuf>,
    send_armed: Option<u64>,
    saver_off_armed: Option<u64>,
    notice: Option<(String, u64)>,
    /// The last refusal, shown in red until dismissed or until the next action goes through.
    refusal: Option<String>,
    /// The last `NOTICE_HISTORY` notices, newest first, and whether their list is open.
    notice_log: VecDeque<LoggedNotice>,
    show_notice_log: bool,
    /// The HUD shows every status line, not only the first `HUD_LINES`.
    hud_all: bool,
    /// The HUD lists each cord to patch, not only how many.
    show_cords: bool,
    cord_scroll_top: bool,
    /// Keys the window holds on the synth, and the computer keys down.
    held: front_panel::HeldKeys,
    /// Set when an action here ended an agent's control; leads the next notice.
    took_control: Option<String>,
    /// Last SysEx event already turned into a notice.
    seen_sysex: Option<String>,
    show_full_rationale: bool,
    own: OwnRuns,
    /// The window's own Check the sound, and what it last said.
    heard: heard_return::HeardReturn,
    agent_notes: AgentNotes,
    /// The last change asked for, the takes and the way back, under the toolbar.
    changes: change_strip::ChangeStrip,
    /// The MCP server the window's own play paths are watched through by the level guard
    /// (`guard_window_trajectory`, `guard_window_keys`): the stage server, a session of the one
    /// the HTTP thread serves. `None` (snapshot tests) plays unwatched, with a warn line.
    guard_server: Option<ps3300_mcp::Ps3300McpServer>,
    /// The window's last PANIC while the worker's answer is still to be read, once a frame.
    panic_pending: Option<PendingPanic>,
    /// Why the window's last PANIC is not known to have reached the synth. Shown in full until a
    /// later PANIC is confirmed; the notice line fades and is cut short.
    panic_problem: Option<String>,
    /// Why the window's last send (PULL, SEND, the port picker) did not reach the MIDI worker.
    /// Shown in full until a later send from the window is taken; the notice line fades.
    send_problem: Option<String>,
    /// The state the MIDI worker went down in, once logged; `None` while it runs.
    worker_down: Option<WorkerState>,
    /// The room the first of two toolbar rows takes up to Find a Sound, as the last frame measured it.
    first_row_w: f32,
    /// Snapshot tests fake the engine status and the clock.
    #[cfg(test)]
    test_status: Option<EngineStatus>,
    #[cfg(test)]
    test_now: Option<u64>,
    /// Snapshot tests fake the MIDI worker's status.
    #[cfg(test)]
    test_worker: Option<WorkerStatus>,
}

/// A PANIC sent from the window, waiting for the worker's answer. It ends when an answer is read
/// (`poll_panic`), when the worker ends before answering (read as `EndedFirst`), when a later
/// PANIC replaces it, or with the window. No answer within the limit does not end it: the window
/// says so and keeps reading, so a worker that catches up clears the warning.
struct PendingPanic {
    pending: PanicPending,
    /// The answer did not come within `PANIC_ACK_WAIT` and the window said so; a late answer
    /// is still read and shown.
    late: bool,
}

/// What the window says when the worker confirms a PANIC.
fn panic_done(sent: PanicSent, late: bool) -> String {
    let what = match sent {
        PanicSent::ToSynth => "all notes off went to the synth; trajectory and MIDI file stopped",
        PanicSent::NoSynth => "no synth connected, so no All Notes Off went out; trajectory and MIDI file stopped",
    };
    if late { format!("PANIC confirmed late: {what}") } else { format!("PANIC: {what}") }
}

/// What the window says when a PANIC is not known to have reached the synth: what to do, then what
/// happened. `panic_failed` logs the cause.
fn panic_failed_text(e: &PanicFailed) -> String {
    let happened = match e {
        PanicFailed::NoAnswer(_) => "PANIC is not confirmed, so the synth may still sound.",
        PanicFailed::PortClosed => "The connection closed during PANIC, so the synth may still sound.",
        PanicFailed::Refused(_) | PanicFailed::EndedFirst => "PANIC did not reach the synth.",
    };
    format!("{BY_HAND} {happened}")
}

/// What to do by hand when the app cannot quiet the synth.
const BY_HAND: &str = "Turn the synth's volume down by hand.";

/// The alarms as the banner lists them: what to do by hand is said once, in the first line that says
/// it, and a later line begins with what happened.
fn said_once(alarms: Vec<String>) -> Vec<String> {
    let mut said = false;
    let mut line = |text: String| {
        let rest = text.strip_prefix(BY_HAND).filter(|_| said).map(|rest| rest.trim_start().to_string());
        said |= text.starts_with(BY_HAND.trim_end_matches('.'));
        rest.unwrap_or(text)
    };
    alarms.into_iter().map(&mut line).collect()
}

/// What to do while the MIDI worker is down, and that nothing sent from the window reaches the
/// synth; `None` while it runs. The cause is for the log (`log_worker`).
fn worker_line(w: &WorkerStatus) -> Option<&'static str> {
    match w.state {
        _ if w.alive => None,
        WorkerState::Stalled => Some("Turn the synth's volume down by hand if it still sounds. The app is not reaching it. If this line stays, restart the app."),
        WorkerState::Panicked | WorkerState::NotStarted | WorkerState::Stopped | WorkerState::Running => {
            Some("Turn the synth's volume down by hand, then restart the app. The app has stopped sending to the synth.")
        }
    }
}

/// A notice as the window shows it. "Stage switch" is the name the code has for Stage's modes: the log
/// keeps it, and the pages that find a mode's trouble by it read the notice itself.
fn in_plain_words(notice: &str) -> String {
    notice.replace("Stage switch off: ", "").replace("Stage switch: ", "")
}

/// A control moved while A/B holds the stored sound.
const HEARING_STORED: &str = "You are hearing the stored sound. Click A/B at the top to go back to yours.";

/// The connection LED's colour, whether it is lit at `time`, and its text: the port's state while
/// the MIDI worker runs, and red with the worker's trouble once it has stalled or stopped, since
/// a port that reads connected then carries nothing.
fn link_light(connection: &ConnectionStatus, mode_detected: bool, worker: &WorkerStatus, time: f64) -> (Color32, bool, String) {
    let blink = (time * 3.0) as i64 % 2 == 0;
    if let Some(line) = worker_line(worker) {
        return (LED_RED, worker.state != WorkerState::Stalled || blink, line.to_string());
    }
    match connection {
        ConnectionStatus::Connected { port_name } if !mode_detected => {
            (LED_AMBER, true, format!("{port_name} open · MIDI mode unverified"))
        }
        ConnectionStatus::Connected { port_name } => (LED_GREEN, true, format!("MIDI connected: {port_name}")),
        ConnectionStatus::Disconnected => (LED_AMBER, true, "No synth connected".to_string()),
        ConnectionStatus::SingleChannelWarning { port_name } => {
            (LED_RED, blink, format!("{port_name}: the synth's Multi-channel MIDI setting does not match (Global mode, PROG 11)"))
        }
    }
}

/// Why the level guard is not watching a sound, from what `guard_window_*` returned; `None` when
/// it watches.
fn unwatched(guard: &serde_json::Value) -> Option<String> {
    (guard["watching"] != true).then(|| guard["why"].as_str().unwrap_or("the level guard did not say why").to_string())
}

/// A window with no MCP server (snapshot tests) cannot arm the level guard: its `what` plays
/// unwatched, and a warn line says so. Returns why, for the notice.
fn no_guard_server(what: &str) -> String {
    let why = "the window has no MCP server to arm the level guard through".to_string();
    tracing::warn!("level guard: the window's {what} plays unwatched: {why}");
    why
}

/// The controls `ccs` of each of `panels`, which a panel macro names: it sets them also where a mode
/// has moved one off the value the player has.
fn on_panels(panels: &[u8], ccs: &[u8]) -> Vec<(CcTarget, u8)> {
    panels.iter().flat_map(|&p| ccs.iter().map(move |&cc| (CcTarget::Panel(p), cc))).collect()
}

// egui can hold its context lock throughout a frame. Never wait for that
// lock on the MIDI worker. One outstanding wake also covers later revisions.
// Dropping the engine callback disconnects the receiver, including on exit.
fn repaint_relay(repaint: impl Fn() + Send + 'static) -> impl Fn() + Send + Sync + 'static {
    let (tx, rx) = std::sync::mpsc::sync_channel::<()>(1);
    if let Err(e) = std::thread::Builder::new().name("ps3300-repaint".into()).spawn(move || {
        while rx.recv().is_ok() {
            repaint();
        }
    }) {
        // The app schedules its own regular frames even without a wake.
        tracing::warn!("MIDI repaint relay unavailable, using periodic frames: {e}");
    }
    move || { let _ = tx.try_send(()); }
}

impl Ps3300App {
    pub fn new(data_dir: Option<&std::path::Path>, cc: &eframe::CreationContext<'_>, engine: Arc<Engine>, library: PresetLibrary, http_port: u16, http_ok: bool) -> Self {
        let ctx = cc.egui_ctx.clone();
        let pedals = ctx.clone();
        engine.set_repaint_callback(repaint_relay(move || ctx.request_repaint()));
        let scenes = scenes::Board::new(ps3300_mcp::scene_tools::desk_of(&engine), move || pedals.request_repaint());
        // The hardware is black whatever the OS theme says.
        cc.egui_ctx.set_theme(egui::Theme::Dark);
        let mut visuals = egui::Visuals::dark();
        visuals.panel_fill = APP_BG;
        visuals.window_fill = Color32::from_rgb(24, 24, 27);
        cc.egui_ctx.set_visuals_of(egui::Theme::Dark, visuals);
        let presets = picker_rows(&library);
        let presets_from = library.dir.to_path_buf();
        Self {
            #[cfg(target_os = "macos")]
            menu: None,
            engine,
            library,
            presets,
            presets_from,
            selected_preset: String::new(),
            save_name: "My Patch".into(),
            cables: CableBay::default(),
            defaults: HardwarePatch::default(),
            http_port,
            http_ok,
            gesture_open: false,
            last_compare_recovery: None,
            link_panels: false,
            start: Default::default(),
            lab: sound_lab::Lab::at(data_dir),
            keep: Default::default(),
            movement: Default::default(),
            show_xy: false,
            xy: Vec2::new(0.5, 0.5),
            show_vowels: false,
            show_voice_field: false,
            show_glass: false,
            glass: listen::Glass::default(),
            hub: AudioHub::global(),
            stage: false,
            stage_page: stage_view::StagePage::default(),
            rings: rings::RingsState::default(),
            stage_switch: stage_switch::StageSwitch::new(None),
            scenes,
            performances: Default::default(),
            recorder: recorder::Recorder::new(None),
            #[cfg(test)]
            test_loop: None,
            slot: ProgramSlot::default(),
            write_armed: None,
            slot_write: None,
            backups_dir: data_dir.map(|d| d.join("backups")),
            send_armed: None,
            saver_off_armed: None,
            notice: None,
            refusal: None,
            notice_log: VecDeque::new(),
            show_notice_log: false,
            hud_all: false,
            show_cords: false,
            cord_scroll_top: false,
            held: front_panel::HeldKeys::default(),
            took_control: None,
            seen_sysex: None,
            show_full_rationale: false,
            own: OwnRuns::default(),
            heard: Default::default(),
            agent_notes: AgentNotes::default(),
            changes: change_strip::ChangeStrip::default(),
            guard_server: None,
            panic_pending: None,
            panic_problem: None,
            send_problem: None,
            worker_down: None,
            first_row_w: 0.0,
            #[cfg(test)]
            test_status: None,
            #[cfg(test)]
            test_now: None,
            #[cfg(test)]
            test_worker: None,
        }
    }

    /// Give the Stage switch the MCP server the window's runs go through: a session of the server
    /// the HTTP thread serves, so its jobs list, its policies and its refusals are shared. The
    /// window's own trajectories and keys are watched by the level guard through it too.
    pub fn with_stage_server(mut self, server: ps3300_mcp::Ps3300McpServer) -> Self {
        // The meter and Play eligibility must see the same synth stream
        // the server will check and record, including with a custom hub.
        self.hub = server.hub().clone();
        self.lab.bind_atlas(server.atlas().clone());
        self.guard_server = Some(server.clone());
        self.recorder = recorder::Recorder::new(Some(server.clone()));
        self.stage_switch = stage_switch::StageSwitch::new(Some(server));
        self
    }

    /// Wall clock in ms; frozen in snapshot tests so timers render the same.
    fn clock(&self) -> u64 {
        #[cfg(test)]
        if let Some(t) = self.test_now {
            return t;
        }
        now_ms()
    }

    fn engine_status(&self) -> EngineStatus {
        #[cfg(test)]
        if let Some(s) = &self.test_status {
            return s.clone();
        }
        self.engine.status()
    }

    fn worker_status(&self) -> WorkerStatus {
        #[cfg(test)]
        if let Some(w) = &self.test_worker {
            return w.clone();
        }
        self.engine.worker_status()
    }

    /// Snapshot tests: render this worker status instead of the engine's.
    #[cfg(test)]
    pub(crate) fn set_test_worker(&mut self, worker: WorkerStatus) {
        self.test_worker = Some(worker);
    }

    /// Snapshot tests: render this status instead of the engine's, at a fixed time, over a MIDI
    /// worker that reads running. The real worker reads stalled after `WORKER_STALL` (1 s) with no
    /// tick, which a loaded test machine can cause, and the window would then draw it red. A worker
    /// status set with `set_test_worker`, before or after, is kept.
    #[cfg(test)]
    pub(crate) fn set_test_state(&mut self, status: EngineStatus, now: u64, own: OwnRuns, notes: AgentNotes) {
        self.test_status = Some(status);
        self.test_now = Some(now);
        self.own = own;
        self.agent_notes = notes;
        self.test_worker.get_or_insert(WorkerStatus { alive: true, state: WorkerState::Running, last_tick_ms_ago: Some(0), reason: None });
    }

    #[cfg(test)]
    pub(crate) fn test_ui(&mut self, show_xy: bool, armed_write: bool, saver_off_notice: Option<&str>) {
        self.show_xy = show_xy;
        if armed_write {
            self.write_armed = Some((self.slot, self.clock(), self.engine.route_generation()));
        }
        if let Some(n) = saver_off_notice {
            self.notice = Some((n.to_string(), self.clock()));
        }
    }

    /// Select a fake slot and backup folder. Exercise both actions in the window.
    #[cfg(test)]
    pub(crate) fn test_write(&mut self, slot: ProgramSlot, dir: PathBuf) {
        self.backups_dir = Some(dir);
        self.slot = slot;
    }

    /// Tests: the WRITE in progress, if any, and the notice shown.
    #[cfg(test)]
    pub(crate) fn test_write_state(&self) -> (bool, Option<String>) {
        (self.slot_write.is_some(), self.notice.as_ref().map(|(t, _)| t.clone()))
    }

    #[cfg(test)]
    pub(crate) fn test_views(&mut self, vowels: bool, voice_field: bool) {
        self.show_vowels = vowels;
        self.show_voice_field = voice_field;
    }

    /// Tests: give Start here its own input roles without opening Stage.
    #[cfg(test)]
    pub(crate) fn test_start_hub(&mut self, hub: Arc<AudioHub>) {
        self.hub = hub;
    }

    /// Tests: open the Listening Glass on `hub` instead of the process-wide one.
    #[cfg(test)]
    pub(crate) fn test_glass(&mut self, hub: Arc<AudioHub>) {
        self.hub = hub;
        self.show_glass = true;
    }

    /// Tests: whether Stage Mode is on.
    #[cfg(test)]
    pub(crate) fn test_stage(&self) -> bool {
        self.stage
    }

    /// Tests: the character the Stage switch has Chirp's keys perform, as saved.
    #[cfg(test)]
    pub(crate) fn test_character(&self) -> String {
        self.stage_switch.character_set()
    }

    /// Tests: keep learned characters in `store`, as the server's own folder does.
    #[cfg(test)]
    pub(crate) fn test_characters(&mut self, store: ps3300_core::learned::Store) {
        self.stage_switch.test_characters(store);
    }

    /// Tests: how sloppy the Stage switch has the modes play.
    #[cfg(test)]
    pub(crate) fn test_sloppy(&self) -> ps3300_core::strike::Sloppy {
        self.stage_switch.sloppy_set()
    }

    /// Tests: how many panels the Stage switch has Talkbox play on.
    #[cfg(test)]
    pub(crate) fn test_talkbox_panels(&self) -> u8 {
        self.stage_switch.panels_set()
    }

    /// Tests: whether the Stage switch has Vocoder's words heard on this computer.
    #[cfg(test)]
    pub(crate) fn test_hear(&self) -> bool {
        self.stage_switch.words_set().0
    }

    /// Tests: open Stage Mode on `hub`'s synth input.
    #[cfg(test)]
    pub(crate) fn test_open_stage(&mut self, hub: Arc<AudioHub>) {
        self.hub = hub;
        self.stage = true;
    }

    /// Tests: the engine the window plays.
    #[cfg(test)]
    pub(crate) fn test_engine(&self) -> &Arc<Engine> {
        &self.engine
    }

    /// Tests: Stage's rings.
    #[cfg(test)]
    pub(crate) fn test_rings(&mut self) -> &mut rings::RingsState {
        &mut self.rings
    }

    /// Tests: what Stage's page shows.
    #[cfg(test)]
    pub(crate) fn test_page(&mut self) -> &mut stage_view::StagePage {
        &mut self.stage_page
    }

    /// Tests: the window's recorder.
    #[cfg(test)]
    pub(crate) fn test_recorder(&mut self) -> &mut recorder::Recorder {
        &mut self.recorder
    }

    /// Tests: move the frozen clock.
    #[cfg(test)]
    pub(crate) fn test_set_now(&mut self, now: u64) {
        self.test_now = Some(now);
    }

    /// Show `text` in the fading notice and keep it in the history; a standing refusal stays.
    /// For news that neither clears nor makes a refusal: a key pressed with no synth.
    fn say(&mut self, text: impl Into<String>, refused: bool) {
        let text = match self.took_control.take() {
            Some(lead) => format!("{lead}. {}", text.into()),
            None => text.into(),
        };
        let now = self.clock();
        log_notice(&mut self.notice_log, now, refused, &text);
        self.notice = Some((text, now));
    }

    /// An action went through: say so, and clear the standing refusal. A refusal goes to
    /// `refuse` instead, so it stands and the history marks it.
    fn notify(&mut self, text: impl Into<String>) {
        self.say(text, false);
        self.refusal = None;
    }

    /// An action was refused: say why, log it, and keep it in the HUD in red until it is
    /// dismissed or the next action goes through.
    fn refuse(&mut self, text: impl Into<String>) {
        self.say(text, true);
        let text = self.notice.as_ref().map(|(t, _)| t.clone()).unwrap_or_default();
        tracing::warn!("window refused: {text}");
        self.refusal = Some(text);
    }

    /// An action that says nothing went through (a knob turn, a key): the standing refusal is
    /// out of date.
    fn succeeded(&mut self) {
        self.refusal = None;
    }

    /// This window always wins over an agent: any action here ends an agent's
    /// control of the synth. The agent is refused until it asks again, and the
    /// next notice here says whose control ended. For an action that plays something of the
    /// window's own or stops everything, so all an agent plays stops; any other is a [`Self::touch`].
    fn take_control(&mut self, what: &str) {
        self.heard.end(&ps3300_mcp::heard::used_in_the_window(what));
        let holder = self.engine.window_took_control(what);
        let took = holder.map(|holder| format!("You took the synth from {holder}; it must ask again to play"));
        let goes_on = self.loop_goes_on(took.is_some());
        self.lead_with([took, goes_on]);
    }

    /// The person moved `what` here. An agent's sound that moves knobs stops, whether or not it
    /// still has control, and the next notice says so; its MIDI file of notes alone goes on, and
    /// so does its loop. A change of scene it asked for is given up.
    fn touch(&mut self, what: &str) {
        self.heard.end(&ps3300_mcp::heard::used_in_the_window(what));
        self.end_agents_change(what);
        self.changes.desk().before_your_change(&self.engine);
        let act = self.engine.window_touched(what);
        let took = act.from.map(|holder| match act.stopped {
            Some(sound) => format!("{sound} stopped because you touched {what}. {holder} must ask again to play"),
            None if act.plays_on => format!("You took the synth from {holder}. Its MIDI file moves no knob, so the notes go on; Stop file ends them"),
            None => format!("You took the synth from {holder}; it must ask again to play"),
        });
        let goes_on = self.loop_goes_on(took.is_some());
        self.lead_with([took, goes_on]);
    }

    /// Put `said` at the head of the next notice, after what already waits for it.
    fn lead_with(&mut self, said: impl IntoIterator<Item = Option<String>>) {
        let said: Vec<String> = self.took_control.take().into_iter().chain(said.into_iter().flatten()).collect();
        if !said.is_empty() {
            self.took_control = Some(said.join(". "));
        }
    }

    /// End an agent's MIDI file alone: keys held here keep sounding.
    fn stop_file(&mut self) {
        if let Some(name) = self.engine.stop_midi_file() {
            self.notify(format!("Stopped the MIDI file {name}"));
        }
    }

    /// The person moved the Stage switch to `mode`, which ends a change of scene under way. Off ends
    /// the movement a change brought too, which Stage has no other Stop for.
    fn choose_stage_mode(&mut self, mode: stage_switch::StageMode) {
        if mode == stage_switch::StageMode::Off {
            self.stop_file();
            self.stop_the_movement("the mode was turned off");
        }
        self.set_stage_by_hand(mode);
    }

    /// The front panel's mode button stops this window's run by id. Unlike PATCH
    /// on Stage, it must leave an independent MIDI file alone.
    fn set_stage_by_hand(&mut self, mode: stage_switch::StageMode) {
        self.end_change("a mode was chosen by hand");
        self.start_stage_mode(mode);
        self.scenes.by_hand();
    }

    /// Move the Stage switch to `mode`. A start takes control first, which ends an agent's
    /// lease through a PANIC and so stops an agent's run; the start waits for it to end.
    fn start_stage_mode(&mut self, mode: stage_switch::StageMode) {
        // A key held on Stage's keyboard played what stood before, and is no press of what comes.
        // A saved sentence is said from the front panel's keyboard too, and a drawn movement played.
        let (sentence, movement) = (mode == stage_switch::StageMode::Sentence, mode == stage_switch::StageMode::Movement);
        if self.stage || sentence || movement || self.stage_switch.run_has_keys() {
            self.let_go_keys();
            self.stage_switch.let_go_keys();
        }
        if sentence {
            self.stage_switch.keys_rest(&self.held.wanted(None));
        } else if movement {
            // It makes no sound without a key, so it takes the one that is held.
            self.stage_switch.keys_rest(&[]);
        }
        if mode != stage_switch::StageMode::Off {
            self.performances.end(self.guard_server.as_ref(), "a Stage mode was chosen");
            // Taking an agent's lease may send its own PANIC. Complete that
            // handover before the switch records the new choice's stop count.
            self.take_control(&format!("{} on Stage", mode.label()));
        }
        let notice = self.stage_switch.choose(mode, Instant::now());
        if let Some(n) = notice.or_else(|| self.stage_switch.poll(Instant::now())) {
            self.notify(n);
        }
    }

    /// Tests: the notice shown, if any.
    #[cfg(test)]
    pub(crate) fn test_notice(&self) -> Option<String> {
        self.notice.as_ref().map(|(t, _)| t.clone())
    }

    fn comparing(&self) -> bool {
        self.engine.read(SynthEngineState::showing_stored)
    }

    /// An agent can start A/B between the window's guard and taking control.
    /// Check again under the write lock before changing LIVE.
    fn write_live<R>(&self, edit: impl FnOnce(&mut SynthEngineState) -> R) -> Option<R> {
        self.engine.write(|s| (!s.showing_stored()).then(|| edit(s)))
    }

    // ----- actions --------------------------------------------------------

    fn undo(&mut self) {
        if self.exact_trial() {
            self.open_find();
            self.notify("Check the exact edit in Find. Undo can miss a fine change.");
            return;
        }
        if self.comparing() {
            return;
        }
        let (stopped, steps) = self.changes.stop_before_a_step(true);
        self.touch("Undo");
        let Some(label) = self.write_live(|s| self.changes.desk().step(s, true, steps).pop()) else { return };
        let nothing = if stopped.is_some() { "The sound is as it was before it" } else { "Nothing to undo" };
        self.lead_with([stopped.map(|name| format!("{name} stopped"))]);
        self.notify(label.map_or(nothing.into(), |l| format!("Undo: {l}")));
    }

    fn redo(&mut self) {
        if self.exact_trial() {
            self.open_find();
            self.notify("Finish the exact edit in Find before using Redo.");
            return;
        }
        if self.comparing() {
            return;
        }
        let (stopped, steps) = self.changes.stop_before_a_step(false);
        self.touch("Redo");
        let Some(label) = self.write_live(|s| self.changes.desk().step(s, false, steps).pop()) else { return };
        self.lead_with([stopped.map(|name| format!("{name} stopped"))]);
        self.notify(label.map_or("Nothing to redo".into(), |l| format!("Redo: {l}")));
    }

    /// PANIC from the window. The worker answers at its next tick; the answer is read in `logic`
    /// (`poll_panic`), before every frame and while the window is hidden, so the UI thread never
    /// waits on it. A worker that has stopped refuses it at once, and the window says so instead of
    /// "stopped".
    fn panic(&mut self) {
        self.heard.end("PANIC was pressed.");
        self.write_armed = None;
        // A finger still on Stage's keyboard is no press of what stands after the PANIC.
        if self.stage {
            self.let_go_keys();
            self.stage_switch.let_go_keys();
        }
        self.end_change("PANIC");
        self.loop_desk().panic();
        self.take_control("PANIC");
        match self.engine.send_panic() {
            Ok(pending) => {
                self.panic_pending = Some(PendingPanic { pending, late: false });
                self.notify("PANIC sent; waiting for the MIDI worker to confirm");
            }
            Err(e) => self.panic_failed(&e),
        }
    }

    /// Read the answer to the window's last PANIC without waiting. No answer within the limit is
    /// said at once and the answer is still read, so a worker that catches up clears it.
    fn poll_panic(&mut self) {
        let Some(p) = self.panic_pending.as_mut() else { return };
        let Some(answer) = p.pending.poll() else { return };
        let late = p.late;
        match answer {
            Ok(sent) => {
                self.panic_pending = None;
                self.panic_problem = None;
                let text = panic_done(sent, late);
                // The window's own PANIC, named as the source, as a failed one is in `panic_failed`.
                tracing::info!("window {text}");
                self.notify(text);
            }
            Err(e @ PanicFailed::NoAnswer(_)) => {
                if !late {
                    p.late = true;
                    self.panic_failed(&e);
                }
            }
            Err(e) => {
                self.panic_pending = None;
                self.panic_failed(&e);
            }
        }
    }

    fn panic_failed(&mut self, e: &PanicFailed) {
        let text = panic_failed_text(e);
        tracing::warn!("window PANIC failed: {e}");
        self.panic_problem = Some(text.clone());
        // Its own HUD line stands until resolved; the history marks it refused.
        self.say(text, true);
    }

    /// Log why the MIDI worker went down, once for each time, and that it runs again. The window says
    /// only what to do ([`worker_line`]).
    fn log_worker(&mut self, worker: &WorkerStatus) {
        let down = (!worker.alive).then_some(worker.state);
        if std::mem::replace(&mut self.worker_down, down) == down {
            return;
        }
        match down {
            Some(state) => tracing::warn!(
                "window: the MIDI worker is down ({state:?}): {}. Nothing from this window reaches the synth",
                worker.reason.as_deref().unwrap_or("no reason recorded")
            ),
            None => tracing::warn!("window: the MIDI worker runs again"),
        }
    }

    /// A send from the window (`what`: PULL, SEND, the port picker) and the worker's answer.
    /// True when the worker took it, which clears an earlier refusal. A refusal is logged with its
    /// cause, said in place of the send's own line, and kept in full (`send_problem`) until a later
    /// send from the window is taken. Only a worker that has stopped refuses one, so what to do is
    /// always the same.
    fn sent(&mut self, what: &str, sent: Result<(), String>) -> bool {
        match sent {
            Ok(()) => {
                self.send_problem = None;
                true
            }
            Err(e) => {
                let text = format!("Restart the app, then try {what} again. It did not reach the synth.");
                tracing::warn!("window {what} not sent: {e}");
                self.send_problem = Some(text.clone());
                // Its own HUD line stands until a later send is taken; the history marks it refused.
                self.say(text, true);
                false
            }
        }
    }

    /// PULL: ask the synth for its edit buffer, whose reply replaces the live patch. A stopped
    /// worker refuses the request, and the window says so instead.
    fn pull(&mut self) {
        self.touch("PULL");
        let sent = self.engine.try_request_current_dump();
        if self.sent("PULL", sent) {
            self.notify("Asked the synth for its edit buffer. It replaces the live patch; Undo brings yours back.");
        }
    }

    /// The port picker's choice (`None`: auto-detect). A stopped worker refuses it, and the picker
    /// goes on showing the port it showed.
    fn choose_port(&mut self, port: Option<String>) {
        let sent = self.engine.select_port(port);
        self.sent("the MIDI port", sent);
    }

    /// A/B through the speaker saver: the stored patch shown and the live patch brought back
    /// are both clamped as any edit is (`compare_stored`, `end_compare`). Refused while a mode or a
    /// policy runs: its next write would end the compare, with the stored mixer left in place of
    /// the person's.
    fn show_stored(&mut self, stored: bool) {
        if stored && self.engine.read(|s| s.run_going()) {
            self.refuse(ps3300_core::run_mixer::NO_COMPARE_IN_RUN);
            return;
        }
        self.touch("A/B");
        // Use the destination of the button the player saw. A route change or another
        // session can end the preview between drawing STORED and taking the write lock.
        let Some((_, _, warnings)) = self.engine.write(|s| {
            (!stored || !s.run_going()).then(|| s.show_stored(stored, self.engine.route_generation()))
        }) else {
            self.refuse(ps3300_core::run_mixer::NO_COMPARE_IN_RUN);
            return;
        };
        if let Some(w) = warnings.first() {
            self.notify(w.clone());
        }
    }

    fn load_preset(&mut self, query: &str, play: Option<MotionSummary>) {
        let mut preset = match self.library.load_or_factory_lenient(query) {
            Ok(loaded) => {
                log_dropped_keys(&loaded);
                loaded.preset
            }
            Err(e) => {
                self.refuse(format!("Preset not loaded: {e}"));
                return;
            }
        };
        // A static row or an explicit patch-only click never starts a
        // gesture, even if another writer replaced the file since listing.
        if play.is_none() {
            preset.trajectory = None;
        } else if preset.trajectory.as_ref().map(MotionSummary::from) != play {
            self.presets = picker_rows(&self.library);
            self.refuse("Look at the refreshed list before playing. The preset's movement changed.");
            return;
        }
        self.selected_preset = preset.name.clone();
        let corrections = window_corrections(&self.engine, self.lab.profiles.as_ref());
        let (preset, tuning) = ps3300_core::profile::tune_for_unit(&preset, &corrections);
        let hw = preset.to_hardware();
        // One with a gesture plays it, so an agent's file makes way for it as for Cluster to Chord.
        if preset.trajectory.is_some() {
            self.end_agents_change("a preset");
            self.take_control("a preset with a gesture");
        } else {
            self.touch("a preset");
        }
        self.engine.write(|s| {
            s.note_swoop = preset.note_swoop.and_then(ps3300_core::trajectory::NoteSwoop::sanitised);
            let outcome = s.load_patch(format!("Load preset: {}", preset.name), hw);
            s.assistant_banner.patch_name = preset.name.clone();
            s.assistant_banner.rationale = preset.description.clone();
            s.assistant_banner.safety_warnings = outcome.warnings;
        });
        self.changes.desk().put_away();
        if let Some(slot) = preset.program_slot {
            self.slot = slot;
        }
        let mut unwatched = None;
        if let Some(t) = &preset.trajectory {
            match self.watch_own_trajectory(&t.name, || self.engine.play_trajectory(t)) {
                Ok((info, why)) => {
                    // Who started it: the engine's own line names the trajectory and the mode it stops.
                    tracing::info!("window started trajectory {}: preset {} was loaded", info.name, preset.name);
                    unwatched = why;
                }
                Err(e) => {
                    self.refuse(format!("Trajectory refused: {e}"));
                    return;
                }
            }
            self.mark_own_trajectory();
        }
        let tuned = match (tuning.stored_as, tuning.applied.is_empty()) {
            ("intended", true) => " (not tuned to this synth yet)",
            ("intended", false) if !tuning.calibrated => " (tuned for this unit on some panels)",
            ("intended", false) => " (tuned for this unit)",
            _ => "",
        };
        let guard = unwatched.map(|why| format!(". Level guard not watching its trajectory: {why}")).unwrap_or_default();
        self.notify(format!("Loaded {}{tuned}{guard}", preset.name));
    }

    /// Remember the trajectory this window just started, so the driver strip
    /// does not report it as an agent's.
    fn mark_own_trajectory(&mut self) {
        self.own.trajectory_started_ms = self.engine.status().trajectory.map(|t| t.started_ms);
    }

    /// `start` this window's trajectory `name` with the level guard already watching, as
    /// play_trajectory starts an agent's: a trip, or the synth input going blind, stops it with a
    /// PANIC. Returns what `start` returned and why the trajectory is not watched, `None` when it
    /// is. With no synth input in the hub it plays on, unwatched, and the guard's warn line says so.
    /// A start that fails is not watched.
    fn watch_own_trajectory<T, E>(&self, name: &str, start: impl FnOnce() -> Result<T, E>) -> Result<(T, Option<String>), E> {
        match &self.guard_server {
            Some(server) => server.guard_window_trajectory(name, start).map(|(started, guard)| (started, unwatched(&guard))),
            None => start().map(|started| (started, Some(no_guard_server("trajectory")))),
        }
    }

    /// `strike` keys on this window's keyboard with the level guard already watching, for `hold_ms`
    /// and their release tail. Returns as [`Self::watch_own_trajectory`] does.
    fn watch_own_keys<T, E>(&self, hold_ms: u64, strike: impl FnOnce() -> Result<T, E>) -> Result<(T, Option<String>), E> {
        match &self.guard_server {
            Some(server) => server.guard_window_keys(hold_ms, strike).map(|(struck, guard)| (struck, unwatched(&guard))),
            None => strike().map(|struck| (struck, Some(no_guard_server("keyboard")))),
        }
    }

    fn save_preset(&mut self) {
        let name = self.save_name.trim().to_string();
        if name.is_empty() {
            self.refuse("Give the preset a name first");
            return;
        }
        let live = self.engine.read(|s| s.own_patch());
        let mut preset = PresetFile::from_hardware(&name, "Saved from the workstation panel", &live);
        preset.note_swoop = self.engine.read(|s| s.note_swoop);
        preset.program_slot = Some(self.slot);
        match self.library.save_kept(&preset) {
            Ok(saved) => {
                self.engine.write(SynthEngineState::mark_stored);
                self.presets = picker_rows(&self.library);
                let file = |p: &std::path::Path| p.file_name().unwrap_or_default().to_string_lossy().into_owned();
                let mut said = format!("Saved {name}");
                if let Some(old) = &saved.kept {
                    said.push_str(&format!(". The one before it is kept as {}", file(old)));
                } else if let Some(taken) = &saved.taken {
                    said.push_str(&format!(" as {}: another preset has {}", file(&saved.path), file(taken)));
                }
                tracing::info!("window saved preset {name} to {}: {said}", saved.path.display());
                self.notify(said);
            }
            Err(e) => self.refuse(format!("Save failed: {e}")),
        }
    }

    fn play_cluster_to_chord(&mut self) {
        self.end_agents_change("Cluster to Chord");
        self.take_control("Cluster to Chord");
        let trajectory = factory::cluster_to_chord_trajectory();
        match self.watch_own_trajectory(&trajectory.name, || self.engine.play_trajectory(&trajectory)) {
            Ok((info, unwatched)) => {
                tracing::info!("window started trajectory {}: the Cluster to Chord button", info.name);
                self.mark_own_trajectory();
                let guard = unwatched.map(|why| format!(". Level guard not watching: {why}")).unwrap_or_default();
                self.engine.write(|s| {
                    s.assistant_banner.patch_name = info.name.clone();
                    s.assistant_banner.rationale = "A cluster from D4 to A4 drifts with every pot scattered, then the panels glide \
                         home one at a time to a wide, just E flat chord."
                        .into();
                });
                self.notify(format!("Playing {}{guard}", info.name));
            }
            Err(e) => self.refuse(format!("Trajectory refused: {e}")),
        }
    }

    fn select_program(&mut self, slot: ProgramSlot) {
        self.write_armed = None;
        self.touch("a program button");
        match self.engine.pick_program(slot) {
            Ok(()) => {
                self.slot = slot;
                self.notify(format!("Program change {}", slot.label()));
            }
            Err(e) => self.refuse(format!("Program change {} refused: {e}", slot.label())),
        }
    }

    /// Repeated presses on the panel can only open the review.
    fn write_program(&mut self) {
        if let Some(w) = &self.slot_write {
            let doing = if w.backing_up() { "backing up" } else { "checking the write to" };
            self.notify(format!("Still {doing} {}", w.slot().label()));
            return;
        }
        self.write_armed = Some((self.slot, self.clock(), self.engine.route_generation()));
    }

    fn current_write_request(&self) -> Option<(ProgramSlot, u64, u64)> {
        self.write_armed.filter(|&(slot, at, route)| {
            !self.stage && slot == self.slot && route == self.engine.route_generation()
                && self.clock().saturating_sub(at) < WRITE_CONFIRM_MS
        })
    }

    /// Keep PANIC reachable. A release on a different slot or connection cannot approve a write.
    fn review_program_write(&mut self, ctx: &egui::Context) {
        let Some(request @ (slot, at, route)) = self.current_write_request() else {
            if self.write_armed.take().is_some() {
                self.notify("Write cancelled. Choose WRITE to review the slot again.");
            }
            return;
        };
        let mut replace = false;
        let mut cancel = false;
        let mut restore = None;
        let label = slot.label();
        egui::Window::new(format!("Replace program {label} on the PS-3300?"))
            .id(egui::Id::unique(("write-review", slot.bank, slot.program, at, route)))
            .order(VIEW_ORDER)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .collapsible(false)
            .resizable(false)
            .default_width(355.0)
            .show(ctx, |ui| {
                ui.label(format!("The live patch will replace the settings in {label}. The program name stays the same."));
                ui.strong("Undo cannot restore a stored program.");
                ui.label("The workstation saves a backup before writing. This request expires after 4 seconds.");
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    cancel = ui.add_sized([144.0, 30.0], egui::Button::new("Cancel write")).clicked();
                    ui.add_space(24.0);
                    let confirm = egui::Button::new(RichText::new(format!("Replace {label}")).color(ui.visuals().warn_fg_color));
                    replace = ui.add_sized([144.0, 30.0], confirm).clicked();
                });
                if let Some(backup) = SlotWrite::restorable_backup(&self.engine, slot) {
                    ui.separator();
                    ui.label("Return to the program from before the last verified write.");
                    ui.label("This saves another backup and stops if the slot changed.");
                    let response = ui.push_id(&backup, |ui| {
                        ui.add_sized([312.0, 30.0], egui::Button::new(format!("Restore {label} from backup")))
                    }).inner;
                    if response.clicked() {
                        restore = Some(backup);
                    }
                }
            });
        if cancel || self.current_write_request() != Some(request) {
            self.write_armed = None;
            self.notify("Write cancelled.");
        } else if replace || restore.is_some() {
            self.write_armed = None;
            self.touch("WRITE");
            let start = match restore {
                Some(backup) => SlotWrite::restore_on(&self.engine, route, slot, self.backups_dir.clone(), backup),
                None => SlotWrite::start_on(&self.engine, route, slot, self.backups_dir.clone()),
            };
            match start {
                Ok(w) => {
                    self.slot_write = Some(w);
                    self.notify(format!("Backing up {label} from the synth. The write follows once the backup is saved."));
                }
                Err(why) => self.refuse(why),
            }
        }
    }

    /// Move a WRITE on: backup, write, status, read-back. The outcome, a
    /// refusal or a read-back mismatch included, becomes the notice.
    fn poll_write(&mut self) {
        let Some(w) = self.slot_write.as_mut() else { return };
        let SlotWriteStep::Done(report) = w.poll(&self.engine, Instant::now()) else { return };
        self.slot_write = None;
        // The dumps' own SysEx notes are older than this outcome; do not let them replace it.
        self.seen_sysex = self.engine_status().last_sysex;
        if report.verified() {
            self.notify(report.message);
        } else {
            self.refuse(report.message);
        }
    }

    /// Overwrite the synth's edit buffer; the first click arms, the second sends.
    fn send_program(&mut self) {
        let now = self.clock();
        match self.send_armed {
            Some(at) if now.saturating_sub(at) < WRITE_CONFIRM_MS => {
                self.touch("SEND");
                self.send_armed = None;
                let sent = self.engine.send_current_dump();
                if self.sent("SEND", sent) {
                    self.notify("Sending the live patch to the synth's edit buffer; the synth's reply shows here");
                }
            }
            _ => {
                self.send_armed = Some(now);
                self.notify("Click SEND again to overwrite the synth's edit buffer, including knob moves made on the synth");
            }
        }
    }

    /// Speaker saver: turning it on takes one click, turning it off two. Turning it on clamps
    /// the live patch at once (`set_speaker_saver`), so a patch made louder while it was off
    /// does not play on until the next edit.
    fn toggle_speaker_saver(&mut self, on_now: bool) {
        let now = self.clock();
        if !on_now {
            let warnings = self.engine.write(|s| s.set_speaker_saver(true));
            self.saver_off_armed = None;
            match warnings.first() {
                Some(w) => self.notify(format!("Speaker saver on. {w}")),
                None => self.notify("Speaker saver on"),
            }
            return;
        }
        match self.saver_off_armed {
            Some(at) if now.saturating_sub(at) < WRITE_CONFIRM_MS => {
                self.engine.write(|s| s.set_speaker_saver(false));
                self.saver_off_armed = None;
                self.notify("Speaker saver OFF: mixer volumes are no longer capped when PEAK and RESONANCE are extreme");
            }
            _ => {
                self.saver_off_armed = Some(now);
                self.notify("Click Saver OFF? to turn the speaker saver off");
            }
        }
    }

    fn apply_edits(&mut self, edits: Vec<Edit>) {
        let Some(moved) = edits.last().map(|e| e.label.clone()) else { return };
        if self.comparing() {
            self.refuse(HEARING_STORED);
            return;
        }
        self.touch(&moved);
        let link = self.link_panels;
        let mut gesture_open = self.gesture_open;
        let Some(warnings) = self.write_live(|s| {
            let mut warnings = Vec::new();
            for e in &edits {
                let targets: Vec<CcTarget> = match e.target {
                    CcTarget::Panel(_) if link => (0..3).map(CcTarget::Panel).collect(),
                    t => vec![t],
                };
                // From here no agent's write reaches these for a while.
                for t in &targets {
                    s.hands.touched(*t, e.cc, Instant::now());
                }
                if e.discrete {
                    let outcome = s.edit(e.label.clone(), |hw| {
                        for t in &targets {
                            hw.set(*t, e.cc, e.value);
                        }
                    });
                    warnings.extend(outcome.warnings);
                } else {
                    if !gesture_open {
                        s.begin_gesture(e.label.clone());
                        gesture_open = true;
                    }
                    for t in &targets {
                        warnings.extend(s.set_cc_live(*t, e.cc, e.value));
                    }
                }
                // A mode goes no louder than this, and leaves a panel switched off alone.
                for t in &targets {
                    s.set_by_hand(*t, e.cc);
                }
            }
            // An edit that trips nothing clears the old notices, so a stale
            // warning does not read as live.
            s.assistant_banner.safety_warnings = warnings.clone();
            warnings
        }) else {
            self.refuse(HEARING_STORED);
            return;
        };
        self.gesture_open = gesture_open;
        if let Some(w) = warnings.first() {
            self.notify(w.clone());
        }
    }

    fn review_cords(&mut self, jack: Option<JackId>) {
        self.show_cords = true;
        self.hud_all = true;
        self.cables.review_jack = jack;
        self.cord_scroll_top = true;
    }

    fn apply_cable_actions(&mut self, actions: Vec<CableAction>) {
        for action in actions {
            match action {
                CableAction::Connect(cable) => {
                    self.touch("a patch cord");
                    let label = cables_ui::cable_route(&cable);
                    let result = self.engine.write(|s| s.add_cables(vec![cable], false));
                    match result {
                        Ok(_) => {
                            self.review_cords(None);
                            self.notify(format!("Planned {label}. Plug the physical cord on the PS-3300."));
                        }
                        Err(e) => self.refuse(format!("Cable refused: {e}")),
                    }
                }
                CableAction::UnplugJack(jack) => {
                    self.touch("a patch cord");
                    self.engine.write(|s| {
                        let ids: Vec<String> = s
                            .live_patch
                            .virtual_cables
                            .iter()
                            .filter(|c| c.from == jack || c.to == jack)
                            .map(|c| c.id.clone())
                            .collect();
                        for id in ids {
                            s.remove_cable(&id);
                        }
                    });
                    self.notify(format!("Removed the drawing at {}. Check physical cords separately.", jack.label()));
                }
                CableAction::ShowPlan(jack) => self.review_cords(Some(jack)),
                CableAction::DropRefused(why) => {
                    self.notify(format!("Cable refused: {why}"));
                }
            }
        }
    }

    fn macro_copy_panel_1(&mut self) {
        self.touch("a panel macro");
        self.engine.write(|s| {
            s.edit_naming("Copy LEFT to CENTER and RIGHT", &on_panels(&[1, 2], &pn::ALL), |hw| {
                hw.panels[1] = hw.panels[0];
                hw.panels[2] = hw.panels[0];
            })
        });
        self.notify("Copied LEFT to CENTER and RIGHT");
    }

    fn macro_temperament(&mut self, t: Temperament, label: &str) {
        const ROOT: u8 = 2; // D
        self.touch("a panel macro");
        self.engine.write(|s| {
            s.apply_temperament(t, ROOT, &[0, 1, 2]);
        });
        // A kept sound keeps what is meant and takes any other pot for a mistuning.
        if let Some(server) = &self.guard_server {
            server.temperament_was_set(t, ROOT);
        }
        self.notify(label.to_string());
    }

    /// SHIFT + PROG 15 on the hardware: FINE, COARSE and TEMPERAMENT to 0.
    fn macro_reset_pitch(&mut self) {
        self.touch("a panel macro");
        let pitch = [on_panels(&[0, 1, 2], &[pn::SG_FINE, pn::SG_COARSE]), on_panels(&[0, 1, 2], &pn::TEMPERAMENT)].concat();
        self.engine.write(|s| {
            s.edit_naming("Reset pitch settings", &pitch, |hw| pitch.iter().for_each(|&(t, cc)| hw.set(t, cc, 64)))
        });
        self.notify("Pitch settings reset on all panels");
    }

    /// SHIFT + PROG 16 on the hardware: initialize the three PSU-3301s.
    fn macro_init_panels(&mut self) {
        let init = HardwarePatch::default();
        self.touch("a panel macro");
        self.engine.write(|s| {
            s.edit_naming("Initialize panels", &on_panels(&[0, 1, 2], &pn::ALL), |hw| hw.panels = init.panels);
        });
        self.notify("LEFT, CENTER and RIGHT initialized");
    }

    fn apply_panel_actions(&mut self, actions: Vec<PanelAction>) {
        // The on-screen key held this frame; with none, a key held before is let go.
        let mut pointer = None;
        for action in actions {
            match action {
                PanelAction::Program(prog) => self.select_program(ProgramSlot::new(self.slot.bank, prog)),
                PanelAction::Write => self.write_program(),
                PanelAction::Audition(note) => pointer = Some(note),
            }
        }
        let wanted = self.held.wanted(pointer);
        if self.stage_switch.run_has_keys() {
            self.let_go_keys();
            self.stage_switch.press_keys(&wanted);
            self.held.played_elsewhere(&wanted);
        } else {
            self.hold_keys(wanted);
        }
    }

    /// What every frame ends with, on Stage as in the main window, once its actions have gone through.
    fn end_frame(&mut self, ctx: &egui::Context, now: u64) {
        // An action that ended an agent's control but said nothing itself (a knob turn) still says so.
        if let Some(lead) = self.took_control.take() {
            log_notice(&mut self.notice_log, now, false, &lead);
            self.notice = Some((lead, now));
        }
        // After the toolbar has turned any new SysEx note into a notice.
        self.poll_write();
        #[cfg(target_os = "macos")]
        if let Some(bar) = self.menu.as_mut() {
            bar.update(self.stage, egui::Popup::is_any_open(ctx), ctx.egui_wants_keyboard_input(), menu_history_blocked(ctx));
        }
        if !ctx.input(|i| i.pointer.any_down()) {
            self.gesture_open = false;
        }
    }

    /// Read the computer keys down this frame, before the panel's actions play them with the
    /// on-screen key. None plays while a text field has the keyboard.
    fn read_computer_keys(&mut self, ctx: &egui::Context) {
        let typing = ctx.egui_wants_keyboard_input();
        let held = &mut self.held;
        ctx.input(|i| held.read_computer_keys(i, typing));
    }

    /// Hold `wanted` on the synth and let go of the rest (`front_panel::HeldKeys`): note-on at a
    /// key's press, note-off at its release, the hold renewed while it is down. A press takes
    /// control first. Offline it reports that nothing sounded.
    fn hold_keys(&mut self, wanted: Vec<u8>) {
        // What was opened plays them. The patch lets go of its own, and a key still down when that run
        // ends, by a PANIC too, is silent until it is pressed again, as on Stage (`page_keys`).
        let elsewhere = self.performances.play_keys(&wanted, self.guard_server.as_ref()).then(|| wanted.clone());
        let wanted = if elsewhere.is_some() { self.held.mute() } else { wanted };
        if self.held.presses(&wanted) {
            self.touch("the keyboard");
            // A PANIC that ending an agent's control just sent is this press's own.
            self.held.accept_panic(self.engine.panic_count());
        }
        let now = self.clock();
        let plan = self.held.plan(wanted, self.engine.panic_count(), now);
        if let Some(keys) = elsewhere {
            self.held.played_elsewhere(&keys);
        }
        let pairs = |notes: &[u8]| notes.iter().map(|&n| (n, None)).collect::<Vec<_>>();
        if !plan.release.is_empty() {
            self.engine.release(&pairs(&plan.release));
        }
        if plan.hold.is_empty() {
            return;
        }
        // A strike is refused only by a worker that has stopped, which takes no later one either, so
        // the guard counted as armed here and dropped with the refusal leaves no key unwatched.
        let guard_due = self.held.guard_due(&plan, now);
        let strike = || self.engine.sustain(&pairs(&plan.hold), front_panel::KEY_VELOCITY, front_panel::KEY_HOLD_MS);
        let struck = if guard_due {
            // Unwatched keys are said by the guard's warn line; a notice per key would bury the rest.
            self.watch_own_keys(front_panel::KEY_GUARD_MS, strike).map(|_| ())
        } else {
            strike().map(|_| ())
        };
        match struck {
            Ok(()) => {
                self.own.audition_started_ms = self.engine.status().audition.map(|a| a.started_ms);
                if plan.pressed {
                    self.changes.desk().played(&self.engine, "you", &plan.hold, false);
                }
                if plan.pressed && no_synth(&self.engine_status()) {
                    self.say("Synth not connected: nothing sounded", false);
                } else if plan.pressed {
                    self.succeeded();
                }
            }
            Err(e) if plan.pressed => self.refuse(format!("Key not played: {e}")),
            Err(e) => tracing::warn!("window keyboard: a held key's renewal was refused: {e}"),
        }
    }

    /// Tests: say each `(text, refused)` in turn, as actions would.
    #[cfg(test)]
    pub(crate) fn test_notices(&mut self, notices: &[(&str, bool)]) {
        for (text, refused) in notices {
            if *refused { self.refuse(*text) } else { self.notify(*text) }
        }
    }

    /// Tests: the standing refusal, and the history newest first as (refused, text).
    #[cfg(test)]
    pub(crate) fn test_refusals(&self) -> (Option<String>, Vec<(bool, String)>) {
        (self.refusal.clone(), self.notice_log.iter().map(|n| (n.refused, n.text.clone())).collect())
    }

    /// Tests: the window's own PANIC and send alarms, as the HUD shows them.
    #[cfg(test)]
    pub(crate) fn test_alarms(&mut self, panic: &str, send: &str) {
        self.panic_problem = Some(panic.to_string());
        self.send_problem = Some(send.to_string());
    }

    /// Program bank, edit-buffer transfer and the SHIFT macros. The hardware
    /// keeps these behind SHIFT and CANCEL/SET; here they sit in the toolbar
    /// so the panel below stays as Korg printed it.
    fn program_tools(&mut self, ui: &mut Ui) {
        widgets::seven_segment(ui, &self.slot.label(), 15.0).on_hover_text("Selected program (bank letter, program number)");
        if ui.small_button("<").on_hover_text("Previous bank").clicked() {
            self.slot = ProgramSlot::new(self.slot.bank.saturating_sub(1), self.slot.program);
        }
        if ui.small_button(">").on_hover_text("Next bank").clicked() {
            self.slot = ProgramSlot::new(self.slot.bank + 1, self.slot.program);
        }
        if ui.button("PULL").on_hover_text("Bring the sound on the synth into the workstation, knob moves made on the synth included. It replaces the live patch; Undo brings yours back.").clicked() {
            self.pull();
        }
        let send_armed = self.send_armed.is_some_and(|at| self.clock().saturating_sub(at) < WRITE_CONFIRM_MS);
        let send = if send_armed { egui::Button::new(RichText::new("SEND?").color(Color32::WHITE)).fill(Color32::from_rgb(170, 34, 28)) } else { egui::Button::new("SEND") };
        if ui
            .add(send)
            .on_hover_text("Send the live patch to the synth as the sound it plays now. Overwrites knob moves made on the synth; click twice. Stores nothing in a program slot.")
            .clicked()
        {
            self.send_program();
        }
    }

    fn tools_menu(&mut self, ui: &mut Ui) {
        ui.menu_button("Macros", |ui| {
            if ui.button("Start here…").clicked() {
                self.start.open = true;
                ui.close();
            }
            if ui.button("Sound Lab…").on_hover_text("Preview panel variations, browse measured sounds and inspect program writes").clicked() {
                self.lab.open = true;
                ui.close();
            }
            if ui.add(egui::Button::new(RichText::new("Sound idea…").color(VFD_CYAN))
                .shortcut_text(ui.ctx().format_shortcut(&sound_lab::IDEA_SHORTCUT))).clicked()
            {
                self.open_sound_idea();
                ui.close();
            }
            let find = egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, Key::F);
            if ui.add(egui::Button::new("Find a Sound…").shortcut_text(ui.ctx().format_shortcut(&find))).clicked() {
                self.open_find();
                ui.close();
            }
            if self.changes.has_takes() && ui.button("Keep a part of a take…").on_hover_text("Take one part of an earlier sound, such as its attack, and leave the rest").clicked() {
                self.keep_a_part();
                ui.close();
            }
            if ui.button("Keep as it is…").on_hover_text("Keep a sentence with the knobs you turned, or the attack or a panel while the rest changes. Undo what the assistant changed, or show it a movement").clicked() {
                self.keep.open = true;
                ui.close();
            }
            if ui.button("Movement…").on_hover_text("See how a sound swells, brightens and bends over time, change it with the mouse and keep it").clicked() {
                self.open_movement(None);
                ui.close();
            }
            ui.separator();
            if ui.button("Play Cluster to Chord").on_hover_text("A drifting cluster opens into a wide E flat chord, one panel at a time, in 14 seconds").clicked() {
                self.play_cluster_to_chord();
                ui.close();
            }
            ui.separator();
            ui.toggle_value(&mut self.link_panels, "Link LEFT, CENTER and RIGHT").on_hover_text("Panel edits are copied to all three panels");
            if ui.button("Copy LEFT to CENTER and RIGHT").on_hover_text("Like SHIFT + PROG 9, then PROG 13 and 14").clicked() {
                self.macro_copy_panel_1();
                ui.close();
            }
            if ui.button("1977 Drift").on_hover_text("Seeded 3 cent drift on all 36 TEMPERAMENT ADJUST knobs").clicked() {
                self.macro_temperament(Temperament::Vintage1977Drift { seed: 1977, max_cents: 3.0 }, "1977 drift on all temperament knobs");
                ui.close();
            }
            if ui.button("Equal Temp").clicked() {
                self.macro_temperament(Temperament::Equal, "Equal temperament on all panels");
                ui.close();
            }
            if ui.button("Reset Pitch").on_hover_text("SHIFT + PROG 15: FINE, COARSE and TEMPERAMENT to 0").clicked() {
                self.macro_reset_pitch();
                ui.close();
            }
            if ui.button("Init Panels").on_hover_text("SHIFT + PROG 16: initialize LEFT, CENTER and RIGHT").clicked() {
                self.macro_init_panels();
                ui.close();
            }
        });
    }

    /// Two rows where both fit whole, three where they do not: a narrow window, or one whose first row
    /// carries a warning. Either way every control up to Find a Sound is in the window.
    fn toolbar(&mut self, ui: &mut Ui, status: &EngineStatus, worker: &WorkerStatus, agent: Option<&AgentActivity>, last_tool: &str, last_tool_ms: u64) {
        let wide = ui.available_width() >= TWO_ROW_TOOLBAR_W.max(self.first_row_w);
        let at = |ui: &Ui| ui.cursor().left();
        if wide {
            ui.horizontal(|ui| {
                let from = at(ui);
                self.safety_group(ui);
                ui.separator();
                self.connection_group(ui, status, worker, wide);
                ui.separator();
                self.mcp_pill(ui, agent, last_tool, last_tool_ms);
                ui.separator();
                self.history_group(ui);
                self.start_buttons(ui, status);
                self.first_row_w = at(ui) - from;
                self.notice_line(ui, status);
            });
            ui.horizontal(|ui| {
                self.program_tools(ui);
                ui.separator();
                self.library_group(ui, wide);
                ui.separator();
                self.tools_group(ui, wide);
            });
        } else {
            // What the same groups would take in one row: the wider port picker, and a separator between
            // the two rows. A point more than that, so that the two layouts cannot take turns.
            let mut one_row = PORT_W[0] - PORT_W[1] + 1.0;
            ui.horizontal(|ui| {
                let from = at(ui);
                self.safety_group(ui);
                ui.separator();
                self.connection_group(ui, status, worker, wide);
                one_row += at(ui) - from;
            });
            ui.horizontal(|ui| {
                let from = at(ui);
                self.mcp_pill(ui, agent, last_tool, last_tool_ms);
                ui.separator();
                self.history_group(ui);
                ui.separator();
                one_row += at(ui) - from;
                self.program_tools(ui);
                let from = at(ui);
                self.start_buttons(ui, status);
                one_row += at(ui) - from;
                self.notice_line(ui, status);
            });
            self.first_row_w = one_row;
            ui.horizontal(|ui| {
                self.library_group(ui, wide);
                ui.separator();
                self.tools_group(ui, wide);
            });
        }
    }

    /// Start here and Find a Sound, with the Call button between them while there is one. Neither needs a
    /// synth, and someone without one has nothing else to start from: they stand there at every width,
    /// and `toolbar` makes the room.
    fn start_buttons(&mut self, ui: &mut Ui, status: &EngineStatus) {
        if ui.button(RichText::new("Start here").color(VFD_CYAN)).on_hover_text("Create · Play · Transform · Discover · Learn").clicked() {
            self.start.open=true;
        }
        if self.hub.sending_instrument() {
            if ui.button(RichText::new("Mute Call").color(KORG_ORANGE)).clicked() {
                self.hub.set_call_private(true);
            }
        } else if status.on_hardware() && self.hub.call_private() && ui.available_width()>130. && ui.button("Call muted").clicked(){
            self.start.show_muted();
        }
        if ui.button(RichText::new("Find a Sound").color(VFD_CYAN)).clicked() {
            self.open_find();
        }
    }

    /// My PS-3300 where there is room, and the latest notice in the rest of the row: the answer to the
    /// button just pressed, or the synth's reply to a SysEx transfer.
    fn notice_line(&mut self, ui: &mut Ui, status: &EngineStatus) {
        if status.on_hardware() && ui.available_width()>165. && ui.button(RichText::new("My PS-3300").color(KORG_ORANGE)).clicked() {
            self.open_goal(sound_lab::Goal::Instrument);
        }
        // A SysEx reply (ACK, NAK, dump) replaces whatever the last button said.
        if status.last_sysex != self.seen_sysex {
            self.seen_sysex = status.last_sysex.clone();
            if let Some(s) = self.seen_sysex.clone() {
                self.notify(s);
            }
        }
        if let Some((text, at)) = &self.notice
            && self.clock().saturating_sub(*at) < NOTICE_MS
        {
            let text = in_plain_words(text);
            ui.separator();
            ui.add(egui::Label::new(RichText::new(text.as_str()).color(widgets::SILKSCREEN)).truncate()).on_hover_text(text);
        }
    }

    /// The program's mark, PANIC and, while it is off, the speaker saver warning chip.
    fn safety_group(&mut self, ui: &mut Ui) {
        widgets::badge(ui);
        let panic = egui::Button::new(RichText::new("PANIC").strong().color(Color32::WHITE)).fill(Color32::from_rgb(190, 30, 30));
        if ui
            .add(panic)
            .on_hover_text("All notes off on every channel; stops a trajectory and a MIDI file (Esc, when no text field or menu is open)")
            .clicked()
        {
            self.panic();
        }
        if ui.button("Settings").on_hover_text("MIDI port and channel, synth input, microphone, folders and assistants (Cmd+, or Ctrl+,)").clicked() {
            crate::settings_ui::ask_to_open(ui.ctx());
        }
        self.record_buttons(ui, 13.0);
        let saver = self.engine.read(|s| s.limiter.speaker_saver);
        if !saver {
            let chip = egui::Button::new(RichText::new("SPEAKER SAVER OFF").strong().color(Color32::BLACK)).fill(WARN_ORANGE);
            if ui.add(chip).on_hover_text("Mixer volumes are not capped when PEAK and RESONANCE are extreme. Click to turn the saver back on.").clicked() {
                self.toggle_speaker_saver(false);
            }
        }
    }

    /// Connection LED, port picker and the MIDI mode. The LED reads the MIDI worker first: a
    /// stalled or stopped worker is red, with why, whatever the port says.
    fn connection_group(&mut self, ui: &mut Ui, status: &EngineStatus, worker: &WorkerStatus, wide: bool) {
        let time = ui.input(|i| i.time);
        let (led_color, lit, text) = link_light(&status.connection, status.mode_detected, worker, time);
        let mut tip = text.clone();
        if worker.alive && !status.mode_detected && status.connection.is_connected() {
            tip.push('\n');
            tip.push_str(crate::settings_ui::setup_ui::midi_help(status).as_deref().unwrap_or("MIDI mode not confirmed. Retry with Detect again in Settings."));
        }
        if let Some(id) = &status.device_identity {
            tip.push_str(&format!("\n{id}"));
        }
        let (r, led) = ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
        widgets::led(ui.painter(), r.center(), led_color, lit);
        led.widget_info(|| WidgetInfo::labeled(Role::Label, true, text.as_str()));
        led.on_hover_text(tip.as_str());
        if !worker.alive {
            let word = if worker.state == WorkerState::Stalled { "STALLED" } else { "STOPPED" };
            ui.label(RichText::new(word).strong().color(LED_RED)).on_hover_text(tip.as_str());
        }
        let current = status.port_override.clone().unwrap_or_else(|| "Auto (PS-3300)".into());
        let mut chosen = None;
        egui::ComboBox::from_id_salt("port")
            .selected_text(current)
            .width(if wide { PORT_W[0] } else { PORT_W[1] })
            .show_ui(ui, |ui| {
                if ui.selectable_label(status.port_override.is_none(), "Auto (PS-3300)").clicked() {
                    chosen = Some(None);
                }
                for p in &status.available_ports {
                    if ui.selectable_label(status.port_override.as_deref() == Some(p), p).clicked() {
                        chosen = Some(Some(p.clone()));
                    }
                }
            })
            .response
            .on_hover_text(tip);
        if let Some(port) = chosen {
            self.choose_port(port);
        }
        let ch = status.layout.global_channel + 1;
        let (how, asked) = if status.mode_detected { ("", "") } else { (", not confirmed", "?") };
        let (long, short) = if status.layout.multi_channel { ("Multi-channel", "Multi") } else { ("Single channel", "Single") };
        let mode = format!("{long}, ch {ch}{how}");
        // Beside the warnings a narrow window has no room for the whole of it. Three rows alone: two are
        // drawn only where their first row fits whole (`first_row_w`).
        let font = FontId::monospace(12.0);
        let room = ui.available_width();
        let fits = wide || ui.painter().layout_no_wrap(mode.clone(), font.clone(), SILK_SOFT).size().x <= room;
        let shown = if fits { mode.clone() } else { format!("{short}, ch {ch}{asked}") };
        let label = ui.add(egui::Label::new(RichText::new(shown).font(font).color(SILK_SOFT)).truncate());
        label.widget_info(|| WidgetInfo::labeled(Role::Label, true, mode.as_str()));
        label.on_hover_text(format!(
            "{mode}: the MIDI mode the workstation sends in. Not confirmed: the synth has not told us yet, so the mode chosen in \
             Settings is used. On the synth: Global mode PROG 11 (Multi-channel MIDI).",
        ));
    }

    /// MCP server pill. The dot pulses after each tool call and stays lit
    /// in agent amber for as long as an agent job holds the synth.
    fn mcp_pill(&self, ui: &mut Ui, agent: Option<&AgentActivity>, last_tool: &str, last_tool_ms: u64) {
        let time = ui.input(|i| i.time) as f32;
        let fresh = self.clock().saturating_sub(last_tool_ms) < MCP_PULSE_MS;
        let holds = agent.is_some_and(|a| a.holds_synth);
        let (label, info) = if self.http_ok {
            let state = if holds || fresh { format!("active: {last_tool}") } else { "idle".to_string() };
            (format!("MCP :{}", self.http_port), format!("MCP :{} {state}", self.http_port))
        } else {
            (format!("MCP OFF :{} in use", self.http_port), format!("MCP off: port {} in use", self.http_port))
        };
        // The pill is as wide as its own text: a five-digit port or the OFF
        // wording must not spill past the rounded border.
        let font = FontId::monospace(11.0);
        let text_w = ui.painter().layout_no_wrap(label.clone(), font.clone(), Color32::WHITE).size().x;
        let (r, resp) = ui.allocate_exact_size(Vec2::new(20.0 + text_w + 8.0, 20.0), Sense::hover());
        let p = ui.painter();
        p.rect_filled(r, 10.0, VFD_BG);
        let dot = Pos2::new(r.left() + 11.0, r.center().y);
        if self.http_ok {
            p.rect_stroke(r, 10.0, Stroke::new(1.0, if holds { AGENT_AMBER } else { VFD_CYAN }), StrokeKind::Inside);
            let pulse = if fresh || holds { 0.5 + 0.5 * (time * 12.0).sin() } else { 0.0 };
            let color = if holds { AGENT_AMBER } else if fresh { VFD_CYAN } else { Color32::from_gray(70) };
            p.circle_filled(dot, 4.0 + pulse * 1.5, color);
            p.text(Pos2::new(r.left() + 20.0, r.center().y), Align2::LEFT_CENTER, label, FontId::monospace(11.0), VFD_CYAN);
        } else {
            p.rect_stroke(r, 10.0, Stroke::new(1.0, LED_RED.gamma_multiply(0.7)), StrokeKind::Inside);
            p.circle_stroke(dot, 4.0, Stroke::new(1.2, SILK_DIM));
            p.text(Pos2::new(r.left() + 20.0, r.center().y), Align2::LEFT_CENTER, label, FontId::monospace(11.0), SILK_DIM);
        }
        resp.widget_info(|| WidgetInfo::labeled(Role::Label, true, info.as_str()));
        let tip = if !self.http_ok {
            format!("Port {} was in use when the window opened, so AI assistants cannot connect to this window.", self.http_port)
        } else if last_tool.is_empty() {
            "AI assistants on this computer can connect here. None has yet.".to_string()
        } else {
            format!("Last tool: {last_tool}, {} s ago", self.clock().saturating_sub(last_tool_ms) / 1000)
        };
        resp.on_hover_text(tip);
    }

    /// Undo, Redo and A/B. Undo names the change it reverses, which may be an agent's.
    fn history_group(&mut self, ui: &mut Ui) {
        let (can_undo, can_redo, top, comparing) = self.engine.read(|s| {
            (s.history.can_undo(), s.history.can_redo(), s.history.recent_labels(1).pop(), s.showing_stored())
        });
        let undo_tip = match &top {
            Some(l) => format!("Undo: {l} (Cmd/Ctrl+Z)"),
            None => "Nothing to undo (Cmd/Ctrl+Z)".to_string(),
        };
        let blocked = crate::settings_ui::blocks_patch_history(ui.ctx());
        let enabled = !blocked && !comparing;
        if ui.add_enabled(can_undo && enabled, egui::Button::new("Undo")).on_hover_text(undo_tip).clicked() {
            self.undo();
        }
        if ui.add_enabled(can_redo && enabled, egui::Button::new("Redo")).on_hover_text("Redo the last undone change (Shift+Cmd/Ctrl+Z)").clicked() {
            self.redo();
        }
        let ab = if comparing { "A/B: STORED" } else { "A/B: LIVE" };
        if ui
            .selectable_label(comparing, ab)
            .on_hover_text("Hear the stored preset; click again to return. Panel edits wait until you are back on LIVE.")
            .clicked()
        {
            self.show_stored(!comparing);
        }
    }

    #[cfg(target_os = "macos")]
    pub(super) fn install_menu(&mut self, ctx: &egui::Context) {
        let context = ctx.clone();
        match mac_menu::Bar::install(move || context.request_repaint()) {
            Ok(bar) => self.menu = Some(bar),
            Err(error) => tracing::warn!("The Mac menu could not open: {error}"),
        }
    }

    #[cfg(all(test, target_os = "macos"))]
    pub(crate) fn test_history_menu(&mut self, ctx: &egui::Context, redo: bool) {
        self.menu_action(ctx, if redo { mac_menu::Action::Redo } else { mac_menu::Action::Undo });
    }

    #[cfg(target_os = "macos")]
    fn menu_action(&mut self, ctx: &egui::Context, action: mac_menu::Action) {
        use mac_menu::Action::*;
        let typing = ctx.egui_wants_keyboard_input();
        if !action.available(self.stage, egui::Popup::is_any_open(ctx), typing, menu_history_blocked(ctx)) {
            return;
        }
        match action {
            Settings => crate::settings_ui::ask_to_open(ctx),
            SaveAs => ctx.memory_mut(|m| m.request_focus(egui::Id::unique("preset-save-name"))),
            Cut => ctx.send_viewport_cmd(egui::ViewportCommand::RequestCut),
            Copy => ctx.send_viewport_cmd(egui::ViewportCommand::RequestCopy),
            Paste => ctx.send_viewport_cmd(egui::ViewportCommand::RequestPaste),
            Undo | Redo | SelectAll if typing => {
                let modifiers = if action == Redo { egui::Modifiers::COMMAND | egui::Modifiers::SHIFT } else { egui::Modifiers::COMMAND };
                let key = if action == SelectAll { Key::A } else { Key::Z };
                ctx.input_mut(|i| i.events.push(egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers }));
            }
            SelectAll => {}
            Undo => self.undo(),
            Redo => self.redo(),
            Find => self.open_find(),
            Stage if self.stage => self.leave_stage(),
            Stage => self.stage = true,
            Lab => self.lab.open = true,
            Idea => self.open_sound_idea(),
            Instrument => self.open_goal(sound_lab::Goal::Instrument),
            Morph => self.show_xy = !self.show_xy,
            Vowels => self.show_vowels = !self.show_vowels,
            Voices => self.show_voice_field = !self.show_voice_field,
            Glass => self.show_glass = !self.show_glass,
            History => self.show_notice_log = !self.show_notice_log,
            Start => self.start.open = true,
            Panic => self.panic(),
        }
    }

    fn open_sound_idea(&mut self) {
        self.open_goal(sound_lab::Goal::Assistant);
    }

    /// Preset picker, grouped by category, and Save as.
    fn library_group(&mut self, ui: &mut Ui, wide: bool) {
        let selected = if self.selected_preset.is_empty() { "Presets".to_string() } else { self.selected_preset.clone() };
        let mut chosen: Option<(String, Option<MotionSummary>)> = None;
        let presets_label = ui.label(RichText::new("Preset").color(SILK_SOFT)).id;
        // The list scrolls inside the room below the toolbar, so the minimum window still shows a page of it.
        let room = ui.ctx().content_rect().bottom() - ui.cursor().min.y - PICKER_MARGIN;
        let list_h = room.clamp(PICKER_MIN_H, PICKER_MAX_H);
        // egui lays out a newly opened popup inside Spacing::default_area_size (400 px tall by
        // default), which caps the list at about 395 px whatever height the combo asks for.
        // Lift it for this popup only and put it back straight after.
        let ctx = ui.ctx().clone();
        let area = ctx.global_style().spacing.default_area_size;
        ctx.global_style_mut(|s| s.spacing.default_area_size.y = area.y.max(list_h + PICKER_FRAME));
        egui::ComboBox::from_id_salt("presets")
            .selected_text(selected)
            .width(if wide { 170.0 } else { 140.0 })
            .height(list_h)
            .show_ui(ui, |ui| {
                for (i, (category, rows)) in group_by_category(&self.presets).into_iter().enumerate() {
                    if i > 0 {
                        ui.add_space(6.0);
                    }
                    ui.label(RichText::new(format!("{}  {}", category.to_uppercase(), rows.len())).small().strong().color(VFD_CYAN));
                    for p in rows {
                        // A refresh between press and release can reorder the menu.
                        let id = (&p.file, p.motion.map(|m| (m.duration_ms, m.note_events)));
                        ui.push_id(id, |ui| {
                            if let Some(motion) = p.motion {
                                ui.horizontal(|ui| {
                                    let kind = if motion.note_events == 0 { "controls only" } else { "with notes" };
                                    let label = format!("Play {} · {:.2}s · {kind}", p.name, motion.duration_ms as f64 / 1000.);
                                    if ui.selectable_label(p.name == self.selected_preset, label).on_hover_text(picker_tip(p)).clicked() {
                                        chosen = Some((p.file.clone(), Some(motion)));
                                    }
                                    if ui.small_button("Patch only")
                                        .on_hover_text("Load all starting controls without starting this gesture or its notes.")
                                        .clicked()
                                    {
                                        chosen = Some((p.file.clone(), None));
                                    }
                                });
                            } else if ui.selectable_label(p.name == self.selected_preset, &p.name).on_hover_text(picker_tip(p)).clicked() {
                                chosen = Some((p.file.clone(), None));
                            }
                        });
                    }
                }
            })
            .response
            .labelled_by(presets_label)
            .on_hover_ui(|ui| {
                // Counted only while hovered: the grouping is not cheap enough to run every frame.
                ui.label(format!("{} presets in {} categories", self.presets.len(), group_by_category(&self.presets).len()));
            });
        ctx.global_style_mut(|s| s.spacing.default_area_size = area);
        if let Some((file, play)) = chosen {
            // By file name: always exact, so two similar names can never load the wrong one.
            self.load_preset(&file, play);
        }
        let save_label = ui.label(RichText::new("Save as").color(SILK_SOFT)).id;
        ui.add(egui::TextEdit::singleline(&mut self.save_name).id(egui::Id::unique("preset-save-name")).desired_width(if wide { 90.0 } else { 80.0 })).labelled_by(save_label);
        let save_tip = format!("Save the live patch to the preset library as \"{}\"", self.save_name.trim());
        if ui.button("Save").on_hover_text(save_tip).clicked() {
            self.save_preset();
        }
    }

    /// Macros, XY Morph, cord opacity and the speaker saver.
    fn tools_group(&mut self, ui: &mut Ui, wide: bool) {
        self.tools_menu(ui);
        ui.toggle_value(&mut self.show_xy, "XY Morph").on_hover_text("Open the four-corner morph pad");
        // The narrow toolbar has no room for three more buttons, so the views share one menu there.
        if wide {
            self.view_toggles(ui);
        } else {
            ui.menu_button("Talk / Views",|ui| self.view_toggles(ui));
        }
        let cords_label = ui.label(RichText::new("Cords").color(SILK_SOFT)).id;
        ui.spacing_mut().slider_width = if wide { 100.0 } else { 70.0 };
        ui.add(egui::Slider::new(&mut self.cables.opacity, 0.2..=0.85).show_value(false))
            .labelled_by(cords_label)
            .on_hover_text("Patch-cord opacity on screen; does not change the sound");
        let saver = self.engine.read(|s| s.limiter.speaker_saver);
        let armed = saver && self.saver_off_armed.is_some_and(|at| self.clock().saturating_sub(at) < WRITE_CONFIRM_MS);
        // No wider than the name it stands for, which ends at the window's edge. SEND asks the same way.
        let text = if armed { "Saver OFF?" } else { "Speaker saver" };
        let mut shown = saver;
        let resp = ui.checkbox(&mut shown, RichText::new(text).color(if armed { WARN_ORANGE } else { ui.visuals().text_color() })).on_hover_text(
            "Caps the mixer volume of a panel whose PEAK and RESONANCE are both extreme, for edits from this window and from assistants. \
             Turning it off takes two clicks.",
        );
        if resp.changed() {
            self.toggle_speaker_saver(saver);
        }
    }

    fn view_toggles(&mut self, ui: &mut Ui) {
        ui.toggle_value(&mut self.stage, "Talk / Stage").on_hover_ui(|ui| {
            ui.label(format!(
                "Play the synth with your voice: Vocoder, Talkbox, Match, Voice, Sing, Robot, Chirp and Weird. Stage Mode also shows the running policy, its latency, who has control and a big PANIC in large type over \
                 the Listening Glass, the vowel chart and the Voice Field ({})",
                stage::STAGE_KEY
            ));
        });
        ui.toggle_value(&mut self.show_vowels, "Vowels")
            .on_hover_text("Vowel chart: the last voice take's F1/F2 path beside each panel's resonators. Reads only.");
        ui.toggle_value(&mut self.show_voice_field, "Voice Field")
            .on_hover_text("Which keys each panel is being sent, 49 keys by 3 panels: a model of the voices, not a measurement");
        ui.toggle_value(&mut self.show_glass, "Glass").on_hover_text(
            "Listening Glass: the synth input's last 6 s as a spectrogram, with each panel's resonator bands (a model from \
             the knobs) and the harmonics of the last note played. Reads only.",
        );
    }

    fn hud(&mut self, ui: &mut Ui, status: &EngineStatus, worker: &WorkerStatus, agent: Option<&AgentActivity>) {
        let (banner, cables, revision) =
            self.engine.read(|s| (s.assistant_banner.clone(), s.live_patch.virtual_cables.clone(), s.cord_revision()));
        if self.cables.review_jack.is_some_and(|jack| cables.len() <= 1 || !cables.iter().any(|c| c.from == jack || c.to == jack)) {
            self.cables.review_jack = None;
            self.cord_scroll_top = true;
        }
        let holds = agent.is_some_and(|a| a.holds_synth);
        let border = if holds { Stroke::new(2.0, AGENT_AMBER) } else { Stroke::new(1.0, VFD_CYAN.gamma_multiply(0.5)) };
        egui::Frame::NONE
            .fill(VFD_BG)
            .stroke(border)
            .corner_radius(3.0)
            .inner_margin(egui::Margin::symmetric(10, 6))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    let name = if banner.patch_name.is_empty() { "INIT PATCH" } else { banner.patch_name.as_str() };
                    ui.label(RichText::new(name.to_uppercase()).monospace().size(16.0).color(VFD_CYAN));
                    if history_button(ui, self.show_notice_log, !self.notice_log.is_empty()).clicked() {
                        self.show_notice_log = !self.show_notice_log;
                    }
                    ui.add_space(6.0);
                    // A trajectory this window started; an agent's run wins the strip.
                    let own = status.trajectory.as_ref().filter(|t| Some(t.started_ms) == self.own.trajectory_started_ms);
                    self.driver_strip(ui, agent, own);
                });
                if self.link_panels {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Editing LEFT, CENTER and RIGHT together").strong().color(WARN_ORANGE));
                        if ui.button("Unlink panels").clicked() {
                            self.link_panels = false;
                        }
                    });
                }
                if !banner.rationale.is_empty() {
                    self.rationale(ui, &banner.rationale);
                }
                let lines = self.hud_lines(status, worker, &banner, &cables);
                let shown = if self.hud_all { lines.len() } else { lines.len().min(HUD_LINES) };
                if shown < lines.len() {
                    // Cords are last in the HUD. Don't leave the panel dimmed
                    // if a higher priority message has hidden the filter.
                    self.cables.review_jack = None;
                }
                for (i, line) in lines.iter().take(shown).enumerate() {
                    ui.horizontal(|ui| {
                        self.hud_line(ui, line, &cables);
                        // The toggle rides on the last line shown, so it costs no row of its own.
                        if i + 1 == shown && lines.len() > HUD_LINES {
                            let label = if self.hud_all { "Show fewer".to_string() } else { format!("Show all ({})", lines.len()) };
                            if ui.small_button(label).on_hover_text("Every status line, or only the first three").clicked() {
                                self.hud_all = !self.hud_all;
                            }
                        }
                    });
                    if matches!(line, HudLine::Cords { .. }) && self.show_cords {
                        self.cord_rows(ui, &cables, revision);
                    }
                }
            });
    }

    /// The HUD's status lines, most urgent first: the window's own alarms, the last refusal, no
    /// synth, a MIDI mode mismatch, the speaker saver, how to patch, and the cords.
    fn hud_lines(&self, status: &EngineStatus, worker: &WorkerStatus, banner: &ps3300_core::state::AssistantBannerState, cables: &[ps3300_core::cables::VirtualCable]) -> Vec<HudLine> {
        let mut lines: Vec<HudLine> = said_once(self.safety_lines(worker)).into_iter().map(HudLine::Alarm).collect();
        lines.extend(self.refusal.clone().map(HudLine::Refusal));
        lines.extend(offline_line(status, worker, self.engine.midi_refusal().map(|r| r.to_string())));
        if matches!(status.connection, ConnectionStatus::SingleChannelWarning { .. }) {
            lines.push(HudLine::Mismatch);
        }
        lines.extend(banner.safety_warnings.iter().map(|w| HudLine::Saver(w.clone())));
        if !banner.cable_instructions.is_empty() {
            lines.push(HudLine::CableSteps(banner.cable_instructions.clone()));
        }
        if !cables.is_empty() {
            lines.push(HudLine::Cords { to_patch: cables.iter().filter(|c| !c.acknowledged_by_user).count(), total: cables.len() });
        }
        lines
    }

    fn hud_line(&mut self, ui: &mut Ui, line: &HudLine, cables: &[ps3300_core::cables::VirtualCable]) {
        match line {
            HudLine::Alarm(text) => {
                ui.add(egui::Label::new(RichText::new(text).strong().color(LED_RED)).wrap());
            }
            HudLine::Refusal(text) => self.refusal_line(ui, text),
            HudLine::Offline(text, tip) => {
                ui.add(egui::Label::new(RichText::new(text).strong().color(LED_AMBER)).wrap()).on_hover_text(tip.as_str());
            }
            HudLine::Mismatch => {
                ui.add(
                    egui::Label::new(
                        RichText::new(
                            "MIDI MODE MISMATCH: open Settings, Set up, line 2, and choose Detect again. The synth's Multi-channel MIDI \
                             setting does not match what this window sends, so panel edits can land on the wrong panel.",
                        )
                        .strong()
                        .color(LED_RED),
                    )
                    .wrap(),
                );
            }
            HudLine::Saver(w) => {
                ui.add(egui::Label::new(RichText::new(format!("SPEAKER SAVER: {w}")).color(WARN_ORANGE)).wrap());
            }
            HudLine::CableSteps(text) => {
                ui.add(egui::Label::new(RichText::new(text).color(VFD_CYAN.gamma_multiply(0.8))).wrap());
            }
            HudLine::Cords { to_patch, total } => {
                let text = match (to_patch, total) {
                    (0, 1) => "1 cord marked".to_string(),
                    (0, n) => format!("{n} cords marked"),
                    (1, _) => "1 cord to patch".to_string(),
                    (n, _) => format!("{n} cords to patch"),
                };
                let text = if self.cables.review_jack.is_some() { format!("{text} overall") } else { text };
                ui.label(RichText::new(text).strong().color(if *to_patch == 0 { SILK_DIM } else { WARN_ORANGE }));
                let label = if self.show_cords { "Hide cords" } else { "Show cords" };
                let names = cables.iter().map(cables_ui::cable_label).collect::<Vec<_>>().join("\n");
                if ui.small_button(label).on_hover_text(format!("Physical wiring checklist. USB cannot see the plugs.\n{names}")).clicked() {
                    self.show_cords = !self.show_cords;
                    self.cables.review_jack = None;
                    self.cord_scroll_top = true;
                }
                if let Some(jack) = self.cables.review_jack {
                    ui.label(RichText::new(format!("At {}", jack.label())).color(VFD_CYAN));
                    if ui.small_button("All cords").clicked() {
                        self.review_cords(None);
                    }
                }
            }
        }
    }

    /// The standing refusal in red with its dismiss button, in the banner.
    fn refusal_line(&mut self, ui: &mut Ui, text: &str) {
        if ui.small_button("x").on_hover_text("Dismiss").clicked() {
            self.refusal = None;
        }
        ui.add(egui::Label::new(RichText::new(in_plain_words(text)).strong().color(LED_RED)).wrap());
    }

    /// A reused ID alone does not authorize a tick on a different route.
    fn mark_cord(&mut self, shown: &VirtualCable, revision: u64, ack: bool) {
        let applied = self.engine.write(|s| {
            if s.cord_revision() != revision || !s.live_patch.virtual_cables.contains(shown) {
                return false;
            }
            s.set_cable_acknowledged(&shown.id, ack);
            true
        });
        if !applied {
            self.refuse("Check both jacks before marking the cord again. The wiring plan changed.");
        }
    }

    fn cord_rows(&mut self, ui: &mut Ui, cables: &[VirtualCable], revision: u64) {
        ui.label(RichText::new("PHYSICAL CORDS   Plug both ends on the PS-3300. USB cannot connect or detect jacks.").strong().color(WARN_ORANGE));
        if cables.iter().any(|c| c.acknowledged_by_user) {
            ui.label("Recheck saved marks at both jacks. Older versions marked drawings automatically.");
        } else {
            ui.label("Tick each cord after plugging it in. An audio test can suggest an effect but cannot identify a cable.");
        }
        let panels = self.engine.read(|s| s.live_patch.panels);
        let mut list = egui::ScrollArea::vertical().id_salt("physical_cords").max_height(108.0);
        if std::mem::take(&mut self.cord_scroll_top) {
            list = list.vertical_scroll_offset(0.0);
        }
        let filter = self.cables.review_jack;
        list.show(ui, |ui| {
            for c in cables.iter().rev().filter(|c| filter.is_none_or(|j| c.from == j || c.to == j)) {
                ui.horizontal(|ui| {
                    let mut ack = c.acknowledged_by_user;
                    // Keep the mouse-down tied to the row the player saw,
                    // even if a preset replaces it before mouse-up.
                    ui.push_id((&c.id, c.from, c.to, revision), |ui| {
                        let mark = if ack { RichText::new("Marked").color(SILK_DIM) }
                            else { RichText::new(cables_ui::PLUGGED_LABEL).color(WARN_ORANGE) };
                        let help = if ack { "Untick if either plug is out. A saved mark cannot verify the wiring." }
                            else { cables_ui::PLUGGED_HELP };
                        if ui.checkbox(&mut ack, mark).on_hover_text(help).changed() {
                            self.mark_cord(c, revision, ack);
                        }
                    });
                    ui.add(egui::Label::new(RichText::new(cables_ui::cable_label(c)).color(if ack { SILK_DIM } else { VFD_CYAN })).wrap());
                });
                let hint = cables_ui::cord_hint(c, &panels);
                if !hint.is_empty() {
                    ui.label(RichText::new(hint).color(SILK_SOFT));
                }
            }
        });
    }

    /// The last `NOTICE_HISTORY` notices, newest first, refusals in red. It opens at the right,
    /// over the mixer, so it never covers PANIC or the driver strip.
    fn notice_log_window(&mut self, ctx: &egui::Context, now: u64) {
        let mut open = self.show_notice_log;
        let corner = ctx.content_rect().right_top() + Vec2::new(-16.0, 130.0);
        let window = egui::Window::new("Notices").open(&mut open).order(VIEW_ORDER).resizable(false).default_width(420.0);
        window.pivot(Align2::RIGHT_TOP).default_pos(corner).show(ctx, |ui| {
            if self.notice_log.is_empty() {
                ui.label(RichText::new("Nothing yet.").color(SILK_DIM));
            }
            egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                for n in &self.notice_log {
                    ui.horizontal_top(|ui| {
                        ui.label(RichText::new(ago(now.saturating_sub(n.at))).monospace().size(11.0).color(SILK_DIM));
                        ui.add(egui::Label::new(RichText::new(in_plain_words(&n.text)).color(if n.refused { LED_RED } else { widgets::SILKSCREEN })).wrap());
                    });
                }
            });
        });
        self.show_notice_log = open;
    }

    /// The MIDI worker's trouble, a PANIC not known to have reached the synth and a send the
    /// worker refused, each in full, for as long as it holds. The HUD shows them, and Stage's page,
    /// where the toolbar is hidden.
    fn safety_lines(&self, worker: &WorkerStatus) -> Vec<String> {
        worker_line(worker).map(str::to_string).into_iter().chain(self.panic_problem.clone()).chain(self.send_problem.clone()).collect()
    }

    /// Preset description: at most two lines, with a toggle for the rest.
    fn rationale(&mut self, ui: &mut Ui, text: &str) {
        let font = egui::TextStyle::Body.resolve(ui.style());
        let width = (ui.available_width() - 70.0).max(100.0);
        let mut job = egui::text::LayoutJob::simple(text.to_string(), font, VFD_CYAN.gamma_multiply(0.8), width);
        if !self.show_full_rationale {
            job.wrap.max_rows = 2;
        }
        let galley = ui.painter().layout_job(job);
        let cut = galley.elided;
        ui.horizontal_top(|ui| {
            ui.add(egui::Label::new(galley));
            if cut || self.show_full_rationale {
                let label = if self.show_full_rationale { "less" } else { "more" };
                if ui.small_button(label).on_hover_text("Show the whole preset description").clicked() {
                    self.show_full_rationale = !self.show_full_rationale;
                }
            }
        });
    }

    /// The audio inputs that should be open and are not there, in a few words and in full.
    fn inputs_waited_for(&self) -> Option<(String, String)> {
        let waiting = ps3300_mcp::settings_tools::home_of(&self.engine)?.waiting();
        let says = || waiting.iter().map(|w| w.says.as_str()).collect::<Vec<_>>().join("\n");
        let short = match &waiting[..] {
            [] => return None,
            [one] => format!("Waiting for the {} input {}", one.input, one.device),
            many => format!("Waiting for inputs {}", many.iter().map(|w| w.device.as_str()).collect::<Vec<_>>().join(" and ")),
        };
        let detail = says();
        #[cfg(target_os = "macos")]
        let detail = format!("{detail}\nFor a new build, check for the macOS microphone prompt. Audio interfaces also need this permission.");
        Some((short, detail))
    }

    /// Leaving Stage keeps an established run alive. Give it precedence over
    /// idle and recent activity, without displacing an active transport's STOP.
    /// A saved sentence that was stopped under a key, by the player or by Call, keeps the strip until the
    /// keys are up.
    fn running_stage_strip(&mut self, ui: &mut Ui, rect: Rect) -> Option<String> {
        let id = self.stage_switch.run()?;
        let rests = self.stage_switch.sentence_rests() || self.stage_switch.sentence_ends_by_itself();
        let mode = if rests { stage_switch::StageMode::Sentence } else { self.stage_switch.mode() };
        if mode == stage_switch::StageMode::Off || !rests && self.stage_switch.waits_for().is_some()
            || !self.engine.policy_status().is_some_and(|p| p.from_window)
        {
            return None;
        }
        let name = self.stage_switch.articulation().map_or(mode.label(), |a| a.title()).to_uppercase();
        let (label, says) = if rests { ("Stop now".into(), format!("{name} stopped    Release the keys to finish")) } else { (format!("Stop {name}"), format!("{name} running")) };
        let width = ui.painter().layout_no_wrap(label.clone(), FontId::proportional(14.0), Color32::BLACK).size().x + 28.0;
        let stop = Rect::from_min_max(Pos2::new((rect.right() - width.max(118.0)).max(rect.left()), rect.top()), rect.max);
        let bar = Rect::from_min_max(rect.min, Pos2::new(stop.left() - 6.0, rect.bottom()));
        if bar.width() > 0.0 {
            let p = ui.painter().with_clip_rect(bar);
            p.rect_stroke(bar, 3.0, Stroke::new(1.0, VFD_CYAN), StrokeKind::Inside);
            p.text(bar.left_center() + Vec2::new(8.0, 0.0), Align2::LEFT_CENTER,
                format!("STAGE    {says}"), FontId::proportional(14.0), VFD_CYAN);
        }
        // A press that spans a change of run must not stop the next mode.
        let button = egui::Button::new(RichText::new(label).strong().color(Color32::BLACK)).fill(AGENT_AMBER);
        let clicked = ui.scope_builder(egui::UiBuilder::new().id_salt(("stop stage", id)).max_rect(stop), |ui| {
            ui.put(stop, button).on_hover_text("Stop this Stage mode and restore its controls. Stay on the front panel.").clicked()
        }).inner;
        if clicked && rests {
            self.stage_switch.cut_sentence();
        } else if clicked {
            self.set_stage_by_hand(stage_switch::StageMode::Off);
        }
        Some(says)
    }

    /// Driver strip: fills the rest of the patch-name row and says who is
    /// playing the synth besides the person at the keys. Amber while an agent
    /// job holds the synth, amber outline after a recent agent call, cyan
    /// outline for a trajectory this window started, empty when idle. While nothing
    /// runs, its right end names an audio input the app waits for.
    fn driver_strip(&mut self, ui: &mut Ui, agent: Option<&AgentActivity>, own: Option<&ps3300_midi::TrajectoryProgress>) {
        let w = ui.available_width();
        let (whole, resp) = ui.allocate_exact_size(Vec2::new(w, STRIP_H), Sense::hover());
        let (stop_w, file_w) = (118.0, 74.0);
        let running = agent.is_some_and(|a| a.holds_synth) || own.is_some();
        if !running && let Some(says) = self.running_stage_strip(ui, whole) {
            resp.widget_info(|| WidgetInfo::labeled(Role::Label, true, format!("Stage: {says}")));
            return;
        }
        let mut rect = whole;
        if !running && let Some((short, says)) = self.inputs_waited_for() {
            let text = RichText::new(short).size(14.0).strong().color(LED_AMBER);
            let wide = ui.painter().layout_no_wrap(text.text().to_owned(), FontId::proportional(14.0), LED_AMBER).size().x + 2.0;
            // What an agent did last keeps the first part of the strip.
            let at = Rect::from_min_max(Pos2::new(whole.right() - wide.min((w - AGENT_ROOM).max(0.0)), whole.top()), whole.max);
            ui.put(at, egui::Label::new(text).truncate()).on_hover_text(says);
            rect.max.x = at.left() - 6.0;
        }
        // The Stop of an agent's MIDI file takes its room from the bar, whose text is clipped to it.
        let file = agent.is_some_and(|a| a.kind == activity::Kind::MidiFile);
        let buttons = stop_w + 6.0 + if file { file_w + 6.0 } else { 0.0 };
        let bar = if running { Rect::from_min_max(rect.min, Pos2::new(rect.right() - buttons, rect.bottom())) } else { rect };
        let p = ui.painter().clone();
        let fill_progress = |f: f32, color: Color32| {
            let done = Rect::from_min_size(bar.min, Vec2::new(bar.width() * f.clamp(0.0, 1.0), bar.height()));
            p.rect_filled(done, 3.0, color);
        };
        let (label, text, color) = match (agent, own) {
            (Some(a), _) if a.holds_synth => {
                p.rect_filled(bar, 3.0, AGENT_AMBER);
                if let Some(f) = a.progress {
                    fill_progress(f, widgets::AGENT_AMBER_DEEP);
                }
                ("ASSISTANT", a.text.clone(), Color32::BLACK)
            }
            (_, Some(t)) => {
                fill_progress(t.progress, VFD_CYAN.gamma_multiply(0.18));
                p.rect_stroke(bar, 3.0, Stroke::new(1.0, VFD_CYAN), StrokeKind::Inside);
                ("YOU", format!("TRAJECTORY  {}", format_progress(t.elapsed_ms, t.duration_ms, &t.name)), VFD_CYAN)
            }
            (Some(a), None) => {
                p.rect_stroke(bar, 3.0, Stroke::new(1.0, AGENT_AMBER), StrokeKind::Inside);
                ("ASSISTANT", a.text.clone(), AGENT_AMBER)
            }
            // Nothing is drawn, and the tooltip says what the strip is for.
            (None, None) => ("", "Nothing else is playing the synth.".to_string(), SILK_DIM),
        };
        let clip = p.with_clip_rect(bar.shrink2(Vec2::new(4.0, 0.0)));
        let y = bar.center().y;
        let font = FontId::proportional(14.0);
        if !label.is_empty() {
            let mut end = bar.left();
            // Drawn twice, a hair apart, for a bold face.
            for dx in [0.0, 0.7] {
                end = clip.text(Pos2::new(bar.left() + 8.0 + dx, y), Align2::LEFT_CENTER, label, font.clone(), color).right();
            }
            clip.text(Pos2::new(end + 16.0, y), Align2::LEFT_CENTER, &text, font, color);
        }
        let says = match label {
            "" => text.clone(),
            "YOU" => format!("This window: {text}"),
            _ => format!("Assistant: {text}"),
        };
        resp.widget_info(|| WidgetInfo::labeled(Role::Label, true, says.as_str()));
        // The names and ids an agent's run carries are for whoever asks, not for the strip.
        let tip = match (agent.map(|a| a.detail.as_str()).filter(|d| !d.is_empty()), own) {
            (Some(d), None) => format!("{text}\n{d}"),
            (None, None) if agent.is_none() => "Nothing else is playing the synth. This strip turns amber while an assistant, a MIDI file or a \
                                                 measurement uses it."
                .to_string(),
            _ => text.clone(),
        };
        resp.on_hover_text(tip);
        if running {
            let stop = Rect::from_min_max(Pos2::new(rect.right() - stop_w, rect.top()), rect.max);
            let button = egui::Button::new(RichText::new("STOP (PANIC)").strong().color(Color32::WHITE)).fill(Color32::from_rgb(190, 30, 30));
            if ui.put(stop, button).on_hover_text(STOP_TIP).clicked() {
                self.panic();
            }
            if file {
                let at = Rect::from_min_size(Pos2::new(bar.right() + 6.0, rect.top()), Vec2::new(file_w, rect.height()));
                let tip = "Stops the MIDI file and lets its notes go. Keys you hold keep sounding.";
                if ui.put(at, egui::Button::new("Stop file")).on_hover_text(tip).clicked() {
                    self.stop_file();
                }
            }
        }
    }

    fn xy_window(&mut self, ctx: &egui::Context) {
        let mut open = self.show_xy;
        // Opens at the right edge, over the mixer, so it never covers PANIC or the driver strip.
        let corner = ctx.content_rect().right_bottom() - Vec2::new(16.0, 16.0);
        // One layer up with the other voice views: the cord layer would cross a middle-layer window.
        egui::Window::new("XY Morph").order(VIEW_ORDER).open(&mut open).resizable(false).pivot(Align2::RIGHT_BOTTOM).default_pos(corner).show(ctx, |ui| {
            ui.label("Drag to morph between the four corner patches.");
            // The engine remembers the last morph position until something
            // else changes the sound, so the dot follows the truth and dims
            // when the patch has moved on underneath it.
            let (xy_live, comparing) = self.engine.read(|s| (s.xy_pos, s.showing_stored()));
            let truthful = xy_live.is_some() && !comparing;
            if let Some((x, y)) = xy_live {
                self.xy = Vec2::new(x, y);
            }
            let size = 220.0;
            let (rect, resp) = ui.allocate_exact_size(Vec2::splat(size), Sense::click_and_drag());
            let p = ui.painter();
            p.rect_filled(rect, 4.0, VFD_BG);
            p.rect_stroke(rect, 4.0, Stroke::new(1.0, VFD_CYAN.gamma_multiply(0.6)), StrokeKind::Inside);
            for (i, (label, anchor)) in [("A", Align2::LEFT_TOP), ("B", Align2::RIGHT_TOP), ("C", Align2::LEFT_BOTTOM), ("D", Align2::RIGHT_BOTTOM)].into_iter().enumerate() {
                let pos = [rect.left_top(), rect.right_top(), rect.left_bottom(), rect.right_bottom()][i];
                let off = Vec2::new(if i % 2 == 0 { 6.0 } else { -6.0 }, if i < 2 { 4.0 } else { -4.0 });
                p.text(pos + off, anchor, label, FontId::monospace(13.0), VFD_CYAN);
            }
            let dot = rect.min + self.xy * size;
            p.circle_filled(dot, 7.0, if truthful { KORG_ORANGE } else { KORG_ORANGE.gamma_multiply(0.35) });
            if !truthful {
                ui.label("The sound has moved on since the last morph; drag to take it back.");
            }
            let touched = resp.dragged() || resp.clicked();
            if touched && comparing {
                self.refuse(HEARING_STORED);
            } else if touched && let Some(pos) = resp.interact_pointer_pos() {
                let v = ((pos - rect.min) / size).clamp(Vec2::ZERO, Vec2::splat(1.0));
                self.touch("the XY pad");
                let step = (!self.gesture_open).then_some("XY morph");
                let Some((moved, _)) = self.write_live(|s| s.morph_step(step, v.x, v.y)) else {
                    self.refuse(HEARING_STORED);
                    return;
                };
                self.xy = v;
                // A drag that has moved nothing yet has made no step.
                self.gesture_open |= moved > 0;
            }
            ui.horizontal(|ui| {
                for (i, name) in ["A", "B", "C", "D"].into_iter().enumerate() {
                    if ui.button(format!("Capture {name}")).on_hover_text("Store the current sound in this corner").clicked() {
                        self.engine.write(|s| s.capture_corner(i));
                        self.notify(format!("Captured corner {name}"));
                    }
                }
            });
        });
        self.show_xy = open;
    }

    /// The vowel chart, at the bottom left so it leaves PANIC and the driver strip clear.
    fn vowel_window(&mut self, ctx: &egui::Context, live: &HardwarePatch) {
        let screen = ctx.content_rect();
        let w = (screen.width() * 0.25).clamp(VOWEL_PLOT_MIN_W, VOWEL_PLOT_MAX_W);
        let trail = self.engine.read(|s| s.voice_trail.clone());
        let bands = voices::panel_formants(live);
        let mut open = self.show_vowels;
        egui::Window::new(widgets::titled(VOWEL_TITLE))
            .open(&mut open)
            .order(VIEW_ORDER)
            .resizable(false)
            .pivot(Align2::LEFT_BOTTOM)
            .default_pos(screen.left_bottom() + Vec2::new(16.0, -16.0))
            .show(ctx, |ui| {
                ui.set_width(w + 30.0);
                widgets::window_title_info(ui, VOWEL_TITLE, &voices::vowel_about());
                voices::vowel_chart(ui, trail.as_deref(), &bands, Vec2::new(w, w * 0.62));
            });
        self.show_vowels = open;
    }

    /// The Voice Field, bottom centre, over the keyboard it models.
    fn voice_field_window(&mut self, ctx: &egui::Context, status: &EngineStatus, now: u64) {
        let screen = ctx.content_rect();
        let cell = ((screen.width() * 0.5 - 100.0) / voices::FIELD_KEYS as f32).clamp(FIELD_CELL_MIN, FIELD_CELL_MAX);
        let field = voices::voice_field(status, &self.own, self.keys_held(status), self.others_keys(), now);
        let mut open = self.show_voice_field;
        egui::Window::new(widgets::titled(FIELD_TITLE))
            .open(&mut open)
            .order(VIEW_ORDER)
            .resizable(false)
            .pivot(Align2::CENTER_BOTTOM)
            .default_pos(Pos2::new(screen.center().x + 40.0, screen.bottom() - 16.0))
            .show(ctx, |ui| {
                widgets::window_title_info(ui, FIELD_TITLE, voices::FIELD_ABOUT);
                voices::voice_field_view(ui, &field, cell, 15.0, voices::Ink::WINDOW);
            });
        self.show_voice_field = open;
    }

    /// The Listening Glass, bottom right over the mixer, clear of PANIC and the driver strip.
    /// The synth input's ring is read here, on the UI thread.
    fn glass_window(&mut self, ctx: &egui::Context, live: &HardwarePatch, now: u64) {
        let screen = ctx.content_rect();
        let w = (screen.width() * 0.4).clamp(GLASS_PLOT_MIN_W, GLASS_PLOT_MAX_W);
        let input = self.hub.input(ps3300_audio::Role::Synth);
        let mut open = self.show_glass;
        let glass = &mut self.glass;
        egui::Window::new(widgets::titled(GLASS_TITLE))
            .open(&mut open)
            .order(VIEW_ORDER)
            .resizable(false)
            .pivot(Align2::RIGHT_BOTTOM)
            .default_pos(screen.right_bottom() - Vec2::new(16.0, 16.0))
            .show(ctx, |ui| {
                ui.set_width(w + listen::MARGINS);
                widgets::window_title_info(ui, GLASS_TITLE, &glass.about(input.is_some(), live));
                glass.view(ui, input.as_deref(), live, now, Vec2::new(w, w * 0.5), voices::Ink::WINDOW);
            });
        self.show_glass = open;
    }
}

impl eframe::App for Ps3300App {
    /// A key held in the window is let go, a take that runs is closed and named before the program ends,
    /// and a mode that runs puts back what it moved.
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.heard.end("The app was closed.");
        self.hold_keys(Vec::new());
        self.stage_switch.let_go_keys();
        self.stop_lab_on_close();
        self.performances.close(self.guard_server.as_ref());
        // Before the recorder, whose runtime a held pulse runs on.
        self.guard_server.iter().for_each(|s| s.close_drones());
        self.recorder.close();
        self.stage_switch.close();
        // A run that has just ended still owes the synth the values between two MIDI steps, and the
        // PANIC below drops what is owed.
        let until = Instant::now() + RETURN_WAIT;
        while self.engine.policy_return().0 && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(5));
        }
        crate::stop_window_engine(&self.engine);
    }

    /// Before every frame, and while the window is hidden too, where a pedal still has to work, a
    /// PANIC still gets its answer, a take that reached its hour or whose file failed is still
    /// stopped, and a mode that ends, or waits for the synth, is still followed.
    ///
    /// In eframe 0.38 a minimised or covered window gets this and no `ui`, and only when a repaint
    /// asked for falls due (`check_redraw_requests`, `update_logic_only`). With none asked for,
    /// nothing runs, so what is waited for here asks for the next look itself.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_sweep(ctx);
        if let Some(n) = self.stage_switch.poll(Instant::now()) {
            self.notify(n);
        }
        self.poll_scenes(ctx);
        self.poll_lab_save();
        self.poll_panic();
        self.poll_recorder();
        self.poll_check(ctx);
        if self.panic_pending.is_some() || self.recorder.busy() || self.recorder.going().is_some() || self.stage_switch.watches() {
            ctx.request_repaint_after(PENDING_LOOK);
        }
        // Stage's figures are not drawn in a hidden window, so their record is let go.
        if let Some(wait) = self.stage_page.live.close_unseen(Instant::now()) {
            ctx.request_repaint_after(wait);
        }
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        // List the new folder when the player changes it in Settings.
        if *self.library.dir != *self.presets_from {
            self.presets_from = self.library.dir.to_path_buf();
            self.presets = picker_rows(&self.library);
        }
        let typing = ctx.egui_wants_keyboard_input();
        // Esc also leaves a text field and closes a menu; it panics only when
        // it has neither to do, so a routine Esc does not stop a playback.
        // This pass has not drawn its menus yet. Query the popup retained from the last pass.
        let popup = egui::Popup::is_any_open(&ctx);
        let (undo, redo, panic, stage) = ctx.input(|i| {
            // An open preset or port menu takes the keys: undoing behind a popup the user is
            // reading rewrites the patch they cannot see, so undo and redo wait for it, as Esc does.
            let z = i.key_pressed(Key::Z) && i.modifiers.command && !typing && !popup;
            let f = i.key_pressed(Key::F) && i.modifiers.command && i.modifiers.shift && !typing && !popup;
            (z && !i.modifiers.shift, z && i.modifiers.shift, i.key_pressed(Key::Escape) && !typing && !popup, f)
        });
        #[cfg(target_os = "macos")]
        {
            while let Some(action) = self.menu.as_ref().and_then(mac_menu::Bar::next) {
                self.menu_action(&ctx, action);
            }
        }
        if !typing && !popup && !self.stage && !stage && !panic
            && ctx.input(|i| i.modifiers.matches_exact(egui::Modifiers::COMMAND) && i.key_pressed(Key::F))
        {
            self.open_find();
        }
        if !typing && !popup && !self.stage && !stage && !panic
            && ctx.input_mut(|i| i.consume_shortcut(&sound_lab::IDEA_SHORTCUT))
        {
            self.open_sound_idea();
        }
        if stage && self.stage {
            self.leave_stage();
        } else if stage {
            self.stage = true;
        }
        if !crate::settings_ui::blocks_patch_history(&ctx) {
            if undo {
                self.undo();
            }
            if redo {
                self.redo();
            }
        }
        if panic {
            self.panic();
        }
        self.scenes_window(&ctx);
        self.sound_check_pages(&ctx);

        let status = self.engine_status();
        self.own_check(&status);
        self.signal_path_pages(&ctx);
        let worker = self.worker_status();
        self.log_worker(&worker);
        let now = self.clock();
        let (live, stored, last_tool_ms, last_tool, recovery) = self.engine.read(|s| {
            (s.live_patch.clone(), s.stored_patch.clone(), s.assistant_banner.last_tool_timestamp_ms, s.assistant_banner.last_tool.clone(), s.compare_recovery())
        });
        if recovery.is_some() && recovery != self.last_compare_recovery {
            self.notify("A/B ended after a patch or MIDI route change. Undo once to get your earlier live patch back.");
        }
        self.last_compare_recovery = recovery;
        self.agent_notes.observe(&status, &self.own, last_tool_ms);
        // Open or not, so the glass has the last note and the band moves when it opens.
        self.glass.observe(&status, &live, now);
        // The same for the keys the rings light: a key held before they open is lit when they do.
        self.rings.keys.observe(self.engine.send_log(), status.connection.is_connected(), status.layout);
        let agent = activity::agent_activity(&status, &last_tool, last_tool_ms, now, &self.own, self.agent_notes.count);

        if self.stage {
            self.write_armed = None;
            self.lab.rest();
            egui::CentralPanel::default().frame(egui::Frame::NONE).show(ui, |ui| self.stage_view(ui, &status, &live, &worker, now));
            if !ctx.input(|i| i.focused) || !self.stage {
                self.stage_switch.let_go_push();
            }
            self.end_frame(&ctx, now);
            ctx.request_repaint_after(self.stage_frame(&status));
            return;
        }
        self.stage_page.live.close();
        // A saved sentence is said from this keyboard (`apply_panel_actions`), and a movement played.
        if !self.stage_switch.run_has_keys() {
            self.stage_switch.let_go_keys();
        }
        self.stage_switch.let_go_push();

        egui::Panel::top("toolbar").show(ui, |ui| {
            ui.add_space(3.0);
            self.toolbar(ui, &status, &worker, agent.as_ref(), &last_tool, last_tool_ms);
            self.start.below = ui.min_rect().bottom();
            ui.add_space(3.0);
            self.hud(ui, &status, &worker, agent.as_ref());
            self.change_strip(ui);
            ui.add_space(4.0);
        });

        let docked = self.find_dock(ui);
        // The knobs show what sounds, with each channel volume where the player set it.
        let (shown, channels, hands) = self.engine.read(|s| (s.shown_patch(), s.channels_under_run(), s.hands.clone()));
        let mut fx = Fx { live: &shown, channels, hands, stored: &stored, edits: Vec::new(), actions: Vec::new(), panel: Vec::new() };
        let keys = activity::lit_keys(&status, &self.own, &self.keys_held(&status).0, self.others_keys(), now);
        let view = front_panel::PanelView {
            keys: &keys,
            // A port that reads connected carries nothing under a stalled or stopped worker.
            connected: matches!(status.connection, ConnectionStatus::Connected { .. }) && worker.alive,
            layout: status.layout,
            sounding: activity::sounding_panels(&status, now),
            agent_panels: agent.as_ref().filter(|a| a.holds_synth).map_or([false; 3], |a| a.panels),
        };
        self.cables.begin_frame(&ctx);
        egui::CentralPanel::default().frame(egui::Frame::NONE.fill(APP_BG)).show(ui, |ui| {
            // The instrument is one picture: scale it to the space and centre it.
            let avail = ui.available_rect_before_wrap();
            let s = (avail.width() / DESIGN.x).min(avail.height() / DESIGN.y);
            let size = DESIGN * s;
            let rect = Rect::from_min_size(Pos2::new(avail.center().x - size.x / 2.0, avail.top()), size);
            ui.advance_cursor_after_rect(rect);
            self.front_panel(ui, &mut fx, rect, &view, docked);
            self.movement.keys_top = front_panel::keys_top(rect);
            if docked {
                self.find_legend(ui, Rect::from_min_max(rect.left_bottom(), avail.right_bottom()), &mut fx);
            }
            // Cords fade while the pointer reads the panel; their plugs stay solid.
            let fade = ui.rect_contains_pointer(rect);
            self.cables.finish(&ctx, avail, &live.virtual_cables, &mut fx.actions, fade, s);
            if view.agent_panels.iter().any(|&b| b) {
                ui.painter().rect_stroke(avail.shrink(1.0), 0.0, Stroke::new(2.0, AGENT_AMBER), StrokeKind::Inside);
            }
        });

        if self.lab.open || docked { self.sound_lab(&ctx, docked); }
        if self.start.open { self.start_window(&ctx); }
        if self.keep.open { self.keep_window(&ctx); }
        self.say_what_stays();
        if self.movement.open { self.movement_window(&ctx); }
        if self.show_xy {
            self.xy_window(&ctx);
        }
        if self.show_vowels {
            self.vowel_window(&ctx, &live);
        }
        if self.show_voice_field {
            self.voice_field_window(&ctx, &status, now);
        }
        if self.show_glass {
            self.glass_window(&ctx, &live, now);
        }
        if self.show_notice_log {
            self.notice_log_window(&ctx, now);
        }
        self.review_program_write(&ctx);

        let Fx { edits, actions, panel, .. } = fx;
        self.apply_edits(edits);
        self.apply_cable_actions(actions);
        // After the frame drew, so a text field clicked this frame already has the keyboard.
        self.read_computer_keys(&ctx);
        self.apply_panel_actions(panel);
        self.end_frame(&ctx, now);
        let interactive = self.show_glass || self.slot_write.is_some() || ctx.input(|i| i.pointer.any_down());
        ctx.request_repaint_after(panel_frame(&status, agent.as_ref(), now.saturating_sub(last_tool_ms), interactive));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The preset picker lists the new folder once the player moves it in Settings
    /// through a clone of the window's library. Seen failing with the list
    /// read once at start: the picker still listed the old, empty folder.
    #[test]
    fn the_preset_picker_lists_the_new_folder_after_the_presets_folder_moves() {
        use egui_kittest::Harness;
        let root = std::env::temp_dir().join(format!("ps3300-picker-moves-{}", std::process::id()));
        let (old, new) = (root.join("old"), root.join("new"));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&old).unwrap();
        std::fs::create_dir_all(&new).unwrap();
        PresetLibrary::new(&new).save(&PresetFile::from_hardware("Moved Here", "test", &HardwarePatch::default())).unwrap();
        let library = PresetLibrary::new(&old);
        let shared = library.clone();
        let engine = Engine::start(ps3300_midi::EngineConfig { midi_enabled: false, ..Default::default() });
        let mut h = Harness::builder().with_size((1560.0, 980.0)).build_eframe({
            let engine = engine.clone();
            move |cc| Ps3300App::new(None, cc, engine, library, 3300, true)
        });
        h.run();
        assert!(!h.state().presets.iter().any(|p| p.name == "Moved Here"), "the old folder holds no such preset");
        shared.move_to(&new);
        h.run();
        let names: Vec<String> = h.state().presets.iter().map(|p| p.name.clone()).collect();
        assert!(names.iter().any(|n| n == "Moved Here"), "the picker lists the new folder: {names:?}");
        engine.shutdown();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn progress_format_matches_hud_spec() {
        assert_eq!(format_progress(4200, 12000, "Slow Rise"), "00:04.2 / 00:12.0 | Slow Rise");
        assert_eq!(format_progress(61_500, 120_000, "x"), "01:01.5 / 02:00.0 | x");
    }

    #[test]
    fn every_field_has_silkscreen() {
        for f in PANEL_FIELDS.iter().chain(MIXER_FIELDS) {
            if f.name != "temperament_cents" {
                assert!(!silk(f.name).is_empty(), "{}", f.name);
            }
        }
        assert_eq!(selector_steps("sg_waveform").len(), 6);
        assert_eq!(selector_steps("scale"), ["16'", "8'", "4'", "2'"]);
    }

    /// A calibrate_tuning run that could not be saved (no Device Inquiry reply yet, no data
    /// directory) still tunes a preset loaded from the window, as it does one loaded by
    /// load_preset.
    #[test]
    fn the_window_loads_presets_with_this_sessions_calibration() {
        use ps3300_core::profile::{CorrectionSource, ProfileStore};
        use ps3300_core::scala::TuningCorrection;
        let engine = Engine::start(ps3300_midi::EngineConfig { midi_enabled: false, ..Default::default() });
        let dir = std::env::temp_dir().join(format!("ps3300-window-corrections-{}", std::process::id()));
        let store = ProfileStore::new(&dir);
        assert_eq!(window_corrections(&engine, Some(&store)), [None; 3], "nothing measured yet");

        let center = TuningCorrection { fine_cents: 9.8, pot_cents: [-2.0; 12], ..Default::default() };
        engine.record_session_tuning([None, Some(center), None], std::time::Instant::now(), None);
        assert!(engine.status().capabilities.is_none(), "no Device Inquiry reply offline, so nothing was saved");
        let got = window_corrections(&engine, Some(&store));
        let c = got[1].expect("CENTER takes this session's run");
        assert_eq!((c.correction, c.source), (center, CorrectionSource::Session));
        assert!(got[0].is_none() && got[2].is_none());
        assert_eq!(window_corrections(&engine, None), got, "with no data directory as well");
        engine.shutdown();
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A snapshot's window reads a running MIDI worker whatever the engine's own worker says, so
    /// a test machine that stalls the worker past `WORKER_STALL` cannot turn a snapshot red. The
    /// engine here is shut down, so its worker reads stopped, as a stalled one reads stalled. A
    /// worker status a test sets with `set_test_worker` before `set_test_state` is kept. Seen
    /// failing with set_test_state leaving the worker alone: the window read the stopped worker.
    #[test]
    fn set_test_state_pins_a_running_worker_unless_a_test_set_one() {
        use egui_kittest::Harness;
        let engine = Engine::start(ps3300_midi::EngineConfig { midi_enabled: false, ..Default::default() });
        engine.shutdown();
        assert_eq!(engine.worker_status().state, WorkerState::Stopped, "the engine's own worker has stopped");
        let window = |engine: Arc<Engine>| {
            let dir = std::env::temp_dir().join(format!("ps3300-window-test-worker-{}", std::process::id()));
            Harness::builder().with_size((800.0, 600.0)).build_eframe(move |cc| Ps3300App::new(None, cc, engine, PresetLibrary::new(dir), 3300, true))
        };
        let status = engine.status();
        let state = || (status.clone(), 1_000, OwnRuns::default(), AgentNotes::default());

        let mut h = window(engine.clone());
        let (st, now, own, notes) = state();
        h.state_mut().set_test_state(st, now, own, notes);
        let w = h.state().worker_status();
        assert!(w.alive && w.state == WorkerState::Running && w.reason.is_none(), "set_test_state pins a running worker: {w:?}");

        let stalled = WorkerStatus { alive: false, state: WorkerState::Stalled, last_tick_ms_ago: Some(1_500), reason: Some("stuck".into()) };
        let mut h = window(engine);
        h.state_mut().set_test_worker(stalled.clone());
        let (st, now, own, notes) = state();
        h.state_mut().set_test_state(st, now, own, notes);
        assert_eq!(h.state().worker_status(), stalled, "a worker set before set_test_state is kept");
    }
}
