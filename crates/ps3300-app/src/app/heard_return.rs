//! Check the sound in the window: the button and what came back, drawn alike in Start here, in Set up
//! and on the pages that play. What a check does is in `ps3300_mcp::heard`.
//!
//! The pages draw from what the app leaves in egui's memory each frame ([`Shown`]) and leave their press
//! there ([`Ask`]), since the Settings window is drawn outside the app. The top of a window has the result
//! ([`result`]), but for a page that says it in its own lines ([`said_here`]).
//!
//! The check runs on the recorder's runtime and is followed from `logic`, so it goes on while its page is
//! shut or the window hidden. What ends it is listed in `ps3300_mcp::heard`. The ends that are the
//! window's go through [`HeardReturn::end`]: Stop, PANIC, a control that takes the synth
//! (`Ps3300App::touch`, `take_control`) and the exit. The same four end a press that still waits for the
//! sound of an assistant to stop ([`HeardReturn::waits`]), and then no check starts.

use std::sync::mpsc::{self, Receiver, TryRecvError};

use ps3300_audio::Role as Input;
use ps3300_mcp::heard::{self, CannotRun, Check, Heard, Stopper};

use super::*;

/// Under this height of the window a result is one line, until the rest is asked for.
pub(super) const LOW: f32 = 700.0;
/// How long a press waits for the sound of an assistant it took the synth from.
const ENDS_WITHIN: Duration = Duration::from_secs(2);
/// How often a running check is looked at.
const LOOK: Duration = Duration::from_millis(50);
const NO_SERVICE: &str = "The app could not start the check. Quit the app and open it again.";

type Came = Result<Heard, CannotRun>;

/// The window's own check while it runs.
struct Going {
    stopper: Stopper,
    came: Receiver<Came>,
}

#[derive(Default)]
pub(super) struct HeardReturn {
    going: Option<Going>,
    /// A press took the synth from an assistant, whose sound has until then to end.
    waits: Option<Instant>,
    /// What the last press gave. It stays until Close or the next press.
    came: Option<Came>,
    /// The latest result a person closed or replaced, so that it does not come back from the server.
    seen_ms: u64,
    /// Pictures hold the time of a check still.
    #[cfg(test)]
    clock: Option<&'static str>,
    /// Tests: said in place of what the check says.
    #[cfg(test)]
    said: Option<Says>,
}

impl HeardReturn {
    pub(super) fn runs(&self) -> bool {
        self.going.is_some()
    }

    /// End the check that runs or waits to, for a reason the person reads. The first reason stands.
    pub(super) fn end(&mut self, why: &str) {
        if self.waits.take().is_some() {
            tracing::info!("check the sound ended before it began: {why}");
            self.came = Some(Err(CannotRun::because(format!("{why} Nothing was played."))));
        }
        if let Some(g) = &self.going {
            g.stopper.stop(why);
        }
    }

    fn close(&mut self, last: Option<Heard>) {
        self.seen_ms = last.map_or(0, |h| h.at_unix_ms).max(self.seen_ms);
        self.came = None;
    }

    /// Take the answer of a check that has ended. True while one runs.
    fn poll(&mut self) -> bool {
        let Some(g) = &self.going else { return false };
        self.came = Some(match g.came.try_recv() {
            Err(TryRecvError::Empty) => return true,
            Ok(came) => came,
            Err(TryRecvError::Disconnected) => {
                tracing::error!("check the sound ended without an answer");
                Err(CannotRun::because(NO_SERVICE))
            }
        });
        if let Some(Ok(h)) = &self.came {
            self.seen_ms = self.seen_ms.max(h.at_unix_ms);
        }
        self.going = None;
        false
    }
}

/// What a page asked for.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Ask {
    #[default]
    Check,
    Stop,
    Close,
    MuteCall,
}

/// What stands on the pages.
#[derive(Debug, Clone, Default, PartialEq)]
enum Says {
    #[default]
    Nothing,
    /// `line` is for a page that has part of one line for it, here and in `Came`.
    Runs { line: String, whole: String },
    Cannot { why: String, mute_call: bool },
    Came { fine: bool, line: String, short: String, says: Vec<String>, look_at: Vec<String> },
}

/// What every page draws of the check, as the app left it this frame.
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct Shown {
    /// What a press does, for a page that explains it.
    explains: String,
    /// The same with how long it takes and which cable it is about.
    before: String,
    /// Why the button is grey.
    shut: Option<String>,
    says: Says,
}

fn shown_id() -> egui::Id {
    egui::Id::unique("sound check shown")
}

fn ask_id() -> egui::Id {
    egui::Id::unique("sound check asked for")
}

fn open_id() -> egui::Id {
    egui::Id::unique("sound check shown whole")
}

/// The window whose page says it itself, and the pass that page was last drawn in.
fn said_id() -> egui::Id {
    egui::Id::unique("sound check said by a page")
}

fn last_said(ui: &Ui) -> Option<(egui::LayerId, u64)> {
    ui.data(|d| d.get_temp(said_id()))
}

/// Whether the page in this window said it itself in the last pass.
fn page_says_it(ui: &Ui) -> bool {
    last_said(ui).is_some_and(|(window, pass)| window == ui.layer_id() && pass + 1 >= ui.ctx().cumulative_pass_nr())
}

/// For a page that says itself what the check says, with [`in_a_line`] and [`refused`]: the top of its window
/// then leaves it out. The page calls this in every pass before it draws. False where the top has it in this
/// pass already, as in the first one of a page. That pass is drawn anew, so the page draws nothing in it.
pub(super) fn said_here(ui: &Ui) -> bool {
    let ready = page_says_it(ui) || shown(ui.ctx()).says == Says::Nothing;
    let now = (ui.layer_id(), ui.ctx().cumulative_pass_nr());
    ui.data_mut(|d| d.insert_temp(said_id(), now));
    if !ready {
        ui.ctx().request_discard("the page says what the sound check says");
        ui.ctx().request_repaint();
    }
    ready
}

fn shown(ctx: &egui::Context) -> Shown {
    ctx.data(|d| d.get_temp(shown_id())).unwrap_or_default()
}

fn ask(ctx: &egui::Context, what: Ask) {
    ctx.data_mut(|d| d.insert_temp(ask_id(), what));
    ctx.request_repaint();
}

/// The button. `shut` is the page's own reason to keep it grey.
pub(crate) fn button(ui: &mut Ui, shut: Option<String>) {
    button_in(ui, shut, heard::NAME.into());
}

fn button_in(ui: &mut Ui, shut: Option<String>, name: RichText) {
    let shown = shown(ui.ctx());
    let shut = shut.or(shown.shut);
    let button = ui.add_enabled(shut.is_none(), egui::Button::new(name));
    if button.on_hover_text(&shown.before).on_disabled_hover_text(shut.unwrap_or_default()).clicked() {
        ask(ui.ctx(), Ask::Check);
    }
}

/// What is well and what is not. Set up is drawn on a light page too.
fn colors(ui: &Ui) -> [Color32; 2] {
    match ui.visuals() {
        v if v.dark_mode => [VFD_CYAN, WARN_ORANGE],
        v => [v.text_color(), v.error_fg_color],
    }
}

fn press(ui: &mut Ui, label: &str, what: Ask) {
    if ui.button(label).clicked() {
        ask(ui.ctx(), what);
    }
}

fn is_whole(ui: &Ui) -> bool {
    ui.data(|d| d.get_temp(open_id())).unwrap_or(false)
}

/// The button that shows the rest of a result, or puts it away.
fn show_all(ui: &mut Ui, whole: bool) {
    if ui.button(if whole { "Show less" } else { "Show all" }).clicked() {
        ui.data_mut(|d| d.insert_temp(open_id(), !whole));
    }
}

/// The lines of a result under its first.
fn the_rest(ui: &mut Ui, color: Color32, says: &[String], look_at: &[String]) {
    for line in &says[1..] {
        ui.colored_label(color, line);
    }
    for line in look_at {
        ui.label(line);
    }
}

/// Why no check could start, with what mends it.
fn cannot(ui: &mut Ui, why: &str, mute_call: bool) -> egui::Response {
    let [_, bad] = colors(ui);
    ui.horizontal_wrapped(|ui| {
        if mute_call {
            press(ui, "Mute Call", Ask::MuteCall);
        }
        press(ui, "Close", Ask::Close);
        ui.colored_label(bad, why);
    })
    .response
}

/// What the check says, at the top of a window. After one it is one line until the rest is asked for where
/// the window is low, or the page has no more to give (`short_first`). Before one it is what a press does,
/// where the page `explains` it.
pub(crate) fn result(ui: &mut Ui, explains: bool, short_first: bool) {
    if page_says_it(ui) {
        return;
    }
    let [good, bad] = colors(ui);
    let shown = shown(ui.ctx());
    match &shown.says {
        Says::Nothing if !explains => return,
        Says::Nothing => drop(ui.small(&shown.explains)),
        Says::Runs { whole, .. } => {
            ui.horizontal_wrapped(|ui| {
                press(ui, "Stop", Ask::Stop);
                ui.colored_label(good, whole);
            });
        }
        Says::Cannot { why, mute_call } => drop(cannot(ui, why, *mute_call)),
        Says::Came { fine, short, says, look_at, .. } => {
            let color = if *fine { good } else { bad };
            let low = short_first || ui.ctx().content_rect().height() < LOW;
            let whole = !low || is_whole(ui);
            ui.horizontal_wrapped(|ui| {
                press(ui, "Close", Ask::Close);
                if low {
                    show_all(ui, whole);
                }
                ui.colored_label(color, if whole { &says[0] } else { short });
            });
            if whole {
                the_rest(ui, color, says, look_at);
            }
        }
    }
    ui.separator();
}

/// The check that runs, or what one found, in one line of a page `width` wide. What does not fit is on hover,
/// and the rest of a result comes under it once it is asked for. False with nothing drawn where neither stands.
pub(super) fn in_a_line(ui: &mut Ui, width: f32) -> bool {
    let says = shown(ui.ctx()).says;
    if matches!(says, Says::Nothing | Says::Cannot { .. }) {
        return false;
    }
    let ([good, bad], open) = (colors(ui), is_whole(ui));
    let room = Vec2::new(width, ui.spacing().interact_size.y);
    ui.allocate_ui_with_layout(room, egui::Layout::left_to_right(egui::Align::Center), |ui| {
        ui.set_min_height(room.y);
        let (color, printed, whole) = match &says {
            Says::Came { fine, line, says, look_at, .. } => {
                press(ui, "Close", Ask::Close);
                show_all(ui, open);
                (if *fine { good } else { bad }, if open { &says[0] } else { line }, [says.as_slice(), look_at].concat().join("\n"))
            }
            Says::Runs { line, whole } => {
                press(ui, "Stop", Ask::Stop);
                (good, line, whole.clone())
            }
            Says::Nothing | Says::Cannot { .. } => return,
        };
        ui.add(egui::Label::new(RichText::new(printed).color(color)).truncate()).on_hover_text(whole);
    });
    if let Says::Came { fine, says, look_at, .. } = &says
        && open
    {
        the_rest(ui, if *fine { good } else { bad }, says, look_at);
    }
    true
}

/// Why no check could start, for a page that says it among its own troubles. All of it is drawn, as it says
/// what to do. Gives how many lines of the page it counts for, 2 at the most.
pub(super) fn refused(ui: &mut Ui) -> usize {
    let Says::Cannot { why, mute_call } = shown(ui.ctx()).says else { return 0 };
    let high = cannot(ui, &why, mute_call).rect.height();
    if high < 1.5 * ui.spacing().interact_size.y { 1 } else { 2 }
}

/// The check and the signal path in short, for a page with little room: in one row, or with `wraps` in the
/// lines they take. What the check says takes the path's place until Close, with the rest on hover.
pub(super) fn in_brief(ui: &mut Ui, px: f32, wraps: bool) {
    let say = |ui: &mut Ui, short: &str, whole: &str, color| {
        let label = egui::Label::new(RichText::new(short).size(px).color(color));
        ui.add(if wraps { label.wrap() } else { label.truncate() }).on_hover_text(whole);
    };
    let one = |ui: &mut Ui, label: &str, what: Ask| {
        if ui.button(RichText::new(label).size(px)).clicked() {
            ask(ui.ctx(), what);
        }
    };
    let draw = |ui: &mut Ui| match shown(ui.ctx()).says {
        Says::Nothing => {
            button_in(ui, None, RichText::new(heard::NAME).size(px));
            signal_path::row(ui, px, wraps);
        }
        Says::Runs { whole, .. } => {
            one(ui, "Stop", Ask::Stop);
            say(ui, &whole, &whole, VFD_CYAN);
        }
        Says::Cannot { why, mute_call } => {
            if mute_call {
                one(ui, "Mute Call", Ask::MuteCall);
            }
            one(ui, "Close", Ask::Close);
            say(ui, &why, &why, WARN_ORANGE);
        }
        Says::Came { fine, short, says, look_at, .. } => {
            one(ui, "Close", Ask::Close);
            let printed = if wraps { says.join(" ") } else { short };
            say(ui, &printed, &[says, look_at].concat().join("\n"), if fine { VFD_CYAN } else { WARN_ORANGE });
        }
    };
    if wraps { ui.horizontal_wrapped(draw) } else { ui.horizontal(draw) };
}

/// `short` of `h` with no time before it, for part of a line. Show all begins with the time.
fn without_the_time(h: &Heard, short: &str) -> String {
    let mut rest = short.strip_prefix(&format!("At {} ", heard::wall_clock(h.at_unix_ms))).unwrap_or(short).chars();
    rest.next().map_or_else(String::new, |first| first.to_uppercase().chain(rest).collect())
}

impl Ps3300App {
    /// The window's own check plays a note now, so what sounds is the person's.
    pub(super) fn own_check(&mut self, status: &EngineStatus) {
        if self.heard.runs()
            && let Some(a) = &status.audition
        {
            self.own.audition_started_ms = Some(a.started_ms);
        }
    }

    /// Follow the check that runs. From `logic`, before every frame and with the window hidden.
    pub(super) fn poll_check(&mut self, ctx: &egui::Context) {
        if let Some(until) = self.heard.waits {
            let free = self.guard_server.as_ref().is_some_and(|s| Check::may_run(s).is_ok());
            if free || Instant::now() >= until {
                self.heard.waits = None;
                self.start_check();
            }
        }
        if self.heard.poll() || self.heard.waits.is_some() {
            ctx.request_repaint_after(LOOK);
        }
    }

    /// Do what a page asked for in the last frame, and leave what this frame's pages draw.
    pub(super) fn sound_check_pages(&mut self, ctx: &egui::Context) {
        match ctx.data_mut(|d| d.remove_temp::<Ask>(ask_id())) {
            Some(Ask::Check) => {
                ctx.data_mut(|d| d.remove::<bool>(open_id()));
                self.check_the_sound();
            }
            Some(Ask::Stop) => self.heard.end("Stop was pressed."),
            Some(Ask::Close) => self.heard.close(self.last_heard()),
            Some(Ask::MuteCall) => {
                let failed = self.mute_call().err();
                self.heard.came = failed.map(|why| Err(CannotRun::because(why)));
            }
            None => {}
        }
        let shown = self.check_shown();
        ctx.data_mut(|d| d.insert_temp(shown_id(), shown));
    }

    pub(super) fn last_heard(&self) -> Option<Heard> {
        self.guard_server.as_ref().and_then(|s| s.last_heard())
    }

    fn check_the_sound(&mut self) {
        if self.heard.runs() || self.heard.waits.is_some() {
            return;
        }
        self.heard.close(self.last_heard());
        let panics = self.engine.panic_count();
        // It takes the synth as every control here that plays does.
        self.take_control(heard::NAME);
        if self.engine.panic_count() != panics {
            self.heard.waits = Some(Instant::now() + ENDS_WITHIN);
        } else {
            self.start_check();
        }
    }

    fn start_check(&mut self) {
        match self.begin_check() {
            Ok(going) => self.heard.going = Some(going),
            Err(no) => self.heard.came = Some(Err(no)),
        }
    }

    fn begin_check(&self) -> Result<Going, CannotRun> {
        let refused = |why: &str| {
            tracing::warn!("check the sound refused: {why}");
            CannotRun::because(why)
        };
        let (Some(server), Some(rt)) = (&self.guard_server, self.recorder.runtime_handle()) else { return Err(refused(NO_SERVICE)) };
        if let Some(why) = self.own_sound_on() {
            return Err(refused(&why));
        }
        let check = Check::prepare(server)?;
        let stopper = check.stopper();
        let (tx, came) = mpsc::channel();
        rt.spawn(async move {
            let _ = tx.send(check.run().await);
        });
        Ok(Going { stopper, came })
    }

    /// What of the window's own plays or waits for a key, and where the person stops it. The server sees
    /// a run and not the page it came from, and a mode that waits has no run yet.
    fn own_sound_on(&self) -> Option<String> {
        use stage_switch::StageMode;
        let run = || self.engine.policy_status().is_some_and(|p| p.from_window);
        let ending = "What played before is still ending. Let go of the keys, wait a moment, then check again.";
        Some(match self.stage_switch.mode() {
            StageMode::Sentence if self.stage_switch.sentence_ends_by_itself() => ending.into(),
            StageMode::Sentence => "The sound you chose in Play from the keys is still on. Press Stop on that page, then check again.".into(),
            StageMode::Movement => "The movement you drew is still on. Press Stop it in its window, then check again.".into(),
            StageMode::Off if self.stage_switch.run().is_some() => ending.into(),
            StageMode::Off if self.performances.ends(self.guard_server.as_ref()) && run() => ending.into(),
            StageMode::Off if self.performances.run.is_some() && run() => match self.performances.opened() {
                Some(name) => format!("{name} is open and plays from the keys. In Start here choose Play and press Stop, then check again."),
                None => "A movement is still on. Press its Stop button at the top of the window, then check again.".into(),
            },
            StageMode::Off => return None,
            mode => format!("{} is on. Press PATCH on Stage to stop it, then check again.", mode.label()),
        })
    }

    fn check_shown(&self) -> Shown {
        let input = self.hub.input(Input::Synth);
        let named = input.as_ref().map(|i| format!("input {} of {}", i.channel + 1, i.device));
        let cable = named.as_deref().unwrap_or("an input of your audio interface");
        let [plays, at_length] = heard::plays(&self.engine.status());
        let explains = format!("{} {plays}", heard::NAME);
        let before = format!("{at_length} The cable for it goes from the synth's main audio output to {cable}.");
        if self.heard.waits.is_some() {
            let line = "Waiting for the assistant's sound to end.";
            let says = Says::Runs { line: line.into(), whole: format!("{line} The check starts then.") };
            return Shown { explains, before, shut: Some("The check is about to start.".into()), says };
        }
        if let Some(g) = &self.heard.going {
            let on = input.map_or_else(|| "the synth's input".into(), |i| format!("{}, input {}", i.device, i.channel + 1));
            let hands_off = "Leave the keys and knobs alone.";
            let says = match g.stopper.playing() {
                Some(panel) => Says::Runs {
                    line: format!("Playing {panel}. {hands_off}"),
                    whole: format!("Playing {panel}. Listening on {on}. {hands_off}"),
                },
                None => Says::Runs { line: format!("Waiting for quiet. {hands_off}"), whole: format!("Waiting for quiet on {on}. {hands_off}") },
            };
            return Shown { explains, before, shut: Some("The check is running.".into()), says };
        }
        let last = || self.last_heard().filter(|h| h.at_unix_ms > self.heard.seen_ms);
        let says = match (&self.heard.came, last()) {
            // A check an assistant ran since.
            (_, Some(h)) => self.came(&h),
            (Some(Ok(h)), None) => self.came(h),
            (Some(Err(no)), None) => Says::Cannot { why: no.why.clone(), mute_call: no.mute_call },
            (None, None) => Says::Nothing,
        };
        #[cfg(test)]
        let says = self.heard.said.clone().unwrap_or(says);
        Shown { explains, before, shut: heard::changing_over(&self.engine), says }
    }

    fn came(&self, h: &Heard) -> Says {
        let short = match &h.ended {
            Some(why) => format!("Stopped. {why}"),
            None => h.in_short(),
        };
        Says::Came {
            fine: h.is_fine(),
            line: without_the_time(h, &short),
            short: self.at(h, short),
            says: h.says().into_iter().map(|l| self.at(h, l)).collect(),
            look_at: h.advice(),
        }
    }

    /// `said` of `h`, with the time a picture shows in a test.
    pub(super) fn at(&self, h: &Heard, said: String) -> String {
        #[cfg(test)]
        if let Some(clock) = self.heard.clock {
            return said.replace(&heard::wall_clock(h.at_unix_ms), clock);
        }
        let _ = h;
        said
    }
}

#[cfg(test)]
pub(super) mod tests;
