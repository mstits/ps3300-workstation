//! Calibration owns a short-lived stream. The ordinary loop watcher may
//! follow the default, reopen an output or start another loop. It never
//! sees a click, even if a delayed open returns after cancellation.
use super::*;

#[derive(Clone, Default)]
pub(super) struct Slot(Arc<Mutex<Weak<OutputTiming>>>);

impl Slot {
    pub(super) fn stop(&self) {
        if let Some(timing) = lock(&self.0).upgrade() {
            timing.cancel();
        }
    }
}

/// One reservation from the button or tool call through the settings edit.
pub struct OutputTiming {
    stop: Arc<AtomicBool>,
    versions: [u64; 2],
}

impl AudioHub {
    pub fn reserve_timing(&self) -> Result<Arc<OutputTiming>, String> {
        let mut slot = lock(&self.looper.1.0);
        if slot.upgrade().is_some() {
            return Err("output timing is already running".into());
        }
        let run = Arc::new(OutputTiming { stop: Arc::default(), versions: self.input_versions() });
        *slot = Arc::downgrade(&run);
        Ok(run)
    }

    pub fn cancel_timing(&self) {
        self.looper.1.stop();
    }
}

/// Hold the exact output, both inputs and the mute gate through the last
/// ordered comparison. Never re-resolve a replacement stream by name.
pub struct TimingReading {
    pub ms: f32,
    output: Arc<CallOutput>,
    inputs: [Arc<HubInput>; 2],
    errors: [u64; 2],
    stop: Arc<AtomicBool>,
}

impl Drop for TimingReading {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        self.output.close();
    }
}

impl TimingReading {
    pub fn check(&self) -> Result<(), String> {
        self.check_streams(true)
    }

    fn check_streams(&self, started: bool) -> Result<(), String> {
        if self.stop.load(Ordering::SeqCst) {
            return Err("timing stopped".into());
        }
        for (input, errors) in self.inputs.iter().zip(self.errors) {
            if !input.is_live() || input.stats().stream_errors != errors {
                return Err(format!("{} stopped or reported an input error", input.device));
            }
        }
        if self.output.timing_fault() || (started && !self.output.is_live()) {
            return Err(format!("{} stopped or reported an output error", self.output.device));
        }
        Ok(())
    }
}

impl OutputTiming {
    pub fn cancel(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }

    pub fn check(&self) -> Result<(), String> {
        if self.stop.load(Ordering::SeqCst) {
            Err("timing stopped".into())
        } else {
            Ok(())
        }
    }

    /// Use the same synth clock, mixer, callback anchors and click detector
    /// as ordinary monitoring. Measure from zero, regardless of the last
    /// saved delay. The caller checks its route and authority in `current`.
    pub fn measure(
        &self, hub: &AudioHub, hear: &Hear, device: &str,
        live: impl Fn() -> bool + Send + Sync + 'static,
        current: impl Fn() -> Result<(), String>, allowed: impl Fn() -> Result<(), String>,
    ) -> Result<TimingReading, String> {
        let inputs = [
            hub.input(Role::Synth).ok_or("the synth input is closed")?,
            hub.input(Role::Mic).ok_or("the microphone is closed")?,
        ];
        if !hub.bind_timing(self.versions, &self.stop) {
            return Err("the microphone or synth input changed".into());
        }
        let errors = inputs.each_ref().map(|input| input.stats().stream_errors);
        let sr = inputs[0].sample_rate;
        let (feed, mut writer) = HubInput::synthetic_for(HEARD_NAME, sr, 2);
        let streams = inputs.clone();
        let levels = Levels::for_timing(self.stop.clone(), move || {
            live() && streams.iter().zip(errors).all(|(i, n)| !i.closed_explicitly() && i.stats().stream_errors == n)
        });
        current()?;
        let output = (hear.devices.open)(device, feed.clone(), None, levels.clone())?;
        let mut reading = TimingReading { ms: 0., output, inputs, errors, stop: self.stop.clone() };
        if reading.output.device != device || !reading.output.plays(Some(&feed), None)
            || !Arc::ptr_eq(reading.output.levels(), &levels)
        {
            return Err("the output opened on a different route".into());
        }
        current()?;
        let [synth, mic] = &reading.inputs;
        let base = synth.written();
        let mut done = base;
        let mut at = Vec::new();
        let mut started = None;
        let mut deadline = Instant::now() + Duration::from_secs(4);
        let mut next_check = Instant::now();
        let rate = u64::from(sr);
        loop {
            if next_check <= Instant::now() {
                current()?;
                next_check = Instant::now() + WATCH_EVERY / 5;
            }
            reading.check_streams(started.is_some())?;
            if Instant::now() >= deadline {
                return Err("the timing stream did not deliver enough audio".into());
            }
            if !synth.wait_for_audio(done, Duration::from_millis(10)) {
                continue;
            }
            let to = synth.written().min(done + BLOCK);
            let lead = stream_lead(&reading.output, synth, base as i64);
            if lead.is_some() && started.get_or_insert_with(Instant::now).elapsed() >= Duration::from_millis(200) && at.is_empty() {
                let first = to + rate / 2;
                at = (0..CLICKS).map(|k| first + k * rate * 3 / 10).collect();
                deadline = Instant::now() + Duration::from_secs(5);
            }
            if started.is_some() && lead.is_none() {
                return Err("the output lost its timing reference".into());
            }
            // The inexpensive cancellation and authority check runs even
            // between device lookups and after a wait for input.
            allowed()?;
            let samples = (0..(to - done) as usize).map(|k| {
                let i = done as i64 + k as i64 + lead.unwrap_or(0);
                at.iter().map(|t| CLICK_LEVEL * click((i - *t as i64) as f32 / sr as f32)).sum::<f32>()
            });
            writer.push_block(samples, None, synth.instant_of(to).unwrap_or_else(Instant::now));
            done = to;
            if at.last().is_some_and(|last| done >= last + rate / 2) {
                break;
            }
        }
        current()?;
        reading.ms = delay(synth, mic, &at)?;
        reading.check()?;
        Ok(reading)
    }
}

fn delay(synth: &HubInput, mic: &HubInput, at: &[u64]) -> Result<f32, String> {
    let mut late = Vec::new();
    for i in at {
        // Both inputs' samples by the one clock their streams share.
        let Some(from) = synth.stream_time_of(*i).and_then(|t| mic.stream_index_at(t)).or_else(|| synth.instant_of(*i).and_then(|t| mic.index_at(t)).map(|i| i as i64))
        else {
            continue;
        };
        let room = u64::from(mic.sample_rate) / 50;
        let from = (from.max(0) as u64).saturating_sub(room);
        let mut x = Vec::new();
        if mic.read_into(from, from + u64::from(mic.sample_rate) * 27 / 100, &mut x).is_err() {
            continue;
        }
        if let Some(k) = find_click(&x, mic.sample_rate) {
            late.push((k as f64 - room as f64) * 1000.0 / f64::from(mic.sample_rate));
        }
    }
    late.sort_by(f64::total_cmp);
    if late.len() < 3 {
        return Err(format!("the microphone heard {} of {CLICKS} clicks. Put it near the speaker or the headphones and turn them up a little", late.len()));
    }
    let middle = late[late.len() / 2];
    let close = late.iter().filter(|l| (*l - middle).abs() < 2.0).count();
    if close < 3 {
        return Err("the clicks came back at different times, so something else was heard. Try again in a quieter moment".into());
    }
    let ms = middle as f32;
    if !(-5.0..=MAX_DELAY_MS).contains(&ms) {
        return Err(format!("the clicks came back {ms:.0} ms late, which is no delay an output has"));
    }
    Ok(ms.max(0.0))
}
