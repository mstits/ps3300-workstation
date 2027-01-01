//! A single reply to a musician's explicitly copied brief. The inbox has
//! no transport, engine handle, control lease or ability to start a job.
use ps3300_core::hardware::HardwarePatch;
use ps3300_midi::Engine;
use rmcp::schemars::{self, JsonSchema};
use serde::Deserialize;
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

const LIFETIME: Duration = Duration::from_secs(600);

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Proposal {
    /// The single-use invitation copied from the open Sound idea window.
    ticket: String,
    /// What to listen for, one line of printable ASCII, up to 120 characters.
    pub listen: String,
    /// Filter targets for LEFT, CENTER, RIGHT in Hz at the brief's key, 300 to 9000.
    pub cutoff_hz: [f64; 3],
    /// Attack times in ms, 10 to 1200.
    pub attack_ms: [f64; 3],
    /// Decay targets in ms at sustain zero, 150 to 5500.
    pub decay_ms: [f64; 3],
    /// Sustain knobs, 0 to 1.
    pub sustain: [f64; 3],
    /// Release times in ms, 20 to 1500.
    pub release_ms: [f64; 3],
}

impl Proposal {
    fn validate(&self) -> Result<(), &'static str> {
        if self.listen.trim().is_empty()
            || self.listen.len() > 120
            || !self.listen.bytes().all(|x| (32..=126).contains(&x))
        {
            return Err("Use one line of printable ASCII for listen, up to 120 characters.");
        }
        for (values, range, why) in [
            (
                self.cutoff_hz,
                300.0..=9000.,
                "cutoff_hz outside 300 to 9000",
            ),
            (self.attack_ms, 10.0..=1200., "attack_ms outside 10 to 1200"),
            (self.decay_ms, 150.0..=5500., "decay_ms outside 150 to 5500"),
            (self.sustain, 0.0..=1., "sustain outside 0 to 1"),
            (
                self.release_ms,
                20.0..=1500.,
                "release_ms outside 20 to 1500",
            ),
        ] {
            if !values.into_iter().all(|v| range.contains(&v)) {
                return Err(why);
            }
        }
        Ok(())
    }
}

#[derive(Clone)]
struct Base {
    live: HardwarePatch,
    route: u64,
    panics: u64,
    expires: Instant,
}

impl Base {
    fn matches_panel(&self, engine: &Engine, live: &HardwarePatch) -> bool {
        Instant::now() < self.expires
            && self.route == engine.route_generation()
            && self.panics == engine.panic_count()
            && self.live == *live
    }
}

struct Slot {
    ticket: String,
    base: Base,
    tx: mpsc::SyncSender<Proposal>,
}

#[derive(Default, Clone)]
pub struct Desk(Arc<Mutex<Option<Slot>>>);

pub struct Invitation {
    ticket: String,
    base: Base,
    rx: mpsc::Receiver<Proposal>,
    desk: Desk,
}

impl Invitation {
    pub fn ticket(&self) -> &str {
        &self.ticket
    }

    pub fn current(&self, engine: &Engine, live: &HardwarePatch) -> bool {
        self.matches_panel(engine, live) && engine.program_change_pending().is_none()
    }

    /// Safe to call with the panel write lock held. Only reads atomic counters.
    pub fn matches_panel(&self, engine: &Engine, live: &HardwarePatch) -> bool {
        self.base.matches_panel(engine, live)
    }

    pub fn receive(&self) -> Option<Proposal> {
        self.rx.try_recv().ok()
    }
}

impl Drop for Invitation {
    fn drop(&mut self) {
        let mut slot = self.desk.0.lock().unwrap_or_else(|e| e.into_inner());
        if slot.as_ref().is_some_and(|s| s.ticket == self.ticket) {
            *slot = None;
        }
    }
}

impl Desk {
    pub fn invite(
        &self,
        engine: &Engine,
        live: &HardwarePatch,
    ) -> Result<Invitation, &'static str> {
        let base = Base {
            live: live.clone(),
            route: engine.route_generation(),
            panics: engine.panic_count(),
            expires: Instant::now() + LIFETIME,
        };
        if engine.program_change_pending().is_some()
            || !base.matches_panel(engine, &engine.read(|s| s.stopped_patch()))
        {
            return Err("Panel changing. Try again when the sound settles.");
        }
        let mut bytes = [0; 16];
        getrandom::fill(&mut bytes).map_err(|_| "Could not create an invitation.")?;
        let ticket = format!("{:032x}", u128::from_le_bytes(bytes));
        let (tx, rx) = mpsc::sync_channel(1);
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = Some(Slot {
            ticket: ticket.clone(),
            base: base.clone(),
            tx,
        });
        Ok(Invitation {
            ticket,
            base,
            rx,
            desk: self.clone(),
        })
    }

    pub(crate) fn deliver(
        &self,
        engine: &Engine,
        mut proposal: Proposal,
    ) -> Result<(), &'static str> {
        proposal.validate()?;
        let closed = "No matching invitation. Ask for a new brief in Sound Lab.";
        if engine.program_change_pending().is_some() {
            return Err(closed);
        }
        let live = engine.read(|s| s.stopped_patch());
        let mut slot = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if slot.as_ref().is_none_or(|s| s.ticket != proposal.ticket) {
            return Err(closed);
        }
        let recipient = slot.take().ok_or(closed)?;
        if !recipient.base.matches_panel(engine, &live) {
            return Err(closed);
        }
        proposal.ticket.clear();
        recipient.tx.try_send(proposal).map_err(|_| closed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ps3300_midi::EngineConfig;

    fn response(invite: &Invitation) -> Proposal {
        Proposal {
            ticket: invite.ticket().into(),
            listen: "Listen for the delayed center.".into(),
            cutoff_hz: [900., 2000., 3200.],
            attack_ms: [15., 550., 120.],
            decay_ms: [300.; 3],
            sustain: [0.3; 3],
            release_ms: [400.; 3],
        }
    }

    #[test]
    fn sound_idea_stale_route_expiry_and_panel_guard() {
        let engine = Engine::start(EngineConfig {
            midi_enabled: false,
            ..Default::default()
        });
        let desk = Desk::default();
        let live = engine.live_patch();
        for reason in 0..3 {
            let invite = desk.invite(&engine, &live).unwrap();
            {
                let mut slot = desk.0.lock().unwrap();
                let base = &mut slot.as_mut().unwrap().base;
                match reason {
                    0 => base.route = base.route.wrapping_add(1),
                    1 => base.expires = Instant::now(),
                    _ => base.live.panels[0][74] ^= 1,
                }
            }
            assert!(desk.deliver(&engine, response(&invite)).is_err());
            assert!(invite.receive().is_none());
        }
        let invite = desk.invite(&engine, &live).unwrap();
        let mut bad = response(&invite);
        bad.listen.push('\n');
        assert!(desk.deliver(&engine, bad).is_err());
        let mut bad = response(&invite);
        bad.cutoff_hz[2] = f64::NAN;
        assert!(desk.deliver(&engine, bad).is_err());
        desk.deliver(&engine, response(&invite)).unwrap();
        assert!(invite.receive().is_some());
    }

    /// A run moves what sounds at every tick. An invitation stands on the player's own sound, so it is
    /// made and answered under a run, and closed there by the player's own change.
    #[test]
    fn an_invitation_under_a_run_is_closed_by_the_player_alone() {
        use ps3300_core::{cc::panel::DLPF_CUTOFF, hardware::CcTarget};
        let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
        let desk = Desk::default();
        let runs = |v| {
            engine.write(|s| s.set_run_ccs(&[(CcTarget::Panel(0), DLPF_CUTOFF, v)]));
        };
        let theirs = || engine.read(|s| s.stopped_patch());
        engine.write(|s| s.begin_run());
        runs(20);
        let invite = desk.invite(&engine, &theirs()).unwrap();
        runs(90);
        assert!(invite.current(&engine, &theirs()));
        desk.deliver(&engine, response(&invite)).unwrap();
        assert!(invite.receive().is_some());
        let invite = desk.invite(&engine, &theirs()).unwrap();
        engine.write(|s| s.set_cc_live(CcTarget::Panel(1), DLPF_CUTOFF, 5));
        assert!(!invite.current(&engine, &theirs()));
        assert!(desk.deliver(&engine, response(&invite)).is_err());
    }
}
