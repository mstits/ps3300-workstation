//! A Stage mode that was chosen and does not run yet: what it waits for, and the wait for a synth
//! that is not connected.
//!
//! A mode chosen with no synth connected waits for one, for as long as it takes, and starts by
//! itself. So does a mode whose synth went away while it ran. What ends the wait:
//! - the mode starting
//! - another mode or Off chosen, a scene, the window closing (`StageSwitch::choose`, `close`)
//! - Stage left (`StageSwitch::leave`): nothing off Stage shows that a mode is to come
//! - a PANIC, from anyone: whoever pressed it wants quiet, and the switch reads Off
//!
//! What it goes through: the synth going away again, which starts the wait anew, and an agent taking
//! control of the synth meanwhile. No hand is on the switch when the mode starts, so it takes the
//! synth from nobody and waits until the agent has let go.
//!
//! A mode that starts makes no sound: what sounds is what a voice or a key asks for, as when it is
//! started by hand. The keys held as the synth went away were forgotten with it.

use std::time::{Duration, Instant};

/// How long a synth that connected is given to say its MIDI mode and send its edit buffer, which a
/// mode is checked against as it starts. The mode probe gives up on each of its three questions
/// after `mode_probe::REPLY_TIMEOUT`, 1.5 s; the mode then starts on the settings' MIDI mode, or
/// says what it is missing.
pub(super) const READ_WAIT: Duration = Duration::from_secs(5);

/// How long the audio inputs a mode reads are given to come back after the synth has. The synth and
/// its audio come up the same cable or the same switch, each when it is ready.
pub(super) const INPUT_WAIT: Duration = Duration::from_secs(10);

/// How long after a run that ended for want of the synth's sound the synth is looked at. The sound of
/// one switched off stops at once; its MIDI port is missed by the port scan, every
/// `engine::SCAN_INTERVAL`, 2 s.
pub(super) const LOST_LOOK: Duration = Duration::from_secs(5);

/// What a chosen mode waits for before it starts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WaitsFor {
    /// The run before it, which is stopping.
    RunBefore,
    /// The keys: the saved sentence before it is silent and ends when they are up.
    Lift,
    /// The microphone, which is being opened.
    Microphone,
    /// A synth: none is connected.
    Synth,
    /// The synth that has just connected, which is still being read.
    SynthRead,
    /// The session that took control of the synth while the mode waited.
    Agent(String),
    /// An audio input the mode reads that has not come back, by its device.
    Input(String),
}

impl WaitsFor {
    /// It as one line.
    pub fn says(&self) -> String {
        match self {
            WaitsFor::RunBefore => "Waits for the mode before it to stop".into(),
            WaitsFor::Lift => "Release the keys: the sentence before it ends when they are up".into(),
            WaitsFor::Microphone => "Waits for the microphone to open".into(),
            WaitsFor::Synth => "Waits for the synth: none is connected. It starts by itself when one is. PATCH or PANIC ends the wait".into(),
            WaitsFor::SynthRead => "The synth is connected and is being read; the mode starts after that".into(),
            WaitsFor::Agent(who) => format!("Waits for {who} to let go of the synth. Choose the mode again to take it"),
            WaitsFor::Input(device) => format!("Waits for the audio input {device} to come back"),
        }
    }

    /// It in the few words Stage has room for.
    pub fn short(&self) -> String {
        match self {
            WaitsFor::RunBefore => "the mode before it stops first".into(),
            WaitsFor::Lift => "release the keys first".into(),
            WaitsFor::Microphone => "the microphone is opening".into(),
            WaitsFor::Synth => "it starts by itself when a synth is there".into(),
            WaitsFor::SynthRead => "the synth is being read first".into(),
            WaitsFor::Agent(_) => "an assistant has the synth. Press the mode again to take over".into(),
            WaitsFor::Input(device) => format!("for the audio input {device}"),
        }
    }

    /// A wait with no end of its own, or nearly: the mode is not about to run.
    pub fn is_long(&self) -> bool {
        !matches!(self, WaitsFor::RunBefore | WaitsFor::Lift | WaitsFor::Microphone)
    }
}

/// The synth as a wait looks at it, once a frame.
pub(super) struct Link {
    pub connected: bool,
    /// Its MIDI mode has been read.
    pub read: bool,
    /// `Engine::panic_count`.
    pub panics: u64,
    /// The session that has control.
    pub holder: Option<String>,
    /// An audio input the mode reads that is wished for and not there, by its device.
    pub away: Option<String>,
}

/// What a look at the synth means for the wait.
#[derive(Debug, PartialEq)]
pub(super) enum Look {
    Waits(WaitsFor),
    /// The mode may start.
    Ready,
    /// A PANIC came: the mode is given up.
    Panicked,
}

/// The wait for a synth.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct ForSynth {
    panics: u64,
    /// When the synth was first seen connected.
    back: Option<Instant>,
}

impl ForSynth {
    pub fn new(panics: u64) -> Self {
        Self { panics, back: None }
    }

    pub fn look(&mut self, link: Link, now: Instant) -> Look {
        if link.panics != self.panics {
            return Look::Panicked;
        }
        if !link.connected {
            self.back = None;
            return Look::Waits(WaitsFor::Synth);
        }
        let been = now.saturating_duration_since(*self.back.get_or_insert(now));
        if !link.read && been < READ_WAIT {
            return Look::Waits(WaitsFor::SynthRead);
        }
        if let Some(who) = link.holder {
            return Look::Waits(WaitsFor::Agent(who));
        }
        match link.away {
            Some(device) if been < INPUT_WAIT => Look::Waits(WaitsFor::Input(device)),
            _ => Look::Ready,
        }
    }
}

/// Whether a run that ended for `why` ended because the synth, or the interface it plays into, went
/// silent on its input: what the synth being unplugged looks like before its MIDI port is missed. The
/// words are the run's (`policy_tools`) and the level guard's (`guard::Trip::message`).
pub(super) fn an_input_went(why: &str) -> bool {
    why.contains("input stopped: ") || why.contains("nothing hears the synth on")
}

/// The runner can see a replacement before Stage sees the missing
/// port, either at the top of a tick or when it tries to write.
pub(super) fn route_changed(why: &str) -> bool {
    why.ends_with("the MIDI connection changed") || why.ends_with("The connection changed. Start a new run.")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn link() -> Link {
        Link { connected: true, read: true, panics: 0, holder: None, away: None }
    }

    /// Each thing waited for, in its order, with the times they are given. Seen failing with each of
    /// the five checks of `look` taken out in turn.
    #[test]
    fn a_wait_ends_when_the_synth_can_be_played() {
        let t = Instant::now();
        let at = |s: f32| t + Duration::from_secs_f32(s);
        let mut w = ForSynth::new(0);
        assert_eq!(w.look(Link { connected: false, ..link() }, at(0.0)), Look::Waits(WaitsFor::Synth));
        assert_eq!(w.look(Link { connected: false, ..link() }, at(9e3)), Look::Waits(WaitsFor::Synth), "hours, if need be");
        let unread = || Link { read: false, ..link() };
        assert_eq!(w.look(unread(), at(9e3)), Look::Waits(WaitsFor::SynthRead));
        assert_eq!(w.look(unread(), at(9e3 + 4.9)), Look::Waits(WaitsFor::SynthRead));
        assert_eq!(w.look(unread(), at(9e3 + 5.1)), Look::Ready, "one that never answers is started on all the same");
        // Gone once more: its time counts from its return.
        assert_eq!(w.look(Link { connected: false, ..unread() }, at(9_010.0)), Look::Waits(WaitsFor::Synth));
        assert_eq!(w.look(unread(), at(9_020.0)), Look::Waits(WaitsFor::SynthRead));
        let held = Link { holder: Some("an agent".into()), ..link() };
        assert_eq!(w.look(held, at(9_900.0)), Look::Waits(WaitsFor::Agent("an agent".into())), "however long it holds it");
        let away = || Link { away: Some("microAUDIO 722".into()), ..link() };
        assert_eq!(w.look(away(), at(9_029.0)), Look::Waits(WaitsFor::Input("microAUDIO 722".into())));
        assert_eq!(w.look(away(), at(9_031.0)), Look::Ready, "the start says what is missing");
        assert_eq!(w.look(link(), at(9_021.0)), Look::Ready);
        assert_eq!(w.look(Link { panics: 1, ..link() }, at(9_022.0)), Look::Panicked);
        assert_eq!(w.look(Link { panics: 1, connected: false, ..link() }, at(9_023.0)), Look::Panicked);
    }

    /// Stage says an assistant has the synth and how to take over, and the log's line who it is. The
    /// wait knows who holds the synth and not whether it plays. Seen failing with the holder's name on
    /// Stage, and with "an assistant is playing".
    #[test]
    fn a_wait_for_an_assistant_says_how_to_take_over() {
        let wait = WaitsFor::Agent("session 3".into());
        assert_eq!(wait.short(), "an assistant has the synth. Press the mode again to take over");
        assert!(wait.says().contains("session 3"), "{}", wait.says());
    }
}
