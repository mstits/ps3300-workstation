//! The window's way to the looper (`ps3300_mcp::loop_tools`): Stage's buttons, a pedal and the notice
//! that a loop goes on all come through here. The buttons are drawn by the page (`stage_play`).

use std::time::Instant;

use ps3300_audio::looper::LoopStatus;
use ps3300_mcp::loop_tools::{LoopDesk, LoopDo};

use super::Ps3300App;

impl Ps3300App {
    pub(super) fn loop_desk(&self) -> LoopDesk {
        LoopDesk::new(self.engine.clone(), self.hub.clone())
    }

    pub(super) fn loop_status(&self) -> LoopStatus {
        #[cfg(test)]
        if let Some(s) = &self.test_loop {
            return s.clone();
        }
        self.loop_desk().loop_status()
    }

    /// What a notice says of a loop an agent started, which goes on when the person takes the synth:
    /// each time an agent lost control (`lost`), and otherwise once for each loop.
    pub(super) fn loop_goes_on(&self, lost: bool) -> Option<String> {
        let (name, told) = self.loop_desk().agents_loop()?;
        (lost || !told).then(|| format!("The loop {name} started goes on; Stop loop in Stage Mode ends it"))
    }

    /// Do `what`, asked for at `at`, for `who`.
    pub(super) fn do_loop(&mut self, what: LoopDo, at: Instant, who: &str) {
        if let Err(e) = self.loop_desk().act(what, at, who) {
            self.refuse(format!("Loop: {e}"));
        }
    }
}
