//! Which recording a sound, a sentence or a movement came from, for a performance's `take`.
//!
//! What a sentence and a movement keep says what kind of recording they came from and never which,
//! since anyone may read them. So this is known to the app that read the recording for as long as it
//! runs, and to the performance file after that. No answer, job, export or log line has it.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use ps3300_core::hardware::HardwarePatch;
use ps3300_core::policy::Policy;

use crate::server::Ps3300McpServer;

/// Shared by every session of the server.
#[derive(Debug, Clone, Default)]
pub(crate) struct MadeFrom(Arc<Mutex<Known>>);

#[derive(Debug, Default)]
struct Known {
    /// By the words a sentence's file holds of its recording, which have a hash of it. A copy with its
    /// knobs turned, or a strike woven with a texture, repeats them.
    sentences: Vec<(String, PathBuf)>,
    /// By name.
    movements: Vec<(String, PathBuf)>,
    /// The newest last.
    sounds: Vec<Sound>,
}

#[derive(Debug)]
struct Sound {
    take: PathBuf,
    /// The sound there was before it.
    before: HardwarePatch,
    made: HardwarePatch,
    /// The sounds loaded by then. One loaded since is another sound.
    loaded: u64,
}

impl Sound {
    /// Whether `now` is still this sound: it has more than half of the controls that this one changed as
    /// this one set them. An undo, an A/B, the pad and an edit of everything can each put another sound in
    /// its place, and none says so here, so the sound itself is asked. Where it changed nothing, as one that
    /// is opened over itself, it has to be the very same.
    fn is_in(&self, now: &HardwarePatch) -> bool {
        let (mut set, mut stand) = (0, 0);
        for (on, cc, value) in self.made.diff(&self.before) {
            set += 1;
            stand += usize::from(now.get(on, cc) == value);
        }
        if set == 0 { self.made.same_sound(now) } else { 2 * stand > set }
    }
}

/// `take` as a file can name it wherever the app is started from.
fn whole(take: &Path) -> PathBuf {
    std::path::absolute(take).unwrap_or_else(|_| take.to_owned())
}

fn set(list: &mut Vec<(String, PathBuf)>, key: &str, take: Option<PathBuf>) {
    list.retain(|(k, _)| k != key);
    list.extend(take.map(|t| (key.to_owned(), t)));
}

impl MadeFrom {
    fn lock(&self) -> MutexGuard<'_, Known> {
        crate::poison::lock(&self.0, "which recordings are known")
    }

    /// The recording `policy` plays by: its sentence's, or else its movement's.
    fn played(&self, policy: &Policy) -> Option<PathBuf> {
        let known = self.lock();
        let sentence = policy.performed_phrase().and_then(|p| {
            let says = &p.file().made_by;
            known.sentences.iter().find(|(made_by, _)| says.contains(made_by.as_str()))
        });
        let movement = || policy.performed_expression().and_then(|e| known.movements.iter().find(|(name, _)| *name == e.name));
        sentence.or_else(movement).map(|(_, take)| take.clone())
    }

    /// The recording the sound `now` came from, with `loaded` sounds loaded so far.
    fn sound(&self, now: &HardwarePatch, loaded: u64) -> Option<PathBuf> {
        let known = self.lock();
        known.sounds.iter().rev().find(|s| s.loaded == loaded && s.is_in(now)).map(|s| s.take.clone())
    }
}

impl Ps3300McpServer {
    /// The recording a performance kept now came from: that of what plays it, or of the sound. A
    /// sentence brings its own sound, so the one under it does not count.
    pub fn take_of(&self, plays: Option<&Policy>, sound: &HardwarePatch) -> Option<PathBuf> {
        let made_from = self.made_from();
        let loaded = self.engine().read(|s| s.sounds_loaded);
        let of_sound = || plays.is_none_or(|p| p.performed_phrase().is_none()).then(|| made_from.sound(sound, loaded)).flatten();
        plays.and_then(|p| made_from.played(p)).or_else(of_sound)
    }

    /// The sentences whose files say they were `made_by` these were made of the recording `take`.
    pub fn sentences_came_from(&self, made_by: &[String], take: &Path) {
        let mut known = self.made_from().lock();
        made_by.iter().filter(|by| !by.is_empty()).for_each(|by| set(&mut known.sentences, by, Some(whole(take))));
    }

    /// The movement `name` was read from the recording `take`.
    pub fn movement_came_from(&self, name: &str, take: &Path) {
        set(&mut self.made_from().lock().movements, name, Some(whole(take)));
    }

    /// The movement `name` was kept from the one called `from`, and so from the same recording.
    pub fn movement_drawn_from(&self, name: &str, from: &str) {
        let known = self.made_from();
        let mut known = known.lock();
        let take = known.movements.iter().find(|(n, _)| n == from).map(|(_, t)| t.clone());
        set(&mut known.movements, name, take);
    }

    /// The sound there is now came from the recording `take`, and took the place of the sound `before`.
    pub fn sound_came_from(&self, take: &Path, before: &HardwarePatch) {
        let (known, loaded) = (self.made_from(), self.engine().read(|s| s.sounds_loaded));
        let sound = Sound { take: whole(take), before: before.clone(), made: self.engine().patch_under_run(), loaded };
        let mut known = known.lock();
        known.sounds.retain(|s| s.loaded == loaded && !s.before.same_sound(before));
        known.sounds.push(sound);
    }
}
