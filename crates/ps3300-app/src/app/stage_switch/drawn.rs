//! A movement as it is drawn in its window, played on the sound that is there: the movement, the
//! [`Manner`] it is played in, what keeps it from starting and where its run stands. The calls that
//! start, swap and stop its run are the switch's.
//!
//! Its run is a policy's `gesture`, and ends as any mode's does (the switch's module doc lists how),
//! but for these:
//! - Stop, PATCH, a scene, another mode and the Movement window closing end it at once, under a held
//!   key too. The restore then puts back what it moved.
//! - It does not wait for a synth, nor start again by itself once one is back.
//! - It reads no voice, so it opens no microphone and none can end it.

use std::sync::Arc;
use std::time::{Duration, Instant};

use ps3300_core::expression::{Expression, Lane};
use ps3300_core::policy::{GestureShape, PolicySpec};
use ps3300_midi::EngineStatus;
use serde_json::json;

use super::{Policy, StageMode, StageSwitch};

/// What its policy's name begins with. No mode's is named so, so no button of Stage lights for it.
const RUN_NAME: &str = "movement: ";
/// The longest a run's last word on its place is carried on by the clock. A run speaks 4 times a second.
const CARRIED: Duration = Duration::from_millis(500);

/// How a movement is played. None of it is in the movement.
#[derive(Debug, Clone, PartialEq)]
pub struct Manner {
    /// 0 the sound as it is, 1 as far as it is drawn.
    pub depth: f64,
    /// 1 as fast as it is drawn.
    pub speed: f64,
    pub backwards: bool,
    /// The parts that are left out.
    pub off: Vec<Lane>,
}

impl Default for Manner {
    fn default() -> Self {
        Self { depth: 1.0, speed: 1.0, backwards: false, off: Vec::new() }
    }
}

impl Manner {
    /// The parts of `shape` that are played.
    pub fn parts(&self, shape: &Expression) -> Vec<Lane> {
        shape.has().into_iter().filter(|lane| !self.off.contains(lane)).collect()
    }
}

/// What the switch holds of a drawn movement between frames.
#[derive(Default)]
pub(super) struct Drawn {
    shape: Option<Arc<Expression>>,
    manner: Manner,
    /// What plays it so, made anew when either moves.
    policy: Option<Result<Policy, String>>,
    /// The run's last word on its place, s, and when it was first read.
    seen: Option<(f64, Instant)>,
}

/// The policy that plays `shape` in this `manner`. With no part left it is at depth 0, which moves nothing
/// and strikes nothing. A run takes a moment to get there, and a policy with no parts named plays all there
/// are, so it goes on with the parts it `had`: they fade out, and no other comes in.
fn policy_of(shape: &Expression, manner: &Manner, had: &[Lane]) -> Result<Policy, String> {
    let (written, mut parts) = (GestureShape::Written(shape.clone()), manner.parts(shape));
    let depth = if parts.is_empty() { 0.0 } else { manner.depth };
    if parts.is_empty() {
        parts = shape.has().into_iter().filter(|lane| had.contains(lane)).collect();
    }
    let gesture = json!({ "expression": written, "lanes": parts, "depth": depth, "speed": manner.speed, "reverse": manner.backwards });
    let spec = json!({ "name": format!("{RUN_NAME}{}", shape.name), "gesture": gesture });
    let spec: PolicySpec = serde_json::from_value(spec).map_err(|e| e.to_string())?;
    Policy::new(spec)
}

/// Whether both move alike, whatever they are called.
fn moves_alike(a: &Expression, b: &Expression) -> bool {
    (a.frame_s, a.length_s, a.repeats) == (b.frame_s, b.length_s, b.repeats) && a.lanes == b.lanes
}

/// What the link to the synth lacks for it, in the player's words. `read` says the app has the sound
/// the synth holds, which the movement goes around and which comes back after it. `strikes` says the
/// run plays keys of its own. Until the synth has answered, the MIDI mode is only what the app was set
/// to.
fn link_lacks(link: &EngineStatus, read: bool, strikes: bool) -> Option<&'static str> {
    if !link.on_hardware() {
        Some("No synth is connected, so it cannot be heard. You can draw and keep it all the same.")
    } else if !link.mode_detected || !read {
        Some("The app has not read your sound from the synth yet. Wait a moment, or press PULL.")
    } else if strikes && !link.layout.multi_channel {
        Some("Its strikes need the PS-3300 set to Multi-channel MIDI.")
    } else {
        None
    }
}

/// Where `shape` stands `since` its run said `place`, s. The clock carries it on, `speed` seconds in
/// one, below 0 backwards.
fn carried(shape: &Expression, place: f64, speed: f64, since: Duration) -> f64 {
    let (long, at) = (shape.seconds(), place + speed * since.min(CARRIED).as_secs_f64());
    if shape.repeats { at.rem_euclid(long) } else { at.clamp(0.0, long) }
}

impl StageSwitch {
    /// The policy that plays the movement as it is drawn.
    pub(super) fn drawn_policy(&self) -> Result<&Policy, String> {
        self.drawn.policy.as_ref().ok_or("choose a movement first")?.as_ref().map_err(String::clone)
    }

    /// The movement to play, and in which `manner`. One that runs takes both at its next tick: another
    /// manner where it stands, another shape from the top, at once if a key is down.
    pub fn draw_movement(&mut self, shape: &Expression, manner: &Manner) {
        let runs = self.movement_runs();
        // One that was only given another name goes on under the first: a run takes another name for
        // another movement, and begins again.
        let same = |was: &Expression| if runs { moves_alike(was, shape) } else { was == shape };
        let same = self.drawn.shape.as_deref().is_some_and(same);
        if same && self.drawn.manner == *manner {
            return;
        }
        self.drawn.manner = manner.clone();
        if !same {
            self.drawn.shape = Some(Arc::new(shape.clone()));
        }
        let had = self.drawn_policy().ok().and_then(|p| p.spec().gesture.as_ref()).map(|g| g.lanes.clone()).unwrap_or_default();
        self.drawn.policy = self.drawn.shape.as_deref().map(|shape| policy_of(shape, manner, &had));
        if !runs {
            return;
        }
        match self.drawn_policy().cloned().and_then(|p| self.update_running_policy(p)) {
            Ok(()) if same => tracing::debug!("the movement goes on at {manner:?}"),
            Ok(()) => tracing::info!("the movement that plays was changed to {:?} as it is drawn now", shape.name),
            Err(why) => tracing::warn!("the change did not reach the movement that plays: {why}"),
        }
    }

    pub fn movement_runs(&self) -> bool {
        self.mode == StageMode::Movement && !self.movement_starts()
    }

    /// It was asked for, and its run is not there yet.
    pub(super) fn movement_starts(&self) -> bool {
        self.mode == StageMode::Movement && (self.waiting.is_some() || self.run.is_none())
    }

    /// The keys on the front panel's keyboard are the run's, and not the patch's: a saved sentence's or
    /// a drawn movement's.
    pub fn run_has_keys(&self) -> bool {
        self.sentence_has_keys() || self.mode == StageMode::Movement
    }

    /// Why the movement cannot be heard now, in the player's words. Asked again as the run starts.
    pub fn movement_ready(&self) -> Result<(), String> {
        let not = |why: &str| Err(why.to_string());
        let Some(server) = &self.server else { return not("Open the workstation with MIDI enabled to hear it.") };
        let engine = server.engine();
        let status = engine.status();
        if let Some(why) = link_lacks(&status, engine.has_edit_buffer(), self.drawn_policy()?.plays_notes()) {
            return not(why);
        }
        if !engine.read(|s| s.limiter.speaker_saver) {
            return not("Turn on Speaker saver at the top of the window.");
        }
        if status.trajectory.is_some() || status.midi_playback.is_some() || status.replay.is_some() {
            return not("Something else is playing. Stop it first.");
        }
        if self.anothers_job() {
            return not("The synth is busy with a job. Wait for it to end, or press PANIC.");
        }
        Ok(())
    }

    /// Where the movement stands, s from its beginning, while a run of this window plays it: its own, or
    /// a saved sentence with this movement beside it. None while it rests.
    ///
    /// The run says so 4 times a second. In between the clock stands in for it, so a line drawn here
    /// trails the run by the time a word of it takes to come.
    pub fn movement_at(&mut self, now: Instant) -> Option<f64> {
        let place = self.movement_place();
        let (Some((place, speed)), Some(shape)) = (place, &self.drawn.shape) else {
            self.drawn.seen = None;
            return None;
        };
        let since = match self.drawn.seen {
            Some((was, since)) if was == place => since,
            _ => {
                self.drawn.seen = Some((place, now));
                now
            }
        };
        Some(carried(shape, place, speed, now.saturating_duration_since(since)))
    }

    /// The last word of the window's run on this movement, by its name: its place, s, and the seconds
    /// it goes on in one, below 0 backwards.
    fn movement_place(&self) -> Option<(f64, f64)> {
        let live = self.movement_live().filter(|live| live["moving"] == true)?;
        let way = if live["reverse"] == true { -1.0 } else { 1.0 };
        Some((live["place"].as_f64()? * self.drawn.shape.as_ref()?.seconds(), way * live["speed"].as_f64()?))
    }

    /// The movement was played to its end and rests there.
    pub fn movement_ended(&self) -> bool {
        let end = |live: &serde_json::Value| if live["reverse"] == true { 0.0 } else { 1.0 };
        self.movement_live().is_some_and(|live| live["moving"] == false && live["starts"] != 0 && live["place"].as_f64() == Some(end(&live)))
    }

    /// What the window's run says of this movement, by its name.
    fn movement_live(&self) -> Option<serde_json::Value> {
        let (id, server, shape) = (self.run.as_ref()?, self.server.as_ref()?, self.drawn.shape.as_ref()?);
        let live = server.job_json(id)?["live"]["gesture"].take();
        (live["name"] == shape.name.as_str()).then_some(live)
    }
}

#[cfg(test)]
mod tests {
    use ps3300_audio::AudioHub;
    use ps3300_core::expression::find;
    use ps3300_core::hardware::HardwarePatch;
    use ps3300_core::preset::PresetLibrary;
    use ps3300_mcp::Ps3300McpServer;
    use ps3300_midi::{ConnectionStatus, Engine, EngineConfig, FakeSynth, ProgramImage};

    use super::*;
    use crate::app::stage::tests::window::{Dir, Ends, wait_until};

    /// The link's part of what keeps it from starting, on a status changed by hand: the fake synth
    /// answers at once and only in Multi-channel. Seen failing with the sound that was not read let
    /// through, with the mode the app was set to taken for the synth's, and with no look at the mode.
    #[test]
    fn what_the_link_lacks_is_said() {
        let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
        let mut link = engine.status();
        engine.shutdown();
        let lacks = |link: &EngineStatus, read, strikes| link_lacks(link, read, strikes).unwrap_or_default();
        assert!(lacks(&link, true, true).starts_with("No synth is connected"));
        link.connection = ConnectionStatus::Connected { port_name: "PS-3300 MIDI 1".into() };
        (link.mode_detected, link.layout.multi_channel) = (false, false);
        assert!(lacks(&link, true, true).contains("not read your sound"), "the mode it had before it answered is only what the app was set to");
        link.mode_detected = true;
        assert!(lacks(&link, false, false).contains("not read your sound"));
        assert!(lacks(&link, true, true).contains("Multi-channel MIDI"));
        assert_eq!(lacks(&link, true, false), "", "without strikes one channel serves");
        link.layout.multi_channel = true;
        assert_eq!(lacks(&link, true, true), "");
        link.demo = true;
        assert!(lacks(&link, true, true).starts_with("No synth is connected"));
    }

    /// Between two words of the run the clock carries the line on: at its speed, backwards too, round
    /// if it goes round, and no further than the run has time to say otherwise. Seen failing with the
    /// clock let on without end, and with one that goes round stopped at its end.
    #[test]
    fn the_line_is_carried_on_by_the_clock() {
        let ms = Duration::from_millis;
        let (hum, breath) = (find("Rising hum", None).unwrap(), find("Breathe", None).unwrap());
        let near = |at: f64, to: f64| (at - to).abs() < 1e-9;
        assert!(near(carried(&hum, 1.0, 1.0, ms(200)), 1.2));
        assert!(near(carried(&hum, 1.0, 2.0, ms(200)), 1.4));
        assert!(near(carried(&hum, 0.1, -1.0, ms(200)), 0.0));
        assert!(near(carried(&hum, hum.seconds() - 0.1, 1.0, ms(200)), hum.seconds()));
        assert!(near(carried(&breath, 4.9, 1.0, ms(200)), 0.1) && near(breath.seconds(), 5.0));
        assert!(near(carried(&breath, 0.1, -1.0, ms(200)), 4.9));
        assert!(near(carried(&hum, 0.5, 1.0, Duration::from_secs(60)), 1.0), "a run that says nothing more");
    }

    /// The line goes with any run of this window that has the movement, as a saved sentence can beside
    /// it: here one that takes it backwards at twice the speed. It goes with none that has another. Seen
    /// failing with the way it goes not looked at, and with the name not looked at.
    #[test]
    fn the_line_goes_with_a_run_that_takes_it_backwards() {
        // Before the engine, so that it is dropped after it: it waits for the run, which ends with that.
        let rt = tokio::runtime::Runtime::new().unwrap();
        let dir = Dir::new("drawn-backwards");
        let synth = FakeSynth::with_panel_response(ProgramImage::from_patch(&HardwarePatch::default()));
        let engine = Engine::start(EngineConfig { midi_enabled: false, adopt_edit_buffer: true, fake_synth: Some(synth), ..Default::default() });
        let _ends = Ends(engine.clone());
        assert!(wait_until(|| engine.status().mode_detected && engine.has_edit_buffer(), 20_000));
        let server = Ps3300McpServer::with_hub(None, engine.clone(), PresetLibrary::new(dir.0.join("presets")), Arc::new(AudioHub::new()));
        let mut sw = StageSwitch::new(Some(server.new_session()));
        sw.draw_movement(&find("Breathe", None).unwrap(), &Manner::default());
        let spec = json!({ "name": "backwards", "gesture": { "expression": "Breathe", "speed": 2, "reverse": true, "start": "free" } });
        let policy = Policy::new(serde_json::from_value(spec).unwrap()).unwrap();
        sw.run = {
            let _in = rt.enter();
            Some(server.start_window_policy(policy, None::<Duration>).unwrap())
        };
        // In a second it goes back 2 of its 5 s, and between two words of the run as well.
        assert!(wait_until(|| sw.movement_at(Instant::now()).is_some(), 20_000));
        let (mut was, start) = (sw.movement_at(Instant::now()).unwrap(), Instant::now());
        let (mut on, mut steps, mut back) = (0.0, 0, 0);
        while start.elapsed() < Duration::from_secs(1) {
            std::thread::sleep(Duration::from_millis(5));
            let at = sw.movement_at(Instant::now()).unwrap();
            let by = (at - was + 2.5).rem_euclid(5.0) - 2.5;
            (was, on, steps, back) = (at, on + by, steps + 1, back + usize::from(by < 0.0));
        }
        let took = start.elapsed().as_secs_f64();
        assert!((on + 2.0 * took).abs() < 0.8 && back * 2 > steps, "it went on {on} s in {took} s, back in {back} of {steps} steps");

        sw.draw_movement(&find("Rising hum", None).unwrap(), &Manner::default());
        assert_eq!(sw.movement_at(Instant::now()), None, "another movement than the one that plays");
    }
}
