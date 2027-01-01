//! "Follow my humming": the movement a change brings with it.
//!
//! The movement is the gesture of a policy run (`ps3300_core::policy::PolicyGesture`), and the run
//! is started where every run is ([`Ps3300McpServer::start_policy_on`]). Nothing here writes a knob
//! of its own. A panel left alone is not among the gesture's panels, so the run has no way to send
//! it anything.
//!
//! What ends it, besides what ends every run (its length, Stop, cancel_job, PANIC, a lost
//! connection, a file or a trajectory starting, the window taking control):
//!
//! - the way back, an undo and a redo. Each waits until the synth has its exact values again, since
//!   a sound taken in the middle of a movement has the filter where the movement had it;
//! - another movement asked for, which takes its place. One that could not start, as when the governor
//!   has no room for it, leaves this one playing.
//!
//! The person's own knob, key page or Stop reaches the run as it reaches any other.

use ps3300_core::policy::{Policy, PolicySpec, field_name};

use super::*;
use crate::policy_tools::DEFAULT_POLICY_S;

/// How long an operation waits for a movement to put its controls back. A run ends at its next
/// tick, 10 ms, and its 10-bit return takes at most ten more.
const OVER_WITHIN: Duration = Duration::from_secs(2);

/// How often it looks.
const LOOK_EVERY: Duration = Duration::from_millis(5);

/// A movement by name, and how far it goes.
#[derive(Debug, Clone, PartialEq)]
pub struct Follow {
    pub name: String,
    /// 0 (not at all) to 1 (as far as it was made). None is 1.
    pub depth: Option<f64>,
}

impl Follow {
    /// "Rising hum", or "Rising hum, 0.5" for half as deep: no movement has a comma in its name.
    /// `known` are the names there are, whose capitals a caller need not know.
    fn read(said: &str, known: &[String]) -> Result<Self, String> {
        let (name, depth) = match said.rsplit_once(',') {
            None => (said, None),
            Some((name, deep)) => {
                let depth = deep.trim().parse().map_err(|_| format!("follow {said:?} does not name a movement and how deep, 0 to 1, as \"Rising hum, 0.5\" does"))?;
                (name, Some(depth))
            }
        };
        let name = name.trim();
        let name = known.iter().find(|k| k.eq_ignore_ascii_case(name)).map_or(name, String::as_str);
        Ok(Self { name: name.to_string(), depth })
    }
}

/// One control a movement moves, on the sound it plays on.
#[derive(Debug, Clone, PartialEq)]
pub struct Swing {
    /// The control, from the lowest it is sent to the highest.
    pub reach: Move,
    /// Where it stands, and where it is put back.
    pub stands_at: u8,
}

/// What follows a movement, worked out on the sound the change leaves.
#[derive(Debug, Clone, PartialEq)]
pub struct Following {
    pub follow: Follow,
    /// LEFT, CENTER, RIGHT.
    pub panels: [bool; 3],
    pub controls: Vec<Swing>,
    /// The job that plays it, once one does.
    pub job: Option<String>,
    /// It played and is over.
    pub over: bool,
}

impl Following {
    /// "LEFT and CENTER follow Rising hum".
    fn says(&self) -> String {
        let on: Vec<&str> = (0..3).filter(|&i| self.panels[i]).map(|i| PANEL_NAMES[i]).collect();
        let verb = if on.len() == 1 { "follows" } else { "follow" };
        let deep = self.follow.depth.filter(|d| *d != 1.0).map(|d| format!(", {:.0} % as deep", d * 100.0)).unwrap_or_default();
        format!("{} {verb} {}{deep}", parts::list_words(&on), self.follow.name)
    }

    /// The movement as a tool reports it, in the units a patch takes.
    fn json(&self) -> Value {
        let row = |s: &Swing| {
            let m = &s.reach;
            json!({ "control": m.field(), "panel": m.place(), "stands_at": m.value(s.stands_at), "lowest": m.value(m.from), "highest": m.value(m.to) })
        };
        let mut v = json!({
            "movement": self.follow.name,
            "depth": self.follow.depth.unwrap_or(1.0),
            "panels": (1..=3).filter(|p| self.panels[p - 1]).collect::<Vec<_>>(),
            "controls": self.controls.iter().map(row).collect::<Vec<_>>(),
            "plays": format!("From its top with the first key down, for {DEFAULT_POLICY_S} s or until it is stopped. Then these controls stand where they stood."),
        });
        if let Some(job) = &self.job {
            v["job_id"] = json!(job);
        }
        v
    }
}

/// The movement a change started, as the desk knows it.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Playing {
    pub(super) name: String,
    job: String,
    /// Whose idea it was: "you", or the assistant's name.
    by: String,
    /// It was asked for with no change of the sound, so taking it back is a step of its own.
    alone: bool,
    /// The place in the undo history it began at.
    since: u64,
    /// The synth's own copy of the sound it began on.
    image: Option<ProgramImage>,
    /// One of the operations here ended it, and has not said so yet.
    ended: bool,
}

impl Ask {
    /// Whether it asks for a movement and leaves every knob where it is.
    fn only_moves(&self) -> bool {
        self.follow.is_some() && self.patch.is_empty() && !self.clear_cables && !self.store_as_reference
    }
}

impl Desk {
    /// Whose idea the movement was that the last change brought.
    pub(super) fn playing_by(&self) -> Option<String> {
        self.papers().playing.as_ref().map(|p| p.by.clone())
    }

    /// The synth's own copy of `rest`, the sound under the movement that plays: as it stood when the
    /// movement began, with what somebody moved since on its step.
    pub(super) fn copy_under(&self, rest: &HardwarePatch) -> Option<ProgramImage> {
        let mut image = self.papers().playing.as_ref()?.image.clone()?;
        let as_set = ProgramImage::from_patch(rest);
        for (target, cc) in every_control().filter(|&(target, cc)| image.cc(target, cc) != as_set.cc(target, cc)).collect::<Vec<_>>() {
            as_set.ten_bit(target, cc).map(|x| image.set_ten_bit(target, cc, x));
        }
        Some(image)
    }
}

impl Change {
    /// The movement as a tool reports it, for a change that has one.
    pub(crate) fn follow_json(&self) -> Option<Value> {
        self.follows.as_ref().map(Following::json)
    }
}

/// What `changes`, in words, and who `follows`, as one sentence.
pub(super) fn beside_the_change(changes: Option<String>, follows: Option<&Following>) -> String {
    let (follows, over) = match follows {
        Some(f) if f.over => (None, Some(format!("{} is over", f.follow.name))),
        Some(f) => (Some(f.says()), None),
        None => (None, None),
    };
    let one = changes.into_iter().chain(follows).collect::<Vec<_>>().join(", and ");
    let said: Vec<String> = (!one.is_empty()).then_some(one).into_iter().chain(over).collect();
    format!("{}.", said.join(". "))
}

impl Ps3300McpServer {
    /// The movement `said` names, checked: there is one, and it goes that deep.
    pub(super) fn follow_of(&self, said: &str, leave: [bool; 3]) -> Result<Follow, String> {
        let follow = Follow::read(said, &ps3300_core::expression::names(self.policy_files().expressions))?;
        self.movement(&follow, leave)?;
        Ok(follow)
    }

    /// The run that plays `follow` on the panels that are not left alone, and those panels.
    pub(super) fn movement(&self, follow: &Follow, leave: [bool; 3]) -> Result<(Policy, [bool; 3]), String> {
        let on = self.stays_put(leave).map(|stays| !stays);
        if on == [false; 3] {
            return Err(format!("Every panel stays as it is, so nothing can follow {}", follow.name));
        }
        let mut gesture = json!({ "expression": follow.name });
        if on != [true; 3] {
            gesture["panels"] = json!((1..=3).filter(|p| on[p - 1]).collect::<Vec<_>>());
        }
        if let Some(depth) = follow.depth {
            gesture["depth"] = json!(depth);
        }
        let spec: PolicySpec = serde_json::from_value(json!({ "name": follow.name, "gesture": gesture })).map_err(|e| e.to_string())?;
        Ok((Policy::with_files(spec, self.policy_files())?, on))
    }

    /// Make the change `ask` and start its movement on the sound it leaves. Err, with nothing
    /// changed, for every reason the run could not start.
    pub(super) fn make_and_follow(&self, ask: &Ask, follow: &Follow) -> Result<Change, String> {
        // What the governor says ends its own sentence.
        let unchanged = |why: String| format!("{}. Nothing was changed.", why.trim_end_matches('.'));
        let (policy, panels) = self.movement(follow, ask.leave).map_err(unchanged)?;
        // The first level it sends would end A/B, and the sound A/B set aside is known to a step only.
        if self.engine().read(SynthEngineState::showing_stored) {
            tracing::warn!("{} is not followed: the stored sound plays", follow.name);
            return Err(unchanged(STORED.into()));
        }
        // Before the movement that plays gives way, so that it plays on where this one cannot.
        let room = || if self.principal().is_window() { Ok(()) } else { self.fits_sound(Duration::from_secs_f64(DEFAULT_POLICY_S)) };
        if let Err(e) = self.could_start_policy_on(&policy).and_then(|()| room()) {
            tracing::warn!("{} is not followed: {e}", follow.name);
            return Err(unchanged(format!("{} cannot play: {e}", follow.name)));
        }
        let by = self.change_desk.asked().filter(|a| a.ask == *ask).map_or_else(|| self.who(), |a| a.by);
        self.end_movement("another movement took its place");
        let before = self.take_ended().map(|p| p.name);
        let no_knob_changed = |why: String| match &before {
            Some(name) => format!("{}. {name} was stopped for it, and no knob was changed.", why.trim_end_matches('.')),
            None => unchanged(why),
        };
        let mut made = None;
        let started = self.start_policy_on(policy.clone(), None, Duration::from_secs_f64(DEFAULT_POLICY_S), || {
            let change = if ask.only_moves() { Ok(self.nothing_but_the_movement(ask)) } else { self.make(ask) };
            let (since, image) = (self.engine().read(|s| s.history.revision()), self.engine().image_on_synth());
            made = Some(change.map(|change| {
                let follows = Some(self.engine().read(|s| following(follow, &policy, panels, s)));
                (Change { follows, ..change }, since, image)
            }));
        });
        let job = started.map_err(|e| {
            tracing::warn!("{} is not followed: {e}", follow.name);
            let why = format!("{} cannot play: {e}", follow.name);
            match (&made, &before) {
                (None, _) => no_knob_changed(why),
                // The error says itself that the change was made.
                (Some(_), Some(name)) => format!("{why}. {name} was stopped for it."),
                (Some(_), None) => why,
            }
        })?;
        let (mut change, since, image) = made.unwrap_or_else(|| Err("The change was not made".into())).map_err(|e| {
            tracing::warn!("{} is not followed: {e}", follow.name);
            self.stop_window_policy(&job, "the change it came with was refused");
            no_knob_changed(e)
        })?;
        if let Some(name) = before {
            change.beside.insert(0, format!("{name} was stopped for it."));
        }
        if let Some(f) = &mut change.follows {
            f.job = Some(job.clone());
        }
        let playing = Playing { name: follow.name.clone(), job, by, alone: change.moves.is_empty(), since, image, ended: false };
        self.change_desk.change(|p| p.playing = Some(playing));
        self.asked(ask, &change);
        Ok(change)
    }

    /// A movement asked for with no change of the sound: what stays, in words.
    fn nothing_but_the_movement(&self, ask: &Ask) -> Change {
        Change { stays: Self::what_stays(ask, self.stays_put(ask.leave), &[], &[]), done: true, ..Default::default() }
    }

    /// The way back from a movement that came with no change of the sound: it stops, and that is
    /// all. None when none plays.
    pub(super) fn only_the_movement_goes(&self) -> Option<Change> {
        let (name, _) = self.stop_movement(RETURN)?;
        Some(Change { beside: vec![format!("{name} was stopped, and the sound is as it was before it.")], done: true, ..Default::default() })
    }

    /// The name of the movement a change started, while it plays.
    pub fn follows(&self) -> Option<String> {
        let playing = self.change_desk.papers().playing.clone()?;
        self.window_policy_ended(&playing.job).is_none().then_some(playing.name)
    }

    /// Ask the movement a change started to stop, for `why`. Its name, if one played.
    fn ask_to_end(&self, why: &str) -> Option<String> {
        let name = self.follows()?;
        let job = self.change_desk.papers().playing.as_ref().map(|p| p.job.clone())?;
        self.stop_window_policy(&job, why);
        self.change_desk.change(|p| {
            if let Some(p) = p.playing.as_mut().filter(|p| p.job == job) {
                p.ended = true;
            }
        });
        tracing::info!("{} stopped {name}: {why}", self.who());
        Some(name)
    }

    /// Whether the movement is over and the synth has its exact values again.
    fn has_ended(&self) -> bool {
        self.follows().is_none() && self.run_still_lives().is_none()
    }

    /// Stop the movement a change started, for `why`, and wait until every control it moved is where
    /// it stood. Its name, if one played.
    pub fn end_movement(&self, why: &str) -> Option<String> {
        let name = self.ask_to_end(why)?;
        let until = Instant::now() + OVER_WITHIN;
        while !self.has_ended() && Instant::now() < until {
            std::thread::sleep(LOOK_EVERY);
        }
        Some(name)
    }

    /// `what` for a call. It may wait for a movement to end, which must not hold up the other
    /// sessions.
    pub(crate) async fn off_the_runtime<T: Send + 'static>(&self, what: impl FnOnce(&Self) -> Result<T, String> + Send + 'static) -> Result<T, String> {
        let session = self.clone();
        crate::jobs::blocking(move || what(&session)).await.unwrap_or_else(|e| Err(format!("it broke off: {e}")))
    }

    /// The movement one of the operations ended and has not told of. Told once.
    pub(super) fn take_ended(&self) -> Option<Playing> {
        self.change_desk.papers().playing.take_if(|p| p.ended)
    }

    fn stop_and_forget(&self, why: &str) -> Option<Playing> {
        self.end_movement(why);
        let ended = self.take_ended()?;
        if ended.alone {
            // It leaves nothing on the desk to speak of.
            self.change_desk.change(|p| drop(p.asked.take_if(|a| a.change.done && a.change.follows.is_some())));
        }
        Some(ended)
    }

    /// Stop the movement for `why` and leave the change that came with it. Returns its name, and
    /// whether it came with none.
    pub fn stop_movement(&self, why: &str) -> Option<(String, bool)> {
        self.stop_and_forget(why).map(|p| (p.name, p.alone))
    }

    /// Stop the movement before an undo (`back`) or a redo of `steps`, which would otherwise be
    /// taken from where the movement has the knobs. Returns its name, and the steps still to take in
    /// the history: one asked for alone is a step by itself, older than the edits made since.
    pub fn clear_for_a_step(&self, back: bool, steps: u8) -> (Option<String>, u8) {
        let Some(ended) = self.stop_and_forget(if back { "an undo" } else { "a redo" }) else { return (None, steps) };
        let newer = self.engine().read(|s| s.history.revision()).wrapping_sub(ended.since);
        let counts = back && ended.alone && u64::from(steps) > newer;
        (Some(ended.name), if counts { steps - 1 } else { steps })
    }
}

/// What `policy` moves on `panels` of the sound `s`, but for what the person keeps as it is.
pub(super) fn following(follow: &Follow, policy: &Policy, panels: [bool; 3], s: &SynthEngineState) -> Following {
    let plan = policy.plan_on(&s.run_view());
    let swing = |target: CcTarget, cc: u8| {
        let row = &plan["gesture"]["controls"][field_name(target, cc)];
        let at = |key: &str| row[key].as_f64().map(|v| v.round() as u8);
        let (stands_at, from, to) = (at("stands_at")?, at("lowest")?, at("highest")?);
        let moves = (from, to) != (stands_at, stands_at) && !s.hands.pinned(target, cc);
        moves.then_some(Swing { reach: Move { target, cc, part: Part::of(target, cc)?, from, to }, stands_at })
    };
    let mut controls: Vec<Swing> = every_control().filter_map(|(target, cc)| swing(target, cc)).collect();
    controls.sort_by_key(|c| c.reach.panel());
    Following { follow: follow.clone(), panels, controls, job: None, over: false }
}

#[cfg(test)]
mod request_tests;
