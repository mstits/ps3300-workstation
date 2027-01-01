//! Who may drive the synth: one lease at a time.
//!
//! An MCP session that makes sound or changes the patch holds the lease.
//! The first such call takes it when nobody holds it, and every later call
//! of the same session keeps it. Another session is refused, with the
//! holder named, until the lease lapses ([`LEASE_IDLE`] after its last use,
//! counted from the end of the sound that use started) or the holder
//! releases it. Read-only calls and the panic never need it.
//!
//! The workstation window always wins. Any action taken there ends the
//! lease at once, and the session that lost it is refused, with a notice,
//! until it asks for control again explicitly. So an agent learns
//! that the person at the keys took over instead of silently taking the
//! synth back on its next call.
//!
//! What an agent has under way is kept apart from the lease: its jobs and
//! takes, its trajectory or MIDI file and the keys it struck. A window
//! action stops those too, held lease or not, and leaves what the window
//! started alone ([`Lease::window_acts`]). One thing outlives a touch: a
//! MIDI file that writes no knob.
//!
//! Times are passed in, so the rules are tested without waiting.

use std::collections::VecDeque;
use std::fmt;
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use serde::Serialize;

/// How long a lease stays with an idle holder.
pub const LEASE_IDLE: Duration = Duration::from_secs(120);
/// Sessions remembered as displaced by the window, newest kept.
const DISPLACED_KEPT: usize = 16;

/// A session asking for control: a number unique in this process and the
/// name shown to others.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Claimant {
    pub id: u64,
    pub label: String,
}

#[derive(Debug, Clone)]
struct Held {
    id: u64,
    label: String,
    explicit: bool,
    since: Instant,
    last_used: Instant,
    /// When the sound the holder last started should be over.
    busy_until: Instant,
}

impl Held {
    fn lapses_at(&self, idle: Duration) -> Instant {
        self.last_used.max(self.busy_until) + idle
    }
}

#[derive(Debug, Clone)]
struct Displaced {
    id: u64,
    what: String,
    at: Instant,
}

/// Why a session may not make sound or change the patch now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// Another session holds the lease.
    HeldBy { holder: String, idle_s: u64, lapses_in_s: u64 },
    /// The window took control from this session; it has not asked for it back.
    TakenByWindow { what: String, secs_ago: u64 },
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Refusal::HeldBy { holder, idle_s, lapses_in_s } => write!(
                f,
                "{holder} has control of the synth (last used {idle_s} s ago; the lease lapses in {lapses_in_s} s if it stays \
                 idle, sooner if they call release_control or someone uses the workstation window). Nothing was played or \
                 changed. Read-only tools and stop_trajectory_and_panic still work."
            ),
            Refusal::TakenByWindow { what, secs_ago } => write!(
                f,
                "the person at the workstation took control {secs_ago} s ago ({what}), which ended this session's lease. \
                 Nothing was played or changed. Call acquire_control when they are done to take it back."
            ),
        }
    }
}

/// What a successful claim did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Claim {
    /// The session did not hold the lease before this call.
    Taken,
    /// The session already held it.
    Kept,
}

/// The lease as status reports show it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LeaseStatus {
    pub holder: String,
    pub holder_id: u64,
    /// Taken with acquire_control rather than by a first call.
    pub explicit: bool,
    pub held_s: u64,
    pub idle_s: u64,
    /// Seconds until it lapses if nothing else is played or changed.
    pub lapses_in_s: u64,
}

/// The last time the window took control from a session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WindowTakeover {
    pub from: String,
    pub what: String,
    pub secs_ago: u64,
}

/// An agent's job, take or call, under way until this drops ([`crate::Engine::begin_work`]).
#[derive(Debug)]
pub struct Work {
    _alive: Arc<()>,
}

/// The trajectory or MIDI file playing: the playback epoch or generation it started in, so one
/// that has been replaced or stopped is never taken for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Playing {
    Trajectory(u64),
    MidiFile { generation: u64, moves_knobs: bool },
}

/// What a window action ended.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WindowAct {
    /// The session that lost control or whose playing stopped, by name. `None` when no agent held
    /// control or had anything under way that this action ends.
    pub from: Option<String>,
    /// What stopped, to start a sentence with.
    pub stopped: Option<&'static str>,
    /// The session's MIDI file, which writes no knob, plays on.
    pub plays_on: bool,
}

#[derive(Debug, Clone)]
pub struct Lease {
    idle: Duration,
    held: Option<Held>,
    // Even another implicit claim at the same instant supersedes a pending launch.
    claim_generation: u64,
    displaced: VecDeque<Displaced>,
    last_takeover: Option<(String, String, Instant)>,
    /// Agents' jobs, takes and calls, each until its [`Work`] drops.
    working: Vec<(Weak<()>, Claimant)>,
    /// The last playback an agent started.
    playing: Option<(Playing, Claimant)>,
    /// Keys agents struck.
    struck: Vec<Struck>,
}

/// Keys an agent struck: they sound until `until`, or until a PANIC moves the count from `panics`.
#[derive(Debug, Clone)]
struct Struck {
    until: Instant,
    panics: u64,
    who: Claimant,
}

impl Struck {
    fn sounds(&self, panics: u64, now: Instant) -> bool {
        self.panics == panics && now < self.until
    }
}

impl Default for Lease {
    fn default() -> Self {
        Self::new(LEASE_IDLE)
    }
}

fn secs(d: Duration) -> u64 {
    d.as_secs()
}

impl Lease {
    pub fn new(idle: Duration) -> Self {
        Self {
            idle,
            held: None,
            claim_generation: 0,
            displaced: VecDeque::new(),
            last_takeover: None,
            working: Vec::new(),
            playing: None,
            struck: Vec::new(),
        }
    }

    pub(crate) fn begin_work(&mut self, who: &Claimant) -> Work {
        let alive = Arc::new(());
        self.working.retain(|(w, _)| w.strong_count() > 0);
        self.working.push((Arc::downgrade(&alive), who.clone()));
        Work { _alive: alive }
    }

    /// Whether a job, take or call of an agent's goes on, or `playing` is what one started.
    pub(crate) fn agent_at_work(&self, playing: Option<Playing>) -> bool {
        self.working.iter().any(|(w, _)| w.strong_count() > 0) || (playing.is_some() && self.playing.as_ref().map(|p| p.0) == playing)
    }

    /// `who` started `playing`.
    pub(crate) fn plays(&mut self, who: &Claimant, playing: Playing) {
        self.playing = Some((playing, who.clone()));
    }

    /// `who` struck keys that come up at `until`, or at the PANIC after the `panics` there were.
    pub(crate) fn strikes(&mut self, who: &Claimant, until: Instant, panics: u64, now: Instant) {
        self.struck.retain(|s| s.sounds(panics, now));
        self.struck.push(Struck { until, panics, who: who.clone() });
    }

    /// The window was used while `playing` played and after `panics` PANICs. Ends any lease and
    /// whatever agents have under way, but with `notes_go_on` a MIDI file that writes no knob is
    /// left playing when it is all there is. The caller stops the sound when `stopped` says so. An
    /// agent whose work ended, or whose file plays on, must ask again as one that lost its lease
    /// must.
    pub(crate) fn window_acts(&mut self, what: &str, playing: Option<Playing>, panics: u64, notes_go_on: bool, now: Instant) -> WindowAct {
        let holder = self.window_action(what, now);
        self.working.retain(|(w, _)| w.strong_count() > 0);
        self.struck.retain(|s| s.sounds(panics, now));
        self.playing = self.playing.take().filter(|(p, _)| Some(*p) == playing);
        let file = self.playing.clone();
        let busy = !self.working.is_empty() || !self.struck.is_empty();
        let notes_only = matches!(file, Some((Playing::MidiFile { moves_knobs: false, .. }, _)));
        if let Some((_, who)) = file.as_ref().filter(|_| notes_go_on && notes_only && !busy) {
            let newly = self.displace(who, what, now);
            return WindowAct { from: holder.or(newly.then(|| who.label.clone())), stopped: None, plays_on: true };
        }
        let stopped = if file.is_some() || !self.struck.is_empty() {
            Some("The music")
        } else {
            busy.then_some("The agent's work")
        };
        let mut from = holder;
        self.playing = None;
        let working = std::mem::take(&mut self.working).into_iter().map(|(_, who)| who);
        let struck = std::mem::take(&mut self.struck).into_iter().map(|s| s.who);
        for who in file.map(|(_, who)| who).into_iter().chain(working).chain(struck) {
            self.displace(&who, what, now);
            from.get_or_insert(who.label);
        }
        WindowAct { from, stopped, plays_on: false }
    }

    /// `who` is refused until it asks again. False when it already was.
    fn displace(&mut self, who: &Claimant, what: &str, now: Instant) -> bool {
        if self.displaced.iter().any(|d| d.id == who.id) {
            return false;
        }
        if self.displaced.len() >= DISPLACED_KEPT {
            self.displaced.pop_front();
        }
        self.displaced.push_back(Displaced { id: who.id, what: what.to_string(), at: now });
        self.last_takeover = Some((who.label.clone(), what.to_string(), now));
        true
    }

    pub fn idle_limit(&self) -> Duration {
        self.idle
    }

    fn expire(&mut self, now: Instant) {
        if self.held.as_ref().is_some_and(|h| now >= h.lapses_at(self.idle)) {
            self.held = None;
        }
    }

    /// Whether `who` may make sound or change the patch now, without taking
    /// anything. An explicit request ignores an earlier takeover by the window.
    pub fn check(&mut self, who: &Claimant, explicit: bool, now: Instant) -> Result<(), Refusal> {
        self.expire(now);
        match &self.held {
            Some(h) if h.id == who.id => return Ok(()),
            Some(h) => {
                return Err(Refusal::HeldBy {
                    holder: h.label.clone(),
                    idle_s: secs(now.saturating_duration_since(h.last_used)),
                    lapses_in_s: secs(h.lapses_at(self.idle).saturating_duration_since(now)),
                });
            }
            None => {}
        }
        if !explicit && let Some(d) = self.displaced.iter().find(|d| d.id == who.id) {
            return Err(Refusal::TakenByWindow { what: d.what.clone(), secs_ago: secs(now.saturating_duration_since(d.at)) });
        }
        Ok(())
    }

    /// Take or keep the lease for `who`. `busy` is how long the sound this
    /// call starts lasts; the idle time counts from its end.
    pub fn claim(&mut self, who: &Claimant, explicit: bool, busy: Duration, now: Instant) -> Result<Claim, Refusal> {
        self.check(who, explicit, now)?;
        self.claim_generation = self.claim_generation.wrapping_add(1);
        if explicit {
            self.displaced.retain(|d| d.id != who.id);
        }
        match &mut self.held {
            Some(h) => {
                h.last_used = now;
                h.busy_until = h.busy_until.max(now + busy);
                h.explicit |= explicit;
                h.label.clone_from(&who.label);
                Ok(Claim::Kept)
            }
            None => {
                self.held =
                    Some(Held { id: who.id, label: who.label.clone(), explicit, since: now, last_used: now, busy_until: now + busy });
                Ok(Claim::Taken)
            }
        }
    }

    pub(crate) fn claim_for_launch(&mut self, who: &Claimant, busy: Duration, now: Instant) -> Result<Option<u64>, Refusal> {
        let claim = self.claim(who, false, busy, now)?;
        Ok((claim == Claim::Taken).then_some(self.claim_generation))
    }

    pub(crate) fn undo_launch_claim(&mut self, id: u64, token: u64, now: Instant) -> bool {
        self.claim_generation == token
            && self.held.as_ref().is_some_and(|held| !held.explicit)
            && self.release(id, now)
    }

    /// Give the lease up if `id` holds it. True when it did.
    pub fn release(&mut self, id: u64, now: Instant) -> bool {
        self.expire(now);
        if self.held.as_ref().is_some_and(|h| h.id == id) {
            self.held = None;
            true
        } else {
            false
        }
    }

    /// The window was used (`what` says how). Ends any lease and returns the
    /// holder's name; that session is refused until it asks again explicitly.
    pub fn window_action(&mut self, what: &str, now: Instant) -> Option<String> {
        self.expire(now);
        let h = self.held.take()?;
        self.displaced.retain(|d| d.id != h.id);
        self.displace(&Claimant { id: h.id, label: h.label.clone() }, what, now);
        Some(h.label)
    }

    pub fn status(&mut self, now: Instant) -> Option<LeaseStatus> {
        self.expire(now);
        self.held.as_ref().map(|h| LeaseStatus {
            holder: h.label.clone(),
            holder_id: h.id,
            explicit: h.explicit,
            held_s: secs(now.saturating_duration_since(h.since)),
            idle_s: secs(now.saturating_duration_since(h.last_used)),
            lapses_in_s: secs(h.lapses_at(self.idle).saturating_duration_since(now)),
        })
    }

    pub fn last_takeover(&self, now: Instant) -> Option<WindowTakeover> {
        self.last_takeover.as_ref().map(|(from, what, at)| WindowTakeover {
            from: from.clone(),
            what: what.clone(),
            secs_ago: secs(now.saturating_duration_since(*at)),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn who(id: u64) -> Claimant {
        Claimant { id, label: format!("MCP session {id}") }
    }

    const S: Duration = Duration::from_secs(1);

    #[test]
    fn the_first_call_takes_the_lease_and_another_session_is_refused_by_name() {
        let t0 = Instant::now();
        let mut l = Lease::new(120 * S);
        assert_eq!(l.claim(&who(1), false, Duration::ZERO, t0), Ok(Claim::Taken));
        assert_eq!(l.claim(&who(1), false, Duration::ZERO, t0 + S), Ok(Claim::Kept));
        let refused = l.claim(&who(2), false, Duration::ZERO, t0 + 2 * S).unwrap_err();
        assert!(matches!(&refused, Refusal::HeldBy { holder, idle_s: 1, lapses_in_s: 119 } if holder == "MCP session 1"), "{refused:?}");
        assert!(refused.to_string().contains("MCP session 1 has control"), "{refused}");
        assert!(l.claim(&who(2), true, Duration::ZERO, t0 + 2 * S).is_err(), "asking explicitly does not take it from a holder");
    }

    #[test]
    fn an_idle_lease_lapses_counted_from_the_end_of_its_sound() {
        let t0 = Instant::now();
        let mut l = Lease::new(120 * S);
        l.claim(&who(1), false, 30 * S, t0).unwrap();
        assert!(l.claim(&who(2), false, Duration::ZERO, t0 + 149 * S).is_err(), "30 s of sound, then 119 s idle");
        assert_eq!(l.claim(&who(2), false, Duration::ZERO, t0 + 150 * S), Ok(Claim::Taken));
        assert_eq!(l.status(t0 + 150 * S).unwrap().holder_id, 2);
    }

    #[test]
    fn launch_claim_rollback_preserves_renewals_and_replacement_leases() {
        let now = Instant::now();
        let mut lease = Lease::new(120 * S);
        let launch = |lease: &mut Lease| lease.claim_for_launch(&who(1), S, now).unwrap();
        let first = launch(&mut lease).unwrap();
        assert_eq!(launch(&mut lease), None);
        assert!(!lease.undo_launch_claim(1, first, now), "same-instant renewal");
        assert!(lease.release(1, now));

        for explicit in [false, true] {
            let token = launch(&mut lease).unwrap();
            assert_eq!(lease.claim(&who(1), explicit, S, now), Ok(Claim::Kept));
            assert!(!lease.undo_launch_claim(1, token, now));
            assert_eq!(lease.status(now).unwrap().explicit, explicit);
            assert!(lease.release(1, now));
        }

        let old = launch(&mut lease).unwrap();
        assert!(lease.release(1, now));
        let current = launch(&mut lease).unwrap();
        assert!(!lease.undo_launch_claim(1, old, now), "same session reacquired");
        assert!(!lease.undo_launch_claim(2, current, now), "wrong owner");
        assert!(lease.window_action("Undo", now).is_some());
        assert!(!lease.undo_launch_claim(1, current, now));
        assert!(matches!(lease.check(&who(1), false, now), Err(Refusal::TakenByWindow { .. })));
        assert_eq!(lease.claim(&who(1), true, S, now), Ok(Claim::Taken));
        assert_eq!(launch(&mut lease), None);
        assert!(lease.status(now).unwrap().explicit);
        assert!(lease.release(1, now));
        let other = lease.claim_for_launch(&who(2), Duration::ZERO, now).unwrap().unwrap();
        assert!(!lease.undo_launch_claim(1, current, now));
        assert_eq!(lease.status(now).unwrap().holder_id, 2);
        assert!(!lease.undo_launch_claim(2, other, now + 121 * S), "expired");
    }

    #[test]
    fn release_frees_it_for_the_next_session_and_only_the_holder_can_release() {
        let t0 = Instant::now();
        let mut l = Lease::new(120 * S);
        l.claim(&who(1), false, Duration::ZERO, t0).unwrap();
        assert!(!l.release(2, t0), "not the holder");
        assert!(l.release(1, t0));
        assert_eq!(l.claim(&who(2), false, Duration::ZERO, t0), Ok(Claim::Taken));
    }

    #[test]
    fn the_window_ends_the_lease_and_the_holder_must_ask_again() {
        let t0 = Instant::now();
        let mut l = Lease::new(120 * S);
        l.claim(&who(1), false, Duration::ZERO, t0).unwrap();
        assert_eq!(l.window_action("Undo", t0 + S).as_deref(), Some("MCP session 1"));
        assert!(l.status(t0 + S).is_none());
        let refused = l.claim(&who(1), false, Duration::ZERO, t0 + 3 * S).unwrap_err();
        assert_eq!(refused, Refusal::TakenByWindow { what: "Undo".into(), secs_ago: 2 });
        assert!(refused.to_string().contains("acquire_control"), "{refused}");
        assert_eq!(l.claim(&who(2), false, Duration::ZERO, t0 + 3 * S), Ok(Claim::Taken), "another session is not held back");
        l.release(2, t0 + 3 * S);
        assert_eq!(l.claim(&who(1), true, Duration::ZERO, t0 + 4 * S), Ok(Claim::Taken), "explicit takes it back");
        assert_eq!(l.claim(&who(1), false, Duration::ZERO, t0 + 5 * S), Ok(Claim::Kept), "and the notice is spent");
        assert_eq!(l.last_takeover(t0 + 5 * S).unwrap(), WindowTakeover { from: "MCP session 1".into(), what: "Undo".into(), secs_ago: 4 });
        assert_eq!(l.window_action("PANIC", t0 + 6 * S).as_deref(), Some("MCP session 1"));
        assert_eq!(l.window_action("PANIC", t0 + 6 * S), None, "nobody holds it now");
    }
}
