//! One retrospective measurement of the synth bus. No subscription or device
//! opener. Even a clean band does not prove which oscillators produced it.
use std::sync::{Arc, Weak, mpsc};
use std::time::{Duration, Instant};

use ps3300_audio::{
    HubInput,
    beat::{self, BeatOptions, BeatReading},
};
use ps3300_mcp::beat_tools::DronePlan;

use super::{AMBER, Evidence, Lay, Page, SILK};

type ResultOfRead = Result<BeatReading, &'static str>;

fn analyze(x: &[f32], sr: u32, center: f64, opts: BeatOptions) -> ResultOfRead {
    if x.iter().any(|v| !v.is_finite()) {
        return Err("Invalid samples");
    }
    if x.iter().any(|v| v.abs() >= 1.0) {
        return Err("Full scale · possible clipping");
    }
    let mut meter = beat::BeatEstimator::new(sr, center, opts);
    meter.push(x);
    let r = meter.estimate().ok_or("No readable pulse")?;
    if !r.confidence.is_finite() || !(opts.min_hz..=opts.max_hz).contains(&r.rate_hz) || r.periods < 1.99 {
        return Err("Need two clear cycles");
    }
    if r.depth < beat::MIN_DEPTH || r.confidence < 0.7 || r.band_dbfs < -70.0 {
        return Err("Weak or uncertain pulse");
    }
    Ok(r)
}

pub(super) struct Reading {
    pub evidence: Evidence,
    input: Weak<HubInput>,
    end: Instant,
    pending: Option<mpsc::Receiver<ResultOfRead>>,
    answer: ResultOfRead,
}

impl Reading {
    pub fn busy(&self) -> bool {
        self.pending.is_some()
    }

    pub fn begin(evidence: Evidence, input: Option<&Arc<HubInput>>, plan: &DronePlan, crowded: bool) -> Self {
        let mut read = Self {
            evidence,
            input: input.map(Arc::downgrade).unwrap_or_default(),
            end: Instant::now(),
            pending: None,
            answer: Err("No synth input · see Settings"),
        };
        if let Some(i) = input {
            match read.launch(i, plan, crowded) {
                Ok(rx) => read.pending = Some(rx),
                Err(why) => read.answer = Err(why),
            }
        }
        read
    }

    fn launch(&mut self, input: &Arc<HubInput>, plan: &DronePlan, crowded: bool) -> Result<mpsc::Receiver<ResultOfRead>, &'static str> {
        if crowded {
            return Err("Other partial in band");
        }
        if !input.is_live() {
            return Err("No recent audio");
        }
        let sr = input.sample_rate;
        let center = plan.predicted_reference_hz();
        let opts = BeatOptions { window_s: plan.window_s, band_hz: plan.band_hz, ..Default::default() };
        if !((8000..=384000).contains(&sr) && center > opts.band_hz && center + opts.band_hz < f64::from(sr) / 2.0) {
            return Err("Outside the input bandwidth");
        }
        let to = input.written();
        let n = (f64::from(sr) * (opts.window_s + beat::SETTLE_S + 0.02)).ceil() as u64;
        let from = to.checked_sub(n).ok_or("Too little buffered audio")?;
        self.end = input.instant_of(to).ok_or("No input timestamp")?;
        let input = self.input.clone();
        let (tx, rx) = mpsc::channel();
        std::thread::Builder::new()
            .name("pulse-read".into())
            .spawn(move || {
                let mut x = Vec::new();
                let copied = input.upgrade().is_some_and(|i| i.read_into(from, to, &mut x).is_ok());
                let result = if copied { analyze(&x, sr, center, opts) } else { Err("Input buffer lost") };
                let _ = tx.send(result);
            })
            .map_err(|_| "Reading did not start · try again")?;
        Ok(rx)
    }

    fn poll(&mut self, current: Option<&Arc<HubInput>>, now: Instant) -> ResultOfRead {
        // A lost or replaced stream cannot revive the result, even under the same name.
        let invalid = match current {
            None => Some("No synth input · see Settings"),
            Some(i) if !self.input.ptr_eq(&Arc::downgrade(i)) => Some("Input changed · read again"),
            Some(i) if !i.is_live() => Some("Input stale or closed"),
            _ => None,
        };
        if let Some(why) = invalid {
            self.pending = None;
            self.answer = Err(why);
        }
        if let Some(rx) = &self.pending {
            self.answer = match rx.try_recv() {
                Ok(answer) => answer,
                Err(mpsc::TryRecvError::Empty) => return Err("Analyzing buffered audio…"),
                Err(_) => Err("Analyzer interrupted"),
            };
            self.pending = None;
        }
        if self.answer.is_ok() && now.saturating_duration_since(self.end) > Duration::from_secs(5) {
            return Err("Stale reading · read again");
        }
        self.answer
    }

    pub fn export(&mut self, input: Option<&Arc<HubInput>>) -> Option<serde_json::Value> {
        let now = Instant::now();
        let r = self.poll(input, now).ok()?;
        let i = input?;
        Some(serde_json::json!({
            "device": i.device, "channel": u32::from(i.channel) + 1, "sample_rate": i.sample_rate,
            "age_at_copy_s": now.saturating_duration_since(self.end).as_secs_f64(), "estimate": r,
        }))
    }

    pub fn show(&mut self, p: &Page<'_>, input: Option<&Arc<HubInput>>, plan: &DronePlan) {
        let now = Instant::now();
        let result = self.poll(input, now);
        let line = |y, px, text: &str, ink| p.say(478.0, y, px, 348.0, text, ink, Lay::Left, "");
        if self.pending.is_some() || result.is_ok() {
            p.ui.ctx().request_repaint_after(Duration::from_millis(if self.pending.is_some() { 40 } else { 250 }));
        }
        match result {
            Ok(r) => {
                line(56.0, 26.0, &format!("{:.3} Hz   input band", r.rate_hz), AMBER);
                line(82.0, 15.0, &format!("Confidence {:.2}   ·   {:+.3} Hz vs target", r.confidence, r.rate_hz - plan.target_hz), SILK);
                let age = now.saturating_duration_since(self.end).as_secs_f32();
                line(106.0, 15.0, &format!("{:.0} s window   ·   ended {age:.1} s ago", r.seconds), SILK);
            }
            _ if self.pending.is_some() => {
                line(56.0, 20.0, "Analyzing buffered audio…", AMBER);
                line(82.0, 15.0, "One window · no recording", SILK);
            }
            Err(why) => {
                line(56.0, 20.0, why, AMBER);
                line(82.0, 15.0, "No usable rate · AGAIN to retry", SILK);
                line(106.0, 15.0, &format!("Needs {:.2} s of buffered synth input", plan.window_s + beat::SETTLE_S + 0.02), SILK);
            }
        }
        line(130.0, 15.0, &format!("Band {:.1} ± {:.1} Hz   ·   no correction", plan.predicted_reference_hz(), plan.band_hz), SILK);
        if let Some(i) = input {
            line(154.0, 15.0, &format!("CH {}   ·   {}", i.channel + 1, i.device), SILK);
        }
        line(178.0, 15.0, "Other notes can affect this reading", SILK);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::pulse::examples;

    const SR: u32 = 16000;
    fn tones(center: f64, rate: f64, ratio: f64) -> Vec<f32> {
        (0..SR * 5)
            .map(|k| {
                let t = std::f64::consts::TAU * f64::from(k) / f64::from(SR);
                (0.2 * ((center * t).sin() + ratio * ((center + rate) * t).sin())) as f32
            })
            .collect()
    }

    #[test]
    fn synthetic_band_is_evidence_only() {
        let read = |x: &[f32]| analyze(x, SR, 220.0, BeatOptions::default());
        for hz in [1.8, 2.0, 2.2] {
            let r = read(&tones(220.0, hz, 0.7)).unwrap();
            assert!((r.rate_hz - hz).abs() < 0.02 && r.confidence >= 0.7);
        }
        assert!(read(&vec![0.0; 80000]).is_err());
        assert!(read(&tones(220.0, 2.0, 0.001)).is_err());
        for bad in [f32::NAN, f32::INFINITY, -1.0, 1.0] {
            let mut samples = tones(220.0, 2.0, 0.7);
            samples[490] = bad;
            assert!(read(&samples).is_err());
        }
    }

    #[test]
    fn read_once_follows_identity_age_and_crowding() {
        let (pulse, e, _) = examples().remove(0);
        let e = e.unwrap();
        let plan = e.data.plan(&pulse.request()).unwrap();
        let (input, mut writer) = HubInput::synthetic("test", 2, SR);
        let begin = |crowded| Reading::begin(e.clone(), Some(&input), &plan, crowded);
        assert!(begin(false).pending.is_none());
        writer.push(&[0.1; 12]);
        assert_eq!(begin(false).answer, Err("Too little buffered audio"));
        let center = plan.predicted_reference_hz();
        let x = tones(center, 2.0, 0.8);
        writer.push(&x);
        let mut read = begin(false);
        read.answer = read.pending.take().unwrap().recv_timeout(Duration::from_secs(3)).unwrap();
        assert!((read.poll(Some(&input), read.end).unwrap().rate_hz - 2.0).abs() < 0.02);
        let record = read.export(Some(&input)).unwrap();
        assert_eq!(record["channel"], 3);
        assert_eq!(record["estimate"]["seconds"], 4.0);
        assert!(read.poll(Some(&input), read.end + Duration::from_secs(6)).unwrap_err().contains("Stale"));
        let (other, mut replacement) = HubInput::synthetic("test", 2, SR);
        replacement.push(&x);
        assert!(read.poll(Some(&other), read.end).unwrap_err().contains("changed"));
        assert!(read.poll(Some(&input), read.end).is_err());
        assert!(read.export(Some(&input)).is_none());
        let mixture: Vec<_> = x.iter().zip(tones(center, 3.3, 0.5)).map(|(a, b)| a + b).collect();
        writer.push(&mixture);
        let mut mixed = begin(true);
        assert!(mixed.pending.is_none());
        assert_eq!(mixed.poll(Some(&input), Instant::now()), Err("Other partial in band"));
        let mut gone = begin(false);
        assert!(gone.pending.is_some());
        assert!(gone.poll(None, Instant::now()).is_err() && gone.pending.is_none());
        input.close();
        assert_eq!(gone.poll(Some(&input), Instant::now()), Err("Input stale or closed"));
    }
}
