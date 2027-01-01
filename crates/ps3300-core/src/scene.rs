//! Scenes: everything a song needs, kept by name and in the order of the set. A scene holds the
//! whole patch, the Stage mode and what the Stage controls are set to, Sloppy and Chirp's
//! character among them, so one press changes all of it. The set list also holds which pedal,
//! pad or knob does what ([`Binding`]) and how an outside MIDI clock is followed, in one file of
//! its own beside the settings.

use std::path::Path;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::hardware::HardwarePatch;
use crate::policy::{self, SENSITIVITY_DB};
use crate::settings::{SingChords, SingKey, SingMeter, SingPitch, Singing};
use crate::strike::Sloppy;
use crate::trajectory::NoteSwoop;
use crate::voice_mix::{DIALS, VoiceMix};

/// The set list's file, beside the settings file.
pub const FILE_NAME: &str = "scenes.json";
/// Scenes a set list holds, and the longest name one has.
pub const MAX_SCENES: usize = 64;
pub const MAX_NAME: usize = 24;
/// The Stage mode of a scene that plays the synth with no mode.
pub const OFF: &str = "off";
/// The half of a controller's travel a switch is down in.
const DOWN: u8 = 64;

/// One scene.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Scene {
    pub name: String,
    pub patch: HardwarePatch,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note_swoop: Option<NoteSwoop>,
    /// The Stage mode, by its name in [`policy::stage_mode`], or [`OFF`].
    pub mode: String,
    pub sensitivity_db: f32,
    pub chords: SingChords,
    pub pitch: SingPitch,
    pub key: SingKey,
    pub meter: SingMeter,
    pub talkbox_panels: u8,
    pub voice: VoiceMix,
    /// How exact the modes play. A scene saved before scenes kept it has none, and changing to
    /// that scene leaves Sloppy as it stands.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sloppy: Option<Sloppy>,
    /// The character Chirp's keys perform, by name. A scene saved before scenes kept it has none,
    /// and changing to that scene leaves the character as it stands.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub character: Option<String>,
}

impl Scene {
    /// What the scene's mode plays by. `sloppy` and `character` are used where the scene keeps
    /// none.
    pub fn singing(&self, sloppy: Sloppy, character: &str) -> Singing {
        Singing {
            chords: self.chords,
            pitch: self.pitch,
            key: self.key,
            meter: self.meter,
            talkbox_panels: self.talkbox_panels,
            voice: self.voice,
            sloppy: self.sloppy.unwrap_or(sloppy),
            character: self.character.as_deref().unwrap_or(character).to_string(),
        }
    }

    pub fn check(&self) -> Result<(), String> {
        name_of(&self.name)?;
        if self.mode != OFF && policy::stage_mode(&self.mode, 0.0, Singing::default()).is_none() {
            return Err(format!("no Stage mode is called {:?}", self.mode));
        }
        if !(SENSITIVITY_DB.0..=SENSITIVITY_DB.1).contains(&self.sensitivity_db) {
            return Err(format!("sensitivity {} dB is not {} to {}", self.sensitivity_db, SENSITIVITY_DB.0, SENSITIVITY_DB.1));
        }
        if !(1..=3).contains(&self.talkbox_panels) {
            return Err(format!("talkbox_panels {} is not 1 to 3", self.talkbox_panels));
        }
        let knobs = self.patch.panels.iter().flatten().chain(&self.patch.mixer);
        if knobs.into_iter().any(|&v| v > 127) {
            return Err("a knob is over 127".into());
        }
        self.meter.check()?;
        if let Some(sloppy) = self.sloppy {
            sloppy.validate()?;
        }
        if let Some(character) = &self.character {
            crate::settings::check_stage_character(character).map_err(|e| e.replace("stage_character", "character"))?;
        }
        self.voice.check()
    }
}

/// What a controller sends to be bound, whatever port it comes in on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Trigger {
    /// A control change: a pedal, a button or a knob.
    Cc { channel: u8, cc: u8 },
    /// A key or a pad.
    Note { channel: u8, note: u8 },
    /// A program change, 0 to 127 as it is sent.
    Program { channel: u8, program: u8 },
}

impl Trigger {
    pub fn check(self) -> Result<(), String> {
        let (channel, number) = match self {
            Trigger::Cc { channel, cc } => (channel, cc),
            Trigger::Note { channel, note } => (channel, note),
            Trigger::Program { channel, program } => (channel, program),
        };
        if !(1..=16).contains(&channel) {
            return Err(format!("channel {channel} is not 1 to 16"));
        }
        if number > 127 {
            return Err(format!("{number} is not 0 to 127"));
        }
        Ok(())
    }

    pub fn label(self) -> String {
        match self {
            Trigger::Cc { channel, cc } => format!("CC {cc}, channel {channel}"),
            Trigger::Note { channel, note } => format!("note {note}, channel {channel}"),
            Trigger::Program { channel, program } => format!("program {}, channel {channel}", u16::from(program) + 1),
        }
    }
}

/// What a controller does here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    /// Change to the scene of this name.
    Scene(String),
    Next,
    Previous,
    /// Stop the Stage mode.
    ModeOff,
    /// Start or stop the recording.
    Record,
    /// The looper's one button: record the loop, close it, start or end a layer, play again.
    Loop,
    LoopStop,
    LoopUndo,
    LoopRedo,
    LoopClear,
    Panic,
    Sensitivity,
    LoopLevel,
    /// One of Vocoder's dials, by its key in [`DIALS`].
    Dial(String),
}

impl Action {
    /// Every action but the scenes', in the order the window lists them.
    pub fn fixed() -> Vec<Action> {
        let dials = DIALS.iter().map(|d| Action::Dial(d.key.into()));
        let rest = [
            Action::Next,
            Action::Previous,
            Action::ModeOff,
            Action::Record,
            Action::Loop,
            Action::LoopStop,
            Action::LoopUndo,
            Action::LoopRedo,
            Action::LoopClear,
            Action::Panic,
            Action::Sensitivity,
            Action::LoopLevel,
        ];
        rest.into_iter().chain(dials).collect()
    }

    /// Whether it follows a knob's whole travel, where the rest act on a press.
    pub fn follows_a_knob(&self) -> bool {
        matches!(self, Action::Sensitivity | Action::LoopLevel | Action::Dial(_))
    }

    pub fn label(&self) -> String {
        match self {
            Action::Scene(name) => name.clone(),
            Action::Next => "Next scene".into(),
            Action::Previous => "Previous scene".into(),
            Action::ModeOff => "Mode off".into(),
            Action::Record => "Record".into(),
            Action::Loop => "Loop".into(),
            Action::LoopStop => "Loop stop".into(),
            Action::LoopUndo => "Loop undo".into(),
            Action::LoopRedo => "Loop redo".into(),
            Action::LoopClear => "Loop clear".into(),
            Action::Panic => "PANIC".into(),
            Action::Sensitivity => "Sensitivity".into(),
            Action::LoopLevel => "Loop level".into(),
            Action::Dial(key) => DIALS.iter().find(|d| d.key == key).map_or_else(|| key.clone(), |d| format!("Vocoder {}", d.label)),
        }
    }

    /// The action an agent names: a fixed one by its word, a dial by its key, else a scene.
    pub fn parse(text: &str) -> Action {
        let word = text.trim().to_lowercase().replace(' ', "_");
        Action::fixed().into_iter().find(|a| a.word() == word).unwrap_or_else(|| Action::Scene(text.trim().into()))
    }

    /// The word an agent names it by; a scene's is its name.
    pub fn word(&self) -> &str {
        match self {
            Action::Scene(name) => name,
            Action::Next => "next",
            Action::Previous => "previous",
            Action::ModeOff => "mode_off",
            Action::Record => "record",
            Action::Loop => "loop",
            Action::LoopStop => "loop_stop",
            Action::LoopUndo => "loop_undo",
            Action::LoopRedo => "loop_redo",
            Action::LoopClear => "loop_clear",
            Action::Panic => "panic",
            Action::Sensitivity => "sensitivity",
            Action::LoopLevel => "loop_level",
            Action::Dial(key) => key,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Binding {
    pub on: Trigger,
    pub does: Action,
}

/// When a scene changes while an outside clock runs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ChangeOn {
    /// As soon as it is asked for.
    #[default]
    Now,
    /// On the clock's next beat.
    Beat,
    /// On the first beat of the clock's next bar.
    Bar,
}

impl ChangeOn {
    pub const ALL: [ChangeOn; 3] = [ChangeOn::Now, ChangeOn::Beat, ChangeOn::Bar];

    pub fn label(self) -> &'static str {
        match self {
            ChangeOn::Now => "At once",
            ChangeOn::Beat => "Next beat",
            ChangeOn::Bar => "Next bar",
        }
    }
}

/// The scenes in the order of the set, what the controllers do, and the clock.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SetList {
    pub scenes: Vec<Scene>,
    pub bindings: Vec<Binding>,
    /// Whether a MIDI clock coming in sets the tempo.
    pub follow_clock: bool,
    pub change_on: ChangeOn,
}

impl Default for SetList {
    fn default() -> Self {
        Self { scenes: Vec::new(), bindings: Vec::new(), follow_clock: true, change_on: ChangeOn::Now }
    }
}

fn same(a: &str, b: &str) -> bool {
    a.trim().to_lowercase() == b.trim().to_lowercase()
}

/// Why `name` cannot name a scene, or the name as it is kept.
pub fn name_of(name: &str) -> Result<String, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("a scene needs a name".into());
    }
    if name.chars().count() > MAX_NAME || name.chars().any(char::is_control) {
        return Err(format!("a scene's name is at most {MAX_NAME} characters on one line"));
    }
    if !matches!(Action::parse(name), Action::Scene(_)) {
        return Err(format!("{name:?} is what a pedal can do; choose another name"));
    }
    Ok(name.to_string())
}

impl SetList {
    /// Where the scene called `name` stands in the set.
    pub fn at(&self, name: &str) -> Result<usize, String> {
        self.scenes.iter().position(|s| same(&s.name, name)).ok_or_else(|| {
            let names: Vec<&str> = self.scenes.iter().map(|s| s.name.as_str()).collect();
            match names.is_empty() {
                true => format!("no scene is called {:?}; none are saved yet", name.trim()),
                false => format!("no scene is called {:?}; there are {}", name.trim(), names.join(", ")),
            }
        })
    }

    /// The scene one step on from `current`, or back: the first (or last) with none current, and
    /// none past either end, so a pedal pressed once too often does not start the set again.
    pub fn step(&self, current: Option<&str>, back: bool) -> Option<&Scene> {
        let at = current.and_then(|c| self.at(c).ok());
        match (at, back) {
            (None, false) => self.scenes.first(),
            (None, true) => self.scenes.last(),
            (Some(i), false) => self.scenes.get(i + 1),
            (Some(i), true) => self.scenes.get(i.checked_sub(1)?),
        }
    }

    /// Keep `scene` in the place of the one with its name, else last. Returns whether it replaced one.
    pub fn save(&mut self, scene: Scene) -> Result<bool, String> {
        let scene = Scene { name: name_of(&scene.name)?, ..scene };
        scene.check()?;
        if let Ok(i) = self.at(&scene.name) {
            let old = self.scenes[i].name.clone();
            self.renamed(&old, &scene.name);
            self.scenes[i] = scene;
            return Ok(true);
        }
        if self.scenes.len() >= MAX_SCENES {
            return Err(format!("{MAX_SCENES} scenes are kept already; forget one first"));
        }
        self.scenes.push(scene);
        Ok(false)
    }

    pub fn rename(&mut self, name: &str, to: &str) -> Result<(), String> {
        let (i, to) = (self.at(name)?, name_of(to)?);
        if self.at(&to).is_ok_and(|other| other != i) {
            return Err(format!("another scene is called {to:?}"));
        }
        let old = std::mem::replace(&mut self.scenes[i].name, to.clone());
        self.renamed(&old, &to);
        Ok(())
    }

    /// A controller bound to a scene follows its name.
    fn renamed(&mut self, old: &str, to: &str) {
        for b in &mut self.bindings {
            if matches!(&b.does, Action::Scene(n) if same(n, old)) {
                b.does = Action::Scene(to.into());
            }
        }
    }

    /// Move a scene to `place` in the set, 1 for first; past the end is last.
    pub fn move_to(&mut self, name: &str, place: usize) -> Result<(), String> {
        let i = self.at(name)?;
        let scene = self.scenes.remove(i);
        self.scenes.insert(place.saturating_sub(1).min(self.scenes.len()), scene);
        Ok(())
    }

    /// Drop a scene, and what was bound to it.
    pub fn forget(&mut self, name: &str) -> Result<(), String> {
        let i = self.at(name)?;
        let gone = self.scenes.remove(i).name;
        self.bindings.retain(|b| !matches!(&b.does, Action::Scene(n) if same(n, &gone)));
        Ok(())
    }

    /// Make `on` do `does`, in place of what either was bound to before.
    pub fn bind(&mut self, on: Trigger, does: Action) -> Result<(), String> {
        on.check()?;
        let does = match does {
            Action::Scene(n) => Action::Scene(self.scenes[self.at(&n)?].name.clone()),
            Action::Dial(key) if !DIALS.iter().any(|d| d.key == key) => return Err(format!("no dial is called {key:?}")),
            other => other,
        };
        if does.follows_a_knob() && !matches!(on, Trigger::Cc { .. }) {
            return Err(format!("{} follows a knob, and {} is not one", does.label(), on.label()));
        }
        self.bindings.retain(|b| b.on != on && b.does != does);
        self.bindings.push(Binding { on, does });
        Ok(())
    }

    pub fn unbind(&mut self, does: &Action) {
        self.bindings.retain(|b| b.does != *does);
    }

    pub fn bound(&self, does: &Action) -> Option<Trigger> {
        self.bindings.iter().find(|b| b.does == *does).map(|b| b.on)
    }

    pub fn check(&self) -> Result<(), String> {
        let mut seen = SetList::default();
        for s in &self.scenes {
            if seen.save(s.clone()).map_err(|e| format!("scene {:?}: {e}", s.name))? {
                return Err(format!("two scenes are called {:?}", s.name));
            }
        }
        for b in &self.bindings {
            seen.bind(b.on, b.does.clone()).map_err(|e| format!("{}: {e}", b.on.label()))?;
        }
        Ok(())
    }
}

/// What a message from a controller asks for.
#[derive(Debug, Clone, PartialEq)]
pub enum Press {
    /// Do this once.
    Do(Action),
    /// Put this where the knob stands, 0 to 1.
    Set(Action, f32),
}

/// Reads a controller's messages against the bindings. A switch acts as it goes down, not again as
/// it comes up.
#[derive(Debug, Default)]
pub struct Controls {
    last: std::collections::HashMap<(u8, u8), u8>,
    /// What the next message is to be bound to.
    learning: Option<Action>,
}

impl Controls {
    pub fn learn(&mut self, does: Option<Action>) {
        self.learning = does;
    }

    pub fn learning(&self) -> Option<&Action> {
        self.learning.as_ref()
    }

    /// The trigger in `message`, if it is one, with its value and whether it is a press.
    fn read(&mut self, message: &[u8]) -> Option<(Trigger, u8, bool)> {
        let (&status, data) = message.split_first()?;
        let channel = (status & 0x0F) + 1;
        match (status & 0xF0, data) {
            // Bank select and the channel mode messages are not a control's.
            (0xB0, &[cc, value]) if !matches!(cc, 0 | 32 | 120..) => {
                let was = self.last.insert((channel, cc), value);
                // A pedal that only ever sends its one value repeats it; a knob does not.
                let press = value >= DOWN && was.is_none_or(|w| w < DOWN || w == value);
                Some((Trigger::Cc { channel, cc }, value, press))
            }
            (0x90, &[note, velocity]) if velocity > 0 => Some((Trigger::Note { channel, note }, velocity, true)),
            (0xC0, &[program]) => Some((Trigger::Program { channel, program }, 0, true)),
            _ => None,
        }
    }

    /// What `message` does under `list`. While one is being learned it is bound instead, and the
    /// binding is returned as the error half is: the caller keeps it.
    pub fn hear(&mut self, message: &[u8], list: &SetList) -> Option<Result<Press, Binding>> {
        let (on, value, press) = self.read(message)?;
        if let Some(does) = &self.learning {
            let fits = if does.follows_a_knob() { matches!(on, Trigger::Cc { .. }) } else { press };
            return fits.then(|| Err(Binding { on, does: self.learning.take().unwrap_or(Action::Panic) }));
        }
        let does = &list.bindings.iter().find(|b| b.on == on)?.does;
        if does.follows_a_knob() {
            return Some(Ok(Press::Set(does.clone(), f32::from(value) / 127.0)));
        }
        press.then(|| Ok(Press::Do(does.clone())))
    }
}

/// The set list at `path`, with why it could not be used if it could not: no file is an empty one.
pub fn load(path: &Path) -> Result<SetList, String> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(SetList::default()),
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    let list: SetList = serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    list.check().map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(list)
}

pub fn save(path: &Path, list: &SetList) -> Result<(), String> {
    list.check()?;
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    let text = serde_json::to_string(list).map_err(|e| e.to_string())? + "\n";
    crate::save_jail::write_replacing(path, text.as_bytes()).map_err(|e| format!("{}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::VocoderCharacter;

    fn scene(name: &str, cutoff: u8) -> Scene {
        let mut patch = HardwarePatch::default();
        patch.panels[1][74] = cutoff;
        let s = Singing::default();
        Scene {
            name: name.into(),
            patch,
            note_swoop: None,
            mode: "vocoder".into(),
            sensitivity_db: 6.0,
            chords: s.chords,
            pitch: s.pitch,
            key: s.key,
            meter: s.meter,
            talkbox_panels: 2,
            voice: VocoderCharacter::Giant.mix(),
            sloppy: None,
            character: None,
        }
    }

    fn set() -> SetList {
        let mut l = SetList::default();
        for (n, c) in [("Intro", 10), ("Verse", 20), ("Storm", 30)] {
            assert_eq!(l.save(scene(n, c)), Ok(false));
        }
        l
    }

    fn names(l: &SetList) -> Vec<&str> {
        l.scenes.iter().map(|s| s.name.as_str()).collect()
    }

    #[test]
    fn a_set_list_keeps_its_order_and_its_bindings_follow_names() {
        let mut l = set();
        let pedal = Trigger::Cc { channel: 1, cc: 80 };
        l.bind(pedal, Action::Scene("verse".into())).unwrap();
        l.rename("Verse", "Chorus").unwrap();
        assert_eq!(l.bound(&Action::Scene("Chorus".into())), Some(pedal));
        assert!(l.rename("Intro", "chorus").is_err());
        l.move_to("Storm", 1).unwrap();
        assert_eq!(names(&l), ["Storm", "Intro", "Chorus"]);
        l.move_to("Storm", 99).unwrap();
        assert_eq!(names(&l), ["Intro", "Chorus", "Storm"]);
        assert_eq!(l.save(scene("intro", 99)), Ok(true), "a scene saved again keeps its place");
        assert_eq!((names(&l)[0], l.scenes[0].patch.panels[1][74]), ("intro", 99));
        l.forget("Chorus").unwrap();
        assert!(l.bindings.is_empty(), "nothing is bound to a scene that is gone");
        assert!(l.forget("Chorus").unwrap_err().contains("intro, Storm"));
    }

    #[test]
    fn next_and_previous_stop_at_the_ends() {
        let l = set();
        let step = |c: Option<&str>, back| l.step(c, back).map(|s| s.name.clone());
        assert_eq!((step(None, false).as_deref(), step(None, true).as_deref()), (Some("Intro"), Some("Storm")));
        assert_eq!((step(Some("Intro"), false).as_deref(), step(Some("Storm"), true).as_deref()), (Some("Verse"), Some("Verse")));
        assert_eq!((step(Some("Storm"), false), step(Some("Intro"), true)), (None, None));
    }

    #[test]
    fn the_file_gives_back_what_was_saved_and_a_bad_one_is_refused() {
        let dir = std::env::temp_dir().join(format!("ps3300-scenes-{}", std::process::id()));
        let path = dir.join(FILE_NAME);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(load(&path), Ok(SetList::default()));
        let mut l = set();
        l.bind(Trigger::Note { channel: 10, note: 36 }, Action::Next).unwrap();
        l.bind(Trigger::Cc { channel: 1, cc: 21 }, Action::Dial("machine".into())).unwrap();
        (l.follow_clock, l.change_on) = (false, ChangeOn::Bar);
        save(&path, &l).unwrap();
        assert_eq!(load(&path), Ok(l.clone()));
        l.scenes[0].mode = "theremin".into();
        assert!(save(&path, &l).unwrap_err().contains("theremin"));
        std::fs::write(&path, serde_json::to_string(&l).unwrap()).unwrap();
        assert!(load(&path).unwrap_err().contains("theremin"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A scene keeps Sloppy and the file gives it back; a scene written before scenes kept it has
    /// no such key, still loads, and holds none; an amount over 100 is refused. Seen failing with
    /// the field's `skip_serializing_if` off (a scene with none wrote the key) and with the check's
    /// `validate` result dropped (150% saved).
    #[test]
    fn a_scene_keeps_sloppy_and_an_old_file_has_none() {
        let dir = std::env::temp_dir().join(format!("ps3300-scenes-sloppy-{}", std::process::id()));
        let path = dir.join(FILE_NAME);
        let _ = std::fs::remove_dir_all(&dir);
        let loose = Sloppy { on: true, amount_pct: 70, seed: 3 };
        let mut l = SetList::default();
        l.save(scene("Old", 10)).unwrap();
        save(&path, &l).unwrap();
        let old = std::fs::read_to_string(&path).unwrap();
        assert!(!old.contains("sloppy"), "a scene with none writes no key, as a file from before has none: {old}");
        assert_eq!(load(&path).map(|l| l.scenes[0].sloppy), Ok(None));
        l.save(Scene { sloppy: Some(loose), ..scene("Loose", 20) }).unwrap();
        save(&path, &l).unwrap();
        let got = load(&path).unwrap();
        assert_eq!((got.scenes[0].sloppy, got.scenes[1].sloppy), (None, Some(loose)));
        let exact = Sloppy::default();
        assert_eq!((got.scenes[0].singing(exact, "chirp").sloppy, got.scenes[1].singing(exact, "chirp").sloppy), (exact, loose));
        let over = Scene { sloppy: Some(Sloppy { amount_pct: 150, ..loose }), ..scene("Over", 30) };
        assert!(l.save(over).unwrap_err().contains("150"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A scene keeps the character Chirp's keys perform and the file gives it back; a scene
    /// written before scenes kept it has no such key, still loads, and holds none, so the
    /// character that stands is the one played; a name no character could have is refused. Seen
    /// failing with the field's `skip_serializing_if` off (a scene with none wrote the key: "a
    /// scene with none writes no key") and with the check of the name left out (`unwrap_err` on
    /// an `Ok`: the scene named "No Such!" was saved).
    #[test]
    fn a_scene_keeps_the_character_and_an_old_file_has_none() {
        let dir = std::env::temp_dir().join(format!("ps3300-scenes-character-{}", std::process::id()));
        let path = dir.join(FILE_NAME);
        let _ = std::fs::remove_dir_all(&dir);
        let mut l = SetList::default();
        l.save(scene("Old", 10)).unwrap();
        save(&path, &l).unwrap();
        let old = std::fs::read_to_string(&path).unwrap();
        assert!(!old.contains("character"), "a scene with none writes no key, as a file from before has none: {old}");
        assert_eq!(load(&path).map(|l| l.scenes[0].character.clone()), Ok(None));
        l.save(Scene { character: Some("chirper".into()), ..scene("Chirps", 20) }).unwrap();
        save(&path, &l).unwrap();
        let got = load(&path).unwrap();
        assert_eq!((got.scenes[0].character.as_deref(), got.scenes[1].character.as_deref()), (None, Some("chirper")));
        let exact = Sloppy::default();
        assert_eq!((got.scenes[0].singing(exact, "whale").character.as_str(), got.scenes[1].singing(exact, "whale").character.as_str()), ("whale", "chirper"));
        assert!(l.save(Scene { character: Some("chirp".into()), ..scene("Built in", 30) }).is_ok());
        let bad = Scene { character: Some("No Such!".into()), ..scene("Bad", 40) };
        let why = l.save(bad).unwrap_err();
        assert!(why.contains("character: name \"No Such!\" must be 1 to 24"), "{why}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_name_that_is_an_action_or_too_long_is_refused() {
        for bad in ["", "  ", "Next", "mode off", "machine", "a name far too long for one button"] {
            assert!(name_of(bad).is_err(), "{bad:?}");
        }
        assert_eq!(name_of("  Singer's blues "), Ok("Singer's blues".into()));
    }

    /// A pedal acts as it goes down, one that repeats a single value acts each time, and a knob
    /// swept past the middle acts once.
    #[test]
    fn a_switch_acts_once_a_press() {
        let mut l = set();
        l.bind(Trigger::Cc { channel: 1, cc: 80 }, Action::Next).unwrap();
        let mut c = Controls::default();
        let mut presses = |values: &[u8]| values.iter().filter(|&&v| c.hear(&[0xB0, 80, v], &l).is_some()).count();
        assert_eq!(presses(&[127, 0, 127, 0]), 2);
        assert_eq!(presses(&[127, 127, 127]), 3);
        assert_eq!(presses(&[0, 20, 50, 70, 90, 110, 90, 40]), 1);
        assert_eq!(c.hear(&[0xB1, 80, 127], &l), None, "another channel");
        assert_eq!(c.hear(&[0xF8], &l), None);
    }

    #[test]
    fn a_learned_control_is_bound_and_then_works() {
        let mut l = set();
        let mut c = Controls::default();
        c.learn(Some(Action::Dial("machine".into())));
        assert_eq!(c.hear(&[0x92, 60, 100], &l), None, "a key is no knob");
        assert_eq!(c.hear(&[0xB2, 0, 1], &l), None, "nor is bank select");
        let Some(Err(b)) = c.hear(&[0xB2, 21, 3], &l) else { panic!("not learned") };
        assert_eq!((b.on, c.learning()), (Trigger::Cc { channel: 3, cc: 21 }, None));
        l.bind(b.on, b.does).unwrap();
        assert_eq!(c.hear(&[0xB2, 21, 127], &l), Some(Ok(Press::Set(Action::Dial("machine".into()), 1.0))));
        c.learn(Some(Action::Scene("Storm".into())));
        assert_eq!(c.hear(&[0xB2, 64, 0], &l), None, "a pedal coming up is not the press to learn");
        assert!(matches!(c.hear(&[0xB2, 64, 127], &l), Some(Err(_))));
    }

    #[test]
    fn one_control_does_one_thing() {
        let mut l = set();
        let (a, b) = (Trigger::Cc { channel: 1, cc: 1 }, Trigger::Cc { channel: 1, cc: 2 });
        l.bind(a, Action::Next).unwrap();
        l.bind(a, Action::Panic).unwrap();
        assert_eq!((l.bound(&Action::Next), l.bound(&Action::Panic)), (None, Some(a)));
        l.bind(b, Action::Panic).unwrap();
        assert_eq!((l.bindings.len(), l.bound(&Action::Panic)), (1, Some(b)));
        assert!(l.bind(Trigger::Note { channel: 1, note: 3 }, Action::Sensitivity).is_err());
        assert!(l.bind(a, Action::Scene("Bridge".into())).is_err());
        assert!(l.bind(Trigger::Cc { channel: 17, cc: 1 }, Action::Next).is_err());
    }

    #[test]
    fn every_action_is_found_by_its_word() {
        for a in Action::fixed() {
            assert_eq!(Action::parse(a.word()), a);
        }
        assert_eq!(Action::parse(" Mode off "), Action::ModeOff);
        assert_eq!(Action::parse("Verse"), Action::Scene("Verse".into()));
    }
}
