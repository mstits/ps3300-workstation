//! Scenes (`ps3300_core::scene`) while the program runs: the set list's one copy and its file, what
//! comes in from pedals and an outside clock, and the scenes tool, on its own router
//! (`scene_router`).
//!
//! The window plays the scenes: it alone has the Stage switch. Everything an agent asks for but
//! the list itself is put in a queue the window reads ([`SceneDesk::ask`]) and answers. The set
//! list is the person's, so a save, an edit or a pedal binding is refused while a Stage mode they
//! started runs: here first, then by the window when it takes the request, since the engine knows
//! of a mode only once its microphone is open. One [`SceneDesk`] is attached to the window's
//! engine ([`attach`]), and a server with none refuses the tool.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};

use ps3300_core::motion::ClockBeat;
use ps3300_core::scene::{self, Action, Binding, ChangeOn, SetList, Trigger};
use ps3300_midi::Engine;
use ps3300_midi::controllers::{Controllers, Inbox};
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::CallToolResult;
use rmcp::schemars::{self, JsonSchema};
use rmcp::{ErrorData, tool, tool_router};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::oneshot;

use crate::server::{Ps3300McpServer, Use, fail, ok};

/// The longest the window may take to answer: a bar at 40 bpm, then a mode's stop, its microphone
/// and its start.
const ANSWER_WAIT: Duration = Duration::from_secs(20);

/// What an agent asks of the window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Want {
    /// Keep the sound and the Stage controls as they stand, under this name.
    Save(String),
    Recall(String),
    Next,
    Previous,
    /// Change the set list and leave the sound as it is.
    Edit(ListEdit),
}

/// A change to the set list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ListEdit {
    Rename { from: String, to: String },
    /// `place` is 1 for first.
    Move { name: String, place: usize },
    Forget(String),
    Bind { on: Trigger, does: Action },
    Unbind(Action),
    Clock { follow_clock: Option<bool>, change_on: Option<ChangeOn> },
}

/// A request waiting for the window, and where its answer goes.
pub struct Ask {
    pub want: Want,
    /// The assistant that asks, by its name; `None` for the person's own session, which their
    /// Stage mode does not hold back.
    pub assistant: Option<String>,
    pub answer: oneshot::Sender<Result<String, String>>,
}

#[derive(Default)]
struct Now {
    asks: VecDeque<Ask>,
    /// The scene last changed to.
    current: Option<String>,
    /// Whether the Stage mode running was started by an agent's change of scene.
    agents: bool,
}

/// The set list and what is played from it.
pub struct SceneDesk {
    path: Option<PathBuf>,
    /// Why the file could not be read. It is left as it is, so nothing in it is lost.
    broken: Option<String>,
    list: Mutex<Arc<SetList>>,
    now: Mutex<Now>,
    inbox: Arc<Inbox>,
    _controllers: Option<Controllers>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl SceneDesk {
    /// The set list kept at `path`, or one kept nowhere.
    pub fn load(path: Option<PathBuf>) -> Self {
        let (list, broken) = match path.as_deref().map(scene::load) {
            None => (SetList::default(), None),
            Some(Ok(list)) => (list, None),
            Some(Err(e)) => {
                tracing::warn!("scenes not loaded: {e}");
                (SetList::default(), Some(e))
            }
        };
        Self { path, broken, list: Mutex::new(Arc::new(list)), now: Mutex::default(), inbox: Arc::default(), _controllers: None }
    }

    /// This desk with every MIDI input but the synth's own listened to.
    pub fn listening(mut self, engine: &Arc<Engine>) -> Self {
        let engine = Arc::downgrade(engine);
        let wanted = move || engine.upgrade().and_then(|e| e.status().port_override);
        self._controllers = Controllers::start(self.inbox.clone(), wanted);
        self
    }

    pub fn list(&self) -> Arc<SetList> {
        lock(&self.list).clone()
    }

    pub fn broken(&self) -> Option<&str> {
        self.broken.as_deref()
    }

    /// Edit the list and save it; a list that cannot be saved is not changed.
    pub fn change<T>(&self, edit: impl FnOnce(&mut SetList) -> Result<T, String>) -> Result<T, String> {
        self.change_then(edit, |_| ())
    }

    /// [`Self::change`], with `then` run on what the edit gave once it is saved, before anyone else
    /// can change the list.
    fn change_then<T>(&self, edit: impl FnOnce(&mut SetList) -> Result<T, String>, then: impl FnOnce(&T)) -> Result<T, String> {
        if let Some(why) = &self.broken {
            return Err(format!("the scenes file could not be read, so it is not written over. Repair or move it and start again: {why}"));
        }
        let mut held = lock(&self.list);
        let mut list = SetList::clone(&held);
        let done = edit(&mut list)?;
        if let Some(path) = &self.path {
            scene::save(path, &list).inspect_err(|e| tracing::warn!("scenes not saved: {e}"))?;
        }
        *held = Arc::new(list);
        then(&done);
        Ok(done)
    }

    pub fn inbox(&self) -> &Arc<Inbox> {
        &self.inbox
    }

    /// Where an outside clock is, while one runs and is followed.
    pub fn beat(&self, now: Instant) -> Option<ClockBeat> {
        self.list().follow_clock.then(|| self.inbox.beat(now)).flatten()
    }

    pub fn current(&self) -> Option<String> {
        lock(&self.now).current.clone()
    }

    pub fn set_current(&self, name: Option<String>) {
        lock(&self.now).current = name;
    }

    /// Whether the Stage mode running now was started by an agent's change of scene.
    pub fn agents_run(&self) -> bool {
        lock(&self.now).agents
    }

    pub fn set_agents_run(&self, agents: bool) {
        lock(&self.now).agents = agents;
    }

    /// Make `edit`, or say why the list is as it was. For the window, once it has looked whether
    /// the person's mode allows it.
    pub fn edit(&self, edit: ListEdit) -> Result<String, String> {
        let said = format!("{edit:?}");
        let done = match edit {
            ListEdit::Rename { from, to } => self.rename(&from, &to),
            ListEdit::Move { name, place } => self.change(|l| l.move_to(&name, place)),
            ListEdit::Forget(name) => self.change(|l| l.forget(&name)),
            ListEdit::Bind { on, does } => self.change(|l| l.bind(on, does)),
            ListEdit::Unbind(does) => self.change(|l| match l.bound(&does) {
                Some(_) => {
                    l.unbind(&does);
                    Ok(())
                }
                None => Err(format!("nothing is bound to {}", does.label())),
            }),
            ListEdit::Clock { follow_clock, change_on } => self.change(|l| {
                l.follow_clock = follow_clock.unwrap_or(l.follow_clock);
                l.change_on = change_on.unwrap_or(l.change_on);
                Ok(())
            }),
        };
        match done {
            Ok(()) => {
                tracing::info!("the scenes tool changed the set list: {said}");
                Ok("the set list is changed".into())
            }
            Err(e) => {
                tracing::warn!("the scenes tool did not change the set list: {said}: {e}");
                Err(format!("{e}. Nothing was changed"))
            }
        }
    }

    /// Rename a scene, and the current one's name with it when it is that scene. Both names are read
    /// in the edit itself: another edit may move the scene in the list at any time before it.
    fn rename(&self, from: &str, to: &str) -> Result<(), String> {
        let renamed = |l: &mut SetList| {
            let at = l.at(from)?;
            let old = l.scenes[at].name.clone();
            l.rename(from, to)?;
            Ok((old, l.scenes[at].name.clone()))
        };
        self.change_then(renamed, |(old, new)| {
            let mut now = lock(&self.now);
            if now.current.as_ref() == Some(old) {
                now.current = Some(new.clone());
            }
        })?;
        Ok(())
    }

    /// Put `want` to the window, for the assistant called `assistant` or for the person's own
    /// session ([`Ask::assistant`]).
    pub fn ask(&self, want: Want, assistant: Option<String>) -> oneshot::Receiver<Result<String, String>> {
        let (answer, rx) = oneshot::channel();
        lock(&self.now).asks.push_back(Ask { want, assistant, answer });
        rx
    }

    /// The requests since the last call. One whose caller has gone is dropped.
    pub fn take_asks(&self) -> Vec<Ask> {
        lock(&self.now).asks.drain(..).filter(|a| !a.answer.is_closed()).collect()
    }
}

/// The desks of the engines in this process.
static DESKS: Mutex<Vec<(Weak<Engine>, Arc<SceneDesk>)>> = Mutex::new(Vec::new());

/// Make `desk` the one `engine`'s servers and window use.
pub fn attach(engine: &Arc<Engine>, desk: Arc<SceneDesk>) {
    let mut desks = lock(&DESKS);
    desks.retain(|(e, _)| e.strong_count() > 0 && !std::ptr::eq(e.as_ptr(), Arc::as_ptr(engine)));
    desks.push((Arc::downgrade(engine), desk));
}

pub fn desk_of(engine: &Arc<Engine>) -> Option<Arc<SceneDesk>> {
    lock(&DESKS).iter().find(|(e, _)| std::ptr::eq(e.as_ptr(), Arc::as_ptr(engine))).map(|(_, d)| d.clone())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SceneAction {
    List,
    Save,
    Recall,
    Next,
    Previous,
    Rename,
    Move,
    Forget,
    Bind,
    Unbind,
    Clock,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ScenesParams {
    /// list (changes nothing), save (the live sound and the Stage controls, as name), recall (change to name), next,
    /// previous, rename (name to new_name), move (name to place), forget (name), bind (a controller's on to does),
    /// unbind (does) or clock (follow_clock, change_on).
    pub action: SceneAction,
    /// The scene, for save, recall, rename, move and forget. At most 24 characters.
    #[serde(default)]
    pub name: Option<String>,
    /// The scene's new name, for rename.
    #[serde(default)]
    pub new_name: Option<String>,
    /// Its new place in the set, 1 for first, for move.
    #[serde(default)]
    pub place: Option<usize>,
    /// What the controller sends, for bind: {"cc": {"channel": 1, "cc": 80}}, {"note": {"channel": 10, "note": 36}} or
    /// {"program": {"channel": 1, "program": 0}}. Channels 1 to 16, numbers 0 to 127.
    #[serde(default)]
    pub on: Option<Trigger>,
    /// What it does, for bind and unbind: a scene's name, next, previous, mode_off, record, panic, or with a cc the
    /// knob follows: sensitivity, words, size, machine, choir, breath, strange.
    #[serde(default)]
    pub does: Option<String>,
    /// For clock: whether a MIDI clock coming in sets the tempo of Sing's meter and of the modes' stepped motions.
    #[serde(default)]
    pub follow_clock: Option<bool>,
    /// For clock: when a scene changes while one runs: now, beat or bar.
    #[serde(default)]
    pub change_on: Option<ChangeOn>,
}

/// The list as the tool gives it: no knob values.
fn answer(desk: &SceneDesk) -> Value {
    let list = desk.list();
    let current = desk.current();
    let scenes: Vec<Value> = list
        .scenes
        .iter()
        .enumerate()
        .map(|(i, s)| {
            json!({
                "place": i + 1,
                "name": s.name,
                "current": current.as_deref() == Some(s.name.as_str()),
                "mode": s.mode,
                "sensitivity_db": s.sensitivity_db,
                "voice": s.voice,
                "sloppy": s.sloppy,
                "character": s.character,
                "cords": s.patch.virtual_cables.len(),
            })
        })
        .collect();
    let bindings: Vec<Value> = list.bindings.iter().map(|Binding { on, does }| json!({ "on": on, "does": does.word() })).collect();
    let mut v = json!({
        "scenes": scenes,
        "bindings": bindings,
        "controller_ports": desk.inbox.ports(),
        "clock": {
            "follow_clock": list.follow_clock,
            "change_on": list.change_on,
            "running": desk.inbox.beat(Instant::now()).map(|b| json!({
                "bpm": (b.bpm * 10.0).round() / 10.0,
                "beat": (b.at * 100.0).round() / 100.0,
                "from": desk.inbox.clock_port(),
            })),
        },
    });
    if let Some(why) = desk.broken() {
        v["problem"] = json!(why);
    }
    v
}

fn needed<'a>(what: &str, v: &'a Option<String>) -> Result<&'a str, String> {
    v.as_deref().map(str::trim).filter(|v| !v.is_empty()).ok_or_else(|| format!("give {what}"))
}

/// What the call asks of the window; `None` for the list, which needs none.
fn want(desk: &SceneDesk, p: &ScenesParams) -> Result<Option<Want>, String> {
    let name = || needed("name", &p.name).map(str::to_string);
    let does = || needed("does", &p.does).map(Action::parse);
    Ok(Some(match p.action {
        SceneAction::List => return Ok(None),
        SceneAction::Save => Want::Save(name()?),
        SceneAction::Recall => {
            let list = desk.list();
            Want::Recall(list.scenes[list.at(&name()?)?].name.clone())
        }
        SceneAction::Next => Want::Next,
        SceneAction::Previous => Want::Previous,
        SceneAction::Rename => Want::Edit(ListEdit::Rename { from: name()?, to: needed("new_name", &p.new_name)?.into() }),
        SceneAction::Move => {
            let place = p.place.filter(|p| *p > 0).ok_or("give place, 1 for first")?;
            Want::Edit(ListEdit::Move { name: name()?, place })
        }
        SceneAction::Forget => Want::Edit(ListEdit::Forget(name()?)),
        SceneAction::Bind => Want::Edit(ListEdit::Bind { on: p.on.ok_or("give on, what the controller sends")?, does: does()? }),
        SceneAction::Unbind => Want::Edit(ListEdit::Unbind(does()?)),
        SceneAction::Clock if p.follow_clock.is_none() && p.change_on.is_none() => return Err("give follow_clock or change_on".into()),
        SceneAction::Clock => Want::Edit(ListEdit::Clock { follow_clock: p.follow_clock, change_on: p.change_on }),
    }))
}

#[tool_router(router = scene_router, vis = "pub(crate)")]
impl Ps3300McpServer {
    /// Whether this session may change the set list now. It takes no control: giving it back
    /// afterwards would also give back control the session already had, and the window could then
    /// not end what that session plays.
    fn may_edit_set_list(&self, desk: &SceneDesk) -> Result<(), String> {
        // A mode an agent's own change of scene started does not hold it to that scene.
        if !desk.agents_run()
            && let Some(why) = self.window_run_refusal()
        {
            return Err(format!("{why}. Call scenes again once that has ended"));
        }
        self.principal().check().map_err(|why| {
            tracing::warn!("{} refused a change of the set list: {why}", self.session_label());
            why.to_string()
        })
    }

    /// scenes' description in full, served under the guide's Tool details.
    pub(crate) const SCENES_DETAILS: &str = "Scenes keep a whole sound by name, in the order of a set: every knob, the \
        Stage mode, the sensitivity, Vocoder's voice, Sing's chords, pitch, key and meter, Talkbox's panels, Sloppy \
        (on or off, its amount and seed) and the character Chirp's keys perform. save keeps what is live under name, in \
        the place of a scene that has it; while a mode runs the patch under it is kept, not the knobs it is moving. A \
        scene saved before scenes kept Sloppy or the character lists sloppy or character as null, and changing to it \
        leaves that one as it stands. recall, next and previous stop the \
        running mode, load the patch as one undo step and start the scene's mode; next and previous stop at the ends of \
        the set. With change_on beat or bar and a MIDI clock running they wait for it. bind ties a pedal, pad or knob on \
        any MIDI input but the synth's own keys and knobs to an action; one control does one thing. A clock that is \
        followed sets the tempo of Sing's meter and lands the modes' stepped motions on its beats. recall, next and \
        previous need control of the synth, and a knob, a key or Undo in the window before the change is done gives it \
        up: the answer says how far it had got. A scene's mode then runs as the window's. save and the edits of the list take \
        no control, and are refused while another session has it. While the person runs a Stage mode they started \
        themselves, list is all that works: the set list is theirs. All of it needs the workstation window open, and the list is kept in \
        scenes.json beside the settings.";

    #[tool(
        description = "Scenes: whole sounds kept by name in the order of a set, each with the patch, the Stage mode and \
            its controls. list them, save the live sound as one, recall one (or next, previous), rename, move or forget \
            them, bind a pedal, pad or knob to an action, and set how an outside MIDI clock is followed. Changing scene needs \
            control of the synth. All but list is refused while the person runs a Stage mode of their own. Needs the workstation \
            window open. Full rules: the guide's Tool details.",
        annotations(read_only_hint = false, destructive_hint = true, idempotent_hint = false, open_world_hint = false)
    )]
    async fn scenes(&self, params: Parameters<ScenesParams>) -> Result<CallToolResult, ErrorData> {
        self.mark("scenes");
        let p = params.0;
        let Some(desk) = desk_of(self.engine()) else {
            return fail("scenes live in the workstation window, and this server has none. Nothing was changed");
        };
        let want = match want(&desk, &p) {
            Ok(want) => want,
            Err(e) => {
                tracing::warn!("scenes refused: {e}");
                return fail(format!("{e}. Nothing was changed"));
            }
        };
        let mut done = None;
        if let Some(want) = want {
            if matches!(want, Want::Save(_) | Want::Edit(_)) {
                if let Err(why) = self.may_edit_set_list(&desk) {
                    return fail(why);
                }
            } else {
                // A scene is the whole sound, so none of it may be under the person's hand.
                if let Err(e) = self.free_controls("a change of scene", |_, _| true) {
                    return fail(e);
                }
                if !desk.agents_run() {
                    // A mode an agent's own change of scene started does not hold it to that scene.
                    if let Err(e) = self.admit(Use::Edit) {
                        return fail(e);
                    }
                    // The window makes the change, as it makes the person's: the lease would stand in its way.
                    self.release_lease();
                }
            }
            let answer = desk.ask(want, (!self.principal().is_window()).then(|| self.who()));
            self.engine().wake();
            let why = match tokio::time::timeout(ANSWER_WAIT, answer).await {
                Ok(Ok(Ok(said))) => {
                    done = Some(said);
                    None
                }
                Ok(Ok(Err(e))) => return fail(e),
                Ok(Err(_)) => Some("the window closed before it answered".to_string()),
                Err(_) => Some(format!("the window did not answer within {} s", ANSWER_WAIT.as_secs())),
            };
            if let Some(why) = why {
                tracing::warn!("scenes: {why}");
                return fail(format!("{why}. A request it had not taken yet is dropped. List the scenes to see what was done before asking again"));
            }
        }
        let mut v = answer(&desk);
        if let Some(said) = done {
            v["done"] = json!(said);
        }
        ok(v)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ps3300_core::hardware::HardwarePatch;
    use ps3300_core::preset::PresetLibrary;
    use ps3300_core::scene::{OFF, Scene};
    use ps3300_core::settings::Singing;
    use ps3300_midi::EngineConfig;

    fn scene(name: &str) -> Scene {
        let s = Singing::default();
        Scene {
            name: name.into(),
            patch: HardwarePatch::default(),
            note_swoop: None,
            mode: OFF.into(),
            sensitivity_db: 0.0,
            chords: s.chords,
            pitch: s.pitch,
            key: s.key,
            meter: s.meter,
            talkbox_panels: 3,
            voice: s.voice,
            sloppy: None,
            character: None,
        }
    }

    async fn call(s: &Ps3300McpServer, args: Value) -> Result<Value, String> {
        let r = s.scenes(Parameters(serde_json::from_value(args).unwrap())).await.unwrap();
        let text = r.content.iter().filter_map(|c| c.as_text().map(|t| t.text.clone())).collect::<String>();
        if r.is_error == Some(true) { Err(text) } else { Ok(serde_json::from_str(&text).unwrap()) }
    }

    fn rig(tag: &str) -> (Ps3300McpServer, Arc<SceneDesk>, PathBuf) {
        let dir = ps3300_core::test_dir::fresh(&format!("scene-tool-{tag}"));
        let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
        let desk = Arc::new(SceneDesk::load(Some(dir.join(scene::FILE_NAME))));
        attach(&engine, desk.clone());
        (Ps3300McpServer::new(None, engine, PresetLibrary::new(dir.join("presets"))), desk, dir)
    }

    /// Answer what is asked of `desk` as the window does with no mode running, but a save, which
    /// keeps an empty scene. Ends with the test's runtime.
    fn window(desk: &Arc<SceneDesk>) {
        let desk = desk.clone();
        tokio::spawn(async move {
            loop {
                for a in desk.take_asks() {
                    let _ = a.answer.send(match a.want {
                        Want::Edit(edit) => desk.edit(edit),
                        Want::Save(name) => desk.change(|l| l.save(scene(&name))).map(|_| "saved".into()),
                        other => Ok(format!("{other:?}")),
                    });
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        });
    }

    /// A rename moves the current scene's name with it when it is that scene, and only then: not
    /// when the current one was forgotten, and not to whichever scene another edit put in its place
    /// meanwhile. Seen failing with the scene's place read before the edit and used after it: the
    /// renamed scene became the forgotten one, and a rename against moves left another current.
    #[test]
    fn a_rename_takes_only_the_current_scene_with_it() {
        let desk = SceneDesk::load(None);
        for n in ["Intro", "Verse", "Storm"] {
            desk.change(|l| l.save(scene(n))).unwrap();
        }
        desk.set_current(Some("Storm".into()));
        desk.edit(ListEdit::Forget("Storm".into())).unwrap();
        desk.edit(ListEdit::Rename { from: "Intro".into(), to: "Opening".into() }).unwrap();
        assert_eq!(desk.current().as_deref(), Some("Storm"), "Opening was not playing");

        desk.set_current(Some("Verse".into()));
        let done = std::sync::atomic::AtomicBool::new(false);
        let others = std::thread::scope(|s| {
            s.spawn(|| {
                for place in [2, 1].into_iter().cycle() {
                    if done.load(std::sync::atomic::Ordering::SeqCst) {
                        break;
                    }
                    desk.edit(ListEdit::Move { name: "Opening".into(), place }).unwrap();
                }
            });
            let mut others = 0;
            for i in 0..3000 {
                let (from, to) = if i % 2 == 0 { ("Verse", "Chorus") } else { ("Chorus", "Verse") };
                desk.edit(ListEdit::Rename { from: from.into(), to: to.into() }).unwrap();
                others += usize::from(desk.current().as_deref() != Some(to));
                desk.set_current(Some(to.into()));
            }
            done.store(true, std::sync::atomic::Ordering::SeqCst);
            others
        });
        assert_eq!(others, 0, "renames that left another scene current");
    }

    #[tokio::test]
    async fn the_list_is_edited_and_kept() {
        let (s, desk, dir) = rig("edit");
        window(&desk);
        for n in ["Intro", "Verse", "Storm"] {
            desk.change(|l| l.save(scene(n))).unwrap();
        }
        desk.set_current(Some("Verse".into()));
        call(&s, json!({"action": "rename", "name": "verse", "new_name": "Chorus"})).await.unwrap();
        call(&s, json!({"action": "move", "name": "Storm", "place": 1})).await.unwrap();
        call(&s, json!({"action": "bind", "on": {"cc": {"channel": 1, "cc": 80}}, "does": "chorus"})).await.unwrap();
        call(&s, json!({"action": "bind", "on": {"cc": {"channel": 1, "cc": 21}}, "does": "machine"})).await.unwrap();
        let v = call(&s, json!({"action": "clock", "follow_clock": false, "change_on": "bar"})).await.unwrap();
        let names: Vec<&str> = v["scenes"].as_array().unwrap().iter().map(|s| s["name"].as_str().unwrap()).collect();
        assert_eq!(names, ["Storm", "Intro", "Chorus"]);
        assert_eq!(v["scenes"][2]["current"], json!(true), "the scene playing is followed to its new name");
        assert_eq!(v["bindings"][0]["does"], json!("Chorus"));
        assert_eq!(v["clock"], json!({"follow_clock": false, "change_on": "bar", "running": null}));
        assert_eq!(*SceneDesk::load(Some(dir.join(scene::FILE_NAME))).list(), *desk.list(), "what a restart reads");
        for (bad, why) in [
            (json!({"action": "forget", "name": "Bridge"}), "no scene is called"),
            (json!({"action": "unbind", "does": "panic"}), "nothing is bound"),
            (json!({"action": "bind", "does": "panic"}), "give on"),
            (json!({"action": "recall"}), "give name"),
            (json!({"action": "recall", "name": "Bridge"}), "there are Storm, Intro, Chorus"),
        ] {
            let said = call(&s, bad.clone()).await.unwrap_err();
            assert!(said.contains(why), "{bad}: {said}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A change of scene goes to the window, whose answer comes back; the agent's lease is let go
    /// first, so the window takes the synth from nobody.
    #[tokio::test]
    async fn a_change_of_scene_is_the_windows_to_make() {
        let (s, desk, dir) = rig("ask");
        desk.change(|l| l.save(scene("Intro"))).unwrap();
        let (d, engine) = (desk.clone(), s.engine().clone());
        let window = tokio::spawn(async move {
            loop {
                if let Some(a) = d.take_asks().pop() {
                    assert!(engine.control_status().lease.is_none(), "the lease is let go");
                    let said = if a.want == Want::Next { Err("the set ends here".to_string()) } else { Ok(format!("{:?}", a.want)) };
                    let stop = said.is_err();
                    a.answer.send(said).unwrap();
                    if stop {
                        return;
                    }
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        });
        let v = call(&s, json!({"action": "recall", "name": "intro"})).await.unwrap();
        assert_eq!(v["done"], json!("Recall(\"Intro\")"));
        assert_eq!(call(&s, json!({"action": "next"})).await.unwrap_err(), "the set ends here");
        window.await.unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A file that cannot be read is said, and never written over.
    #[tokio::test]
    async fn a_broken_file_is_left_as_it_is() {
        let dir = std::env::temp_dir().join(format!("ps3300-scene-broken-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(scene::FILE_NAME);
        std::fs::write(&path, "{\"scenes\": [").unwrap();
        let desk = SceneDesk::load(Some(path.clone()));
        assert!(desk.change(|l| l.save(scene("Intro"))).unwrap_err().contains("not written over"));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{\"scenes\": [");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A run started from the window's Stage switch, as the engine shows it.
    fn persons_mode() -> ps3300_midi::PolicyStatus {
        ps3300_midi::PolicyStatus {
            guard_job: None,
            name: "chirp".into(),
            started_ms: 0,
            duration_ms: None,
            pipeline_median_ms: None,
            pipeline_p95_ms: None,
            latency_samples: 0,
            estimate_voice_to_synth_ms: None,
            ccs_sent: 0,
            from_window: true,
            echo: None,
            sing_key_found: None,
            sing_beat: None,
            voice_trim_db: None,
            voice_over_gate_db: None,
            voice_spread: None,
            keys_wait_for_voice: false,
            panels_off: None,
            phrase: None,
        }
    }

    /// Every action of the tool that changes the set list, valid in this order on a list that holds
    /// Intro and Verse with cc 80 on Next.
    fn edits() -> [Value; 7] {
        [
            json!({"action": "save", "name": "Mine"}),
            json!({"action": "move", "name": "Verse", "place": 1}),
            json!({"action": "forget", "name": "Intro"}),
            json!({"action": "rename", "name": "Verse", "new_name": "Start"}),
            json!({"action": "bind", "on": {"cc": {"channel": 1, "cc": 81}}, "does": "panic"}),
            json!({"action": "unbind", "does": "next"}),
            json!({"action": "clock", "change_on": "bar"}),
        ]
    }

    fn edits_rig(tag: &str) -> (Ps3300McpServer, Arc<SceneDesk>, PathBuf) {
        let (s, desk, dir) = rig(tag);
        for name in ["Intro", "Verse"] {
            desk.change(|l| l.save(scene(name))).unwrap();
        }
        desk.change(|l| l.bind(Trigger::Cc { channel: 1, cc: 80 }, Action::Next)).unwrap();
        window(&desk);
        (s, desk, dir)
    }

    /// While the person's own mode runs, every change of the set list is refused, says why and
    /// what to do, leaves one line in the log and the list as it was; the list can still be read.
    /// A mode an agent's own recall started holds nothing back. Seen failing with the check left
    /// out: the save went through.
    #[tokio::test]
    async fn the_set_list_is_the_persons_while_their_mode_runs() {
        let (s, desk, dir) = edits_rig("theirs");
        s.engine().set_policy_status(Some(persons_mode()));
        let before = desk.list();
        for args in edits() {
            let (lines, guard) = crate::test_log::capture();
            let said = call(&s, args.clone()).await.expect_err(&args.to_string());
            drop(guard);
            assert!(said.contains("the window wins") && said.contains("Call scenes again once that has ended"), "{args}: {said}");
            assert_eq!(lines.with(&["WARN", "refused"]).len(), 1, "{args}: {:?}", lines.with(&["WARN"]));
            assert_eq!(*desk.list(), *before, "{args}");
        }
        assert_eq!(call(&s, json!({"action": "list"})).await.unwrap()["scenes"].as_array().unwrap().len(), 2);

        desk.set_agents_run(true);
        for args in edits() {
            call(&s, args.clone()).await.unwrap_or_else(|e| panic!("{args} beside a mode the agent started: {e}"));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// An edit takes no control and gives none back: a session that has none has none after it,
    /// and one that plays keeps it, so the window can still end what it plays. While another
    /// session has control an edit is refused by its name. Seen failing with the edits sent
    /// through `admit`, which left control held, with `release_lease` after that, which gave back
    /// the session's own, and with no check of control: the other session's edit went through.
    #[tokio::test]
    async fn an_edit_of_the_set_list_leaves_control_as_it_is() {
        let (s, desk, dir) = edits_rig("lease");
        for args in edits() {
            call(&s, args.clone()).await.unwrap();
            assert!(s.engine().control_status().lease.is_none(), "{args} took control");
        }
        s.principal().claim(true, Duration::ZERO).unwrap();
        let edit = json!({"action": "clock", "change_on": "beat"});
        call(&s, edit.clone()).await.unwrap();
        let holder = s.engine().control_status().lease.expect("the session keeps the control it had").holder;
        let before = desk.list();
        let said = call(&s.new_session(), json!({"action": "clock", "change_on": "now"})).await.unwrap_err();
        assert!(said.contains(&format!("{holder} has control")), "{said}");
        assert_eq!(*desk.list(), *before);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
