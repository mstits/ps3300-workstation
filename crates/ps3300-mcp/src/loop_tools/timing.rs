//! Reserve before dispatch. A blocked driver or a detached blocking task
//! must never acquire the permissions of a later call.
use super::*;
use crate::settings_tools::SettingsHome;
use ps3300_audio::looper::OutputTiming;
use ps3300_midi::operation::Operation;
use tokio_util::sync::CancellationToken;

pub struct TimingRequest {
    desk: LoopDesk,
    home: Arc<SettingsHome>,
    original: Settings,
    displayed: Option<String>,
    permit: Arc<OutputTiming>,
    operation: Operation,
    parent: Option<Operation>,
    cancelled: CancellationToken,
}

/// Keep on the caller's stack, never in the detached worker.
pub struct StopTiming(Arc<OutputTiming>);

impl StopTiming {
    pub fn cancel(&self) {
        self.0.cancel();
    }
}

impl Drop for StopTiming {
    fn drop(&mut self) {
        self.cancel();
    }
}

impl LoopDesk {
    pub fn begin_timing(&self, displayed: Option<String>) -> Result<TimingRequest, String> {
        self.reserve(displayed).inspect_err(|e| tracing::warn!("output timing refused: {e}"))
    }

    fn reserve(&self, displayed: Option<String>) -> Result<TimingRequest, String> {
        let operation = Operation::new(self.engine.panic_count());
        operation.bind_route(self.engine.route_generation());
        let permit = self.hub.reserve_timing()?;
        let home = home_of(&self.engine).ok_or("this run keeps no settings")?;
        if !Arc::ptr_eq(home.hub(), &self.hub) {
            return Err("the audio setup changed".into());
        }
        let original = home.running();
        Ok(TimingRequest {
            desk: self.clone(), home, original, displayed, permit, operation,
            parent: Operation::current(), cancelled: CancellationToken::new(),
        })
    }

    pub fn time_output(&self, who: &str) -> Result<(String, f32), String> {
        self.begin_timing(None)?.run(who)
    }
}

impl TimingRequest {
    pub fn stop_handle(&self) -> StopTiming {
        StopTiming(self.permit.clone())
    }

    fn allowed(&self) -> Result<(), String> {
        let engine = &self.desk.engine;
        if self.cancelled.is_cancelled() || !self.operation.valid(engine) || self.parent.as_ref().is_some_and(|op| !op.valid(engine)) {
            self.permit.cancel();
        }
        self.permit.check()
    }

    pub fn run(self, who: &str) -> Result<(String, f32), String> {
        self.measure(who).inspect_err(|e| tracing::warn!("output timing for {who} stopped: {e}"))
    }

    pub(super) async fn for_client(mut self, who: String, cancelled: CancellationToken) -> Result<(String, f32), String> {
        self.cancelled = cancelled.clone();
        let stop = self.stop_handle();
        let work = tokio::task::spawn_blocking(move || self.run(&who));
        tokio::select! {
            biased;
            _ = cancelled.cancelled() => {
                stop.cancel();
                tracing::warn!("output timing cancelled by client");
                Err("timing cancelled".into())
            }
            answer = work => answer.map_err(|e| e.to_string())?,
        }
    }

    fn measure(&self, who: &str) -> Result<(String, f32), String> {
        self.allowed()?;
        let desk = &self.desk;
        let home = &self.home;
        let hear = desk.hear().hear;
        let output = hear.device().ok_or("this computer has no output the loop can play on")?;
        let matches = |s: &Settings| {
            if s.vocoder_output != self.original.vocoder_output || self.original.vocoder_output.as_ref().is_some_and(|want| want != &output)
                || self.displayed.as_ref().is_some_and(|want| want != &output)
            {
                return Err("the chosen output changed or is unavailable. Select the output to time".to_string());
            }
            if s.output_delays_ms.get(&output) != self.original.output_delays_ms.get(&output) {
                return Err("the delay was edited. The new setting was kept".to_string());
            }
            Ok(())
        };
        let current = || {
            self.allowed()?;
            matches(&home.running())?;
            if !Arc::ptr_eq(&home.call_devices(), &hear.devices) || hear.device().as_ref() != Some(&output) {
                return Err("the output changed. Check the selection and try again".into());
            }
            self.allowed()
        };
        current()?;
        if desk.loop_status().state != LoopState::Empty {
            return Err("clear the loop first: its sound would cover the clicks".into());
        }
        // Timing never enables a microphone, even if it was live when
        // the button was pressed. A replay cannot hear the local output.
        if !home.mic_is_live() || desk.hub.replaying_voice() {
            return Err("choose a live microphone in Settings before timing the output".into());
        }
        desk.looper()?;
        let (engine, op, parent) = (desk.engine.clone(), self.operation.clone(), self.parent.clone());
        // No device lookups, task locks or allocations in the audio callback.
        let live = move || op.valid(&engine) && parent.as_ref().is_none_or(|job| job.valid(&engine));
        let reading = self.permit.measure(&desk.hub, &hear, &output, live, current, || self.allowed())?;
        let ms = (reading.ms * 10.0).round() / 10.0;
        let publish = || {
            current()?;
            reading.check()?;
            self.allowed()
        };
        home.change_checked(&desk.engine, who, |s| {
            matches(s)?;
            publish()?;
            s.output_delays_ms.insert(output.clone(), ms);
            Ok(())
        }, publish)?;
        tracing::info!("the looper's output {output} is heard {ms:.1} ms after its timestamps");
        Ok((output, ms))
    }
}
