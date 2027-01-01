//! The movement that goes with a kept sound: how another sound once moved, played on this one. It is
//! the `gesture` of the run's policy, beside its `phrase`. At depth 0 the sound is as it was made.
//!
//! One chosen or taken off while the sound plays swaps the policy for one with the same phrase, which
//! goes on where it is. The depth is a move of the run, so it starts nothing again.
//!
//! A strike with a breath under it takes only the pitch of a movement that has one ([`only_bends`]).

use std::sync::Arc;
use std::time::Instant;

use ps3300_core::expression::{self, Expression, Lane, Store};
use ps3300_core::phrase::Seen;
use ps3300_core::policy::GestureMove;

use super::StageSwitch;

/// A movement there is, with what it does to the sound chosen or why it cannot be played.
#[derive(Debug, Clone, PartialEq)]
pub struct Movement {
    pub name: String,
    pub does: Result<String, String>,
    /// How often it starts the sound again under a held key each time it goes by.
    pub again: usize,
    /// It goes round for as long as the sound lasts, and not once.
    pub repeats: bool,
}

impl Movement {
    /// The row of `found`, looked for under `name`, as it goes on a sound, `woven` or not.
    fn of(name: &str, found: &Result<Arc<Expression>, String>, woven: bool) -> Self {
        let name = name.to_owned();
        match found {
            Ok(e) => {
                let parts = if woven && only_bends(e) { vec![Lane::Pitch] } else { e.has() };
                Self { name, does: Ok(what_it_does(e, &parts)), again: starts_again(e, &parts), repeats: e.repeats }
            }
            Err(why) => Self { name, does: Err(why.clone()), again: 0, repeats: false },
        }
    }
}

/// What the switch holds of movements between frames.
pub(super) struct Movements {
    pub(super) store: Option<Store>,
    /// Each as it goes on a sound, and as it goes on a woven one.
    rows: Vec<[Movement; 2]>,
    /// The files as the list last read them.
    seen: Option<Vec<Seen>>,
    pub(super) chosen: Option<String>,
    pub(super) depth: f64,
}

impl Default for Movements {
    fn default() -> Self {
        Self::new(None)
    }
}

impl Movements {
    /// None chosen, and the first one goes all the way.
    pub(super) fn new(store: Option<Store>) -> Self {
        Self { store, rows: Vec::new(), seen: None, chosen: None, depth: 1.0 }
    }

    /// Look at the folder, and read it again when a file of it moved.
    pub(super) fn look(&mut self) {
        let store = self.store.as_ref();
        let seen = store.map(Store::files).unwrap_or_default();
        if self.seen.as_ref() == Some(&seen) {
            return;
        }
        let row = |name: String| {
            let found = expression::find(&name, store);
            [false, true].map(|woven| Movement::of(&name, &found, woven))
        };
        let rows = expression::names(store).into_iter().map(row).collect();
        (self.rows, self.seen) = (rows, Some(seen));
    }
}

/// Whether `e` bends the pitch, so that a strike with a breath under it takes that and no more. A hum
/// begins softly, and its level would take the blow away. Each of its notes would strike it again.
pub(super) fn only_bends(e: &Expression) -> bool {
    e.lanes.pitch_st.iter().any(|&st| st != 0.0)
}

/// The key is its first strike. Each one after that starts the sound again.
fn starts_again(e: &Expression, parts: &[Lane]) -> usize {
    e.lanes.strikes.iter().filter(|&&t| t > 0.0 && parts.contains(&Lane::Rhythm)).count()
}

/// What `parts` of it do to a sound, in words for a player who has not heard it yet.
fn what_it_does(e: &Expression, parts: &[Lane]) -> String {
    let has = |lane| parts.contains(&lane);
    let ways: Vec<&str> = [
        (has(Lane::Accent), "louder and softer"),
        // A level path holds the fall after each strike already, so the run leaves that one out.
        (has(Lane::Decay) && !has(Lane::Accent), "softer after each strike"),
        (has(Lane::Brightness), "brighter and darker"),
        (has(Lane::Pitch), "higher and lower"),
    ]
    .into_iter()
    .filter_map(|(there, way)| there.then_some(way))
    .collect();
    let mut says = Vec::new();
    if !ways.is_empty() {
        says.push(format!("The sound gets {}.", ways.join(", ")));
    }
    match starts_again(e, parts) {
        0 => {}
        1 => says.push("Under a held key it starts again once.".into()),
        n => says.push(format!("Under a held key it starts again {n} times.")),
    }
    says.push(if e.repeats { "It repeats for as long as the sound lasts." } else { "It goes by once, and a longer sound goes on without it." }.into());
    says.join(" ")
}

impl StageSwitch {
    /// The movements there are at `now`, the app's own first, each as it goes on the sound chosen.
    /// Looked at when the sentences are.
    pub fn movements(&mut self, now: Instant) -> Vec<Movement> {
        self.sentence.look(now);
        let of = usize::from(self.sentence.is_woven());
        self.sentence.movements.rows.iter().map(|row| row[of].clone()).collect()
    }

    pub fn movement(&self) -> Option<&str> {
        self.sentence.movements.chosen.as_deref()
    }

    /// How far the movement goes, 0 to 1.
    pub fn movement_depth(&self) -> f64 {
        self.sentence.movements.depth
    }

    /// Choose the movement `name`, or none. A sound that plays goes on where it is and moves by the new
    /// one from its top. One that cannot be played leaves the choice as it was.
    pub fn choose_movement(&mut self, name: Option<&str>) -> Result<(), String> {
        let before = std::mem::replace(&mut self.sentence.movements.chosen, name.map(str::to_owned));
        if !self.sentence_runs() || self.sentence_ends_by_itself() || before.as_deref() == name {
            return Ok(());
        }
        self.sentence.policy(false).and_then(|p| self.update_running_policy(p)).inspect_err(|why| {
            tracing::warn!("the movement {name:?} was not taken up: {why}");
            self.sentence.movements.chosen = before;
        })
    }

    /// Keep `e` in the player's folder. Its name gets a number where it is taken. Gives the name.
    pub fn keep_movement(&mut self, e: Expression) -> Result<String, String> {
        let store = self.sentence.movements.store.as_ref().ok_or("There is no folder to keep a movement in.")?;
        let taken = expression::names(Some(store));
        let mut names = std::iter::once(e.name.clone()).chain((2..).map(|n| format!("{} {n}", e.name)));
        let name = names.find(|name| !taken.iter().any(|t| t.eq_ignore_ascii_case(name))).unwrap_or_default();
        store.save_new(&Expression { name: name.clone(), ..e }).map_err(|why| {
            tracing::warn!("a movement was not kept: {why}");
            format!("The movement was not kept: {why}.")
        })?;
        tracing::info!("a movement is kept as {name:?}");
        // The list looks at its folder once a second. This one is wanted in it now.
        self.sentence.looked = None;
        Ok(name)
    }

    /// Set how far the movement goes. A sound that plays follows from its next tick.
    pub fn turn_movement(&mut self, depth: f64) {
        let m = &mut self.sentence.movements;
        if std::mem::replace(&mut m.depth, depth) != depth && m.chosen.is_some() && self.sentence_runs() && !self.sentence_ends_by_itself() {
            self.move_running_movement(GestureMove { depth: Some(depth), ..Default::default() });
        }
    }
}
