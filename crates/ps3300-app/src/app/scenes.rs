//! Scenes in the window (`ps3300_core::scene`): one press changes the patch, the Stage mode and its
//! controls together. Stage's buttons for them, the name SET UP saves the next one under, the Set list
//! window that orders them and teaches pedals, and what a pedal or an agent asks for.
//!
//! A change of scene goes in steps, one look a frame ([`Ps3300App::poll_scenes`], from the app's
//! `logic`, which runs while the window is hidden too): wait for the outside clock's beat if the set
//! list says so, stop the running mode and wait until its fields are back, load the patch and the
//! controls, then start the scene's mode. A change asked for during another takes its place. It
//! ends, with its answer given, when the mode runs, when the mode cannot start, when the mode
//! before it does not stop in time, or when a newer change replaces it; a window closed on it drops
//! the answer, which tells the caller.

use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{self, RichText, Ui};
use ps3300_core::keep::said;
use ps3300_core::policy::SENSITIVITY_DB;
use ps3300_core::scene::{Action, ChangeOn, Controls, MAX_NAME, Press, Scene, SetList};
use ps3300_core::settings::LOOP_LEVEL_DB;
use ps3300_core::state::SynthEngineState;
use ps3300_core::trajectory::NoteSwoop;
use ps3300_core::voice_mix::DIALS;
use ps3300_mcp::loop_tools::LoopDo;
use ps3300_mcp::scene_tools::{Ask, SceneDesk, Want};

use super::stage_play::words;
use super::stage_switch::{SWITCH_WAIT, StageMode};
use super::stage_wait::WaitsFor;
use super::{Ps3300App, VIEW_ORDER};
use crate::widgets::{LED_AMBER, LED_RED, SILK_DIM, SILK_SOFT};

/// How long a scene's mode may take to start: a microphone can take seconds to open.
const START_WAIT: Duration = Duration::from_secs(8);
/// A knob left alone this long is let go, and what it set is saved.
const KNOB_REST: Duration = Duration::from_millis(500);
/// How near its middle a knob sets a two-way dial to 0.
const DETENT: i8 = 3;

type Answer = tokio::sync::oneshot::Sender<Result<String, String>>;

/// Where a change of scene has got to.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Step {
    /// Waiting for the clock to reach this beat; the last it was seen at.
    Beat { due: f64, seen: f64 },
    /// The mode before it is stopping.
    Stopping(Instant),
    /// Its mode is starting.
    Starting(Instant),
}

struct Change {
    scene: Scene,
    step: Step,
    /// The assistant that asked for it, by its name; `None` for the person's own.
    assistant: Option<String>,
    answer: Option<Answer>,
}

/// Keep the list the musician saw until the choice is made. The name alone
/// could now refer to a different sound or have a different pedal assignment.
struct SceneReview {
    list: Arc<SetList>,
    index: usize,
    /// None means Forget. A replacement keeps the sound from the first Save.
    replacement: Option<Box<Scene>>,
}

/// Compare just this entry while the desk holds the write lock. New saves
/// must still have a free name. Reordering unrelated scenes is harmless.
fn check_scene(list: &SetList, previous: &SetList, name: &str) -> Result<(), String> {
    let old = previous.at(name).ok().map(|i| &previous.scenes[i]);
    let now = list.at(name).ok().map(|i| &list.scenes[i]);
    if old != now || old.is_some_and(|s| {
        let action = Action::Scene(s.name.clone());
        list.bound(&action) != previous.bound(&action)
    }) {
        return Err(format!("“{name}” changed. Review it in the set list and try again."));
    }
    Ok(())
}

/// The scenes' state between frames.
pub(super) struct Board {
    desk: Arc<SceneDesk>,
    controls: Controls,
    change: Option<Change>,
    last_turn: Option<Instant>,
    /// The name being typed for a new scene.
    pub name: String,
    /// The Set list is open.
    pub open: bool,
    /// The scene being renamed, and the name being typed.
    renaming: Option<(String, String)>,
    review: Option<SceneReview>,
    /// The time a test set in place of the machine's.
    #[cfg(test)]
    at: Option<Instant>,
}

impl Board {
    /// Play from `desk`, or from an empty one kept nowhere. `wake` runs a frame.
    pub fn new(desk: Option<Arc<SceneDesk>>, wake: impl Fn() + Send + Sync + 'static) -> Self {
        let desk = desk.unwrap_or_else(|| Arc::new(SceneDesk::load(None)));
        desk.inbox().wake_with(wake);
        Self {
            desk,
            controls: Controls::default(),
            change: None,
            last_turn: None,
            name: String::new(),
            open: false,
            renaming: None,
            review: None,
            #[cfg(test)]
            at: None,
        }
    }

    /// The time the scenes go by. Every read of the clock's beat and every wait in here uses it,
    /// so a test can put the clock's ticks and the window on one timeline.
    fn now(&self) -> Instant {
        #[cfg(test)]
        if let Some(at) = self.at {
            return at;
        }
        Instant::now()
    }

    /// The mode that runs is the person's own.
    pub fn by_hand(&self) {
        self.desk.set_agents_run(false);
    }

    /// The pedals and pads taught so far, for a kept performance to name.
    pub fn bindings(&self) -> Vec<ps3300_core::scene::Binding> {
        self.desk.list().bindings.clone()
    }

    /// The scene being changed to, else the one there is.
    fn heading(&self) -> Option<String> {
        self.change.as_ref().map(|c| c.scene.name.clone()).or_else(|| self.desk.current())
    }
}

/// The beat a change waits for, asked at beat `at`: the next beat, or the first of the next bar.
fn due(on: ChangeOn, at: f64, bar: f64) -> Option<f64> {
    let length = match on {
        ChangeOn::Now => return None,
        ChangeOn::Beat => 1.0,
        ChangeOn::Bar => bar,
    };
    Some(((at / length).floor() + 1.0) * length)
}

/// How many scenes SET UP has room for.
const NEAR: usize = 8;

/// The scenes SET UP shows, the modes they start, and which of them is on and which is coming.
pub(super) struct Near {
    pub names: Vec<String>,
    pub modes: Vec<String>,
    pub on: Option<usize>,
    pub coming: Option<usize>,
}

/// What a click in the Set list asks for.
enum Edit {
    Recall(String),
    Move(String, usize),
    Rename(String, String),
    Learn(Option<Action>),
    Unbind(Action),
    Clock(bool, ChangeOn),
}

impl Ps3300App {
    /// Called every frame, shown or hidden: the pedals, the agents' requests, the clock, and the
    /// change of scene under way.
    pub(super) fn poll_scenes(&mut self, ctx: &egui::Context) {
        let (desk, now) = (self.scenes.desk.clone(), self.scenes.now());
        self.stage_switch.follow_clock(desk.beat(now).map(|b| b.bpm));
        for heard in desk.inbox().take() {
            let list = desk.list();
            match self.scenes.controls.hear(&heard.message, &list) {
                None => {}
                Some(Ok(Press::Do(does))) => self.pressed(does, heard.at),
                Some(Ok(Press::Set(what, at))) => self.turned(&what, at),
                Some(Err(b)) => {
                    let said = format!("{} now does: {}", b.on.label(), b.does.label());
                    match desk.change(|l| l.bind(b.on, b.does)) {
                        Ok(()) => self.notify(said),
                        Err(e) => self.refuse(format!("Pedal not kept: {e}")),
                    }
                }
            }
        }
        for Ask { want, assistant, answer } in desk.take_asks() {
            // Looked at again here: the person may have started a mode since the tool did, and the
            // engine the tool asks shows a mode only once its microphone is open.
            if let Some(doing) = self.persons_mode().filter(|_| assistant.is_some()) {
                let not_done = match want {
                    Want::Save(_) => "the scene was not saved",
                    Want::Edit(_) => "the set list was not changed",
                    Want::Recall(_) | Want::Next | Want::Previous => "the scene was not changed",
                };
                let said = format!("the person is {doing}, so {not_done}. Call scenes again once that has ended");
                tracing::warn!("scenes refused: {said}");
                let _ = answer.send(Err(said));
                continue;
            }
            match want {
                Want::Save(name) => {
                    let _ = answer.send(self.save_scene(&name));
                }
                Want::Edit(edit) => {
                    let _ = answer.send(desk.edit(edit));
                }
                want => self.agent_change(want, assistant, answer),
            }
        }
        self.step_change(ctx, now);
        if self.scenes.change.is_none() && self.stage_switch.mode() == StageMode::Off {
            desk.set_agents_run(false);
        }
        let turning = self.scenes.last_turn.is_some_and(|t| now.saturating_duration_since(t) < KNOB_REST);
        if turning {
            ctx.request_repaint_after(KNOB_REST);
        }
        self.stage_switch.save_settings(!turning && !ctx.input(|i| i.pointer.any_down()));
    }

    /// What the person does on Stage that an agent waits for: the mode they started, from the
    /// moment they chose it, or their own change of scene, whose mode is about to start.
    fn persons_mode(&self) -> Option<String> {
        if let Some(change) = self.scenes.change.as_ref().filter(|c| c.assistant.is_none()) {
            return Some(format!("changing to the scene {}", change.scene.name));
        }
        let mode = self.stage_switch.mode();
        (mode != StageMode::Off && !self.scenes.desk.agents_run()).then(|| format!("running {}", mode.label()))
    }

    fn agent_change(&mut self, want: Want, assistant: Option<String>, answer: Answer) {
        let scene = match want {
            Want::Recall(name) => self.scene_called(&name),
            Want::Previous => self.scene_beside(true),
            _ => self.scene_beside(false),
        };
        // The tool looked too, before it asked; a control may have moved since.
        let scene = scene.and_then(|s| match self.scene_on_a_hand(&s.name) {
            Some(why) => Err(format!("{why}. Nothing was changed. Call scenes again after that")),
            None => Ok(s),
        });
        match scene {
            Ok(scene) => self.change_to(scene, assistant, Some(answer)),
            Err(e) => {
                let _ = answer.send(Err(e));
            }
        }
    }

    /// A pedal, a button or a pad, pressed at `at`: a loop is cut there, not at the frame that
    /// reads it.
    fn pressed(&mut self, does: Action, at: Instant) {
        tracing::info!("a controller pressed {}", does.label());
        match does {
            Action::Loop => self.do_loop(LoopDo::Press, at, "a controller"),
            Action::LoopStop => self.do_loop(LoopDo::Stop, at, "a controller"),
            Action::LoopUndo => self.do_loop(LoopDo::Undo, at, "a controller"),
            Action::LoopRedo => self.do_loop(LoopDo::Redo, at, "a controller"),
            Action::LoopClear => self.do_loop(LoopDo::Clear, at, "a controller"),
            Action::Scene(name) => self.person_change(self.scene_called(&name)),
            Action::Next => self.person_change(self.scene_beside(false)),
            Action::Previous => self.person_change(self.scene_beside(true)),
            Action::ModeOff => self.choose_stage_mode(StageMode::Off),
            Action::Record => {
                let mic = self.stage_switch.record_mic_set();
                let done = if self.recorder.going().is_some() { self.recorder.stop() } else { self.recorder.start(mic) };
                if let Err(e) = done {
                    self.refuse(format!("Recorder: {e}"));
                }
            }
            Action::Panic => self.panic(),
            Action::Sensitivity | Action::LoopLevel | Action::Dial(_) => {}
        }
    }

    /// A knob, `at` 0 to 1 of its travel.
    fn turned(&mut self, what: &Action, at: f32) {
        self.scenes.last_turn = Some(self.scenes.now());
        match what {
            Action::Sensitivity => {
                let (low, high) = SENSITIVITY_DB;
                self.move_sensitivity((low + at * (high - low)).round());
            }
            Action::LoopLevel => {
                let (low, high) = LOOP_LEVEL_DB;
                self.stage_switch.set_loop_level((low + at * (high - low)).round());
            }
            Action::Dial(key) => {
                let Some(i) = DIALS.iter().position(|d| d.key == key) else { return };
                let mix = self.stage_switch.voice_set();
                let low = f32::from(DIALS[i].lowest);
                let mut values = mix.values();
                values[i] = (low + at * (100.0 - low)).round() as i8;
                if low < 0.0 && values[i].abs() <= DETENT {
                    values[i] = 0;
                }
                self.stage_switch.blend = None;
                self.stage_switch.set_voice(mix.with(values));
            }
            _ => {}
        }
    }

    fn scene_called(&self, name: &str) -> Result<Scene, String> {
        let list = self.scenes.desk.list();
        list.at(name).map(|i| list.scenes[i].clone())
    }

    /// The scene after or before the one there is, or being changed to.
    fn scene_beside(&self, back: bool) -> Result<Scene, String> {
        let (list, at) = (self.scenes.desk.list(), self.scenes.heading());
        list.step(at.as_deref(), back).cloned().ok_or_else(|| match (list.scenes.is_empty(), back) {
            (true, _) => "no scenes are saved yet".into(),
            (_, false) => "this is the last scene of the set".into(),
            (_, true) => "this is the first scene of the set".into(),
        })
    }

    pub(super) fn person_change(&mut self, scene: Result<Scene, String>) {
        match scene {
            Ok(scene) => self.change_to(scene, None, None),
            Err(e) => self.refuse(format!("Scene not changed: {e}")),
        }
    }

    /// Begin a change to `scene`, in place of one under way, for the person or for `assistant`.
    fn change_to(&mut self, scene: Scene, assistant: Option<String>, answer: Option<Answer>) {
        self.end_change(&format!("{} was chosen after it", scene.name));
        let now = self.scenes.now();
        let (list, meter) = (self.scenes.desk.list(), self.stage_switch.meter_set());
        let wait = self.scenes.desk.beat(now).and_then(|b| Some(Step::Beat { due: due(list.change_on, b.at, meter.clock_bar())?, seen: b.at }));
        if wait.is_some() {
            self.notify(format!("{} on the {}", scene.name, list.change_on.label().to_lowercase()));
        }
        let begun = wait.is_none();
        self.scenes.change = Some(Change { scene, step: wait.unwrap_or(Step::Stopping(now)), assistant, answer });
        if begun {
            self.stop_for_change();
        }
    }

    /// Take the synth and stop what plays, so the scene loads over a patch nothing moves. What the
    /// person opened goes on past a scene an assistant asked for, which then does not load.
    fn stop_for_change(&mut self) {
        let Some((name, theirs)) = self.scenes.change.as_ref().map(|c| (c.scene.name.clone(), c.assistant.is_none())) else { return };
        self.take_control(&format!("scene {name}"));
        // A key held in the window belongs to what stops here, and a stopped sentence would wait for it.
        self.stage_switch.let_go_keys();
        self.stage_switch.choose(StageMode::Off, self.scenes.now());
        if theirs {
            self.performances.end(self.guard_server.as_ref(), "a scene was chosen");
        }
        let status = self.engine.status();
        if status.trajectory.is_some() || status.midi_playback.is_some() {
            tracing::info!("scene {name}: what was playing is stopped");
            self.engine.stop_and_panic();
        }
    }

    /// Give up the change under way, for `why`.
    pub(super) fn end_change(&mut self, why: &str) {
        self.finish(Err(format!("the change was given up: {why}")), false);
    }

    /// Give up an agent's change of scene under way because the person moved `what`. The agent's
    /// answer says how far it had got, and the next notice tells the person.
    pub(super) fn end_agents_change(&mut self, what: &str) {
        let Some(change) = self.scenes.change.as_ref().filter(|c| c.assistant.is_some()) else { return };
        let (name, step) = (change.scene.name.clone(), change.step);
        let left = match step {
            Step::Beat { .. } => "nothing was changed",
            Step::Stopping(_) => "what played before was stopped, and the scene was not loaded",
            Step::Starting(_) => "its sound was loaded, and its mode was not started",
        };
        tracing::warn!("the change to the scene {name} an agent asked for was given up: the person moved {what} in the window; {left}");
        if matches!(step, Step::Starting(_)) {
            self.stage_switch.choose(StageMode::Off, self.scenes.now());
        }
        self.finish(
            Err(format!(
                "the change to the scene {name} was given up: the person moved {what} in the window, so {left}. Ask them before you \
                 call acquire_control and then scenes again"
            )),
            false,
        );
        self.lead_with([Some(format!("The change to the scene {name} was given up because you touched {what}"))]);
    }

    /// Why an agent's scene, which moves the whole sound, may not load now: the controls under the
    /// person's hand.
    fn scene_on_a_hand(&self, name: &str) -> Option<String> {
        let held = self.engine.read(|s| (!s.hands.on(Instant::now()).is_empty()).then(|| said(&s.hands.on(Instant::now()), s.hands.pins())))?;
        let why = format!("not loaded: a scene sets the whole sound, and it would move {held}");
        tracing::warn!("the scene {name} an agent asked for was {why}");
        Some(why)
    }

    /// End the change under way with `done`, said in the window when `say`.
    fn finish(&mut self, done: Result<String, String>, say: bool) {
        let Some(change) = self.scenes.change.take() else { return };
        match &done {
            Ok(text) if say => self.notify(text.clone()),
            Err(e) if say => self.refuse(format!("Scene {}: {e}", change.scene.name)),
            _ => tracing::info!("scene {}: {done:?}", change.scene.name),
        }
        if let Some(answer) = change.answer {
            let _ = answer.send(done);
        }
    }

    fn step_change(&mut self, ctx: &egui::Context, now: Instant) {
        let Some(step) = self.scenes.change.as_ref().map(|c| c.step) else { return };
        ctx.request_repaint();
        match step {
            Step::Beat { due, seen } => {
                let at = self.scenes.desk.beat(now).map(|b| b.at);
                // A clock that stopped or started again waits for nothing.
                if let Some(at) = at.filter(|at| *at < due && *at > seen - 1.0) {
                    self.set_step(Step::Beat { due, seen: at });
                    return;
                }
                self.set_step(Step::Stopping(now));
                self.stop_for_change();
            }
            Step::Stopping(since) => {
                if self.stage_switch.run().is_none() && self.engine.policy_status().is_none() {
                    self.load_scene();
                } else if self.stage_switch.sentence_rests() {
                    // A saved sentence ends when the keys are up.
                    self.set_step(Step::Stopping(now));
                } else if now.saturating_duration_since(since) > SWITCH_WAIT {
                    self.finish(Err("not loaded: the mode before it did not stop".into()), true);
                }
            }
            Step::Starting(since) => {
                let waits = self.stage_switch.waits_for().filter(|w| **w == WaitsFor::Synth);
                let done = match self.stage_switch.problem() {
                    Some(why) => Err(format!("its sound is loaded, but {why}")),
                    None if self.stage_switch.run().is_some() => Ok(""),
                    // It may be hours: the scene has done what it can.
                    None if waits.is_some() => Ok(". No synth is connected: its mode starts when one is"),
                    None if now.saturating_duration_since(since) > START_WAIT => Err("its sound is loaded, but its mode did not start".into()),
                    None => return,
                };
                let said = self.scene_line();
                self.finish(done.map(|more| format!("{said}{more}")), true);
            }
        }
    }

    fn set_step(&mut self, step: Step) {
        if let Some(c) = &mut self.scenes.change {
            c.step = step;
        }
    }

    /// "Scene 2 of 5: Verse, Vocoder", for the change under way.
    fn scene_line(&self) -> String {
        let Some(scene) = self.scenes.change.as_ref().map(|c| &c.scene) else { return String::new() };
        let list = self.scenes.desk.list();
        let place = list.at(&scene.name).map_or_else(|_| String::new(), |i| format!(" {} of {}", i + 1, list.scenes.len()));
        let mode = StageMode::named(&scene.mode).filter(|m| *m != StageMode::Off).map_or_else(|| "no mode".into(), |m| m.label().to_string());
        format!("Scene{place}: {}, {mode}", scene.name)
    }

    /// Load the scene's patch and controls, and start its mode.
    fn load_scene(&mut self) {
        let Some((scene, assistant)) = self.scenes.change.as_ref().map(|c| (c.scene.clone(), c.assistant.clone())) else { return };
        // A control moved while the change waited gives it up at once (`end_agents_change`). This is
        // the last look before the write, for a move that came by another way.
        if assistant.is_some() && let Some(why) = self.scene_on_a_hand(&scene.name) {
            self.finish(Err(format!("{why}. What played before was stopped. Call scenes again after that")), true);
            return;
        }
        let cords = |p: &ps3300_core::hardware::HardwarePatch| {
            let mut v: Vec<String> = p.virtual_cables.iter().map(|c| format!("{:?} {:?}", c.from, c.to)).collect();
            v.sort();
            v
        };
        let repatch = cords(&scene.patch) != cords(&self.engine.live_patch());
        let load = |s: &mut SynthEngineState| {
            s.note_swoop = scene.note_swoop.and_then(NoteSwoop::sanitised);
            let outcome = s.load_patch(format!("Scene: {}", scene.name), scene.patch.clone());
            s.assistant_banner.patch_name = scene.name.clone();
            s.assistant_banner.rationale = String::new();
            s.assistant_banner.safety_warnings = outcome.warnings;
        };
        match (&assistant, self.changes.session()) {
            (Some(by), Some(own)) => own.change_for(by, load),
            _ => self.engine.write(load),
        }
        self.stage_switch.set_controls(&scene);
        self.scenes.desk.set_current(Some(scene.name.clone()));
        if repatch {
            tracing::info!("scene {}: its cords differ from those plugged in for the scene before", scene.name);
        }
        let mode = StageMode::named(&scene.mode).unwrap_or(StageMode::Off);
        if mode == StageMode::Off {
            let said = self.scene_line();
            self.finish(Ok(if repatch { format!("{said}. Its cords differ: see the list of cords") } else { said }), true);
            return;
        }
        self.set_step(Step::Starting(self.scenes.now()));
        self.start_stage_mode(mode);
        self.scenes.desk.set_agents_run(assistant.is_some());
    }

    /// Keep the sound and the Stage controls as they stand under `name`.
    fn save_scene(&mut self, name: &str) -> Result<String, String> {
        let scene = self.scene_to_save(name)?;
        self.store_scene(scene, None)
    }

    pub(super) fn scene_to_save(&self, name: &str) -> Result<Scene, String> {
        if self.stage_switch.mode() == StageMode::Witness {
            return Err("False Witness is temporary. Choose PATCH before saving a scene.".into());
        }
        if self.stage_switch.sentence_has_keys() {
            return Err("A kept sound that plays is temporary. Stop it before saving a scene.".into());
        }
        if self.stage_switch.analog_selected() {
            return Err("Analog speech is temporary. Choose PATCH on Stage before saving a scene.".into());
        }
        if self.stage_switch.mode() == StageMode::Movement {
            return Err("A movement is playing. Stop it before saving a scene.".into());
        }
        if self.scenes.change.is_some() {
            return Err("not saved: the scene is being changed".into());
        }
        // Without the knobs a running mode is moving.
        let patch = self.engine.patch_under_run();
        let swoop = self.engine.read(|s| s.note_swoop);
        Ok(self.stage_switch.scene(name.trim(), patch, swoop))
    }

    fn store_scene(&mut self, scene: Scene, reviewed: Option<&SetList>) -> Result<String, String> {
        let (kept, mode) = (scene.name.clone(), self.stage_switch.mode());
        let replaced = self.scenes.desk.change(|list| {
            if let Some(previous) = reviewed {
                check_scene(list, previous, &kept)?;
            }
            list.save(scene)
        }).map_err(|e| format!("not saved: {e}"))?;
        self.scenes.desk.set_current(Some(kept.clone()));
        let with = if mode == StageMode::Off { "no mode".to_string() } else { mode.label().to_string() };
        Ok(format!("Scene {kept} {}, with {with}", if replaced { "saved again" } else { "saved" }))
    }

    /// The scenes SET UP shows: the eight of the set round the one that is on, or that is being changed
    /// to. The rest are in the Set list, which has them all.
    pub(super) fn scenes_near(&self) -> Near {
        let list = self.scenes.desk.list();
        let place = |name: Option<String>| name.and_then(|name| list.scenes.iter().position(|s| s.name == name));
        let first = place(self.scenes.heading()).map_or(0, |i| i - i % NEAR);
        let shown: Vec<&Scene> = list.scenes.iter().skip(first).take(NEAR).collect();
        let here = |at: Option<usize>| at.and_then(|i| i.checked_sub(first)).filter(|i| *i < NEAR);
        Near {
            names: shown.iter().map(|s| s.name.clone()).collect(),
            modes: shown.iter().map(|s| StageMode::named(&s.mode).map_or_else(String::new, words::title)).collect(),
            on: here(place(self.scenes.desk.current())),
            coming: here(place(self.scenes.change.as_ref().map(|c| c.scene.name.clone()))),
        }
    }

    /// A scene's button in SET UP.
    pub(super) fn change_to_scene(&mut self, name: &str) {
        self.person_change(self.scene_called(name));
    }

    /// SAVE in SET UP: a scene of the sound there is, under the name typed.
    pub(super) fn press_save_scene(&mut self) {
        let scene = match self.scene_to_save(&self.scenes.name) {
            Ok(scene) => scene,
            Err(e) => return self.refuse(format!("Scene {e}")),
        };
        let list = self.scenes.desk.list();
        if let Ok(index) = list.at(&scene.name) {
            // An earlier save can still be in the header while this one waits.
            self.say(format!("“{}” is already in the set list.", list.scenes[index].name), false);
            self.scenes.review = Some(SceneReview { list, index, replacement: Some(Box::new(scene)) });
        } else {
            self.scenes.review = None;
            self.save_reviewed_scene(scene, &list);
        }
    }

    fn save_reviewed_scene(&mut self, scene: Scene, list: &SetList) {
        match self.store_scene(scene, Some(list)) {
            Ok(said) => {
                self.scenes.name.clear();
                self.notify(said);
            }
            Err(e) => self.refuse(format!("Scene {e}")),
        }
    }

    /// One decision in place of the list, leaving PANIC and the stage controls reachable.
    fn scene_review(&mut self, ctx: &egui::Context, review: SceneReview) {
        let original = &review.list.scenes[review.index];
        let name = &original.name;
        let replace = review.replacement.is_some();
        let (verb, action) = if replace { ("Replace", "Replace Scene") } else { ("Forget", "Forget Scene") };
        let mut open = true;
        let (mut cancel, mut confirm) = (false, false);
        egui::Window::new("Set list")
            .id(egui::Id::unique(("scene review", name, replace)))
            .order(VIEW_ORDER)
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                ui.set_width(360.0);
                ui.heading(RichText::new(format!("{verb} “{name}”?")).strong());
                if replace {
                    ui.label("The current sound will replace the saved patch, Stage mode and controls. You cannot undo this.");
                } else {
                    ui.label("This removes the saved patch, Stage mode and controls from the set list. You cannot undo this.");
                }
                if let Some(on) = review.list.bound(&Action::Scene(name.clone())) {
                    let effect = if replace { "will stay assigned" } else { "will also lose its assignment" };
                    ui.label(format!("{} {effect}.", on.label()));
                }
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    cancel = ui.add_sized([100.0, 30.0], egui::Button::new("Cancel")).clicked();
                    confirm = ui.add_sized([130.0, 30.0], egui::Button::new(action)).clicked();
                });
            });
        if !open {
            self.scenes.open = false;
        }
        if !open || cancel {
            return;
        }
        if !confirm {
            self.scenes.review = Some(review);
        } else if let Some(scene) = review.replacement {
            match self.scene_to_save(&self.scenes.name) {
                Ok(now) if now == *scene => self.save_reviewed_scene(now, &review.list),
                Ok(_) => self.refuse("The sound or scene name changed. Check it and press Save again."),
                Err(e) => self.refuse(format!("Scene {e}")),
            }
        } else {
            let result = self.scenes.desk.change(|list| {
                check_scene(list, &review.list, name)?;
                list.forget(name)
            });
            match result {
                Ok(()) => {
                    tracing::info!("scene {name} forgotten");
                    self.notify(format!("Removed “{name}” from the set list."));
                }
                Err(e) => self.refuse(format!("Set list not changed: {e}")),
            }
        }
    }

    /// "CLOCK 120" while an outside clock is followed, and where it comes from.
    pub(super) fn clock_line(&self) -> Option<(String, String)> {
        let b = self.scenes.desk.beat(self.scenes.now())?;
        Some((format!("CLOCK {:.0}", b.bpm), format!("Following the MIDI clock from {}", self.scenes.desk.inbox().clock_port())))
    }

    /// The Set list window, while it is open.
    pub(super) fn scenes_window(&mut self, ctx: &egui::Context) {
        if let Some(review) = self.scenes.review.take() {
            self.scenes.controls.learn(None);
            let visible = if review.replacement.is_some() { self.stage } else { self.scenes.open };
            if visible {
                self.scene_review(ctx, review);
                return;
            }
        }
        if !self.scenes.open {
            // A pedal pressed later must not be learned for a window no longer there.
            self.scenes.controls.learn(None);
            return;
        }
        let list = self.scenes.desk.list();
        let mut open = true;
        let mut edits = Vec::new();
        // Over the figure, under PANIC and left of the scenes and the box they are named in, so all of
        // them stay in reach.
        let at = ctx.content_rect();
        let room = (at.height() - 190.0).max(200.0);
        let corner = egui::pos2(at.left() + at.width() * 0.02, at.top() + 112.0);
        egui::Window::new("Set list").order(VIEW_ORDER).open(&mut open).resizable(false).default_width(560.0).default_pos(corner).show(ctx, |ui| {
            if let Some(why) = self.scenes.desk.broken() {
                ui.add(egui::Label::new(RichText::new(format!("Scenes cannot be saved: {why}")).color(LED_RED)).wrap());
            }
            egui::ScrollArea::vertical().max_height(room).show(ui, |ui| {
                self.scene_list(ui, &list, &mut edits);
                ui.separator();
                ui.label(RichText::new("PEDALS, PADS AND KNOBS").size(13.0).strong().color(SILK_SOFT));
                egui::Grid::new("scene-actions").num_columns(4).spacing([16.0, 4.0]).show(ui, |ui| {
                    for pair in Action::fixed().chunks(2) {
                        for does in pair {
                            ui.label(does.label());
                            ui.horizontal(|ui| self.learn_button(ui, &list, does, &mut edits));
                        }
                        ui.end_row();
                    }
                });
                let ports = self.scenes.desk.inbox().ports();
                let heard = if ports.is_empty() { "No MIDI input is open but the synth's own".into() } else { format!("Listening to {}", ports.join(", ")) };
                ui.add(egui::Label::new(RichText::new(heard).size(12.0).color(SILK_DIM)).wrap());
                ui.separator();
                self.clock_controls(ui, &list, &mut edits);
            });
        });
        self.scenes.open = open;
        for e in edits {
            self.edit_scenes(e);
        }
    }

    fn scene_list(&mut self, ui: &mut Ui, list: &Arc<SetList>, edits: &mut Vec<Edit>) {
        if list.scenes.is_empty() {
            ui.label("No scenes yet. Set up a sound and a mode, type a name in SET UP and press SAVE.");
            return;
        }
        let current = self.scenes.desk.current();
        egui::Grid::new("scene-list").num_columns(5).striped(true).spacing([10.0, 4.0]).show(ui, |ui| {
            for (i, s) in list.scenes.iter().enumerate() {
                ui.horizontal(|ui| {
                    if ui.add_enabled(i > 0, egui::Button::new("Up")).on_hover_text(format!("Move {} up", s.name)).clicked() {
                        edits.push(Edit::Move(s.name.clone(), i));
                    }
                    if ui.add_enabled(i + 1 < list.scenes.len(), egui::Button::new("Down")).on_hover_text(format!("Move {} down", s.name)).clicked() {
                        edits.push(Edit::Move(s.name.clone(), i + 2));
                    }
                });
                match &mut self.scenes.renaming {
                    Some((old, new)) if *old == s.name => {
                        let typed = ui.add(egui::TextEdit::singleline(new).desired_width(150.0).char_limit(MAX_NAME));
                        typed.request_focus();
                        if ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                            edits.push(Edit::Rename(old.clone(), new.clone()));
                        }
                    }
                    _ => {
                        let label = RichText::new(format!("{}. {}", i + 1, s.name)).size(15.0).strong();
                        if ui.selectable_label(current.as_ref() == Some(&s.name), label).on_hover_text("Change to it").clicked() {
                            edits.push(Edit::Recall(s.name.clone()));
                        }
                    }
                }
                ui.label(RichText::new(StageMode::named(&s.mode).map_or("", StageMode::label)).color(SILK_SOFT));
                ui.horizontal(|ui| self.learn_button(ui, list, &Action::Scene(s.name.clone()), edits));
                ui.horizontal(|ui| {
                    if ui.button("Rename").on_hover_text("Type the new name, then Enter").clicked() {
                        let same = self.scenes.renaming.as_ref().is_some_and(|(old, _)| *old == s.name);
                        self.scenes.renaming = (!same).then(|| (s.name.clone(), s.name.clone()));
                    }
                    if ui.button("Forget").accessible_name(format!("Forget {}", s.name)).on_hover_text(format!("Review removing {} from the set list", s.name)).clicked() {
                        self.scenes.review = Some(SceneReview { list: list.clone(), index: i, replacement: None });
                    }
                });
                ui.end_row();
            }
        });
    }

    /// What `does` is bound to, and the button that binds it to the next thing pressed.
    fn learn_button(&self, ui: &mut Ui, list: &SetList, does: &Action, edits: &mut Vec<Edit>) {
        let learning = self.scenes.controls.learning() == Some(does);
        let bound = list.bound(does);
        let (text, tip) = match (learning, bound) {
            (true, _) if does.follows_a_knob() => (RichText::new("Turn a knob").color(LED_AMBER), "Waiting for a knob. Click to stop"),
            (true, _) => (RichText::new("Press it now").color(LED_AMBER), "Waiting for a pedal, button, pad or program change. Click to stop"),
            (false, Some(on)) => (RichText::new(on.label()), "Click, then use another control to change it"),
            (false, None) => (RichText::new("Learn"), "Click, then use the pedal, pad or knob"),
        };
        if ui.button(text).on_hover_text(format!("{}: {tip}", does.label())).clicked() {
            edits.push(Edit::Learn((!learning).then(|| does.clone())));
        }
        if bound.is_some() && !learning && ui.small_button("Clear").on_hover_text(format!("Bind {} to nothing", does.label())).clicked() {
            edits.push(Edit::Unbind(does.clone()));
        }
    }

    fn clock_controls(&self, ui: &mut Ui, list: &SetList, edits: &mut Vec<Edit>) {
        ui.horizontal(|ui| {
            ui.label(RichText::new("OUTSIDE CLOCK").size(13.0).strong().color(SILK_SOFT));
            let (mut follow, mut on) = (list.follow_clock, list.change_on);
            ui.checkbox(&mut follow, "Follow it").on_hover_text("A MIDI clock coming in sets the tempo of Sing's meter, and the modes' repeating moves keep to its beats");
            ui.label("Scenes change");
            for c in ChangeOn::ALL {
                ui.selectable_value(&mut on, c, c.label()).on_hover_text("Holds only while a clock runs; with none a scene changes at once");
            }
            if (follow, on) != (list.follow_clock, list.change_on) {
                edits.push(Edit::Clock(follow, on));
            }
            let inbox = self.scenes.desk.inbox();
            let says = inbox.beat(self.scenes.now()).map_or_else(|| "None running".to_string(), |b| format!("{:.1} bpm from {}", b.bpm, inbox.clock_port()));
            ui.label(RichText::new(says).size(12.0).color(SILK_DIM));
        });
    }

    fn edit_scenes(&mut self, edit: Edit) {
        let desk = self.scenes.desk.clone();
        let done = match edit {
            Edit::Recall(name) => {
                self.person_change(self.scene_called(&name));
                return;
            }
            Edit::Learn(does) => {
                self.scenes.controls.learn(does);
                return;
            }
            Edit::Move(name, place) => desk.change(|l| l.move_to(&name, place)),
            Edit::Rename(old, new) => {
                self.scenes.renaming = None;
                let renamed = desk.change(|l| l.rename(&old, &new));
                if renamed.is_ok() && desk.current().as_ref() == Some(&old) {
                    desk.set_current(Some(new.trim().into()));
                }
                renamed
            }
            Edit::Unbind(does) => desk.change(|l| {
                l.unbind(&does);
                Ok(())
            }),
            Edit::Clock(follow, on) => desk.change(|l| {
                (l.follow_clock, l.change_on) = (follow, on);
                Ok(())
            }),
        };
        if let Err(e) = done {
            self.refuse(format!("Set list not changed: {e}"));
        }
    }

    /// Tests: the desk the window plays from, and the Set list open.
    #[cfg(test)]
    pub(crate) fn test_set_list(&mut self, open: bool) -> Arc<SceneDesk> {
        self.scenes.open = open;
        self.scenes.desk.clone()
    }

    /// Tests: a change to the scene `name` whose mode is still starting, and stays so.
    #[cfg(test)]
    pub(crate) fn test_coming(&mut self, name: &str) {
        let scene = self.scenes.desk.list().scenes.iter().find(|s| s.name == name).cloned().expect("a scene of the set");
        let step = Step::Starting(Instant::now() + std::time::Duration::from_secs(3600));
        self.scenes.change = Some(Change { scene, step, assistant: None, answer: None });
    }

    /// Tests: a scene of what the window has now.
    #[cfg(test)]
    pub(crate) fn test_scene(&self) -> Scene {
        self.stage_switch.scene("", self.engine.live_patch(), None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;
    use ps3300_audio::{AudioHub, HubInput, Role, fixtures, wav};
    use ps3300_core::hardware::{CcTarget, HardwarePatch, ProgramSlot};
    use ps3300_core::preset::PresetLibrary;
    use ps3300_core::scene::Trigger;
    use ps3300_mcp::Ps3300McpServer;
    use ps3300_mcp::operations::RETURN;
    use ps3300_mcp::scene_tools::{ListEdit, attach};
    use ps3300_mcp::settings_tools::{Reach, SettingsHome};
    use ps3300_midi::{Engine, EngineConfig, FakeSynth};
    use std::sync::atomic::{AtomicBool, Ordering};

    const CUTOFF: u8 = ps3300_core::cc::panel::DLPF_CUTOFF;

    /// The window over a fake synth, with a mic that says "ah" until `stop`.
    struct Rig {
        h: Harness<'static, Ps3300App>,
        engine: Arc<Engine>,
        synth: FakeSynth,
        desk: Arc<SceneDesk>,
        agent: Ps3300McpServer,
        stop: Arc<AtomicBool>,
        dir: std::path::PathBuf,
    }

    impl Drop for Rig {
        fn drop(&mut self) {
            // A test that fails can leave a run going, which its runtime would wait for.
            let _ = self.engine.panic_confirmed(Duration::from_secs(2));
            self.stop.store(true, Ordering::SeqCst);
            self.engine.shutdown();
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn rig(tag: &str) -> Rig {
        let dir = ps3300_core::test_dir::fresh(&format!("window-scenes-{tag}"));
        let synth = FakeSynth::new();
        let engine = Engine::start(EngineConfig { midi_enabled: false, fake_synth: Some(synth.clone()), ..Default::default() });
        let (x, sr) = wav::read_mono(&fixtures::path("vowel_ah.wav"), None).unwrap();
        let hub = Arc::new(AudioHub::new());
        let (input, mut w) = HubInput::synthetic("Test Mic", 0, sr);
        hub.insert(Role::Mic, input);
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        std::thread::spawn(move || {
            let (start, mut pushed) = (Instant::now(), 0usize);
            while !flag.load(Ordering::SeqCst) {
                while pushed < (start.elapsed().as_secs_f64() * f64::from(sr)) as usize + 160 {
                    let i = pushed % x.len();
                    let n = 160.min(x.len() - i);
                    w.push(&x[i..i + n]);
                    pushed += n;
                }
                std::thread::sleep(Duration::from_millis(2));
            }
        });
        let desk = Arc::new(SceneDesk::load(Some(dir.join("scenes.json"))));
        attach(&engine, desk.clone());
        // Stage's controls live in the settings, so the window needs a file of them to keep one.
        let presets = dir.join("presets");
        let reach = Reach {
            hub: hub.clone(),
            open: Arc::new(|_: Option<&str>, _| Err("this test opens no device".into())),
            list: Arc::new(Vec::new),
            presets: Arc::new(move |_| presets.clone()),
        };
        let home = SettingsHome::load(dir.join(ps3300_core::settings::FILE_NAME), &ps3300_core::settings::Flags::default(), reach);
        ps3300_mcp::settings_tools::attach(&engine, home);
        let agent = Ps3300McpServer::with_hub(None, engine.clone(), PresetLibrary::new(dir.join("presets")), hub);
        let (stage, own) = (agent.clone(), agent.window_session());
        let (e, lib) = (engine.clone(), PresetLibrary::new(dir.clone()));
        let [w, h] = crate::app::DEFAULT_WINDOW;
        let h = Harness::builder()
            .with_size((w, h))
            .build_eframe(move |cc| Ps3300App::new(None, cc, e, lib, 3300, true).with_stage_server(stage).with_changes(own));
        let mut r = Rig { h, engine, synth, desk, agent, stop, dir };
        assert!(r.until(|r| r.engine.status().connection.is_connected()));
        r
    }

    impl Rig {
        /// Run frames until `done`, 5 s at most.
        fn until(&mut self, done: impl Fn(&Rig) -> bool) -> bool {
            let end = Instant::now() + Duration::from_secs(5);
            while Instant::now() < end {
                if done(self) {
                    return true;
                }
                self.h.step();
                std::thread::sleep(Duration::from_millis(4));
            }
            false
        }

        fn load(&self, cutoff: u8) -> HardwarePatch {
            let mut p = HardwarePatch::default();
            p.set(CcTarget::Panel(1), CUTOFF, cutoff);
            self.engine.write(|s| s.load_patch("test", p));
            self.engine.live_patch()
        }

        fn cutoff(&self) -> u8 {
            self.engine.live_patch().get(CcTarget::Panel(1), CUTOFF)
        }

        fn running(&self) -> bool {
            self.h.state().stage_switch.run().is_some()
        }

        fn settled(&self) -> bool {
            self.h.state().scenes.change.is_none()
        }

        fn pedal(&self, cc: u8) {
            self.desk.inbox().hear("Pedal", &[0xB0, cc, 127], Instant::now());
            self.desk.inbox().hear("Pedal", &[0xB0, cc, 0], Instant::now());
        }

        fn ask(&mut self, want: Want) -> Result<String, String> {
            let answer = self.desk.ask(want, assistant());
            self.answered(answer)
        }

        fn answered(&mut self, mut answer: tokio::sync::oneshot::Receiver<Result<String, String>>) -> Result<String, String> {
            let mut said = None;
            let end = Instant::now() + Duration::from_secs(5);
            while said.is_none() && Instant::now() < end {
                self.h.step();
                said = answer.try_recv().ok();
                std::thread::sleep(Duration::from_millis(4));
            }
            said.expect("the window answered")
        }

        /// `name` called by an MCP client over an in-process pipe, while the window runs.
        fn call(&mut self, name: &'static str, args: serde_json::Value) {
            self.call_while(name, args, |_| ()).unwrap();
        }

        /// [`Self::call`] with `between` run after each frame, and the tool's words when it refuses.
        fn call_while(&mut self, name: &'static str, args: serde_json::Value, between: impl Fn(&mut Rig)) -> Result<(), String> {
            use rmcp::ServiceExt;
            use rmcp::model::CallToolRequestParams;
            let served = self.agent.clone();
            let call = std::thread::spawn(move || {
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
                    if r.is_error == Some(true) { Err(format!("{name}: {:?}", r.content)) } else { Ok(()) }
                })
            });
            while !call.is_finished() {
                self.h.step();
                between(self);
                std::thread::sleep(Duration::from_millis(4));
            }
            let said = call.join().unwrap();
            self.h.run_steps(4);
            said
        }

        fn shows(&self, words: &str) -> bool {
            self.h.query_all_by_label_contains(words).next().is_some()
        }

        /// Whether the strip offers the sound from before an assistant began.
        fn way_back(&self) -> bool {
            self.shows(RETURN)
        }
    }

    /// Who asks, in a request put to the desk with no call of the tool.
    fn assistant() -> Option<String> {
        Some("an assistant".into())
    }

    /// What the strip says of the change in [`changed`].
    const CHANGED: &str = "Changed 3 controls on LEFT, CENTER and RIGHT.";

    /// The scene Verse is kept, and the person has another sound since.
    fn verse(tag: &str) -> Rig {
        let mut r = rig(tag);
        r.load(33);
        r.h.state_mut().save_scene("Verse").unwrap();
        r.load(90);
        r
    }

    /// The same, and an assistant has changed that sound.
    fn changed(tag: &str) -> Rig {
        let mut r = verse(tag);
        r.call("apply_semantic_patch", serde_json::json!({"patch_name": "Dark", "patch": {"all_panels": {"cutoff": 0.2}}}));
        assert!(r.way_back() && r.shows(CHANGED));
        r
    }

    /// The scene a person changes to is their sound: the way back to the one from before the
    /// assistant began is not offered over it, nor is the assistant's change shown as made on it.
    /// An Undo of the scene brings the way back again.
    #[test]
    fn a_scene_the_person_changes_to_is_their_sound() {
        let mut r = changed("theirs");
        let verse = r.h.state().scene_called("Verse");
        r.h.state_mut().person_change(verse);
        assert!(r.until(|r| r.settled() && r.cutoff() == 33));
        r.h.run_steps(4);
        assert!(!r.way_back());
        assert!(!r.shows(CHANGED));
        click(&mut r, "Undo");
        assert!(r.way_back(), "the assistant's sound is here again");
    }

    /// So is a program they pick in the window, once the synth has sent it. One Undo of it brings
    /// the assistant's sound back, and with it the way back to theirs.
    #[test]
    fn a_program_the_person_picks_is_their_sound() {
        let mut r = changed("program");
        // The synth loads the program into its edit buffer, which the fake does not model itself.
        r.synth.set_edit_buffer(ps3300_midi::fake_synth::filled_image(3, "Picked"));
        r.h.state_mut().select_program(ProgramSlot::new(0, 3));
        assert!(r.until(|r| r.engine.program_change_pending().is_none()));
        assert_eq!(r.engine.live_patch().metadata.name, "Picked");
        r.h.run_steps(4);
        assert!(!r.way_back());
        assert!(!r.shows(CHANGED));
        click(&mut r, "Undo");
        assert!(r.way_back(), "the assistant's sound is here again");
        click(&mut r, RETURN);
        assert_eq!(r.cutoff(), 90);
    }

    /// An assistant's change of scene is a change of its own: the way back stays.
    #[test]
    fn a_scene_an_assistant_changes_to_leaves_the_way_back() {
        let mut r = changed("assistants");
        r.call("scenes", serde_json::json!({"action": "recall", "name": "Verse"}));
        assert_eq!(r.cutoff(), 33);
        assert!(r.way_back());
    }

    /// It stays too where the assistant hears an error after the sound went in, as when the person
    /// moves a control while the scene's mode starts, and it leads to the sound from before the
    /// assistant's first change.
    #[test]
    fn a_scene_whose_mode_does_not_start_leaves_the_way_back() {
        for changed_before in [false, true] {
            let mut r = if changed_before { changed("given-up-after") } else { verse("given-up") };
            r.desk.change(|l| l.save(Scene { mode: StageMode::Talkbox.name().into(), ..l.scenes[0].clone() })).unwrap();
            let said = r.call_while("scenes", serde_json::json!({"action": "recall", "name": "Verse"}), |r| {
                if r.h.state().scenes.change.as_ref().is_some_and(|c| matches!(c.step, Step::Starting(_))) {
                    r.h.state_mut().end_agents_change("a knob");
                }
            });
            assert!(said.unwrap_err().contains("its sound was loaded, and its mode was not started"));
            assert_eq!(r.cutoff(), 33);
            assert!(r.way_back(), "changed before {changed_before}");
            click(&mut r, RETURN);
            assert_eq!(r.cutoff(), 90, "changed before {changed_before}");
        }
    }

    /// And where nobody waits for the window's answer any more.
    #[test]
    fn a_scene_loaded_after_the_assistant_gave_up_leaves_the_way_back() {
        let mut r = verse("late");
        let answer = r.desk.ask(Want::Recall("Verse".into()), assistant());
        r.h.step();
        drop(answer);
        assert!(r.until(|r| r.settled() && r.cutoff() == 33));
        r.h.run_steps(4);
        assert!(r.way_back());
    }

    /// The person's scene ends the performance they opened, or the movement that came with a change,
    /// and loads. One an assistant asked for leaves that going and is not loaded.
    #[test]
    fn a_scene_ends_what_the_person_opened_and_an_assistants_does_not() {
        // Dropped after the rig, whose end is the end of the run on it.
        let rt = tokio::runtime::Runtime::new().unwrap();
        let mut r = verse("opened");
        let breathe = ps3300_core::policy::Policy::from_json(&serde_json::json!({"name": "Breathe", "gesture": {"expression": "Breathe"}})).unwrap();
        let run = {
            let _in = rt.enter();
            r.agent.window_session().start_window_policy(breathe, None).unwrap()
        };
        r.h.state_mut().performances.follow(run);
        assert!(r.until(|r| r.engine.policy_status().is_some()));
        let verse = r.h.state().scene_called("Verse").unwrap();
        let (tx, rx) = tokio::sync::oneshot::channel();
        r.h.state_mut().change_to(verse.clone(), assistant(), Some(tx));
        let said = r.answered(rx).unwrap_err();
        assert!(said.contains("not loaded: the mode before it did not stop"), "{said}");
        // The run has CUTOFF somewhere else than the person left it, and not where the scene has it.
        assert!(r.engine.policy_status().is_some() && r.cutoff() != 33);
        r.h.state_mut().person_change(Ok(verse));
        assert!(r.until(|r| r.settled() && r.cutoff() == 33), "{:?}", r.h.state().test_notice());
        assert!(r.engine.policy_status().is_none());
    }

    fn click(r: &mut Rig, label: &str) {
        r.h.get_by_label(label).click();
        r.h.run_steps(4);
    }

    #[test]
    fn replace_a_scene_only_after_reviewing_the_named_sound() {
        let mut r = rig("replace");
        r.h.state_mut().stage = true;
        for size in [crate::app::DEFAULT_WINDOW, crate::app::MIN_WINDOW] {
            for theme in [egui::Theme::Light, egui::Theme::Dark] {
                r.h.set_size(size.into());
                r.h.ctx.set_theme(theme);
                r.h.run_steps(4);
                click(&mut r, "SET UP");
                if size == crate::app::MIN_WINDOW {
                    click(&mut r, "SET UP SCENES");
                }
                let original = r.load(30);
                r.h.state_mut().save_scene("Verse").unwrap();
                let new = r.load(80);
                r.h.state_mut().scenes.name = " verse ".into();
                r.h.run_steps(3);
                click(&mut r, "SAVE SCENE");
                assert_eq!(r.desk.list().scenes[0].patch.diff(&original).count(), 0, "Save must wait for confirmation");
                assert!(r.h.query_by_label("Replace “Verse”?").is_some());
                click(&mut r, "Cancel");
                assert_eq!(r.h.state().scenes.name, " verse ");
                assert_eq!(r.desk.list().scenes[0].patch, original);
                r.h.get_by_role(egui::Role::TextInput).click();
                r.h.run_steps(3);
                r.h.key_press(egui::Key::Enter);
                r.h.run_steps(4);
                assert_eq!(r.desk.list().scenes[0].patch, original);
                click(&mut r, "Replace Scene");
                assert_eq!(r.desk.list().scenes[0].patch, new);
                assert!(r.h.state().scenes.name.is_empty());
                click(&mut r, "SET UP");
            }
        }
    }

    #[test]
    fn closing_set_list_abandons_forget_and_a_new_choice_checks_the_binding() {
        let mut r = rig("forget");
        r.h.state_mut().stage = true;
        r.h.state_mut().save_scene("Verse").unwrap();
        let action = Action::Scene("Verse".into());
        let pedal = Trigger::Cc { channel: 1, cc: 80 };
        r.desk.change(|list| list.bind(pedal, action.clone())).unwrap();
        r.h.state_mut().scenes.open = true;
        for size in [crate::app::DEFAULT_WINDOW, crate::app::MIN_WINDOW] {
            for theme in [egui::Theme::Light, egui::Theme::Dark] {
                r.h.set_size(size.into());
                r.h.ctx.set_theme(theme);
                r.h.run_steps(4);
                click(&mut r, "Forget Verse");
                assert!(r.h.query_by_label("Forget “Verse”?").is_some());
                assert!(r.h.query_by_label_contains("CC 80, channel 1").is_some());
                click(&mut r, "Close window");
                assert!(!r.h.state().scenes.open);
                r.h.state_mut().scenes.open = true;
                r.h.run_steps(4);
                assert!(r.h.query_by_label("Forget Verse").is_some(), "closing the list must cancel Forget");
            }
        }
        click(&mut r, "Forget Verse");
        let new = Trigger::Cc { channel: 1, cc: 81 };
        r.desk.change(|list| list.bind(new, action.clone())).unwrap();
        click(&mut r, "Forget Scene");
        assert_eq!(r.desk.list().bound(&action), Some(new));
        click(&mut r, "Forget Verse");
        click(&mut r, "Cancel");
        assert_eq!(r.desk.list().bound(&action), Some(new));
        click(&mut r, "Forget Verse");
        click(&mut r, "Forget Scene");
        assert!(r.desk.list().scenes.is_empty());
        assert_eq!(r.desk.list().bound(&action), None);
    }

    #[test]
    fn a_new_scene_cannot_overwrite_a_name_taken_during_save() {
        let mut r = rig("new-name");
        let previous = r.desk.list();
        let pending = r.h.state().scene_to_save("Verse").unwrap();
        let later = r.load(50);
        r.h.state_mut().save_scene("VERSE").unwrap();
        assert!(r.h.state_mut().store_scene(pending, Some(&previous)).is_err());
        assert_eq!(r.desk.list().scenes[0].patch, later);
    }

    #[test]
    fn replacement_cannot_save_a_different_sound_after_review() {
        let mut r = rig("new-sound");
        r.h.state_mut().stage = true;
        let original = r.load(30);
        r.h.state_mut().save_scene("Verse").unwrap();
        r.load(80);
        r.h.state_mut().scenes.name = "Verse".into();
        r.h.state_mut().press_save_scene();
        r.h.run_steps(4);
        r.load(50);
        click(&mut r, "Replace Scene");
        assert_eq!(r.desk.list().scenes[0].patch.diff(&original).count(), 0);
        assert!(r.h.state().refusal.as_deref().is_some_and(|s| s.contains("press Save again")));
    }

    #[test]
    fn a_later_save_under_the_same_name_survives_an_old_confirmation() {
        let mut r = rig("late-save");
        r.h.state_mut().stage = true;
        r.h.state_mut().scenes.name = "Verse".into();
        r.h.state_mut().press_save_scene();
        assert!(r.h.state().scenes.name.is_empty());
        r.load(80);
        r.h.state_mut().scenes.name = "Verse".into();
        r.h.state_mut().press_save_scene();
        r.h.run_steps(4);
        let later = r.load(50);
        r.h.state_mut().save_scene("Verse").unwrap();
        r.load(80);
        assert!(r.h.query_by_label("Replace Scene").is_some());
        click(&mut r, "Replace Scene");
        assert_eq!(r.desk.list().scenes[0].patch, later);
        assert_eq!(r.h.state().scenes.name, "Verse");
    }

    /// Saved while Talkbox moves the knobs, a scene keeps the sound under it; changed back to by a
    /// pedal, the sound, the controls and the mode all come back, and a newer press wins. An agent
    /// cannot change scene over a mode the person started, and can over one its own change started.
    #[test]
    fn a_pedal_and_an_agent_change_everything_at_once() {
        let mut r = rig("change");
        let verse = r.load(33);
        r.h.state_mut().stage_switch.set_sensitivity(9.0);
        r.h.state_mut().stage_switch.set_panels(2);
        r.h.state_mut().choose_stage_mode(StageMode::Talkbox);
        assert!(r.until(|r| r.running() && r.engine.live_patch().diff(&verse).count() > 3), "Talkbox moves the knobs");
        assert!(r.h.state_mut().save_scene("Verse").unwrap().contains("with Talkbox"));
        let kept = r.desk.list().scenes[0].clone();
        assert_eq!(kept.patch.diff(&verse).count(), 0, "the sound without the knobs Talkbox holds");
        assert_eq!((kept.sensitivity_db, kept.talkbox_panels), (9.0, 2));

        r.h.state_mut().choose_stage_mode(StageMode::Off);
        assert!(r.until(|r| !r.running()));
        let outro = r.load(90);
        r.h.state_mut().stage_switch.set_sensitivity(3.0);
        r.h.state_mut().stage_switch.set_panels(1);
        r.h.state_mut().save_scene("Outro").unwrap();
        r.desk.change(|l| l.bind(Trigger::Cc { channel: 1, cc: 80 }, Action::Previous)).unwrap();
        r.desk.change(|l| l.bind(Trigger::Cc { channel: 1, cc: 81 }, Action::Next)).unwrap();

        r.pedal(80);
        assert!(r.until(|r| r.running() && r.settled()), "{:?}", r.h.state().test_refusals());
        let sw = &r.h.state().stage_switch;
        assert_eq!((sw.mode(), sw.sensitivity_db(), sw.panels_set()), (StageMode::Talkbox, 9.0, 2));
        assert_eq!(r.engine.patch_under_run().diff(&verse).count(), 0);
        assert_eq!(r.desk.current().as_deref(), Some("Verse"));
        assert!(r.ask(Want::Next).unwrap_err().contains("the person is running Talkbox"));

        r.pedal(81);
        assert!(r.until(|r| r.desk.current().as_deref() == Some("Outro") && r.settled()));
        assert_eq!(r.engine.live_patch().diff(&outro).count(), 0, "Outro has no mode, and none of Talkbox's knobs");
        assert!(!r.running());

        assert!(r.ask(Want::Recall("verse".into())).unwrap().contains("Verse, Talkbox"));
        assert!(r.running() && r.desk.agents_run());
        assert!(r.ask(Want::Next).unwrap().contains("Scene 2 of 2: Outro, no mode"));
        assert_eq!(r.ask(Want::Next).unwrap_err(), "this is the last scene of the set");
        r.h.step();
        assert!(!r.desk.agents_run());
        // Two presses before the first is done: the second is where it ends.
        r.pedal(80);
        r.h.step();
        r.pedal(81);
        assert!(r.until(Rig::settled));
        assert_eq!(r.desk.current().as_deref(), Some("Outro"));
        // Undo takes back a change of scene whole.
        r.engine.write(ps3300_core::state::SynthEngineState::undo);
        assert_eq!(r.engine.live_patch().diff(&verse).count(), 0);
    }

    /// A scene recalled with no synth connected is loaded and answered at once, and its mode starts
    /// when the synth connects; another scene ends the wait. Seen failing with the wait left out of
    /// `step_change`: the change hung and gave no answer in 5 s.
    #[test]
    fn a_scene_recalled_with_no_synth_starts_its_mode_when_one_connects() {
        let mut r = rig("unplugged");
        r.load(33);
        r.h.state_mut().save_scene("Verse").unwrap();
        r.desk.change(|l| l.save(Scene { name: "Sung".into(), mode: StageMode::Talkbox.name().into(), ..l.scenes[0].clone() })).unwrap();
        let synth = FakeSynth::demo(ps3300_midi::fake_synth::filled_image(3, "Scene"));
        r.engine.set_demo(Some(synth.clone())).unwrap();
        r.engine.set_demo(None).unwrap();
        let said = r.ask(Want::Recall("Sung".into())).unwrap();
        assert!(said.contains("Sung, Talkbox. No synth is connected: its mode starts when one is"), "{said}");
        assert_eq!((r.running(), r.h.state().stage_switch.mode()), (false, StageMode::Talkbox));
        r.engine.set_demo(Some(synth.clone())).unwrap();
        assert!(r.until(Rig::running), "{:?}", r.h.state().test_refusals());
        r.engine.set_demo(None).unwrap();
        assert!(r.until(|r| !r.running()));
        assert!(r.ask(Want::Recall("Verse".into())).unwrap().contains("Verse, no mode"));
        assert_eq!((r.h.state().stage_switch.mode(), r.h.state().stage_switch.waits_for()), (StageMode::Off, None));
    }

    /// An agent's save, edit and pedal binding, asked before the person chose a mode and taken
    /// after, are refused and leave the list as it was, though the engine shows no run yet. The
    /// person's own session is not held back. With the mode off, and beside a mode the agent's own
    /// recall started, the agent may edit again; under the person's change of scene it may not.
    /// Seen failing with the look left out of `poll_scenes`: the save went through; with only the
    /// Stage switch looked at: the edit under the person's change of scene did.
    #[test]
    fn a_mode_chosen_after_an_agent_asked_still_keeps_the_set_list() {
        let mut r = rig("list");
        r.load(33);
        r.h.state_mut().save_scene("Verse").unwrap();
        r.desk.change(|l| l.save(Scene { name: "Sung".into(), mode: StageMode::Talkbox.name().into(), ..l.scenes[0].clone() })).unwrap();
        let bind = |cc: u8, does: Action| Want::Edit(ListEdit::Bind { on: Trigger::Cc { channel: 1, cc }, does });
        let before = r.desk.list();

        let wants = [Want::Save("Mine".into()), Want::Edit(ListEdit::Forget("Verse".into())), bind(80, Action::Panic)];
        let asked = wants.map(|w| r.desk.ask(w, assistant()));
        // Stop between choosing the mode and polling the switch. The full
        // button handler polls immediately and may already have published
        // the worker's status before the test can check the pending choice.
        let app = r.h.state_mut();
        app.stage_switch.choose(StageMode::Talkbox, Instant::now());
        app.scenes.by_hand();
        app.poll_scenes(&egui::Context::default());
        assert!(r.engine.policy_status().is_none(), "the engine shows no run yet");
        for (mut answer, what) in asked.into_iter().zip(["the scene was not saved", "the set list was not changed", "the set list was not changed"]) {
            let said = answer.try_recv().expect("answered before the worker started").unwrap_err();
            assert!(said.contains("the person is running Talkbox") && said.contains(what) && said.contains("again once that has ended"), "{said}");
        }
        assert_eq!(*r.desk.list(), *before);
        let own = r.desk.ask(bind(81, Action::Next), None);
        r.answered(own).unwrap();

        r.h.state_mut().choose_stage_mode(StageMode::Off);
        r.ask(bind(80, Action::Panic)).unwrap();
        assert!(r.until(|r| !r.running()));
        r.ask(Want::Recall("Sung".into())).unwrap();
        assert!(r.running() && r.desk.agents_run());
        r.ask(bind(82, Action::Previous)).unwrap();
        assert_eq!(r.desk.list().bindings.len(), 3);

        r.h.state_mut().person_change(Ok(before.scenes[1].clone()));
        assert_eq!(r.h.state().stage_switch.mode(), StageMode::Off, "the mode before it is stopping");
        let said = r.ask(Want::Edit(ListEdit::Forget("Verse".into()))).unwrap_err();
        assert!(said.contains("the person is changing to the scene Sung"), "{said}");
        assert_eq!(r.desk.list().scenes.len(), 2);
    }

    /// A scene keeps Sloppy as it stood at the save, and a change to it puts it back, in the
    /// control and in the settings file; a scene from before scenes kept it leaves Sloppy as it
    /// stands. Seen failing with `set_controls` not setting it (still off after the change to
    /// Loose) and with `scene` keeping none (Loose saved with no Sloppy).
    #[test]
    fn a_scene_brings_sloppy_back_and_an_old_one_leaves_it() {
        use ps3300_core::strike::Sloppy;
        let mut r = rig("sloppy");
        let home = ps3300_mcp::settings_tools::home_of(&r.engine).expect("the rig's settings");
        let (loose, tight) = (Sloppy { on: true, amount_pct: 70, seed: 0 }, Sloppy { on: false, amount_pct: 20, seed: 0 });
        r.load(33);
        r.h.state_mut().stage_switch.set_sloppy(loose);
        r.h.state_mut().save_scene("Loose").unwrap();
        r.h.state_mut().stage_switch.set_sloppy(tight);
        r.h.state_mut().save_scene("Tight").unwrap();
        let list = r.desk.list();
        assert_eq!((list.scenes[0].sloppy, list.scenes[1].sloppy), (Some(loose), Some(tight)));
        // A scene as a file from before holds it: no Sloppy.
        r.desk.change(|l| l.save(Scene { name: "Old".into(), sloppy: None, ..list.scenes[1].clone() })).unwrap();
        assert!(r.until(|_| home.saved().sloppy == tight), "Stage's own setter saved it: {:?}", home.saved().sloppy);

        r.h.state_mut().person_change(Ok(r.desk.list().scenes[0].clone()));
        assert!(r.until(|r| r.desk.current().as_deref() == Some("Loose") && r.settled()));
        assert_eq!(r.h.state().stage_switch.sloppy_set(), loose);
        assert!(r.until(|_| home.saved().sloppy == loose), "the change saved it as the SLOPPY box does: {:?}", home.saved().sloppy);

        r.h.state_mut().person_change(Ok(r.desk.list().scenes[2].clone()));
        assert!(r.until(|r| r.desk.current().as_deref() == Some("Old") && r.settled()));
        for _ in 0..20 {
            r.h.step();
        }
        assert_eq!((r.h.state().stage_switch.sloppy_set(), home.saved().sloppy), (loose, loose), "an old scene leaves it");

        assert!(r.ask(Want::Recall("tight".into())).is_ok());
        assert_eq!(r.h.state().stage_switch.sloppy_set(), tight);
    }

    /// A scene keeps Chirp's character as it stood at the save, and a change to it puts it back,
    /// in the picker and in the settings file; a scene from before scenes kept it leaves the
    /// character as it stands. Seen failing with `set_controls` not setting it (still "chirp"
    /// after the change to Chirps) and with `scene` keeping none (Chirps saved with no character).
    #[test]
    fn a_scene_brings_the_character_back_and_an_old_one_leaves_it() {
        let mut r = rig("character");
        let home = ps3300_mcp::settings_tools::home_of(&r.engine).expect("the rig's settings");
        r.load(33);
        r.h.state_mut().stage_switch.set_character("chirper");
        r.h.state_mut().save_scene("Chirps").unwrap();
        r.h.state_mut().stage_switch.set_character("chirp");
        r.h.state_mut().save_scene("Plain").unwrap();
        let list = r.desk.list();
        assert_eq!((list.scenes[0].character.as_deref(), list.scenes[1].character.as_deref()), (Some("chirper"), Some("chirp")));
        // A scene as a file from before holds it: no character.
        r.desk.change(|l| l.save(Scene { name: "Old".into(), character: None, ..list.scenes[1].clone() })).unwrap();
        assert!(r.until(|_| home.saved().stage_character == "chirp"), "Stage's own setter saved it: {:?}", home.saved().stage_character);

        r.h.state_mut().person_change(Ok(r.desk.list().scenes[0].clone()));
        assert!(r.until(|r| r.desk.current().as_deref() == Some("Chirps") && r.settled()));
        assert_eq!(r.h.state().stage_switch.character_set(), "chirper");
        assert!(r.until(|_| home.saved().stage_character == "chirper"), "the change saved it as the picker does: {:?}", home.saved().stage_character);

        r.h.state_mut().person_change(Ok(r.desk.list().scenes[2].clone()));
        assert!(r.until(|r| r.desk.current().as_deref() == Some("Old") && r.settled()));
        for _ in 0..20 {
            r.h.step();
        }
        assert_eq!((r.h.state().stage_switch.character_set().as_str(), home.saved().stage_character.as_str()), ("chirper", "chirper"), "an old scene leaves it");

        assert!(r.ask(Want::Recall("plain".into())).is_ok());
        assert_eq!(r.h.state().stage_switch.character_set(), "chirp");
    }

    /// With a clock running and changes set to the bar, the scene waits for the downbeat; PANIC
    /// gives the change up, and a clock that stops waits for nothing.
    #[test]
    fn a_change_lands_on_the_clocks_bar() {
        let mut r = rig("bar");
        r.load(33);
        r.h.state_mut().save_scene("Verse").unwrap();
        r.load(90);
        r.h.state_mut().save_scene("Outro").unwrap();
        r.desk.change(|l| l.bind(Trigger::Note { channel: 10, note: 36 }, Action::Scene("Verse".into()))).unwrap();
        r.desk.change(|l| {
            l.change_on = ChangeOn::Bar;
            Ok(())
        })
        .unwrap();
        // 240 beats a minute, from the start of its song. The ticks and the window's time come
        // from one timeline set here, so a busy machine moves neither.
        let t0 = Instant::now();
        let mut sent = 0u32;
        r.desk.inbox().hear("Drums", &[0xFA], t0);
        // Send every tick up to `beat`, then run one frame there.
        let mut frame_at = |r: &mut Rig, beat: f64| {
            while f64::from(sent) / 24.0 <= beat {
                r.desk.inbox().hear("Drums", &[0xF8], t0 + Duration::from_secs_f64(f64::from(sent) / 96.0));
                sent += 1;
            }
            let now = t0 + Duration::from_secs_f64(beat / 4.0);
            r.h.state_mut().scenes.at = Some(now);
            r.h.step();
            now
        };
        let waiting = |r: &Rig| r.h.state().scenes.change.as_ref().is_some_and(|c| matches!(c.step, Step::Beat { .. }));
        let now = frame_at(&mut r, 5.2);
        let read = r.desk.beat(now).expect("the clock is followed").at;
        assert!((read - 5.2).abs() < 0.01, "the clock reads beat {read:.3}, not 5.2");
        r.desk.inbox().hear("Pads", &[0x99, 36, 100], now);
        frame_at(&mut r, 5.2);
        assert!(waiting(&r), "asked mid-bar, the change waits");
        for beat in (53..=79).map(|tenth| f64::from(tenth) / 10.0).chain([7.95]) {
            frame_at(&mut r, beat);
            assert!(waiting(&r), "gone at beat {beat}, before the bar");
            assert_eq!(r.desk.current().as_deref(), Some("Outro"), "changed at beat {beat}, not 8");
        }
        frame_at(&mut r, 8.05);
        assert!(!waiting(&r), "still waiting at beat 8.05, after the bar line");
        assert!(r.until(|r| r.desk.current().as_deref() == Some("Verse")));

        r.h.state_mut().person_change(Ok(r.desk.list().scenes[1].clone()));
        assert!(!r.settled());
        r.h.state_mut().panic();
        assert!(r.settled() && r.desk.current().as_deref() == Some("Verse"), "PANIC gives it up");

        r.h.state_mut().person_change(Ok(r.desk.list().scenes[1].clone()));
        let now = frame_at(&mut r, 8.1);
        assert!(waiting(&r) && r.desk.current().as_deref() == Some("Verse"), "with the clock running it waits again");
        // No tick for 0.6 s: the clock has stopped.
        r.h.state_mut().scenes.at = Some(now + Duration::from_millis(600));
        assert!(r.until(|r| r.desk.current().as_deref() == Some("Outro")), "a clock that stopped holds nothing up");
    }

    /// An agent's change waits for the bar. The person turns a knob meanwhile: the change is given
    /// up there, the knob stays where they put it past the bar, the agent hears why, and so does
    /// the person. Their own change waiting for the bar outlives a knob.
    #[test]
    fn a_touch_before_the_bar_gives_an_agents_change_up() {
        for by_agent in [true, false] {
            let mut r = rig(if by_agent { "touch-agent" } else { "touch-own" });
            r.load(33);
            r.h.state_mut().save_scene("Verse").unwrap();
            r.load(90);
            r.desk.change(|l| {
                l.change_on = ChangeOn::Bar;
                Ok(())
            })
            .unwrap();
            let t0 = Instant::now();
            let mut sent = 0u32;
            r.desk.inbox().hear("Drums", &[0xFA], t0);
            let mut frame_at = |r: &mut Rig, beat: f64| {
                while f64::from(sent) / 24.0 <= beat {
                    r.desk.inbox().hear("Drums", &[0xF8], t0 + Duration::from_secs_f64(f64::from(sent) / 96.0));
                    sent += 1;
                }
                r.h.state_mut().scenes.at = Some(t0 + Duration::from_secs_f64(beat / 4.0));
                r.h.step();
            };
            frame_at(&mut r, 5.2);
            let mut answer = by_agent.then(|| r.desk.ask(Want::Recall("Verse".into()), assistant()));
            if !by_agent {
                let verse = r.h.state().scene_called("Verse");
                r.h.state_mut().person_change(verse);
            }
            frame_at(&mut r, 5.3);
            assert!(r.h.state().scenes.change.as_ref().is_some_and(|c| matches!(c.step, Step::Beat { .. })), "it waits");
            let knob = crate::app::Edit { target: CcTarget::Panel(1), cc: CUTOFF, value: 111, discrete: false, label: "CENTER CUTOFF".into() };
            r.h.state_mut().apply_edits(vec![knob]);
            for beat in [5.4, 7.0, 8.05, 8.1, 8.2] {
                frame_at(&mut r, beat);
            }
            if let Some(answer) = &mut answer {
                let said = answer.try_recv().expect("answered").unwrap_err();
                assert!(said.contains("CENTER CUTOFF") && said.contains("nothing was changed") && said.contains("acquire_control"), "{said}");
                assert!(r.h.state().notice_log.iter().any(|n| format!("{n:?}").contains("scene Verse was given up because you touched CENTER CUTOFF")));
                assert!(r.settled());
                assert_eq!(r.engine.live_patch().get(CcTarget::Panel(1), CUTOFF), 111, "past the bar the knob stands");
            } else {
                assert!(r.until(|r| r.engine.live_patch().get(CcTarget::Panel(1), CUTOFF) == 33), "their own scene loads");
            }
        }
    }

    /// Just before an agent's scene loads, the window looks once more for a control under the
    /// person's hand, and leaves the whole sound as it is when there is one. The person's own scene
    /// loads. Asked for with a control held, an agent's scene is refused before anything stops.
    #[test]
    fn an_agents_scene_does_not_load_over_a_held_knob() {
        let mut r = rig("held");
        r.load(33);
        r.h.state_mut().save_scene("Verse").unwrap();
        r.load(90);
        r.engine.write(|s| s.hands.touched(CcTarget::Panel(1), CUTOFF, Instant::now()));
        let cutoff = |r: &Rig| r.engine.live_patch().get(CcTarget::Panel(1), CUTOFF);
        let asked = r.ask(Want::Recall("Verse".into())).unwrap_err();
        assert!(asked.contains("panel_2.cutoff") && asked.contains("Nothing was changed"), "{asked}");
        let verse = r.h.state().scene_called("Verse").unwrap();
        let (tx, rx) = tokio::sync::oneshot::channel();
        r.h.state_mut().change_to(verse.clone(), assistant(), Some(tx));
        let said = r.answered(rx).unwrap_err();
        assert!(said.contains("not loaded") && said.contains("panel_2.cutoff"), "{said}");
        assert_eq!(cutoff(&r), 90);
        r.h.state_mut().person_change(Ok(verse));
        assert!(r.until(|r| cutoff(r) == 33));
    }

    /// A knob moves a Vocoder dial over its whole range, rests at 0 in the middle of a two-way one,
    /// and a control is learned by using it.
    #[test]
    fn a_learned_knob_turns_a_dial() {
        let mut r = rig("knob");
        r.h.state_mut().scenes.controls.learn(Some(Action::Dial("size".into())));
        let turn = |r: &mut Rig, v: u8| {
            r.desk.inbox().hear("Knobs", &[0xB4, 21, v], Instant::now());
            r.h.step();
            r.h.state().stage_switch.voice_set().size
        };
        turn(&mut r, 5);
        assert_eq!(r.desk.list().bound(&Action::Dial("size".into())), Some(Trigger::Cc { channel: 5, cc: 21 }));
        assert_eq!([0, 64, 127, 32].map(|v| turn(&mut r, v)), [-100, 0, 100, -50]);
    }

    /// Pedals record, close and layer a loop, cut where each was pressed and not at the frame that
    /// read it; a knob sets its level, PANIC stops it and keeps it, and the button on Stage acts as
    /// the mouse goes down, once. Seen failing with the frame's time taken for the press, with
    /// PANIC leaving the loop, and with the button acting on the release too.
    #[test]
    fn pedals_and_the_button_play_the_looper() {
        use egui_kittest::kittest::Queryable as _;
        use ps3300_audio::looper::{LoopHear, LoopState};
        let mut r = rig("loop");
        let hub = Arc::new(AudioHub::new());
        r.h.state_mut().hub = hub.clone();
        let (input, mut w) = HubInput::synthetic("Test Synth", 0, 16_000);
        hub.insert(Role::Synth, input);
        let flag = r.stop.clone();
        std::thread::spawn(move || {
            let (start, mut pushed) = (Instant::now(), 0u64);
            while !flag.load(Ordering::SeqCst) {
                while pushed < (start.elapsed().as_secs_f64() * 16_000.0) as u64 {
                    w.push(&[0.25; 80]);
                    pushed += 80;
                }
                std::thread::sleep(Duration::from_millis(2));
            }
        });
        // Heard nowhere: a test opens no output.
        let devices = ps3300_audio::call::CallDevices { list: Box::new(Vec::new), open: Box::new(|_, _, _, _| Err("no output here".into())), watch: false, installed: || false, default: || None };
        let hear = ps3300_audio::vocoder::Hear::plain(Arc::new(devices), true);
        std::thread::sleep(Duration::from_millis(50));
        let l = hub.start_looper(LoopHear { hear, level_db: Box::new(|| 0.0), delay_ms: Box::new(|_| 0.0) }).unwrap();
        for (cc, does) in [(70, Action::Loop), (71, Action::LoopUndo), (72, Action::Panic), (73, Action::LoopLevel)] {
            r.desk.change(|s| s.bind(Trigger::Cc { channel: 1, cc }, does)).unwrap();
        }
        // Two presses 600 ms apart, both read late in frames of their own.
        let first = Instant::now();
        r.pedal(70);
        std::thread::sleep(Duration::from_millis(250));
        r.h.step();
        assert_eq!(l.status().state, LoopState::Recording);
        std::thread::sleep((first + Duration::from_millis(600)).saturating_duration_since(Instant::now()));
        r.pedal(70);
        let apart = first.elapsed().as_secs_f32();
        std::thread::sleep(Duration::from_millis(150));
        assert!(r.until(|_| l.status().state == LoopState::Playing));
        let length = l.status().length_s;
        assert!((length - apart).abs() < 0.05, "{length} s for presses {apart} s apart");
        r.desk.inbox().hear("Knobs", &[0xB0, 73, 0], Instant::now());
        r.h.step();
        assert_eq!(r.h.state().stage_switch.loop_level_set(), LOOP_LEVEL_DB.0);
        r.h.state_mut().stage = true;
        r.h.run_steps(4);
        let at = r.h.get_by_label("ADD LAYER").rect().center();
        r.h.drag_at(at);
        r.h.run_steps(2);
        assert_eq!(l.status().state, LoopState::Overdubbing, "as it goes down");
        r.h.drop_at(at);
        r.h.run_steps(2);
        assert_eq!(l.status().state, LoopState::Overdubbing, "and not again as it comes up");
        r.pedal(71);
        assert!(r.until(|_| l.status().state == LoopState::Playing));
        assert_eq!(l.status().layers, 1);
        // Were it an agent's, the first knob the person moves would say so, once.
        let said = |r: &mut Rig| {
            r.h.state_mut().touch("CENTER CUTOFF");
            r.h.state_mut().took_control.take()
        };
        assert_eq!(said(&mut r), None, "the person's own loop");
        *l.started_by.lock().unwrap() = Some(ps3300_audio::looper::StartedBy { id: 7, name: "jam 7".into(), told: false });
        assert!(said(&mut r).unwrap().contains("The loop jam 7 started goes on; Stop loop in Stage Mode ends it"));
        assert_eq!(said(&mut r), None);
        r.pedal(72);
        assert!(r.until(|_| l.status().state == LoopState::Stopped));
        assert_eq!(l.status().layers, 1);
    }

    /// Sing's meter plays at the outside clock's tempo, and as set with none.
    #[test]
    fn the_clock_sets_the_meters_tempo() {
        let mut r = rig("meter");
        let sw = &mut r.h.state_mut().stage_switch;
        sw.set_meter(ps3300_core::settings::SingMeter { beats: 6, bpm: 90 });
        let scene_bpm = |sw: &super::super::stage_switch::StageSwitch| sw.meter_played().bpm;
        assert_eq!(scene_bpm(sw), 90);
        sw.follow_clock(Some(120.3));
        assert_eq!(scene_bpm(sw), 240, "six eighths, two to the clock's beat");
        sw.follow_clock(Some(120.6));
        assert_eq!(scene_bpm(sw), 240, "an unsteady clock is one tempo");
        sw.follow_clock(Some(126.0));
        assert_eq!((scene_bpm(sw), sw.meter_set().bpm), (252, 90));
        sw.follow_clock(None);
        assert_eq!(scene_bpm(sw), 90);
    }

    #[test]
    fn a_change_waits_for_the_next_beat_or_bar() {
        assert_eq!(due(ChangeOn::Now, 5.2, 4.0), None);
        assert_eq!(due(ChangeOn::Beat, 5.2, 4.0), Some(6.0));
        assert_eq!(due(ChangeOn::Bar, 5.2, 4.0), Some(8.0));
        assert_eq!(due(ChangeOn::Bar, 8.0, 4.0), Some(12.0), "on a downbeat it is the one after");
        assert_eq!(due(ChangeOn::Bar, 5.2, 3.0), Some(6.0));
    }
}
