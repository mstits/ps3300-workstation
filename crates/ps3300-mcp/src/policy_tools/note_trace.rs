//! Inspect a short window and note changes elsewhere without recording sound or a transcript.
//! Selection uses the file's actual sample positions on the synthetic input.
//! No background task. Only the run owns this reader. Ending the policy for
//! any reason ends collection. A returned report includes decisions so far,
//! while a dropped job or unwinding drops the trace with its other results.
//! Never wait for a send on the timed path. Serialize after restoration,
//! off the worker. An empty slot cannot prove a missing note.
use super::*;
use ps3300_midi::engine::note_trace::{NoteDispatch, PolicyNoteTrace, REPLAY_NOTES, TRACE_NOTES};
use ps3300_midi::engine::TimerTrace;
use std::ops::Range;

const WINDOW_MS: u32 = 500;
const READS: usize = 64;
// The decision index is independent of receipt coverage.
const STARTS: usize = REPLAY_NOTES / 2;

/// Only the blocking job's final report waits for its release command,
/// after the slot and engine locks have been released. No extra messages,
/// including when the command was dropped or another stop won.
pub(super) fn releases(
    notes: &[(u8, u8)], trace: PolicyNoteTrace, engine: &Engine, start: Instant,
) -> Vec<Value> {
    let until = Instant::now() + Duration::from_millis(100);
    while trace.pending() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(1));
    }
    notes.iter().enumerate().map(|(i, &(panel, note))| {
        let mut out = json!({"panel": panel, "note": note, "dispatch": "unobserved"});
        dispatch(&mut out, &trace, i, engine, start);
        out
    }).collect()
}

fn dispatch(out: &mut Value, trace: &PolicyNoteTrace, i: usize, engine: &Engine, start: Instant) {
    let Some(receipt) = trace.receipt(i) else { return };
    out["channel"] = json!(receipt.channel + 1);
    if let Some(t) = trace.timing(i) {
        out["enqueue_us"] = json!(offset_us(t.enqueue, start));
        out["drain_us"] = json!(offset_us(t.drain, start));
        out["worker_grid_us"] = json!(t.grid.map(|at| offset_us(at, start)));
    }
    let how = match receipt.dispatch {
        NoteDispatch::Shared => "shared",
        NoteDispatch::Unowned => "unowned",
        NoteDispatch::Deferred => "deferred",
        NoteDispatch::Unknown => "unknown",
        NoteDispatch::Port(m) => {
            out["message"] = json!(m.number);
            out["sent_us"] = json!(offset_us(engine.send_log().instant(m.at), start));
            out["send_time_us"] = json!(m.took.as_micros());
            m.outcome.name()
        }
    };
    out["dispatch"] = json!(how);
}

struct Start {
    read: u64,
    sample: Option<u64>,
    read_at: Instant,
    wake_delay_us: u128,
    pitch: Option<f32>,
    sung: Option<i32>,
    note: policy::NoteEvent,
}

pub(super) struct Trace {
    from: u32,
    input: Arc<HubInput>,
    began: Arc<OnceLock<u64>>,
    detail: Timeline,
    other: Timeline,
    starts: Vec<Start>,
    dropped_starts: usize,
    dropped_reads: usize,
}

// A read belongs to only one timeline. Keep separate preallocated slots
// so requests elsewhere cannot displace the requested half-second.
struct Timeline {
    rows: Vec<Row>,
    notes: Vec<policy::NoteEvent>,
    receipts: PolicyNoteTrace,
    dropped_notes: usize,
}

// Capture monotonic instants on the replay thread. Convert to the same
// clock as the note receipts only when the bounded report is assembled.
pub(super) struct Stages {
    window: Instant,
    pub voice: Option<Instant>,
    pub snapshot: Option<Instant>,
    pub policy: Option<Instant>,
    pub decided: Option<Instant>,
    pub write: Option<Instant>,
}

impl Stages {
    pub(super) fn at_window() -> Self {
        Self { window: Instant::now(), voice: None, snapshot: None, policy: None, decided: None, write: None }
    }

    fn report(&self, start: Instant) -> Value {
        let stamp = |at| offset_us(at, start);
        json!({
            "window": stamp(self.window), "voice": self.voice.map(stamp),
            "snapshot": self.snapshot.map(stamp), "policy": self.policy.map(stamp),
            "decided": self.decided.map(stamp), "write": self.write.map(stamp),
        })
    }
}

pub(super) struct Reading {
    pub stages: Stages,
    pub written: u64,
    pub sample_at: Option<Instant>,
    pub now: Instant,
    pub due: Instant,
    pub previous_wait: Option<TimerTrace>,
    pub target: Option<Instant>,
}

pub(super) struct Row {
    pub stages: Stages,
    read: u64,
    due: Instant,
    target: Option<Instant>,
    sample: Option<u64>,
    sample_at: Option<Instant>,
    read_at: Instant,
    wake_delay_us: u128,
    decision: Option<Decision>,
    pub(super) held: [u128; 3],
    notes: Range<usize>,
    pub write: Option<bool>,
    pub skipped: Option<(u32, u32)>,
    pub work: Option<(u128, u128)>,
    previous_wait: Option<TimerTrace>,
    pitch_batch: Option<(usize, u128)>,
}

// Keep voice features inside the selected window.
struct Decision {
    pitch: Option<f32>,
    sung: Option<i32>,
    pending: Option<policy::PendingOnset>,
    vowel_balance_db: Option<f32>,
    hf_balance_db: Option<f32>,
    held_vowel_position: Option<u8>,
    release: Option<(f64, f64)>,
}

impl Trace {
    pub(super) fn new(from: u32, swap: &MicSwap) -> Self {
        Self {
            from,
            input: swap.input.clone(),
            began: swap.began.clone(),
            detail: Timeline {
                rows: Vec::with_capacity(READS),
                notes: Vec::with_capacity(TRACE_NOTES),
                receipts: PolicyNoteTrace::default(),
                dropped_notes: 0,
            },
            other: Timeline {
                rows: Vec::with_capacity(REPLAY_NOTES),
                notes: Vec::with_capacity(REPLAY_NOTES),
                receipts: PolicyNoteTrace::outside_window(),
                dropped_notes: 0,
            },
            starts: Vec::with_capacity(STARTS),
            dropped_starts: 0,
            dropped_reads: 0,
        }
    }

    pub(super) fn observes(&self, mic: &Arc<HubInput>) -> bool {
        Arc::ptr_eq(&self.input, mic)
    }

    // The first written sample is index zero. A tick can issue a key
    // before the feeder begins. Keep those ticks only for a trace at zero.
    fn sample(&self, written: u64) -> Option<u64> {
        written.checked_sub(*self.began.get()?)?.checked_sub(1)
    }

    fn position(&self, written: u64) -> Option<Option<u64>> {
        let Some(index) = self.sample(written) else {
            return (self.from == 0).then_some(None);
        };
        let rate = u128::from(self.input.sample_rate);
        let lo = u128::from(self.from) * rate;
        let hi = lo + u128::from(WINDOW_MS) * rate;
        (lo..hi).contains(&(u128::from(index) * 1000)).then_some(Some(index))
    }

    pub(super) fn observe(
        &mut self,
        r: Reading,
        timing: &ReadTiming,
        runner: &Runner,
        inputs: &PolicyInputs,
        notes: &[policy::NoteEvent],
    ) -> Option<(&mut PolicyNoteTrace, &mut Row)> {
        for &note in notes.iter().filter(|n| n.velocity != 0) {
            if self.starts.len() == STARTS {
                self.dropped_starts += 1;
                continue;
            }
            self.starts.push(Start {
                read: timing.reads + 1,
                sample: self.sample(r.written),
                read_at: r.now,
                wake_delay_us: timing.wake_delay(r.due, r.now),
                pitch: inputs.pitch_midi,
                sung: runner.sung_key(),
                note,
            });
        }
        let position = self.position(r.written);
        let (sample, timeline, limit) = if let Some(sample) = position {
            if self.detail.rows.len() == READS {
                self.dropped_reads += 1;
                self.detail.dropped_notes += notes.len();
                return None;
            }
            (sample, &mut self.detail, TRACE_NOTES)
        } else {
            if notes.is_empty() || self.other.notes.len() == REPLAY_NOTES {
                self.other.dropped_notes += notes.len();
                return None;
            }
            (self.sample(r.written), &mut self.other, REPLAY_NOTES)
        };
        let mut held = [0u128; 3];
        for &(panel, key) in runner.sounding() {
            held[usize::from(panel)] |= 1u128 << key;
        }
        let first = timeline.notes.len();
        let keep = notes.len().min(limit - first);
        timeline.notes.extend_from_slice(&notes[..keep]);
        timeline.dropped_notes += notes.len() - keep;
        timeline.rows.push(Row {
            stages: r.stages,
            sample,
            due: r.due,
            target: r.target,
            sample_at: r.sample_at,
            read: timing.reads + 1,
            read_at: r.now,
            wake_delay_us: timing.wake_delay(r.due, r.now),
            decision: position.is_some().then(|| Decision {
                pitch: inputs.pitch_midi,
                sung: runner.sung_key(),
                pending: runner.pending_sung_onset(),
                vowel_balance_db: inputs.vowel_balance_db,
                hf_balance_db: inputs.hf_balance_db,
                held_vowel_position: runner.last_vowel_position(),
                release: runner.sung_release_gap(inputs.time_s),
            }),
            held,
            notes: first..timeline.notes.len(),
            write: None,
            skipped: None,
            work: None,
            previous_wait: r.previous_wait,
            pitch_batch: timing.pitch_grid.as_ref().map(pitch_grid::Observer::batch_timing),
        });
        Some((&mut timeline.receipts, timeline.rows.last_mut()?))
    }
}

impl Timeline {
    fn note(&self, i: usize, engine: &Engine, start: Instant) -> Value {
        let n = self.notes[i];
        let mut out = json!({
            "panel": cc::PANEL_NAMES[usize::from(n.panel)],
            "note": n.note,
            "velocity": n.velocity,
            "dispatch": "unobserved",
        });
        dispatch(&mut out, &self.receipts, i, engine, start);
        out
    }

    fn report(&self, engine: &Engine, start: Instant) -> Vec<Value> {
        self.rows.iter().map(|row| {
            let notes: Vec<_> = row.notes.clone().map(|i| self.note(i, engine, start)).collect();
            let keys = row.held.map(|mask| (0u8..128).filter(|k| (mask >> k) & 1 != 0).collect::<Vec<_>>());
            let write = match row.write {
                None => "none",
                Some(true) => "accepted",
                Some(false) => "refused",
            };
            let mut out = json!({
                "read": row.read,
                "due_us": offset_us(row.due, start),
                "target_grid_us": row.target.map(|t| offset_us(t, start)),
                "sample": row.sample,
                "sample_us": row.sample_at.map(|t| offset_us(t, start)),
                "read_us": offset_us(row.read_at, start),
                "stages_us": row.stages.report(start),
                "wake_delay_us": row.wake_delay_us,
                "previous_wait": row.previous_wait,
                "work_us": row.work.map(|v| v.0),
                "after_write_us": row.work.map(|v| v.1),
                "pitch_batch": row.pitch_batch.map(|v| v.0),
                "pitch_work_us": row.pitch_batch.map(|v| v.1),
                "skipped_at_wake": row.skipped.map(|v| v.0),
                "skipped_in_work": row.skipped.map(|v| v.1),
                "keys": keys,
                "write": write,
                "notes": notes,
            });
            if let Some(d) = &row.decision {
                out["pitch_midi"] = json!(d.pitch);
                out["vowel_balance_db"] = json!(d.vowel_balance_db);
                out["hf_balance_db"] = json!(d.hf_balance_db);
                out["held_vowel_position"] = json!(d.held_vowel_position);
                out["pending_us"] = json!(d.pending.map(|p| (p.age_s * 1e6).round() as u64));
                out["required_us"] = json!(d.pending.map(|p| (p.required_s * 1e6).round() as u64));
                out["wait_met"] = json!(d.pending.map(|p| p.wait_met));
                out["spread_semitones"] = json!(d.pending.map(|p| p.spread_semitones));
                out["gap_us"] = json!(d.release.map(|(age, _)| (age * 1e6).round() as u64));
                out["release_us"] = json!(d.release.map(|(_, time)| (time * 1e6).round() as u64));
                out["sung_key"] = json!(d.sung);
            }
            out
        }).collect()
    }
}

impl Trace {
    pub(super) fn report(self, engine: &Engine, start: Instant) -> Value {
        let starts: Vec<_> = self.starts.iter().map(|s| json!({
            "read": s.read, "sample": s.sample, "read_us": offset_us(s.read_at, start),
            "wake_delay_us": s.wake_delay_us, "pitch_midi": s.pitch, "sung_key": s.sung,
            "panel": cc::PANEL_NAMES[usize::from(s.note.panel)],
            "note": s.note.note, "velocity": s.note.velocity,
        })).collect();
        json!({
            "from_ms": self.from, "window_ms": WINDOW_MS, "sample_rate": self.input.sample_rate,
            "start_decisions": starts, "dropped_starts": self.dropped_starts,
            "spread_limit_semitones": policy::SUNG_ONSET_SPREAD,
            "dropped_reads": self.dropped_reads, "dropped_notes": self.detail.dropped_notes,
            "reads": self.detail.report(engine, start),
            "other_note_reads": self.other.report(engine, start), "dropped_other_notes": self.other.dropped_notes,
            "basis": "Zero-based replay samples. Microseconds from policy start. Start decisions precede dispatch. Outside the selected window, other_note_reads covers only reads requesting notes, up to 256 note events. Keys show LEFT, CENTER, RIGHT decisions. Port acceptance alone cannot establish a sounding note.",
            "read_timing": "previous_wait is the timer before this read. A host_wait, if available, uses Mac raw uptime. work_us spans read start through policy write, after_write_us runs to the pacing check. pitch_batch counts new 5 ms pitch observations. pitch_work_us is the grid portion of work_us, excluding the full voice analysis. Elapsed times include preemption.",
            "stages": "stages_us uses microseconds from policy start. window follows the replay window read attempt. voice follows successful full voice analysis. The pitch batch and any synth analysis precede snapshot, the start of patch access and prior tick recording. policy and decided bracket the runner. write precedes attempted engine admission. Missing stages are null. Intervals include thread scheduling.",
            "timing": "Monotonic offsets truncated to microseconds. due_us is the read deadline. target_grid_us is its intended worker tick when aligned. worker_grid_us is the tick that processed the command. enqueue_us precedes submission, drain_us follows dequeue, sent_us starts port handoff. Equal offsets cannot resolve submicrosecond order."
        })
    }
}

// Input can predate the policy clock, particularly in pre-roll.
pub(super) fn offset_us(at: Instant, start: Instant) -> i64 {
    if at >= start { (at - start).as_micros() as i64 } else { -((start - at).as_micros() as i64) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn note_trace_stages_use_policy_time_even_outside_the_window() {
        let start = Instant::now();
        let at = |ns| start + Duration::from_nanos(ns);
        let mut marks = Stages {
            window: at(1_003_999), voice: None, snapshot: Some(at(1_004_001)),
            policy: Some(at(1_005_540)), decided: Some(at(1_005_990)), write: None,
        };
        assert_eq!(marks.report(start), json!({
            "window": 1003, "voice": null, "snapshot": 1004,
            "policy": 1005, "decided": 1005, "write": null,
        }));
        marks.voice = Some(at(1_004_000));
        marks.write = Some(at(1_200_999));
        assert_eq!(marks.report(start)["voice"], 1004);
        assert_eq!(marks.report(start)["write"], 1200);
    }

    #[test]
    fn note_trace_clock_uses_the_replay_head_and_omits_another_input() {
        let hub = Arc::new(AudioHub::new());
        let swap = MicSwap::start(&hub, "trace-position", vec![], 44_100).unwrap();
        let mut trace = Trace::new(0, &swap);
        let other = HubInput::synthetic("not the replay", 0, 44_100).0;
        assert!(trace.observes(&swap.input) && !trace.observes(&other));
        assert_eq!(trace.position(12), Some(None));
        swap.began.set(117).unwrap();
        assert_eq!(trace.position(117), Some(None));
        assert_eq!(trace.position(118), Some(Some(0)));
        assert_eq!(trace.position(118 + 22_050), None);
        trace.from = 1;
        for i in [0, 44, 22_095] {
            assert_eq!(trace.position(118 + i), None);
        }
        for i in [45, 22_094] {
            assert_eq!(trace.position(118 + i), Some(Some(i)));
        }
        assert_eq!(trace.position(u64::MAX), None);
    }

    #[test]
    fn note_trace_locates_start_decisions_before_and_after_the_detail_window() {
        let hub = Arc::new(AudioHub::new());
        let swap = MicSwap::start(&hub, "trace-starts", vec![], 48_000).unwrap();
        let mut trace = Trace::new(1000, &swap);
        swap.began.set(50).unwrap();
        let now = Instant::now();
        let mut timing = ReadTiming::default();
        let runner = Runner::new(Policy::new(policy::talkbox()).unwrap());
        let inputs = PolicyInputs { pitch_midi: Some(62.25), ..Default::default() };
        let engine = Engine::start(ps3300_midi::EngineConfig { midi_enabled: false, ..Default::default() });
        for (i, (sample, velocity)) in [(0, 39), (48_000, 0), (72_000, 42)].into_iter().enumerate() {
            timing.reads = i as u64;
            let read = Reading { stages: Stages::at_window(), written: 51 + sample, sample_at: Some(now), now, due: now, previous_wait: None, target: None };
            let notes = [policy::NoteEvent { panel: 1, note: 62, velocity }];
            trace.observe(read, &timing, &runner, &inputs, &notes);
        }
        let report = trace.report(&engine, now);
        engine.shutdown();
        assert_eq!(report["reads"].as_array().unwrap().len(), 1);
        assert_eq!(report["reads"][0]["notes"][0]["velocity"], 0);
        assert_eq!(report["reads"][0]["due_us"], 0);
        assert!(report["reads"][0]["target_grid_us"].is_null());
        let starts = &report["start_decisions"];
        assert_eq!(starts[0]["sample"], 0);
        assert_eq!(starts[1]["sample"], 72_000);
        assert_eq!(starts[1]["read"], 3);
        assert_eq!(starts[1]["pitch_midi"], 62.25);
        assert_eq!(starts[1]["panel"], cc::PANEL_NAMES[1]);
        assert_eq!(starts[1]["note"], 62);
        assert_eq!(starts[1]["velocity"], 42);
        let other = report["other_note_reads"].as_array().unwrap();
        assert_eq!(other.len(), 2);
        assert_eq!(other[0]["read"], 1);
        assert_eq!(other[1]["read"], 3);
        assert_eq!(other[1]["notes"][0]["dispatch"], "unobserved");
        assert_eq!(report["dropped_other_notes"], 0);
        assert_eq!(report["dropped_starts"], 0);
    }

    #[test]
    fn note_trace_keeps_the_wait_for_a_late_read_with_no_skips() {
        let hub = Arc::new(AudioHub::new());
        let swap = MicSwap::start(&hub, "trace-wait", vec![], 48_000).unwrap();
        let mut trace = Trace::new(0, &swap);
        let runner = Runner::new(Policy::new(policy::talkbox()).unwrap());
        let engine = Engine::start(ps3300_midi::EngineConfig { midi_enabled: false, ..Default::default() });
        let mut timing = ReadTiming { reads: 72, ..Default::default() };
        let due = Instant::now();
        let now = due + Duration::from_nanos(1_497_900);
        let wrote = now + Duration::from_nanos(632_200);
        let after = wrote + Duration::from_micros(18);
        let stamp = ps3300_midi::engine::HostWait {
            entered_us: 6000, due_us: 15000, returned_us: 16489, uncertainty_us: 1,
            arm_delay_us: 0, refreshed_after_us: None,
        };
        let timer = Some(TimerTrace { events: 1, kernel_ms: 10.489, host_wait: Some(stamp), ..Default::default() });
        let read = Reading { stages: Stages::at_window(), written: 0, sample_at: None, now, due, previous_wait: timer, target: None };
        let (_, row) = trace.observe(read, &timing, &runner, &PolicyInputs::default(), &[]).unwrap();
        row.work = Some(timing.observe_read([due, now, wrote, after], 0, timer, None));
        row.skipped = Some((0, 0));
        assert_eq!(timing.skip_events, 0);
        let report = trace.report(&engine, due);
        engine.shutdown();
        let row = &report["reads"][0];
        assert_eq!(row["read"], 73);
        assert_eq!(row["previous_wait"]["host_wait"], json!(stamp));
        assert_eq!(row["wake_delay_us"], 1497);
        assert_eq!(row["work_us"], 632);
        assert_eq!(row["after_write_us"], 18);
    }

    #[test]
    fn note_trace_keeps_one_wait_for_a_late_chord_after_the_detail_window() {
        let hub = Arc::new(AudioHub::new());
        let swap = MicSwap::start(&hub, "trace-late", vec![], 48_000).unwrap();
        swap.began.set(0).unwrap();
        let mut trace = Trace::new(600, &swap);
        let runner = Runner::new(Policy::new(policy::talkbox()).unwrap());
        let mut timing = ReadTiming { reads: 149, ..Default::default() };
        let start = Instant::now();
        let due = start + Duration::from_nanos(1_489_331_654);
        let now = due + Duration::from_nanos(1_673_884);
        let target = due + Duration::from_micros(2054);
        let stamp = ps3300_midi::engine::HostWait {
            entered_us: 6000, due_us: 15000, returned_us: 16672, uncertainty_us: 1,
            arm_delay_us: 0, refreshed_after_us: None,
        };
        let timer = Some(TimerTrace { events: 1, kernel_ms: 10.672, host_wait: Some(stamp), ..Default::default() });
        let read = || Reading { stages: Stages::at_window(), written: 72_001, sample_at: Some(now), now, due, previous_wait: timer, target: Some(target) };
        let notes = [0, 1].map(|panel| policy::NoteEvent { panel, note: 66, velocity: 39 });
        assert!(trace.observe(read(), &timing, &runner, &PolicyInputs::default(), &[]).is_none());
        let (_, row) = trace.observe(read(), &timing, &runner, &PolicyInputs::default(), &notes).unwrap();
        let wrote = now + Duration::from_micros(412);
        row.work = Some(timing.observe_read([due, now, wrote, wrote], 0, timer, None));
        row.skipped = Some((0, 0));
        let engine = Engine::start(ps3300_midi::EngineConfig { midi_enabled: false, ..Default::default() });
        let report = trace.report(&engine, start);
        engine.shutdown();
        assert_eq!(report["reads"], json!([]));
        let rows = report["other_note_reads"].as_array().unwrap();
        assert_eq!(rows.len(), 1);
        let row = &rows[0];
        assert_eq!(row["read"], 150);
        for field in ["pitch_midi", "vowel_balance_db", "hf_balance_db", "pending_us", "sung_key"] {
            assert!(row.get(field).is_none());
        }
        assert_eq!(row["notes"].as_array().unwrap().len(), 2);
        assert_eq!(row["previous_wait"]["host_wait"], json!(stamp));
        assert_eq!(row["due_us"], 1_489_331);
        assert_eq!(row["target_grid_us"], 1_491_385);
        assert_eq!(row["read_us"], 1_491_005);
        assert_eq!(row["wake_delay_us"], 1673);
        assert_eq!(row["work_us"], 412);
        assert_eq!(row["skipped_at_wake"], 0);
        assert_eq!(row["skipped_in_work"], 0);
    }

    #[test]
    fn note_trace_full_outside_log_cannot_consume_the_requested_window() {
        let hub = Arc::new(AudioHub::new());
        let swap = MicSwap::start(&hub, "trace-bounds", vec![], 48_000).unwrap();
        swap.began.set(0).unwrap();
        let mut trace = Trace::new(1000, &swap);
        let runner = Runner::new(Policy::new(policy::talkbox()).unwrap());
        let mut timing = ReadTiming::default();
        let now = Instant::now();
        let read = |written| Reading { stages: Stages::at_window(), written, sample_at: Some(now), now, due: now, previous_wait: None, target: None };
        let notes = [policy::NoteEvent { panel: 0, note: 60, velocity: 0 }; 3];
        for _ in 0..REPLAY_NOTES / 3 + 2 {
            trace.observe(read(1), &timing, &runner, &PolicyInputs::default(), &notes);
            timing.reads += 1;
        }
        assert_eq!(trace.other.notes.len(), REPLAY_NOTES);
        assert_eq!(trace.other.dropped_notes, 5);
        assert_eq!(trace.other.rows.last().unwrap().notes.len(), 1);
        let (_, row) = trace.observe(read(48_001), &timing, &runner, &PolicyInputs::default(), &notes).unwrap();
        assert_eq!(row.notes, 0..3);
        assert_eq!(trace.detail.dropped_notes, 0);
        assert_eq!(trace.dropped_reads, 0);
    }

    #[test]
    fn note_trace_marks_lost_reads_and_note_events_even_when_no_more_fit() {
        let hub = Arc::new(AudioHub::new());
        let swap = MicSwap::start(&hub, "trace-cap", vec![], 48_000).unwrap();
        let mut trace = Trace::new(0, &swap);
        swap.began.set(0).unwrap();
        let now = Instant::now();
        let mut timing = ReadTiming::default();
        timing.observe_read([now - tick(), now - tick(), now, now], 0, None, None);
        let runner = Runner::new(Policy::new(policy::talkbox()).unwrap());
        let notes = [policy::NoteEvent { panel: 0, note: 60, velocity: 42 }; 3];
        for _ in 0..=READS {
            let read = Reading { stages: Stages::at_window(), written: 9, sample_at: Some(now), now, due: now - tick(), previous_wait: None, target: Some(now) };
            trace.observe(read, &timing, &runner, &PolicyInputs::default(), &notes);
        }
        assert_eq!(trace.detail.rows[0].wake_delay_us, 0);
        assert_eq!(trace.detail.rows.len(), READS);
        assert_eq!(trace.dropped_reads, 1);
        assert_eq!(trace.detail.notes.len(), TRACE_NOTES);
        assert_eq!(trace.detail.dropped_notes, 3 * (READS + 1) - TRACE_NOTES);
        assert_eq!(trace.starts.len(), STARTS);
        assert_eq!(trace.dropped_starts, 3 * (READS + 1) - STARTS);
    }
}
