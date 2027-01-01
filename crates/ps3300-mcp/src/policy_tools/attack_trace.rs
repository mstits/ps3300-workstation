//! Optional second replay window. Owned by run_blocking, dropped with it on
//! every exit. No new stream, worker, audio copy or wait. The policy records
//! only bounded decisions. Read the port log after restoration, excluding
//! sends at or after the end of the timed loop. These are two timelines,
//! not a claim that the worker sent each request.
use super::*;
use super::note_trace::offset_us;

const WINDOW_MS: u32 = 500;
const MAX_READS: usize = 64;
const MAX_SENDS: usize = 128;
const RIGHT: u8 = cc::mixer::CH_VOLUME[2];

pub(super) struct Trace {
    from: u32,
    rate: u32,
    first_message: u64,
    route: u64,
    global: u8,
    rows: Vec<Row>,
    dropped: usize,
}

pub(super) struct Row {
    sample: u64,
    read: u64,
    at: Instant,
    ok: bool,
    trim: f32,
    voice: Option<policy::VoiceReference>,
    high: Option<f32>,
    keys_speak: bool,
    before: u8,
    request: Option<u8>,
    applied: Option<u8>,
}

impl Row {
    pub(super) fn decision(&mut self, runner: &Runner, inputs: &PolicyInputs, asked: &HardwarePatch, writes: &[policy::Write]) {
        self.before = asked.get(CcTarget::Mixer, RIGHT);
        self.request = writes.iter().rev().find(|w| w.target == CcTarget::Mixer && w.cc == RIGHT).map(|w| w.value);
        self.keys_speak = runner.keys_speak();
        if self.ok {
            self.voice = Some(runner.voice_reference(inputs.time_s, self.trim));
            self.high = runner.policy().voice_bands().iter().position(|b| *b == [3000., 7900.])
                .and_then(|i| inputs.band_dbfs.get(i).copied());
        }
    }

    pub(super) fn admitted(&mut self, live: &HardwarePatch) {
        self.applied = self.request.map(|_| live.get(CcTarget::Mixer, RIGHT));
    }
}

impl Trace {
    pub(super) fn new(from: u32, rate: u32, engine: &Engine) -> Self {
        Self {
            from, rate, first_message: engine.send_log().next_message_number(),
            route: engine.route_generation(), global: engine.status().layout.global_channel,
            rows: Vec::with_capacity(MAX_READS), dropped: 0,
        }
    }

    pub(super) fn begin(&mut self, feed: &ReplayFeed, written: u64, read: u64, at: Instant, trim: f32, ok: bool) -> Option<&mut Row> {
        let sample = written.checked_sub(*feed.began.get()?)?.checked_sub(1)?;
        let lo = u128::from(self.from) * u128::from(self.rate);
        let hi = lo + u128::from(WINDOW_MS) * u128::from(self.rate);
        if !(lo..hi).contains(&(u128::from(sample) * 1000)) {
            return None;
        }
        if self.rows.len() == MAX_READS {
            self.dropped += 1;
            return None;
        }
        self.rows.push(Row {
            sample, read, at, ok, trim, voice: None, high: None, keys_speak: false,
            before: 0, request: None, applied: None,
        });
        self.rows.last_mut()
    }

    pub(super) fn report(self, engine: &Engine, start: Instant, end: Instant) -> Value {
        let reads: Vec<_> = self.rows.iter().map(|r| {
            let v = r.voice.as_ref();
            json!({
                "read": r.read, "sample": r.sample, "read_us": offset_us(r.at, start),
                "read_ok": r.ok, "trim_db": r.trim, "keys_speak": r.keys_speak,
                "room_top_dbfs": v.and_then(|a| a.room_top_dbfs),
                "confirmed_age_ms": v.and_then(|a| a.confirmed_age_ms),
                "reference_dbfs": v.and_then(|a| a.reference_dbfs), "high_dbfs": r.high,
                "right_before": r.before, "right_request": r.request, "right_applied": r.applied,
            })
        }).collect();
        let mut prior = None;
        let mut sends = Vec::new();
        let mut dropped_sends = 0;
        let mut lost = 0;
        let log = engine.send_log();
        let until = self.rows.last().map(|r| end.min(r.at + tick() * 2));
        if let (Some(first), Some(stop)) = (self.rows.first(), until) {
            let (messages, missed) = log.messages_from(self.first_message);
            lost = missed;
            for m in messages {
                let at = log.instant(m.at);
                if at >= stop { break; }
                let Some(&[s, RIGHT, value]) = m.bytes() else { continue };
                if s != (0xb0 | self.global) { continue; }
                if at < first.at {
                    if m.outcome == ps3300_midi::send_log::Outcome::Accepted {
                        prior = Some((m.number, value, offset_us(at, start)));
                    }
                } else if sends.len() == MAX_SENDS {
                    dropped_sends += 1;
                } else {
                    sends.push(json!({
                        "message": m.number, "value": value, "sent_us": offset_us(at, start),
                        "dispatch": m.outcome.name(),
                    }));
                }
            }
        }
        let same_route = self.route == engine.route_generation() && self.global == engine.status().layout.global_channel;
        json!({
            "from_ms": self.from, "window_ms": WINDOW_MS, "sample_rate": self.rate,
            "reads": reads, "dropped_reads": self.dropped, "global_channel": self.global + 1,
            "same_route": same_route, "messages_lost": lost, "dropped_sends": dropped_sends,
            "prior_accepted": prior.map(|(number, value, sent)| json!({"message":number, "value":value, "sent_us":sent})),
            "sends": sends, "sends_until_us": until.map(|t| offset_us(t, start)),
            "basis": "Zero-based replay samples. Times from policy start. Null request means no new RIGHT write. Applied is editor state. CC24 port messages on the initial Global channel are independent observations, not acknowledgments of individual requests. Discard on route change, loss or truncation."
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attack_trace_bounds_the_actual_file_positions_even_on_a_stalled_feeder() {
        let engine = Engine::start(ps3300_midi::EngineConfig { midi_enabled: false, ..Default::default() });
        let (input, _writer) = HubInput::replay_voice("trace", 44_100);
        let feed = ReplayFeed {
            play: Arc::new(AtomicBool::new(false)), input, began: Arc::new(OnceLock::new()), source_samples: 44_100,
        };
        let mut t = Trace::new(100, 44_100, &engine);
        let now = Instant::now();
        assert!(t.begin(&feed, 5000, 1, now, 6., true).is_none());
        feed.began.set(50).unwrap();
        assert!(t.begin(&feed, 4460, 2, now, 6., true).is_none());
        assert!(t.begin(&feed, 26511, 3, now, 6., true).is_none());
        for n in 0..MAX_READS+1 {
            let slot = t.begin(&feed, 4461, 4+n as u64, now, 6., false);
            assert_eq!(slot.is_some(), n < MAX_READS);
        }
        let detail = t.report(&engine, now, now + tick());
        engine.shutdown();
        assert_eq!(detail["dropped_reads"], 1);
        assert_eq!(detail["reads"][0]["sample"], 4410);
        assert_eq!(detail["reads"][0]["read_ok"], false);
        assert!(detail["reads"][0]["room_top_dbfs"].is_null());
        assert!(detail["prior_accepted"].is_null());
    }
}
