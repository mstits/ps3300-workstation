//! Play from the keys, the third tab under Transform: the player chooses a kept sentence, or a sound
//! that was played in, the synth plays it, and then a key plays it at that key's pitch. Under its dials
//! are who says it and how it moves ([`rows`]), which can be as a hum of the player's did ([`own`]).
//!
//! A strike with no breath under it yet can be given one here, however long ago it was kept ([`breath`]).
//! The woven sound is then chosen in place of the strike. If the player chose another sound meanwhile it
//! is kept all the same, and their choice stays. A page that is not drawn, for Stage or for another page,
//! takes it up once it is drawn again. PANIC, Stop and an assistant that plays change nothing in it, as it
//! asks the synth for nothing. Two things end it before it is kept: a sound opened here from Find a Sound
//! (`show_sentence`), and the app closing.
//!
//! The page is drawn from a [`View`] and answers with an [`Ask`], so it can be drawn in any state
//! without a synth. What a sentence needs before it starts, and every way it ends, is in
//! `stage_switch::sentence`. Closing this page ends nothing: the strip above the front panel has the
//! same stop.

use super::breath::{AtWork, Woven};
use super::keep::let_go;
use super::stage_switch::{CameBack, Movement, NotReady, StageMode, Stands};
use super::*;
use own::{FromWav, Own};
use panel_pen::{Dial as Scale, Pen, SILK};
use ps3300_core::expression::Expression;
use ps3300_core::keep::Pin;
use ps3300_core::phrase::{Listed, PhraseControls, SayTiming};
use ps3300_core::profile::{FreshCalibration, NoFreshCalibration, fresh_calibration, in_tune_in_words};
use ps3300_mcp::played_sound::Refused;

pub(super) mod own;
mod rows;

/// How soon the page is drawn again while a sentence runs, so that its line moves.
const MOVES: Duration = Duration::from_millis(45);
/// Room for one dial, points. Four stand side by side in the window at its least width.
const DIAL: Vec2 = Vec2::new(84.0, 90.0);
/// The same in a low window, where the list needs the height.
const LOW_DIAL: Vec2 = Vec2::new(84.0, 78.0);
/// A dial's place at rest, of 0 to 127: straight up.
const HOME: u8 = 64;
/// A window lower than this has its lines closer together, points.
const LOW: f32 = 700.0;
/// Under Details, as the list needs the room.
const NO_RECORDING: &str = "Every sound comes from the PS-3300. No recording is played.";
/// Under Details, after why a sound is not put in tune. No page of this window makes a calibration.
const GET_ONE: &str = "A calibration is the tuning check: it measures how far each key of the synth is off. To get one, ask an assistant to measure the tuning: Create, Connect an assistant.";

fn is_low(ui: &Ui) -> bool {
    ui.ctx().content_rect().height() < LOW
}

/// The page as it stands.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct View {
    pub sentences: Vec<Listed>,
    pub chosen: Option<String>,
    /// A breath is being put under a strike.
    pub weaves: bool,
    pub dials: PhraseControls,
    pub movements: Vec<Movement>,
    pub movement: Option<String>,
    /// How far the movement goes, 0 to 1.
    pub depth: f64,
    pub wav: FromWav,
    pub stands: Stands,
    /// Whether a sentence can start now.
    pub ready: Result<(), NotReady>,
    /// Why the last one did not start or stopped by itself, or what the last press did not do.
    pub problem: Option<String>,
    pub held_down: Vec<String>,
    /// What the player keeps as it is under the one that runs, and it has to change.
    pub kept: Vec<Pin>,
    /// What came back after the last one, and whether a control the player moved stays moved.
    pub came_back: Option<(CameBack, bool)>,
    /// What the next one is put in tune by, or why it is not.
    pub tuned: FreshCalibration,
    /// How late the last one was. None until one has been said, and while one plays.
    pub timing: Option<SayTiming>,
    pub call: stage_switch::Call,
}

impl View {
    fn is_chosen(&self, l: &Listed) -> bool {
        self.chosen.as_ref() == Some(&l.name)
    }

    /// The one chosen, if it can be played.
    fn row(&self) -> Option<&Listed> {
        self.sentences.iter().find(|l| self.is_chosen(l) && l.says.is_ok())
    }

    /// There is a sound to choose, and not only sentences.
    fn has_sounds(&self) -> bool {
        self.sentences.iter().any(|l| l.says.is_ok() && !rows::is_sentence(l))
    }

    /// Call ended the last one and is still open. This says what to do as well as `ready` does, and stands
    /// in its place.
    fn call_ended_it(&self) -> Option<&String> {
        let open = self.stands == Stands::Idle && self.ready.as_ref().is_err_and(|no| no.mute_call);
        self.problem.as_ref().filter(|why| open && why.ends_with(AFTER_CALL))
    }

    /// The movement on it. At depth 0 there is none.
    fn moves(&self) -> Option<&Movement> {
        self.movements.iter().find(|m| self.movement.as_ref() == Some(&m.name) && self.depth > 0.0)
    }
}

/// What was asked of the page in one frame.
#[derive(Debug, Default, PartialEq)]
struct Ask {
    choose: Option<String>,
    /// A breath under the strike of this name.
    breathe: Option<String>,
    turn: Option<PhraseControls>,
    /// Another movement, or none.
    movement: Option<Option<String>>,
    /// One from a recording.
    from_wav: bool,
    /// The window it is drawn in.
    draw: bool,
    depth: Option<f64>,
    hear: bool,
    stop: bool,
    stop_now: bool,
    mute_call: bool,
    /// What the player lets go of, so that this can change it.
    let_go: Vec<Pin>,
}

/// What the window keeps of the page between frames.
#[derive(Default)]
pub(super) struct Saved {
    said: Option<String>,
    pub(super) own: Own,
    /// The work on a breath, and the strike it goes under.
    weave: Option<(AtWork<Woven>, String)>,
    /// Tests: drawn in place of what the switch says.
    #[cfg(test)]
    pub(super) shown: Option<View>,
    /// Tests: the work on a breath waits for this before it reads anything.
    #[cfg(test)]
    gate: Option<Arc<std::sync::Mutex<()>>>,
}

/// A dial between two values, with the one it rests at in the middle.
struct Dial {
    name: &'static str,
    ends: [f64; 2],
    rest: f64,
    tip: &'static str,
}

const MELODY: Dial = Dial {
    name: "Melody", ends: PhraseControls::PITCH, rest: 1.0,
    tip: "How much the voice rises and falls. All the way down it stays on one note",
};
const SPEED: Dial = Dial { name: "Speed", ends: [0.5, 1.5], rest: 1.0, tip: "Slower or faster. The pitch stays where it is" };
/// The voice's formants go down as the body grows, so the ratio falls as the dial turns up.
const BODY: Dial = Dial { name: "Body size", ends: [1.12, 0.9], rest: 1.0, tip: "A smaller or a larger speaker. The pitch stays where it is" };
const BREATH: Dial = Dial { name: "Breath", ends: PhraseControls::BREATH_DB, rest: 0.0, tip: "How strong the breath and the consonants are" };

impl Dial {
    /// The value at `at` of 0 to 127.
    fn value(&self, at: u8) -> f64 {
        let ([low, high], rest) = (self.ends, self.rest);
        match f64::from(at.min(127)) {
            at if at <= f64::from(HOME) => low + (rest - low) * at / f64::from(HOME),
            at => rest + (high - rest) * (at - f64::from(HOME)) / f64::from(127 - HOME),
        }
    }

    /// Where `value` stands, 0 to 127.
    fn place(&self, value: f64) -> u8 {
        let ([low, high], rest, home) = (self.ends, self.rest, f64::from(HOME));
        let below = (value - low) / (rest - low);
        let at = if below <= 1.0 { below * home } else { home + (value - rest) / (high - rest) * (127.0 - home) };
        at.round().clamp(0.0, 127.0) as u8
    }

    /// Draw it at `value`, which reads as `reads`. Gives the value it is turned to.
    fn show(&self, ui: &mut Ui, value: f64, reads: &str) -> Option<f64> {
        let (room, s) = if is_low(ui) { (LOW_DIAL, 0.72) } else { (DIAL, 0.86) };
        let (rect, response) = ui.allocate_exact_size(room, Sense::click_and_drag());
        let at = self.place(value);
        let turned = widgets::handle_drag(ui, &response, at, HOME).map(|edit| self.value(edit.value));
        let c = rect.center();
        let pen = Pen { overview: false, painter: ui.painter().clone(), origin: c, ps: 1.0, s, dx: 0.0, dy: 0.0 };
        pen.knob_face(0.0, 0.0, 19.0, f32::from(at) / 127.0, Scale::Ticks, None, response.hovered() || response.dragged());
        let word = room.y / 2.0 - 8.0;
        for (dy, text, color) in [(-word, self.name, SILK), (word, reads, VFD_CYAN)] {
            ui.painter().text(c + Vec2::new(0.0, dy), Align2::CENTER_CENTER, text, FontId::proportional(12.5), color);
        }
        response.widget_info(|| WidgetInfo::slider(ui.is_enabled(), value, self.name));
        response.on_hover_text(format!("{}. Double-click to put it back", self.tip));
        turned
    }
}

/// How a dial reads at rest.
const NORMAL: &str = "normal";

/// How a dial at `value` reads in per cent of the sentence as it was made.
fn against(value: f64) -> String {
    if (value - 1.0).abs() < 0.005 { NORMAL.into() } else { format!("{:.0}%", value * 100.0) }
}

/// The four dials, side by side. Gives them as they stand once one is turned. Melody does nothing to a
/// sound that has no voice, nor Breath to one that has no noise, so they are shut for it.
fn dials(ui: &mut Ui, at: PhraseControls, [voice, noise]: [bool; 2]) -> Option<PhraseControls> {
    let mut to = at;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        let melody = if at.pitch < 0.005 { "one note".into() } else { against(at.pitch) };
        // The formants' ratio against the length of the body that has them.
        let size = 1.0 / at.tract;
        let body = match size {
            s if (s - 1.0).abs() < 0.005 => NORMAL.into(),
            s if s > 1.0 => format!("{:.0}% larger", (s - 1.0) * 100.0),
            s => format!("{:.0}% smaller", (1.0 - s) * 100.0),
        };
        let breath = if at.breath_db.abs() < 0.5 { NORMAL.into() } else { format!("{:+.0}", at.breath_db) };
        let open = |ui: &mut Ui, on, dial: Dial, value, reads: &str| ui.add_enabled_ui(on, |ui| dial.show(ui, value, reads)).inner;
        if let Some(v) = open(ui, voice, MELODY, at.pitch, &melody) { to.pitch = v; }
        if let Some(v) = SPEED.show(ui, at.speed, &against(at.speed)) { to.speed = v; }
        if let Some(v) = BODY.show(ui, at.tract, &body) { to.tract = v; }
        if let Some(v) = open(ui, noise, BREATH, at.breath_db, &breath) { to.breath_db = v; }
    });
    (to != at).then_some(to)
}

/// What is said of a sentence that is silent and ends: with a key down or none, and with Call.
pub(super) fn finishing(key_down: bool, call: stage_switch::Call) -> (String, Color32) {
    use stage_switch::Call;
    let says = match (key_down, call) {
        (true, Call::Muted) => "Release the keys to finish.",
        (true, Call::Open) => "Call is open. Release the keys, or people on the call can hear the synth.",
        (true, Call::EndsIt) => "Call was opened, so it went silent. Release the keys to finish.",
        (false, Call::Muted | Call::Open) => "Finishing.",
        (false, Call::EndsIt) => "Call was opened, so it went silent. Finishing.",
    };
    (says.into(), if key_down { WARN_ORANGE } else { VFD_CYAN })
}

/// The words beside the buttons: what happens now, or what the player has to do first.
fn now(view: &View) -> Option<(String, Color32)> {
    let doing = if view.row().is_none_or(rows::is_sentence) { "Saying" } else { "Playing" };
    Some(match &view.stands {
        Stands::Starting => ("Getting the synth ready.".into(), VFD_CYAN),
        Stands::Runs(l) => match l.key.filter(|_| l.playing) {
            Some(key) => (format!("{doing} it on {}.", stage_play::words::key_name(key)), VFD_CYAN),
            None => ("Press a key, on the synth or on the screen.".into(), VFD_CYAN),
        },
        Stands::Rests { keys } => finishing(*keys, view.call),
        Stands::Idle => match &view.ready {
            Err(why) => (view.call_ended_it().unwrap_or(&why.why).clone(), WARN_ORANGE),
            Ok(()) if view.row().is_some() => return None,
            Ok(()) => (if view.has_sounds() { "Choose a sentence or a sound first." } else { "Choose a sentence first." }.into(), SILK_SOFT),
        },
    })
}

/// The last one was late: why, what to do, and the button that plays it again, on one line of the page. It
/// can be pressed when Hear it can. True once pressed.
fn it_was_late(ui: &mut Ui, sentence: bool, can: bool) -> bool {
    ui.horizontal_wrapped(|ui| {
        ui.colored_label(WARN_ORANGE, "The Mac was busy, so part came late. Close other apps, then");
        ui.add_enabled(can, egui::Button::new(if sentence { "Say it again" } else { "Play it again" })).clicked()
    })
    .inner
}

/// How late the last one was, for Details.
fn last_time(t: &SayTiming) -> String {
    let many = |n: u64, what: &str| if n == 1 { format!("1 {what}") } else { format!("{n} {what}s") };
    let mut says = Vec::new();
    if t.late_wakes > 0 {
        says.push(format!("{}, the longest {:.0} ms.", many(t.late_wakes, "late moment"), t.worst_wake_ms));
    }
    if t.changes_late > 0 {
        says.push(format!("{} reached the synth late.", many(t.changes_late, "change")));
    }
    if t.frames_passed_over > 0 {
        says.push(format!("the app skipped {} ms of it to keep time.", t.frames_passed_over * 10));
    }
    match says.split_first_mut() {
        None => return "Last time: nothing was late.".into(),
        Some((_, rest)) => rest.iter_mut().for_each(|s| *s = s.replacen("the app", "The app", 1)),
    }
    format!("Last time: {}", says.join(" "))
}

/// What became of the player's own sound.
fn came_back(back: CameBack, kept: bool) -> (String, Color32) {
    let (says, color) = match back {
        CameBack::Exactly if kept => ("Your own sound is back.", VFD_CYAN),
        CameBack::Exactly => ("Your own sound is back, exactly as it was.", VFD_CYAN),
        CameBack::Rounded => ("Your own sound is back, almost exactly. Check its tuning before you save it.", WARN_ORANGE),
        CameBack::Unknown => ("The app could not check your own sound. Listen to it before you save it.", WARN_ORANGE),
    };
    (if kept { format!("{says} What you moved meanwhile stays where you left it.") } else { says.into() }, color)
}

/// Whether the next one, or the one that plays, is put in tune, in one line. All of the reason is under
/// Details.
fn in_tune(view: &View) -> Option<String> {
    let not = |why: &str| format!("Not put in tune: {why}.");
    Some(match (&view.stands, &view.tuned) {
        (Stands::Starting | Stands::Rests { .. }, _) => return None,
        (Stands::Runs(live), _) if live.in_tune => "It plays in tune.".into(),
        (Stands::Runs(_), Ok(_)) => not("the tuning check is newer. Press Stop, then Hear it"),
        (Stands::Idle, Ok(_)) => "It will play in tune.".into(),
        // Nobody has asked for a check yet, so nothing is wrong.
        (Stands::Runs(_), Err(NoFreshCalibration::None)) => "It plays as the synth is tuned now. See Details.".into(),
        (_, Err(NoFreshCalibration::None)) => "It will play as the synth is tuned now. See Details.".into(),
        (_, Err(why)) => format!("{} See Details.", not(&why.in_short())),
    })
}

/// How high all in the window is but for the list of kept sounds, as it was last drawn.
fn beside_the_list(ui: &Ui) -> Option<f32> {
    ui.data(|d| d.get_temp(ui.scope_id().with("beside the list")))
}

/// The most the list may be high: the whole lines of it that all else in the window leaves room for, and
/// one line where there is room for none.
fn room_for_the_list(ui: &Ui) -> f32 {
    let (line, between) = (ui.spacing().interact_size.y, ui.spacing().item_spacing.y);
    let room = ui.clip_rect().height() - beside_the_list(ui).unwrap_or_default();
    ((room + between) / (line + between)).floor().max(1.0) * (line + between) - between
}

/// Keep how high all but the list is, once the page is drawn with its `list` that high. The closed Details
/// are still to come. Where it changed, this frame is drawn anew, so that nobody sees the list jump.
///
/// From the press of Hear it until the player's own sound is back the list does not grow, so a line that
/// goes away leaves its room free and Hear it and Stop stay under the mouse.
fn measure(ui: &Ui, list: f32, idle: bool) {
    let (of, was) = (ui.spacing(), beside_the_list(ui));
    let mut beside = ui.min_rect().height() - list + of.item_spacing.y + of.interact_size.y + of.window_margin.sum().y;
    if !idle {
        beside = beside.max(was.unwrap_or_default());
    }
    if was.is_none_or(|was| (was - beside).abs() > 0.5) {
        ui.data_mut(|d| d.insert_temp(ui.scope_id().with("beside the list"), beside));
        ui.ctx().request_discard("the list of kept sounds has another height");
        ui.ctx().request_repaint();
    }
}

/// Draw the page but for its Details, with `taken` points at the end of its first line in use. Gives what was
/// asked for, and how high the list is.
fn show(ui: &mut Ui, view: &View, taken: f32) -> (Ask, f32) {
    let mut ask = Ask::default();
    let idle = view.stands == Stands::Idle;
    let low = is_low(ui);
    let gap = if low { 1.0 } else { 4.0 };
    if low {
        ui.spacing_mut().item_spacing.y = 2.0;
    }
    // The tab over it names the page, and "Say a recording" stands at the end of this line. A sound check has
    // the line until it is closed. One more line for it would be one less of the list.
    let line = Vec2::new(ui.available_width(), ui.spacing().interact_size.y);
    if !heard_return::in_a_line(ui, line.x - taken) {
        ui.allocate_ui_with_layout(line, egui::Layout::left_to_right(egui::Align::Center), |ui| {
            ui.set_min_height(line.y);
            ui.label(format!("Choose a sentence{}. Nothing plays until Hear it.", if view.has_sounds() { " or a sound" } else { "" }));
        });
    }
    ui.add_space(gap);
    // A long list scrolls by itself, so that it pushes nothing under it off the page.
    let room = room_for_the_list(ui);
    // The one chosen is brought into view when it is another one or the room is, and stays where the player
    // scrolls to after that.
    let (shown, of) = (ui.scope_id().with("the list shows"), (view.chosen.clone(), room.round() as i32));
    let bring = ui.data(|d| d.get_temp(shown)) != Some(of.clone());
    let list = ui.scope(|ui| {
        // The bar says that there is more. A fade would dim the last line, which can be the one chosen.
        let scroll = &mut ui.spacing_mut().scroll;
        *scroll = egui::style::ScrollStyle::solid();
        scroll.fade.strength = 0.0;
        // Without a least height of its own a scrolling list takes 64 points. One that glides to its place
        // goes past it when it is sent there twice, as in the first frames of a page.
        let list = egui::ScrollArea::vertical().id_salt("kept sounds").max_height(room).min_scrolled_height(room).animated(false);
        list.show(ui, |ui| rows::list(ui, view, bring))
    });
    if bring {
        ui.data_mut(|d| d.insert_temp(shown, of));
    }
    ask.choose = list.inner.inner;
    rows::ways(ui, view, &mut ask);
    let chosen = view.row();
    if let Some(row) = chosen {
        let says = row.says.as_deref().unwrap_or_default();
        let text = if rows::is_sentence(row) { RichText::new(format!("“{says}”")).size(17.0) } else { RichText::new(says).size(15.0) };
        ui.add_space(gap);
        ui.label(text.color(SILK_SOFT));
    }
    ui.add_space(gap);
    let can = chosen.is_some() && (matches!(view.stands, Stands::Runs(_)) || idle && view.ready.is_ok());
    ui.horizontal_wrapped(|ui| {
        if ui.add_enabled(can, egui::Button::new(RichText::new("Hear it").strong().color(if can { VFD_CYAN } else { SILK_DIM }))).clicked() {
            ask.hear = true;
        }
        match view.stands {
            Stands::Idle => {}
            Stands::Rests { .. } => ask.stop_now = ui.button("Stop now").on_hover_text("End it with the key still down. Your own sound then plays on that key").clicked(),
            _ => ask.stop = ui.button("Stop").on_hover_text("Your own sound comes back").clicked(),
        }
        if let Err(no) = view.ready.as_ref()
            && idle
        {
            ask.mute_call = no.mute_call && ui.button("Mute Call").clicked();
            if !no.let_go.is_empty() && let_go::button(ui, &no.let_go) {
                ask.let_go.clone_from(&no.let_go);
            }
        }
        if let Some((says, color)) = now(view) {
            ui.colored_label(color, says);
        }
    });
    let late = view.timing.is_some_and(|t| t.was_late());
    if late && it_was_late(ui, chosen.is_none_or(rows::is_sentence), can) {
        ask.hear = true;
    }
    let problem = view.problem.as_ref().filter(|_| view.call_ended_it().is_none());
    if let Some(why) = problem {
        ui.colored_label(WARN_ORANGE, why);
    }
    let no_check = heard_return::refused(ui);
    for line in &view.held_down {
        ui.colored_label(WARN_ORANGE, line);
    }
    if !view.kept.is_empty() {
        ui.horizontal_wrapped(|ui| {
            if let_go::button(ui, &view.kept) {
                ask.let_go.clone_from(&view.kept);
            }
            ui.colored_label(WARN_ORANGE, let_go::held_still(&view.kept));
        });
    }
    // How far it is through stands where a line parts the buttons from the dials.
    if chosen.is_some() {
        let through = if let Stands::Runs(l) = &view.stands { l.progress } else { 0.0 };
        ui.add(egui::ProgressBar::new(through).desired_height(4.0));
    } else {
        ui.separator();
    }
    let (voice, noise) = chosen.map_or((true, true), |l| (l.voice, l.breath));
    ask.turn = dials(ui, view.dials, [voice, noise]);
    ask.turn = rows::voice(ui, ask.turn.unwrap_or(view.dials), voice).or(ask.turn);
    rows::movement(ui, view, &mut ask);
    // Two lines in each state, so that the list is as high before Hear it as after it. What there is to tell
    // over the dials takes the place of these: of the hint first, then of the tuning. What became of the
    // player's own sound is always told, but for one that is back exactly under a refusal that needs both lines:
    // it is told again after Close.
    let told = no_check + view.held_down.len() + [late, problem.is_some(), !view.kept.is_empty()].map(usize::from).iter().sum::<usize>();
    let back = view.came_back.filter(|(back, _)| idle && (no_check < 2 || *back != CameBack::Exactly));
    // With a control the player moved, a sound that is not back exactly takes both lines in a small window.
    let back_takes = back.map_or(0, |(back, kept)| 1 + usize::from(kept && back != CameBack::Exactly));
    match (&view.stands, chosen) {
        (Stands::Idle, _) if let Some((back, kept)) = back => {
            let (says, color) = came_back(back, kept);
            let told = ui.colored_label(color, says);
            if back == CameBack::Rounded {
                told.on_hover_text("Some fine settings went to the nearest step the synth takes");
            }
        }
        _ if told > 0 => {}
        (Stands::Idle, _) => drop(ui.label("After Hear it each key plays it at its pitch. Stop brings your own sound back.")),
        (Stands::Rests { .. }, _) | (_, None) => {}
        (_, Some(row)) => drop(ui.label(rows::under_the_hands(row, view.moves()))),
    }
    if let Some(says) = in_tune(view).filter(|_| told + back_takes < 2) {
        ui.label(says);
    }
    (ask, list.inner.inner_rect.height())
}

/// The way on once Call has ended a sentence, in place of the switch's words. Both buttons are here.
const AFTER_CALL: &str = ". Mute Call, then press Hear it.";

/// What the switch keeps of a sentence that did not start or stopped by itself, in the page's words.
fn in_words(problem: &str) -> Option<String> {
    let said = problem.strip_prefix("Stage switch: Kept sound ")?.replace("the policy stopped: ", "").replace(stage_switch::AFTER_CALL, AFTER_CALL);
    let mut letters = said.chars();
    letters.next().map(|first| first.to_uppercase().chain(letters).collect())
}

/// Why the strike kept as `struck` got no breath, for the player. More of why is in the log.
fn no_breath(struck: &str, no: &Refused) -> String {
    tracing::warn!("Make it breathe kept nothing under {struck:?}: {no}");
    breath::in_words(no, "Hear it")
}

impl Ps3300App {
    /// The page under its tab. The caller draws the tabs.
    pub(super) fn saved_speech(&mut self, ui: &mut Ui) {
        if self.say_a_recording(ui) || !heard_return::said_here(ui) { return; }
        if let Some(read) = self.start.saved.own.poll(ui.ctx()) {
            self.start.saved.said = read.and_then(|(e, wav)| self.keep_from_a_wav(e, &wav)).err();
        }
        self.take_up_the_breath();
        let view = self.saved_speech_view();
        let (ask, list) = show(ui, &view, self.start.recording.takes);
        self.turned_block(ui);
        measure(ui, list, view.stands == Stands::Idle);
        let details = ui.collapsing("Details", |ui| {
            let why = ui.vertical(|ui| {
                ui.label(in_tune_in_words(&view.tuned));
                if view.tuned.is_err() {
                    ui.label(GET_ONE);
                }
            });
            if let Some(t) = &view.timing {
                ui.label(last_time(t));
            }
            signal_path::show(ui, "");
            signal_path::details(ui);
            ui.label(NO_RECORDING);
            ui.label(format!("{} It first lays its own patch on the synth. Then 100 times a second it moves pitch, cutoff, resonators and the three mixer volumes. No stored program is changed.", rows::on_the_panels(view.row())));
            self.replay_panels(ui);
            if view.sentences.iter().any(|l| !l.built_in) {
                self.own_files(ui);
            }
            why.response
        });
        // Each line of its own here would be one less of the list.
        signal_path::beside(ui, &details.header_response);
        // Details stand at the page's lower edge. The line that sends the player there says why the sound is
        // not in tune, so the page scrolls to the reason in each frame that opens them further.
        let open = ui.scope_id().with("how far the details are open");
        let was: f32 = ui.data(|d| d.get_temp(open)).unwrap_or_default();
        ui.data_mut(|d| d.insert_temp(open, details.openness));
        if let Some(why) = details.body_returned.filter(|_| details.openness > was) {
            why.scroll_to_me(None);
        }
        self.saved_speech_does(ui.ctx(), ask);
        if view.stands != Stands::Idle {
            ui.ctx().request_repaint_after(MOVES);
        }
    }

    fn records(&self) -> bool {
        self.recorder.busy() || self.recorder.going().is_some()
    }

    fn saved_speech_view(&mut self) -> View {
        #[cfg(test)]
        if let Some(shown) = &self.start.saved.shown {
            return shown.clone();
        }
        let tuned = self.kept_sounds_tuned();
        let timing = self.stage_switch.sentence_timing();
        #[cfg(test)]
        let timing = timing.filter(|_| !self.start.on_a_calm_mac);
        let (sw, now) = (&mut self.stage_switch, Instant::now());
        View {
            tuned,
            sentences: sw.sentences(now),
            chosen: sw.sentence().map(str::to_owned),
            weaves: self.start.saved.weave.is_some(),
            dials: sw.sentence_dials(),
            movements: sw.movements(now),
            movement: sw.movement().map(str::to_owned),
            depth: sw.movement_depth(),
            wav: self.start.saved.own.stands(),
            stands: sw.sentence_stands(),
            timing,
            call: sw.call(),
            problem: self.start.saved.said.clone().or_else(|| sw.problem().and_then(in_words)),
            held_down: sw.sentence_held_down(),
            kept: sw.sentence_kept(),
            came_back: sw.sentence_came_back(),
            ready: self.stage_switch.sentence_ready(self.records()),
        }
    }

    /// What a kept sound that starts now is put in tune by, or why it is not, as the server reckons it.
    fn kept_sounds_tuned(&mut self) -> FreshCalibration {
        let (status, session, at) = (self.engine.status(), self.engine.session_tuning(), self.clock());
        let used = self.rings.corrections(status.capabilities.as_ref(), session, at, || window_corrections(&self.engine, self.lab.profiles.as_ref()));
        fresh_calibration(&used, self.engine.pot_law())
    }

    /// Keep the movement `e`, which was read from the recording `wav`, and choose it. The movement's file
    /// has no word of which recording that was. A performance has its path.
    fn keep_from_a_wav(&mut self, e: Expression, wav: &std::path::Path) -> Result<(), String> {
        let name = self.stage_switch.keep_movement(e)?;
        if let Some(server) = &self.guard_server {
            server.movement_came_from(&name, wav);
        }
        self.stage_switch.choose_movement(Some(&name))
    }

    /// Put the app's breath under the strike that is kept as `struck`.
    fn breathe(&mut self, ctx: &egui::Context, struck: String) -> Result<(), String> {
        let store = self.guard_server.as_ref().and_then(|s| s.phrases()).ok_or("The app has no folder to keep sounds in.")?;
        let (store, of) = (store.clone(), struck.clone());
        #[cfg(test)]
        let gate = self.start.saved.gate.take();
        let weave = AtWork::begin(ctx, format!("the breath under {struck:?}"), move |halt| {
            #[cfg(test)]
            drop(gate.as_ref().map(|gate| gate.lock()));
            breath::weave(&store, &of, halt)
        });
        self.start.saved.weave = Some((weave.map_err(|no| no_breath(&struck, &no))?, struck));
        Ok(())
    }

    /// Choose the woven sound once it is kept, in place of its strike. The choice stays where the player
    /// went over to another sound meanwhile.
    fn take_up_the_breath(&mut self) {
        let Some((weave, struck)) = self.start.saved.weave.take() else { return };
        let Some(came) = weave.came_to() else {
            self.start.saved.weave = Some((weave, struck));
            return;
        };
        match came {
            Ok(woven) if self.stage_switch.sentence() == Some(&struck) => {
                self.start.saved.said = self.stage_switch.choose_sentence(&woven.name).err();
            }
            Ok(_) => {}
            Err(no) => self.start.saved.said = Some(no_breath(&struck, &no)),
        }
    }

    /// Hear it: play the one that is chosen from its top, or say why it cannot start. Find a Sound has a
    /// Hear it of its own that comes here.
    pub(super) fn hear_sentence(&mut self) -> Result<(), String> {
        // One that runs says it again. With none there is one to start.
        if self.stage_switch.say_sentence() {
            return Ok(());
        }
        if self.stage_switch.sentence_ends_by_itself() {
            // The switch still stands on it, so to choose it anew would do nothing.
            return Err("The last one still finishes. Release the keys, then press Hear it.".into());
        }
        self.stage_switch.sentence_ready(self.records()).map_err(|no| {
            tracing::warn!("a saved sentence was not started: {}", no.why);
            no.why
        })?;
        self.set_stage_by_hand(StageMode::Sentence);
        Ok(())
    }

    fn saved_speech_does(&mut self, ctx: &egui::Context, ask: Ask) {
        if ask != Ask::default() && ask.turn.is_none() && ask.depth.is_none() {
            self.start.saved.said = None;
        }
        if let Some(name) = &ask.choose {
            self.start.saved.said = self.stage_switch.choose_sentence(name).err();
        }
        if let Some(struck) = ask.breathe {
            self.start.saved.said = self.breathe(ctx, struck).err();
        }
        if let Some(movement) = &ask.movement {
            // One that is still being read would take the place of this one.
            self.start.saved.own.give_up("another movement was chosen");
            self.start.saved.said = self.stage_switch.choose_movement(movement.as_deref()).err();
        }
        if ask.from_wav {
            self.start.saved.said = self.start.saved.own.ask(ctx).err();
        }
        if ask.draw {
            let chosen = self.stage_switch.movement().map(str::to_owned);
            self.open_movement(chosen.as_deref());
        }
        if let Some(to) = ask.turn {
            self.stage_switch.turn_sentence(to);
        }
        if let Some(depth) = ask.depth {
            self.stage_switch.turn_movement(depth);
        }
        if ask.hear {
            self.start.saved.said = self.hear_sentence().err();
        }
        if ask.stop {
            self.set_stage_by_hand(StageMode::Off);
        }
        if ask.stop_now {
            self.stage_switch.cut_sentence();
        }
        if ask.mute_call {
            self.start.saved.said = self.mute_call().err();
        }
        if !ask.let_go.is_empty() {
            self.let_go_of(&ask.let_go);
        }
    }
}

#[cfg(test)]
pub(super) mod tests;
