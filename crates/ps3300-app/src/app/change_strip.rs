//! The strip under the toolbar: the last change an assistant or the person asked for, what it moves
//! and where, one next step, and the way back to the person's own sound.
//!
//! Every button here calls the function the assistant's tools call (`ps3300_mcp::operations`), on
//! the window's own session. The strip takes no room until there is something to show: a change
//! asked for, a sound to go back to, a take an assistant played, or the person's own request
//! ("Keep a part of a take" in Macros). A key pressed in the window names a take and opens nothing,
//! so the keys do not move under the pointer.
//!
//! A change can bring a movement that the panels follow. The run that plays it is the window's when
//! the person pressed "Do it", and is held where an opened performance's is (`performances`): the
//! keys on screen reach it, and a Stage mode, a scene, another performance or the window's close ends
//! it. Stage does not draw the strip, so PATCH there and a pedal's "Mode off" stop it as Stop does.

use eframe::egui::{self, Align, Color32, Layout, RichText, Ui};
use ps3300_core::cc::PANEL_NAMES;
use ps3300_core::hardware::CcTarget;
use ps3300_core::parts::{Move, Part};
use ps3300_mcp::Ps3300McpServer;
use ps3300_mcp::operations::{Ask, Asked, Desk, RETURN, Swing, Take, WayBack};
use ps3300_midi::Engine;

use super::Ps3300App;
use super::performances::until_free;
use crate::widgets::{AGENT_AMBER, SILK_SOFT, VFD_BG, VFD_CYAN};

/// The list of controls scrolls past this height, about six rows.
const LIST_HEIGHT: f32 = 120.0;

pub(super) struct ChangeStrip {
    /// The window's own session of the server. None in a window without one, which has no buttons.
    session: Option<Ps3300McpServer>,
    desk: Desk,
    /// Each control the change moves is listed.
    list: bool,
    /// The person's own request is open: which part, of which take, and what stays.
    form: bool,
    part: Part,
    take: u32,
    leave: [bool; 3],
    shown: Option<Shown>,
}

impl Default for ChangeStrip {
    fn default() -> Self {
        Self { session: None, desk: Desk::default(), list: false, form: false, part: Part::Attack, take: 0, leave: [false; 3], shown: None }
    }
}

/// What the strip shows, read again when the sound or the desk moved, or a movement began or ended.
struct Shown {
    at: (u64, u64),
    /// The movement that plays, by name.
    follows: Option<String>,
    asked: Option<Asked>,
    takes: Vec<Take>,
    way_back: Option<WayBack>,
}

enum Press {
    DoIt(Box<Ask>),
    NotNow,
    Mine,
    Stop,
    Back,
    Show,
}

impl ChangeStrip {
    pub(super) fn desk(&self) -> &Desk {
        &self.desk
    }

    pub(super) fn session(&self) -> Option<&Ps3300McpServer> {
        self.session.as_ref()
    }

    fn read(&mut self, engine: &Engine) {
        let Some(session) = &self.session else { return };
        let (at, follows) = ((engine.revision(), self.desk.revision()), session.follows());
        if self.shown.as_ref().is_some_and(|s| s.at == at && s.follows == follows) {
            return;
        }
        // A change not made yet is measured from the sound as it is now, so its list stays true
        // while the person turns a knob.
        let way_back = session.way_back();
        // A change that was made and left no way back was made on a sound that is gone: the person
        // put in another one.
        let asked = session.asked_now().filter(|a| !a.change.done || a.change.moves.is_empty() || way_back.is_some());
        self.shown = Some(Shown { at, follows, asked, takes: self.desk.takes(), way_back });
    }

    /// Stop the movement that plays before the window's Undo (`back`) or Redo. Returns its name, and
    /// the steps still to take.
    pub(super) fn stop_before_a_step(&self, back: bool) -> (Option<String>, u8) {
        self.session.as_ref().map_or((None, 1), |s| s.clear_for_a_step(back, 1))
    }

    fn open(&self) -> bool {
        let Some(s) = &self.shown else { return false };
        self.form || s.asked.is_some() || s.way_back.is_some() || s.takes.iter().any(|t| t.by != "you")
    }

    /// Whether something was played, so that a part of it can be kept. Until then Macros does not
    /// offer to.
    pub(super) fn has_takes(&self) -> bool {
        self.session.is_some() && !self.desk.takes().is_empty()
    }

    /// Whether the change asked for, not made yet, would move this control.
    pub(super) fn marks(&self, target: CcTarget, cc: u8) -> bool {
        let asked = self.shown.as_ref().and_then(|s| s.asked.as_ref()).filter(|a| !a.change.done);
        asked.is_some_and(|a| a.change.moves.iter().chain(swings(a).iter().map(|s| &s.reach)).any(|m| (m.target, m.cc) == (target, cc)))
    }
}

impl Ps3300App {
    /// Give the window its own session of the server, which the strip's buttons call. Only the
    /// app's startup makes one.
    pub fn with_changes(mut self, session: Ps3300McpServer) -> Self {
        self.changes = ChangeStrip { desk: session.change_desk().clone(), session: Some(session), ..Default::default() };
        self
    }

    /// Open the person's own request.
    pub(super) fn keep_a_part(&mut self) {
        self.changes.form = true;
    }

    /// Stop the movement a change brought, for `why`, leave the change, and say so. False when none
    /// plays.
    pub(super) fn stop_the_movement(&mut self, why: &str) -> bool {
        let Some((name, _)) = self.changes.session.as_ref().and_then(|s| s.stop_movement(why)) else { return false };
        self.notify(format!("{name} stopped. Its controls are back where they stood"));
        true
    }

    pub(super) fn change_strip(&mut self, ui: &mut Ui) {
        self.changes.read(&self.engine);
        if self.changes.session.is_none() || !self.changes.open() {
            return;
        }
        let strip = &mut self.changes;
        let Some(shown) = &strip.shown else { return };
        let mut press = None;
        ui.add_space(3.0);
        egui::Frame::NONE.fill(VFD_BG).corner_radius(3.0).inner_margin(egui::Margin::symmetric(10, 5)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                // The way back keeps its place at the right whatever the words beside it are.
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if let Some(back) = &shown.way_back {
                        let sound = if back.name.is_empty() { "The sound" } else { &back.name };
                        let when = if by_you(back) { "you changed it" } else { "the assistant began" };
                        let hover = format!("{sound}, as it was before {when}. What you changed since goes too, but not what you keep. Undo brings it back");
                        if ui.button(RETURN).on_hover_text(hover).clicked() {
                            press = Some(Press::Back);
                        }
                    }
                    if let Some(name) = &shown.follows
                        && ui.button(format!("Stop {name}")).on_hover_text("End the movement. The change that came with it stays").clicked()
                    {
                        press = Some(Press::Stop);
                    }
                    let form = if strip.form { "Close" } else { "Keep a part of a take" };
                    if ui.button(form).on_hover_text("Take one part of an earlier sound, such as its attack, and leave the rest").clicked() {
                        strip.form = !strip.form;
                    }
                    ui.with_layout(Layout::left_to_right(Align::Center).with_main_wrap(true), |ui| {
                        match &shown.asked {
                            Some(asked) => {
                                // A sound is kept once it holds still.
                                let to_keep = shown.way_back.is_some() && shown.follows.is_none();
                                press = change_words(ui, asked, to_keep, &mut strip.list).or(press.take());
                            }
                            None if shown.way_back.is_some() && shown.follows.is_none() => {
                                let who = if shown.way_back.as_ref().is_some_and(by_you) { "You" } else { "The assistant" };
                                ui.label(RichText::new(format!("{who} changed your sound.")).color(VFD_CYAN));
                                if next_step(ui, "Keep this sound", "Make this your sound. There is then nothing to go back to").clicked() {
                                    press = Some(Press::Mine);
                                }
                            }
                            None => {
                                let last = shown.takes.first().map(|t| format!("Last played: {}", take_words(t))).unwrap_or_else(|| "Nothing played yet".into());
                                ui.label(RichText::new(last).color(SILK_SOFT));
                            }
                        }
                    });
                });
            });
            if let Some(asked) = shown.asked.as_ref().filter(|_| strip.list) {
                egui::ScrollArea::vertical().id_salt("changed_controls").max_height(LIST_HEIGHT).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    asked.change.moves.iter().for_each(|m| control_row(ui, m));
                    swings(asked).iter().for_each(|s| swing_row(ui, s));
                });
            }
            if strip.form {
                ui.horizontal_wrapped(|ui| {
                    if request(ui, &shown.takes, &mut strip.part, &mut strip.take, &mut strip.leave) {
                        press = Some(Press::Show);
                    }
                });
            }
        });
        if let Some(press) = press {
            self.change_pressed(press);
        }
    }

    fn change_pressed(&mut self, press: Press) {
        if self.exact_trial() {
            self.open_find();
            self.notify("Finish the exact edit in Find first.");
            return;
        }
        if self.comparing() && !matches!(press, Press::NotNow) {
            self.refuse(super::HEARING_STORED);
            return;
        }
        let Some(session) = self.changes.session.clone() else { return };
        match press {
            Press::DoIt(ask) => {
                let rt = self.recorder.runtime_handle();
                if ask.follow.is_some() {
                    if rt.is_none() {
                        return self.refuse("This window cannot play a movement. Nothing was changed.");
                    }
                    // Before the touch, whose PANIC would leave an assistant's on 7-bit steps.
                    session.end_movement("another movement took its place");
                }
                let panics = self.engine.panic_count();
                self.touch(&ask.title);
                if ask.follow.is_some() && self.engine.panic_count() != panics {
                    // What the touch stopped of an assistant's is over some ticks later, and until then
                    // no movement starts. If it is not over in time, the refusal below says what plays.
                    let _ = until_free(&session);
                }
                let made = {
                    let _entered = rt.as_ref().map(|rt| rt.enter());
                    session.carry_out(&ask)
                };
                match made {
                    Ok(change) => {
                        if let Some(run) = change.follows.as_ref().and_then(|f| f.job.clone()) {
                            self.stage_switch.opened = Some(run.clone());
                            self.performances.follow(run);
                        }
                        self.notify(format!("{}: {}", ask.title, change.says()));
                    }
                    Err(e) => self.refuse(e),
                }
            }
            Press::NotNow => session.change_desk().put_away(),
            Press::Mine => {
                session.change_desk().this_is_mine();
                self.notify("This is your sound now");
            }
            Press::Stop => {
                self.stop_the_movement("Stop was pressed");
            }
            Press::Back => {
                session.end_movement(RETURN);
                self.touch(RETURN);
                match session.back_to_yours([false; 3]) {
                    Ok(change) => self.notify(format!("Your sound is back. {} Undo brings the other one back", change.says())),
                    Err(e) => self.refuse(e),
                }
            }
            Press::Show => {
                let strip = &self.changes;
                match session.change_desk().keep(&[strip.part], &strip.take.to_string(), strip.leave) {
                    Ok(ask) if session.preview(&ask).is_empty() =>self.notify(format!("{} changes nothing: the sound has it already", ask.title)),
                    Ok(_) => self.changes.list = true,
                    Err(e) => self.refuse(e),
                }
            }
        }
    }
}

/// Whether the person changed the sound first themselves, with no assistant.
fn by_you(back: &WayBack) -> bool {
    back.by == "you"
}

/// The one step the strip suggests next.
fn next_step(ui: &mut Ui, text: &str, hover: &str) -> egui::Response {
    ui.add(egui::Button::new(RichText::new(text).strong().color(Color32::BLACK)).fill(VFD_CYAN)).on_hover_text(hover)
}

/// The change in words, its next step and the list's button.
fn change_words(ui: &mut Ui, asked: &Asked, way_back: bool, list: &mut bool) -> Option<Press> {
    let mut press = None;
    let title = match (asked.change.done, asked.by == "you") {
        (false, false) => format!("The assistant suggests {}", asked.ask.title),
        _ => asked.ask.title.clone(),
    };
    let color = if asked.change.done { VFD_CYAN } else { AGENT_AMBER };
    ui.label(RichText::new(title).strong().color(color)).on_hover_text(format!("Asked for by {}", asked.by));
    ui.label(RichText::new(asked.change.says()).color(Color32::WHITE));
    if !asked.change.done {
        let undone = if asked.ask.store_as_reference { "One Undo takes the knobs back, and not the stored sound" } else { "One Undo takes it back" };
        if next_step(ui, "Do it", &format!("Make this change. {undone}")).clicked() {
            press = Some(Press::DoIt(Box::new(asked.ask.clone())));
        }
        if ui.button("Not now").on_hover_text("Leave the sound as it is").clicked() {
            press = Some(Press::NotNow);
        }
    } else if way_back && next_step(ui, "Keep this sound", "Make this your sound. There is then nothing to go back to").clicked() {
        press = Some(Press::Mine);
    }
    if !asked.change.moves.is_empty() || !swings(asked).is_empty() {
        let (text, hover) = if *list { ("Hide them", "Close the list") } else { ("See them", "Each control with its old and its new setting") };
        if ui.button(text).on_hover_text(hover).clicked() {
            *list = !*list;
        }
    }
    press
}

/// The controls the movement that comes with it moves.
fn swings(asked: &Asked) -> &[Swing] {
    asked.change.follows.as_ref().map_or(&[], |f| f.controls.as_slice())
}

/// One control, on its own dial's scale.
fn control_row(ui: &mut Ui, m: &Move) {
    ui.label(RichText::new(format!("{:<7} {:<16} {} to {}", m.place(), m.label(), m.dial(m.from), m.dial(m.to))).monospace().color(SILK_SOFT)).on_hover_text(m.part.hint());
}

/// One control a movement moves, and where it goes back to.
fn swing_row(ui: &mut Ui, s: &Swing) {
    let m = &s.reach;
    let said = format!("{:<7} {:<16} moves from {} to {}, then back to {}", m.place(), m.label(), m.dial(m.from), m.dial(m.to), m.dial(s.stands_at));
    ui.label(RichText::new(said).monospace().color(SILK_SOFT)).on_hover_text(m.part.hint());
}

/// "take 2, Quick".
fn take_words(t: &Take) -> String {
    if t.sound.is_empty() { t.name() } else { format!("{}, {}", t.name(), t.sound) }
}

/// The person's own request: a part, a take, and the panels to leave alone. True when it is to be
/// shown.
fn request(ui: &mut Ui, takes: &[Take], part: &mut Part, take: &mut u32, leave: &mut [bool; 3]) -> bool {
    let Some(newest) = takes.first() else {
        ui.label(RichText::new("Play a key first. Each sound you play becomes a take you can keep a part of.").color(SILK_SOFT));
        return false;
    };
    // The sound before the last one is what a player goes back for.
    let chosen = takes.iter().find(|t| t.number == *take).or(takes.get(1)).unwrap_or(newest);
    *take = chosen.number;
    let keep = ui.label("Keep the").id;
    let parts = egui::ComboBox::from_id_salt("kept_part").selected_text(part.word()).show_ui(ui, |ui| {
        for p in Part::ALL {
            ui.selectable_value(part, p, p.word()).on_hover_text(p.hint());
        }
    });
    parts.response.labelled_by(keep);
    let of = ui.label("of").id;
    let earlier = egui::ComboBox::from_id_salt("kept_take").selected_text(take_words(chosen)).show_ui(ui, |ui| {
        for t in takes {
            ui.selectable_value(take, t.number, take_words(t));
        }
    });
    earlier.response.labelled_by(of);
    ui.label("and leave alone");
    for (name, on) in PANEL_NAMES.iter().zip(leave.iter_mut()) {
        ui.checkbox(on, *name);
    }
    ui.button("Show me").on_hover_text("See what would change. Nothing is sent yet").clicked()
}

#[cfg(test)]
mod follow_tests;

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Arc;

    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;
    use ps3300_audio::AudioHub;
    use ps3300_core::cc::panel;
    use ps3300_core::hardware::HardwarePatch;
    use ps3300_core::preset::PresetLibrary;
    use ps3300_core::state::SynthEngineState;
    use ps3300_midi::{ConnectionStatus, EngineConfig, EngineStatus};
    use serde_json::{Value, json};

    use super::super::{AgentNotes, DEFAULT_WINDOW, MIN_WINDOW, OwnRuns};
    use super::*;

    const LEFT: CcTarget = CcTarget::Panel(0);
    const SUGGESTED: &str = "This changes 2 controls on LEFT and CENTER. RIGHT stays as it is.";

    /// The window over an offline engine, with its own session of the server and an assistant's.
    /// The synth is said to be connected, so the toolbar is the one a player sees.
    struct Rig {
        view: Harness<'static, Ps3300App>,
        agent: Ps3300McpServer,
        dir: PathBuf,
    }

    impl Drop for Rig {
        fn drop(&mut self) {
            self.agent.engine().shutdown();
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    impl Rig {
        fn new(tag: &str, [w, h]: [f32; 2]) -> Self {
            let dir = ps3300_core::test_dir::fresh(&format!("change-strip-{tag}-{w}"));
            let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
            let library = PresetLibrary::new(dir.clone());
            let agent = Ps3300McpServer::with_hub(None, engine.clone(), library.clone(), Arc::new(AudioHub::new()));
            let (stage, own) = (agent.clone(), agent.window_session());
            let status = EngineStatus {
                connection: ConnectionStatus::Connected { port_name: "PS-3300 MIDI 1".into() },
                midi_enabled: true,
                available_ports: vec!["PS-3300 MIDI 1".into()],
                ..engine.status()
            };
            let mut view = Harness::builder().with_size((w, h)).with_pixels_per_point(1.0).wgpu().build_eframe(move |cc| {
                Ps3300App::new(None, cc, engine, library, 3300, true).with_stage_server(stage).with_changes(own)
            });
            view.state_mut().set_test_state(status, 1_800_000_000_000, OwnRuns::default(), AgentNotes::default());
            view.run_steps(6);
            Self { view, agent, dir }
        }

        fn sound(&self) -> HardwarePatch {
            self.agent.engine().read(SynthEngineState::own_patch)
        }

        fn click(&mut self, label: &str) {
            self.view.get_by_label(label).click();
            self.view.run_steps(4);
        }

        fn shows(&self, text: &str) -> bool {
            self.view.query_by_label(text).is_some()
        }

        /// `name` called by an MCP client over an in-process pipe, as an assistant calls it.
        fn call(&self, name: &'static str, args: Value) -> Value {
            use rmcp::ServiceExt;
            use rmcp::model::CallToolRequestParams;
            let served = self.agent.clone();
            tokio::runtime::Runtime::new().unwrap().block_on(async move {
                let (server_end, client_end) = tokio::io::duplex(1 << 16);
                tokio::spawn(async move {
                    if let Ok(running) = served.serve(server_end).await {
                        let _ = running.waiting().await;
                    }
                });
                let client = ().serve(client_end).await.unwrap();
                let r = client.call_tool(CallToolRequestParams::new(name).with_arguments(args.as_object().cloned().unwrap())).await.unwrap();
                let _ = client.cancel().await;
                let text = r.content[0].as_text().unwrap().text.clone();
                assert_ne!(r.is_error, Some(true), "{name}: {text}");
                serde_json::from_str(&text).unwrap()
            })
        }

        /// The person's own sound, then two of an assistant's, each auditioned. Returns the person's.
        fn two_takes(&mut self) -> HardwarePatch {
            self.agent.engine().write(|s| s.edit("CUTOFF", |p| p.set(LEFT, panel::DLPF_CUTOFF, 77)));
            let mine = self.sound();
            for (name, attack, cutoff) in [("Slow", 0.6, 0.5), ("Quick", 0.1, 0.8)] {
                self.call("apply_semantic_patch", json!({"patch_name": name, "patch": {"all_panels": {"em_attack": attack, "cutoff": cutoff}}}));
                self.call("audition_chord", json!({"midi_notes": [57], "hold_ms": 100}));
            }
            self.view.run_steps(4);
            mine
        }

        /// An assistant shows what keeping the attack of its first take would change.
        fn suggest(&mut self) {
            self.call("apply_semantic_patch", keep_the_attack(true));
            self.view.run_steps(4);
        }
    }

    /// "Keep the attack from take one, leave RIGHT alone."
    fn keep_the_attack(dry: bool) -> Value {
        json!({"patch_name": "Quick", "dry_run": dry, "keep": "attack from take 1", "leave": [3]})
    }

    /// The window says what an assistant suggests, lists it and marks it on the panel. Its button
    /// makes the change the tool makes, and the way back brings the person's sound.
    fn read_made_and_taken_back(size: [f32; 2], picture: &str) {
        let mut r = Rig::new("suggestion", size);
        assert!(!r.shows(RETURN) && !r.shows("Keep a part of a take"), "no strip before there is something to show");
        let mine = r.two_takes();
        let quick = r.sound();
        r.suggest();
        assert!(r.shows("The assistant suggests Quick"));
        assert!(r.shows(&format!("{SUGGESTED} Attack from take 1.")));
        assert!(r.sound().same_sound(&quick), "nothing is changed before the click");
        r.click("See them");
        for row in ["LEFT    ATTACK           1.0 to 6.0", "CENTER  ATTACK           1.0 to 6.0"] {
            assert!(r.shows(row), "{row}");
        }
        let marked = |r: &Rig| (0..3).filter(|&p| r.view.state().changes.marks(CcTarget::Panel(p), panel::EM_ATTACK)).collect::<Vec<_>>();
        assert_eq!(marked(&r), [0, 1]);
        r.view.remove_cursor();
        r.view.run_steps(4);
        r.view.snapshot(picture);

        r.click("Do it");
        let mut said = Rig::new("said", size);
        said.two_takes();
        said.call("apply_semantic_patch", keep_the_attack(false));
        assert!(r.sound().same_sound(&said.sound()), "the button and the tool end on the same sound");
        assert!(!r.sound().same_sound(&quick));
        assert!(marked(&r).is_empty(), "there is nothing left to do");
        assert!(r.shows("Changed 2 controls on LEFT and CENTER. RIGHT stays as it is. Attack from take 1."));

        r.click(RETURN);
        assert!(r.sound().same_sound(&mine));
        assert!(!r.shows(RETURN));
        r.click("Undo");
        assert!(r.sound().same_sound(&said.sound()));
        r.click(RETURN);
        assert!(r.sound().same_sound(&mine), "the way back is there again after an undo");
    }

    #[test]
    fn a_suggestion_is_read_made_and_taken_back() {
        read_made_and_taken_back(DEFAULT_WINDOW, "change_strip");
    }

    #[test]
    fn a_suggestion_is_read_made_and_taken_back_at_the_smallest_size() {
        read_made_and_taken_back(MIN_WINDOW, "change_strip_min");
    }

    /// "Not now" puts a suggestion away: it is out of the strip and off the panel, and the sound is
    /// as it was.
    #[test]
    fn not_now_puts_a_suggestion_away() {
        let mut r = Rig::new("not-now", MIN_WINDOW);
        r.two_takes();
        let before = r.sound();
        r.suggest();
        assert!(r.shows("Do it") && r.view.state().changes.marks(LEFT, panel::EM_ATTACK));
        r.click("Not now");
        assert!(!r.shows("Do it") && !r.shows("The assistant suggests Quick"));
        assert!(!r.view.state().changes.marks(LEFT, panel::EM_ATTACK));
        assert!(r.sound().same_sound(&before) && r.shows(RETURN));
    }

    /// The person's own request, with no assistant: play a key, change the sound, play again, ask
    /// for the attack of the first back. Keys alone open no strip, and "keep this sound" ends it.
    #[test]
    fn a_person_keeps_a_part_of_an_earlier_take() {
        let mut r = Rig::new("person", MIN_WINDOW);
        let play = |r: &mut Rig, attack: u8| {
            r.agent.engine().write(|s| s.edit("ATTACK", |p| (0..3).for_each(|i| p.set(CcTarget::Panel(i), panel::EM_ATTACK, attack))));
            r.view.state_mut().hold_keys(vec![60]);
            r.view.state_mut().hold_keys(Vec::new());
            r.view.run_steps(4);
        };
        play(&mut r, 76);
        play(&mut r, 13);
        play(&mut r, 13);
        assert_eq!(r.view.state().changes.desk().takes().len(), 2, "the same sound again is the same take");
        assert!(!r.shows("Keep a part of a take"), "the keys did not move");
        r.click("Macros");
        r.click("Keep a part of a take…");
        r.click("RIGHT");
        r.view.remove_cursor();
        r.view.run_steps(4);
        r.view.snapshot("change_strip_request");
        let before = r.sound();
        r.click("Show me");
        assert!(r.shows("Attack from take 1") && r.shows(SUGGESTED) && r.sound().same_sound(&before));
        r.click("Do it");
        let attacks: Vec<u8> = (0..3).map(|p| r.sound().get(CcTarget::Panel(p), panel::EM_ATTACK)).collect();
        assert_eq!(attacks, [76, 76, 13]);
        r.click("Undo");
        assert!(!r.shows(RETURN), "the person's own sound is here again");
        r.click("Redo");
        assert!(r.shows("You changed your sound.") && r.shows(RETURN), "no assistant did");
        r.click("Keep this sound");
        assert!(!r.shows(RETURN));
    }

    /// Macros offers to keep a part of a take once there is a take.
    #[test]
    fn the_menu_waits_for_something_played() {
        let mut r = Rig::new("menu", DEFAULT_WINDOW);
        r.click("Macros");
        assert!(r.shows("Start here…") && !r.shows("Keep a part of a take…"));
        r.view.state_mut().hold_keys(vec![60]);
        r.view.state_mut().hold_keys(Vec::new());
        r.view.run_steps(4);
        assert!(r.shows("Keep a part of a take…"));
    }

    /// While the stored sound is heard every button is refused, in words, and nothing changes. A
    /// preset the person loads is theirs: there is nothing to go back to.
    #[test]
    fn the_strip_waits_while_the_stored_sound_is_heard() {
        let mut r = Rig::new("compare", DEFAULT_WINDOW);
        r.two_takes();
        r.suggest();
        let engine = r.agent.engine().clone();
        engine.write(|s| s.show_stored(true, engine.route_generation()));
        r.view.run_steps(4);
        let heard = engine.live_patch();
        for label in ["Do it", RETURN] {
            r.click(label);
            assert_eq!(engine.live_patch(), heard, "{label}");
            assert_eq!(r.view.state().test_notice().as_deref(), Some("You are hearing the stored sound. Click A/B at the top to go back to yours."), "{label}");
        }
        assert!(r.shows("A/B: STORED"), "the button it names");
        engine.write(|s| s.show_stored(false, engine.route_generation()));
        r.view.run_steps(4);
        assert!(r.shows(RETURN));
        let (_, preset) = ps3300_core::factory::factory_presets().into_iter().next().unwrap();
        r.view.state_mut().load_preset(&preset.name, None);
        r.view.run_steps(4);
        assert!(r.sound().same_sound(&preset.to_hardware()), "{:?}", r.view.state().test_notice());
        assert!(!r.shows(RETURN) && !r.shows("Do it"));
    }

    /// During an exact edit in Find the strip's buttons are refused, in words, and nothing changes.
    #[test]
    fn the_strip_waits_for_an_exact_edit() {
        let mut r = Rig::new("exact", DEFAULT_WINDOW);
        r.two_takes();
        r.suggest();
        let before = r.agent.engine().live_patch();
        let ask = r.view.state().changes.desk().asked().unwrap().ask;
        for press in [Press::DoIt(Box::new(ask)), Press::Back] {
            let app = r.view.state_mut();
            app.test_exact_trial(ps3300_midi::sysex::ProgramImage::from_patch(&before));
            app.change_pressed(press);
            assert_eq!(app.test_notice().as_deref(), Some("Finish the exact edit in Find first."));
            assert_eq!(r.agent.engine().live_patch(), before);
        }
    }

    /// Whatever the words beside it are, the way back stays in the window at the smallest size, and
    /// no button of the strip lies on another.
    #[test]
    fn the_way_back_is_in_reach_at_the_smallest_size() {
        let mut r = Rig::new("reach", MIN_WINDOW);
        r.two_takes();
        let patch = json!({"all_panels": {"cutoff": 0.1, "scale": "ft2"}, "mixer": {"sh_clock": 0.9}});
        r.call("apply_semantic_patch", json!({"patch_name": "A very long name for a sound that somebody thought about", "dry_run": true, "leave": [1, 3], "patch": patch}));
        r.view.run_steps(4);
        let buttons = ["Do it", "Not now", "See them", "Keep a part of a take", RETURN].map(|l| (l, r.view.get_by_label(l).rect()));
        for (i, (label, at)) in buttons.iter().enumerate() {
            assert!(at.left() >= 0. && at.right() <= MIN_WINDOW[0] && at.bottom() < 260., "{label}: {at}");
            for (other, on) in &buttons[..i] {
                assert!(!at.intersects(*on), "{label} lies on {other}");
            }
        }
    }
}
